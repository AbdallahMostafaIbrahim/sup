//! The forward picker: forward one message or the eligible part of the
//! selection, in order, to up to five chats. Synced chats go through the
//! engine, which labels each copy as forwarded and paces the sends. The
//! offline demo copies locally. See docs/interactions.md.

use super::{Inbox, list, plural};
use crate::{App, ForwardChat, ForwardItem, assets::icon, history::sender_color};
use sup_core::{Media, Message, MessageId, Rich};
use sup_engine::{MAX_FORWARD, Request};

/// The open picker.
pub struct Forward {
    /// The messages that go, in conversation order.
    items: Vec<MessageId>,
    /// Archive messages that go instead, with how each shows: items picked
    /// in the details panel need not be loaded.
    stored: Vec<(i64, ForwardItem)>,
    /// Opened from the details panel, whose picks clear after sending.
    details: bool,
    /// Chats picked, in the order picked.
    picked: Vec<usize>,
    /// Chats the list shows, filtered by the search.
    shown: Vec<usize>,
}

/// Whether a message can be forwarded: WhatsApp allows it and the sender
/// did not delete it. Text, files, link previews, contact cards and static
/// locations go. Polls, events, live locations, other cards, notices and
/// calls stay.
pub(crate) fn eligible(m: &Message) -> bool {
    m.forwardable
        && !m.deleted
        && match &m.extra.rich {
            None | Some(Rich::Link(_)) => m.media.is_some() || m.has_text(),
            Some(Rich::Contacts(cards)) => !cards.is_empty(),
            Some(Rich::Location(l)) => !l.live,
            Some(_) => false,
        }
}

/// What goes, by kind: "3 photos and 1 message".
pub(crate) fn summary(kinds: &[&str]) -> String {
    let mut counts: Vec<(&str, &str, usize)> = vec![];
    for kind in kinds {
        let (one, many) = match *kind {
            "image" => ("photo", "photos"),
            "video" => ("video", "videos"),
            "microphone" => ("voice message", "voice messages"),
            "file-text" => ("file", "files"),
            "smile-plus" => ("sticker", "stickers"),
            "user" => ("contact", "contacts"),
            "map-pin" => ("location", "locations"),
            "link" => ("link", "links"),
            _ => ("message", "messages"),
        };
        match counts.iter_mut().find(|c| c.0 == one) {
            Some(c) => c.2 += 1,
            None => counts.push((one, many, 1)),
        }
    }
    let parts: Vec<String> = counts
        .iter()
        .map(|(one, many, n)| plural(*n, one, many))
        .collect();
    sup_core::rich::join_names(&parts)
}

pub(super) fn item(m: &Message, picture: impl Fn(&str) -> slint::Image) -> ForwardItem {
    let name = match &m.media {
        Some(Media::Photo { .. }) => "image",
        Some(Media::Video { .. }) => "video",
        Some(Media::Voice { .. }) => "microphone",
        Some(Media::Document { .. }) => "file-text",
        Some(Media::Sticker { .. }) => "smile-plus",
        None if matches!(m.extra.rich, Some(Rich::Contacts(_))) => "user",
        None if matches!(m.extra.rich, Some(Rich::Location(_))) => "map-pin",
        None if super::has_link(m) => "link",
        None => "message-circle",
    };
    let text = match (&m.media, m.text.lines().next().unwrap_or_default()) {
        (Some(media), "") => media.label(),
        (Some(media), line) => format!("{}: {line}", media.label()),
        (None, "") => m
            .extra
            .rich
            .as_ref()
            .map(|r| r.label(m.mine, &|jid| jid.to_owned()))
            .unwrap_or_default(),
        (None, line) => line.to_string(),
    };
    let thumb = match &m.media {
        Some(media @ (Media::Photo { .. } | Media::Video { .. })) => {
            media.image_key().map(picture).unwrap_or_default()
        }
        _ => Default::default(),
    };
    ForwardItem {
        icon: icon(name),
        kind: name.into(),
        text: text.into(),
        thumb,
    }
}

impl Inbox {
    /// Open the picker for one message or the selection.
    pub(super) fn open_forward(&mut self, app: &App, selection: bool, target: Option<MessageId>) {
        let synced = self.synced(self.current);
        let items: Vec<MessageId> = {
            let chat = self.chat();
            // A single album forwards every item, as its selection does.
            let rows: Vec<&Message> = if selection {
                chat.selection()
            } else {
                target
                    .into_iter()
                    .flat_map(|id| std::iter::once(id).chain(super::album_members(&chat, id)))
                    .filter_map(|id| chat.get(id))
                    .collect()
            };
            rows.into_iter()
                .filter(|m| eligible(m) && (!synced || m.store_id.is_some()))
                .map(|m| m.id)
                .collect()
        };
        if items.is_empty() {
            self.notify(app, "None of these messages can be forwarded");
            return;
        }
        self.start_forward(app, items, vec![], false);
    }

