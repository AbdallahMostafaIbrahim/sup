//! What the tray, notifications and settings need from the inbox. Kept
//! apart so the background features stay out of the main inbox code.

use super::Inbox;
use crate::App;
use sup_engine::Request;

impl Inbox {
    /// The open chat's WhatsApp ID, or empty for a local chat.
    pub fn current_jid(&self) -> String {
        self.chats[self.current].borrow().jid.clone()
    }

    pub fn index_of(&self, jid: &str) -> Option<usize> {
        if jid.is_empty() {
            return None;
        }
        self.chats.iter().position(|c| c.borrow().jid == jid)
    }

    /// The chat's name and whether it is a group.
    pub fn chat_title(&self, jid: &str) -> Option<(String, bool)> {
        let c = self.chats[self.index_of(jid)?].borrow();
        Some((c.name.clone(), c.is_group()))
    }

    /// Whether a chat is muted, in Sup or on the phone.
    pub fn chat_muted(&self, jid: &str, now: i64) -> bool {
        self.index_of(jid)
            .is_some_and(|i| self.chats[i].borrow().muted(now))
    }

    /// Open a chat by its WhatsApp ID. Returns false when it is unknown.
    pub fn open_jid(&mut self, app: &App, jid: &str) -> bool {
        let Some(i) = self.index_of(jid) else {
            return false;
        };
        self.open(app, i);
        true
    }

    /// Mark a chat read through the engine, as opening it would.
    pub fn mark_read(&mut self, app: &App, jid: &str) {
        let Some(i) = self.index_of(jid).filter(|&i| self.synced(i)) else {
            return;
        };
        self.chats[i].borrow_mut().unread = 0;
        self.ask(app, Request::MarkRead(jid.into()));
        self.render(app);
    }

    /// Open notification settings for chat `i`. The background fills in
    /// its values.
    pub fn open_chat_notify(&mut self, app: &App, i: usize) {
        let (jid, name, group, muted) = {
            let c = self.chats[i].borrow();
            (
                c.jid.clone(),
                c.name.clone(),
                c.is_group(),
                c.muted(sup_protocol::now_ms()),
            )
        };
        if jid.is_empty() {
            return self.notify(app, "This chat has no notifications");
        }
        crate::background::chat_notify(app, &jid, &name, group, muted);
        // The menu closed this frame; open the dialog after it.
        app.set_modal("chat-notify".into());
    }

    /// Whether a quick reply can go out now.
    pub fn can_send(&self) -> bool {
        self.backend.is_some()
    }

    /// Send `text` to a chat without opening it. The engine queues and
    /// paces it like any other send.
    pub fn quick_reply(&mut self, app: &App, jid: &str, text: &str) -> Result<(), &'static str> {
        if !self.can_send() {
            return Err("Not connected. Open Sup to send");
        }
        let text = text.trim();
        if text.is_empty() || !self.index_of(jid).is_some_and(|i| self.synced(i)) {
            return Err("Could not send that reply");
        }
        self.ask(
            app,
            Request::Send {
                chat: jid.into(),
                text: text.into(),
                quote: None,
            },
        );
        Ok(())
    }

    /// Save a UI value in the archive. Without an engine it is dropped.
    pub fn save_state(&self, key: &str, value: Option<String>) -> bool {
        self.backend.as_ref().is_some_and(|b| {
            b.request(Request::SaveState {
                key: key.into(),
                value,
            })
        })
    }

    /// Copy text from a details panel or profile and say so.
    pub fn copy_text(&self, app: &App, what: &str, text: &str) {
        if text.trim().is_empty() {
            return self.notify(app, "Nothing to copy");
        }
        let ok = arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(text.to_owned()))
            .is_ok();
        let notice = match (ok, what) {
            (false, _) => "Clipboard unavailable".to_string(),
            (true, "" | "Text") => "Copied".to_string(),
            (true, what) => format!("{what} copied"),
        };
        self.notify(app, &notice);
    }

    /// Whether settings persist: there is an engine behind the inbox.
    pub fn persists(&self) -> bool {
        self.backend.is_some()
    }

    /// Redraw the chat list and history after privacy mode changes.
    pub fn refresh_pictures(&self, app: &App) {
        self.history.changed_all();
        self.render(app);
    }

    /// Stop the engine after queued saves finish. Dropping its last handle
    /// closes the queue and waits for the engine thread, so playback stops and
    /// the media store lets go of its handle first.
    pub fn shutdown(&mut self) {
        self.media.shutdown();
        *self.media.ask.borrow_mut() = None;
        self.backend = None;
    }
}
