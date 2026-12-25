//! Content that must leave, and the account's end of life.
//!
//! A message deleted for everyone, expired or deleted on this PC leaves
//! every place the UI keeps a copy: quotes of it, the composer's reply,
//! starred and search lists, the details panel's shared media, the
//! downloads list and the media store (see `MediaStore::forget`). Windows
//! notifications are withdrawn in src/background.rs. See
//! docs/release-checklist.md for the full audit.
//!
//! Unlinking, deleting local history and an archive that does not open
//! go through the confirm dialog here.

use super::{Ask, DELETED, Inbox};
use crate::App;
use sup_core::MessageId;
use sup_engine::Request;

impl Inbox {
    /// Message `store_id` (protocol ID `remote_id`) in chat `i` was deleted
    /// for everyone (`removed` false: a placeholder stays) or left the
    /// archive (`removed` true). Call before its row changes.
    pub(super) fn message_gone(
        &mut self,
        app: &App,
        i: usize,
        store_id: i64,
        remote_id: &str,
        removed: bool,
    ) {
        let mid = self.chats[i].borrow().by_store_id(store_id);
        let mut changed: Vec<MessageId> = vec![];
        {
            let mut c = self.chats[i].borrow_mut();
            let quoting: Vec<MessageId> = c
                .messages()
                .iter()
                .filter(|m| {
                    m.quote.as_ref().is_some_and(|q| {
                        mid.is_some_and(|id| q.id == id)
                            || (!remote_id.is_empty() && q.source.as_deref() == Some(remote_id))
                    })
                })
                .map(|m| m.id)
                .collect();
            for id in quoting {
                if let Some(m) = c.get_mut(id) {
                    if removed {
                        m.quote = None;
                    } else if let Some(q) = &mut m.quote {
                        q.excerpt = DELETED.into();
                        q.thumb = None;
                    }
                    changed.push(id);
                }
            }
            if mid.is_some() && c.reply == mid {
                c.reply = None;
            }
            if mid.is_some() && c.editing == mid {
                c.editing = None;
                if i == self.current {
                    app.set_draft(c.draft.as_str().into());
                }
            }
        }
        if !changed.is_empty() {
            if i == self.current {
                self.history.changed_many(changed.clone());
            }
            for id in changed {
                self.mirror(i, |h| h.changed(id));
            }
        }
        self.media.forget(store_id);
        self.starred.retain(|s| s.store_id != Some(store_id));
        self.forget_hit(app, store_id);
        let jid = self.chats[i].borrow().jid.clone();
        let listed = self.shared.get_mut(&jid).is_some_and(|items| {
            let before = items.len();
            items.retain(|s| s.store_id != store_id);
            items.len() != before
        });
        if listed {
            self.shared_stale(&jid);
            if i == self.current && app.get_details_open() {
                self.render_details(app);
            }
        }
        if i == self.current {
            self.render(app);
        }
    }

    /// The archive did not open. Explain, offer the folder, change nothing.
    pub(super) fn store_failed(
        &mut self,
        app: &App,
        reason: &str,
        advice: &str,
        folder: std::path::PathBuf,
    ) {
        app.set_connection(format!("{} · archive did not open", self.network).into());
        app.set_confirm_title("Sup could not open your messages".into());
        app.set_confirm_text(
            format!(
                "{} Sup changed nothing in {}. Details: {reason}.",
                crate::os::text(advice),
                folder.display()
            )
            .into(),
        );
        app.set_confirm_label("Open folder".into());
        app.set_confirm_cancel_label("Close".into());
        app.set_confirm_danger(false);
        app.set_confirm_enter_cancels(false);
        self.asking = Some(Ask::Recovery(folder));
        app.set_modal("confirm".into());
    }

    /// Ask before unlinking this PC.
    pub(super) fn ask_unlink(&mut self, app: &App) {
        if self.backend.is_none() {
            return self.notify(app, "The offline demo is not linked to WhatsApp");
        }
        app.set_confirm_title(crate::os::text("Unlink this PC?").into());
        app.set_confirm_text(
            crate::os::text(
                "Sup signs out of WhatsApp on this PC. Your phone keeps your chats. Next, you choose whether to keep the messages on this PC.",
            )
            .into(),
        );
        app.set_confirm_label("Unlink".into());
        app.set_confirm_cancel_label("Cancel".into());
        app.set_confirm_danger(true);
        app.set_confirm_enter_cancels(true);
        self.asking = Some(Ask::Unlink);
        app.set_modal("confirm".into());
    }

    /// WhatsApp unlinked this PC: keep or delete the history on it.
    pub(super) fn ask_erase(&mut self, app: &App) {
        app.set_confirm_title(crate::os::text("This PC was unlinked").into());
        app.set_confirm_text(
            crate::os::text(
                "Your messages, files and keys stay on this PC unless you delete them. Restart Sup to link again either way.",
            )
            .into(),
        );
        app.set_confirm_label("Delete history".into());
        app.set_confirm_cancel_label("Keep history".into());
        app.set_confirm_danger(true);
        app.set_confirm_enter_cancels(true);
        self.asking = Some(Ask::Erase);
        app.set_modal("confirm".into());
    }