    /// Open the picker for one message, without the rest of its album.
    pub(super) fn forward_one(&mut self, app: &App, id: MessageId) {
        let synced = self.synced(self.current);
        let ok = self
            .chat()
            .get(id)
            .is_some_and(|m| eligible(m) && (!synced || m.store_id.is_some()));
        if ok {
            self.start_forward(app, vec![id], vec![], false);
        } else {
            self.notify(app, "This message cannot be forwarded");
        }
    }

    /// Open the picker for loaded messages, or for archive messages in
    /// `stored`.
    pub(super) fn start_forward(
        &mut self,
        app: &App,
        items: Vec<MessageId>,
        stored: Vec<(i64, ForwardItem)>,
        details: bool,
    ) {
        if items.is_empty() && stored.is_empty() {
            return;
        }
        self.forward = Some(Forward {
            items,
            stored,
            details,
            picked: vec![],
            shown: vec![],
        });
        app.set_forward_query("".into());
        app.set_forward_index(0);
        app.set_forward_note("".into());
        self.forward_search(app);
        self.open_modal(app, "forward");
    }

    /// Chats that match the search, most recent first. A synced chat
    /// forwards only to other synced chats.
    pub fn forward_search(&mut self, app: &App) {
        let Some(f) = self.forward.as_mut() else {
            return;
        };
        let query = crate::emoji::normalize(app.get_forward_query().trim());
        let synced = !self.chats[self.current].borrow().jid.is_empty();
        f.shown = self
            .order
            .iter()
            .copied()
            .filter(|&i| {
                let c = self.chats[i].borrow();
                !c.archived
                    && (c.jid.is_empty() != synced)
                    && (query.is_empty() || crate::emoji::normalize(&c.name).contains(&query))
            })
            .collect();
        self.render_forward(app);
    }

    pub fn forward_toggle(&mut self, app: &App, index: i32) {
        let Some(f) = self.forward.as_mut() else {
            return;
        };
        let Some(&chat) = usize::try_from(index).ok().and_then(|i| f.shown.get(i)) else {
            return;
        };
        let note = if let Some(at) = f.picked.iter().position(|&c| c == chat) {
            f.picked.remove(at);
            ""
        } else if f.picked.len() >= MAX_FORWARD {
            "WhatsApp forwards to 5 chats at a time"
        } else {
            f.picked.push(chat);
            ""
        };
        app.set_forward_note(note.into());
        self.render_forward(app);
    }

    fn render_forward(&self, app: &App) {
        let Some(f) = self.forward.as_ref() else {
            return;
        };
        let chats: Vec<ForwardChat> = f
            .shown
            .iter()
            .map(|&i| {
                let e = self.entry(i);
                let c = self.chats[i].borrow();
                let detail = if c.is_group() {
                    super::composer::member_line(&c.members, &self.account)
                } else if crate::privacy::on() {
                    String::new()
                } else {
                    e.preview.to_string()
                };
                ForwardChat {
                    name: e.name,
                    detail: detail.into(),
                    initials: e.initials,
                    tint: sender_color(&c.name),
                    photo: e.photo,
                    picked: f.picked.contains(&i),
                }
            })
            .collect();
        let names: Vec<String> = f
            .picked
            .iter()
            .map(|&i| self.chats[i].borrow().name.clone())
            .collect();
        let items: Vec<ForwardItem> = if f.stored.is_empty() {
            let chat = self.chat();
            f.items
                .iter()
                .filter_map(|&id| chat.get(id))
                .map(|m| item(m, |key| self.photos.get(key)))
                .collect()
        } else {
            f.stored.iter().map(|(_, i)| i.clone()).collect()
        };
        app.set_forward_title(
            format!("Forward {}", plural(items.len(), "message", "messages")).into(),
        );
        let kinds: Vec<&str> = items.iter().map(|i| i.kind.as_str()).collect();
        app.set_forward_summary(summary(&kinds).into());
        app.set_forward_recipients(names.join(", ").into());
        app.set_forward_picked(f.picked.len() as i32);
        app.set_forward_items(list(items));
        app.set_forward_chats(list(chats));
    }

    /// Ctrl+Enter or the button: forward to every picked chat.
    pub fn forward_send(&mut self, app: &App) {
        let Some(f) = self.forward.as_ref() else {
            return;
        };
        if f.picked.is_empty() {
            app.set_forward_note("Pick at least one chat".into());
            return;
        }
        let f = self.forward.take().expect("picker");
        let count = f.items.len() + f.stored.len();
        let names: Vec<String> = f
            .picked
            .iter()
            .map(|&i| self.chats[i].borrow().name.clone())
            .collect();
        if self.synced(self.current) {
            let ids: Vec<i64> = if f.stored.is_empty() {
                let chat = self.chat();
                f.items
                    .iter()
                    .filter_map(|&id| chat.get(id).and_then(|m| m.store_id))
                    .collect()
            } else {
                f.stored.iter().map(|(id, _)| *id).collect()
            };
            let to: Vec<String> = f
                .picked
                .iter()
                .map(|&i| self.chats[i].borrow().jid.clone())
                .collect();
            if !self.enqueue(app, Request::Forward { ids, to }) {
                self.forward = Some(f);
                return;
            }
            self.notify(
                app,
                &format!(
                    "Forwarding {} to {}",
                    plural(count, "message", "messages"),
                    names.join(", ")
                ),
            );
        } else {
            self.forward_locally(&f);
            self.notify(
                app,
                &format!(
                    "Forwarded {} to {}",
                    plural(count, "message", "messages"),
                    names.join(", ")
                ),
            );
        }
        app.set_modal("".into());
        if f.details {
            self.details_pick.borrow_mut().clear();
            self.repaint_picks(app);
        } else {
            self.set_selection(sup_core::Chat::clear_selection);
        }
        self.counts(app);
        self.render(app);
        app.invoke_restore_focus();
    }

    /// The offline demo: copy the messages into each picked chat with the
    /// forward label.
    fn forward_locally(&mut self, f: &Forward) {
        let copies: Vec<Message> = {
            let chat = self.chat();
            f.items
                .iter()
                .filter_map(|&id| chat.get(id).cloned())
                .collect()
        };
        let time = chrono::Local::now().format("%H:%M").to_string();
        for &target in &f.picked {
            for m in &copies {
                let mut chat = self.chats[target].borrow_mut();
                chat.push(|id| {
                    let mut copy = Message::new(id, sup_core::YOU, &m.text, true, &time);
                    copy.media = m.media.clone();
                    copy.extra.forward = m.extra.forward.next();
                    if let Some(Rich::Link(p)) = &m.extra.rich {
                        copy.extra.rich = Some(Rich::Link(p.clone()));
                    }
                    copy
                });
            }
            self.order.retain(|&c| c != target);
            self.order.insert(0, target);
            if target == self.current {
                self.history.appended();
            }
            self.mirror(target, |h| h.appended());
        }
    }

    /// The engine queued the copies: say where, and which chats failed.
    pub(super) fn forwarded(&mut self, app: &App, results: Vec<(String, Result<usize, String>)>) {
        let name = |jid: &str| {
            self.chat_title(jid)
                .map(|(n, _)| n)
                .unwrap_or_else(|| jid.split('@').next().unwrap_or(jid).to_string())
        };
        let ok: Vec<String> = results
            .iter()
            .filter(|(_, r)| r.is_ok())
            .map(|(j, _)| name(j))
            .collect();
        let failed: Vec<String> = results
            .iter()
            .filter_map(|(j, r)| r.as_ref().err().map(|e| format!("{}: {e}", name(j))))
            .collect();
        let text = match (ok.is_empty(), failed.is_empty()) {
            (_, true) => format!("Forwarded to {}", ok.join(", ")),
            (true, false) => format!("Nothing forwarded. {}", failed.join(". ")),
            (false, false) => format!(
                "Forwarded to {}. Not sent to {}",
                ok.join(", "),
                failed.join(". ")
            ),
        };
        self.notify(app, &text);
    }

    /// Actions while the picker is open. True when handled.
    pub(super) fn forward_action(&mut self, _app: &App, action: &str) -> bool {
        if action == "forward-close" {
            self.forward = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_forwardable_content_goes() {
        let text = Message::new(MessageId(1), "A", "hi", false, "09:00");
        let mut deleted = text.clone();
        deleted.deleted = true;
        let mut locked = text.clone();
        locked.forwardable = false;
        let mut notice = Message::new(MessageId(2), "A", "", false, "09:00");
        notice.extra.rich = Some(Rich::Notice(Default::default()));
        let mut photo = Message::new(MessageId(3), "A", "", false, "09:00");
        photo.media = Some(Media::Photo { key: "p".into() });
        assert!(eligible(&text) && eligible(&photo));
        assert!(!eligible(&deleted) && !eligible(&locked) && !eligible(&notice));
    }
}