    /// Deleting a message cannot be undone, so ask first. Enter confirms:
    /// the reader already picked this message.
    pub(super) fn ask_delete_message(
        &mut self,
        app: &App,
        id: sup_core::MessageId,
        everyone: bool,
    ) {
        if self.chat().get(id).is_none() {
            return;
        }
        let (title, text) = if everyone {
            (
                "Delete this message for everyone?",
                "The chat shows that a message was deleted.",
            )
        } else {
            (
                "Delete this message for you?",
                "Other people in the chat still see it.",
            )
        };
        app.set_confirm_title(title.into());
        app.set_confirm_text(text.into());
        app.set_confirm_label("Delete".into());
        app.set_confirm_cancel_label("Cancel".into());
        app.set_confirm_danger(true);
        app.set_confirm_enter_cancels(false);
        self.asking = Some(Ask::Message {
            chat: self.current,
            id,
            everyone,
        });
        // The menu closed this frame; open the dialog after it.
        app.set_modal("confirm".into());
    }

    /// Delete every selected message here, after one question. A message
    /// still on its way out stays: it has its own actions.
    pub(super) fn ask_delete_selection(&mut self, app: &App) {
        let synced = self.synced(self.current);
        let ids: Vec<_> = self
            .chat()
            .selection()
            .iter()
            .filter(|m| {
                let queued = matches!(
                    m.delivery,
                    sup_core::Delivery::Pending | sup_core::Delivery::Failed
                );
                !(synced && (queued || m.store_id.is_none()))
            })
            .map(|m| m.id)
            .collect();
        match ids[..] {
            [] => {
                return self.notify(
                    app,
                    "Could not delete these messages while they are sending",
                );
            }
            [one] => return self.ask_delete_message(app, one, false),
            _ => {}
        }
        app.set_confirm_title(format!("Delete {} messages for you?", ids.len()).into());
        app.set_confirm_text("Other people in the chat still see them.".into());
        app.set_confirm_label("Delete".into());
        app.set_confirm_cancel_label("Cancel".into());
        app.set_confirm_danger(true);
        app.set_confirm_enter_cancels(false);
        self.asking = Some(Ask::Messages {
            chat: self.current,
            ids,
        });
        app.set_modal("confirm".into());
    }

    fn delete_message(&mut self, app: &App, id: sup_core::MessageId, everyone: bool) {
        if self.synced(self.current) {
            let store_id = self.chat().get(id).and_then(|m| m.store_id);
            if let Some(id) = store_id {
                self.ask(app, Request::Delete { id, everyone });
            }
        } else {
            let position = self.chat().remove(id);
            if let Some(p) = position {
                self.history.removed(p);
            }
            self.refresh(app);
        }
        self.refocus(app);
    }

    /// The confirm dialog's main button, for questions besides deleting
    /// chats. Returns false when the dialog was about chats.
    pub(super) fn answer(&mut self, app: &App) -> bool {
        let Some(ask) = self.asking.take() else {
            return false;
        };
        self.reset_confirm(app);
        match ask {
            Ask::Unlink => self.ask(app, Request::Logout),
            Ask::Erase => self.ask(app, Request::EraseLocal),
            // Another chat may have opened behind the dialog.
            Ask::Message { chat, id, everyone } => {
                if chat == self.current {
                    self.delete_message(app, id, everyone);
                }
            }
            Ask::Messages { chat, ids } => {
                if chat == self.current {
                    self.set_selection(sup_core::Chat::clear_selection);
                    for id in ids {
                        self.delete_message(app, id, false);
                    }
                }
            }
            Ask::Recovery(folder) => {
                if crate::media::open_path(&folder).is_err() {
                    self.notify(app, &format!("The account folder is {}", folder.display()));
                }
            }
        }
        true
    }

    /// The dialog closed without its main button.
    pub(super) fn dismiss_ask(&mut self, app: &App) {
        if self.asking.take().is_some() {
            self.reset_confirm(app);
        }
    }

    /// The lock screen's last resort: the phone unlinked this PC and nobody
    /// knows the passcode. The engine refuses while the account is linked.
    pub fn erase_locked(&mut self, app: &App) {
        self.dismiss_ask(app);
        self.ask(app, Request::EraseLocal);
    }

    fn reset_confirm(&self, app: &App) {
        // Cancel may already lead back to another dialog, such as Settings.
        if app.get_modal() == "confirm" {
            app.set_modal("".into());
        }
        app.set_confirm_cancel_label("Cancel".into());
        app.set_confirm_danger(true);
        app.set_confirm_enter_cancels(false);
    }
}
