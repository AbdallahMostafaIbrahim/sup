//! Profile pictures for synced chats and group senders. The engine serves
//! cached pictures at once and looks up missing ones slowly, so the UI asks
//! only for what is on screen, and asks for each address once a session.

use super::Inbox;
use crate::App;
use slint::Image;
use sup_engine::Request;

/// Chat rows whose pictures are asked for at once, about one screen.
pub(super) const PICTURE_ROWS: usize = 16;
/// Group senders whose pictures are asked for when a chat opens.
const SENDERS: usize = 30;
/// Messages scanned for group senders.
const SENDER_SCAN: usize = 200;
/// The longest edge a profile picture keeps in memory.
const EDGE: u32 = 192;

impl Inbox {
    /// Ask the engine for pictures not asked for yet this session.
    pub(super) fn want_pictures(&mut self, jids: impl IntoIterator<Item = String>) {
        let fresh: Vec<String> = jids
            .into_iter()
            .filter(|j| !j.is_empty() && self.pictures_asked.insert(j.clone()))
            .collect();
        if fresh.is_empty() {
            return;
        }
        let Some(backend) = &self.backend else { return };
        if !backend.request(Request::Pictures(fresh.clone())) {
            // The queue was full. Ask again on the next scroll.
            for j in fresh {
                self.pictures_asked.remove(&j);
            }
        }
    }

    /// Pictures for the chat rows from `first`, a screen's worth.
    pub(super) fn want_list_pictures(&mut self, app: &App, first: usize, count: usize) {
        let jids: Vec<String> = self
            .listed(app)
            .into_iter()
            .skip(first)
            .take(count)
            .map(|i| self.chats[i].borrow().jid.clone())
            .collect();
        self.want_pictures(jids);
    }

    /// Pictures of recent senders in a group chat, newest first.
    pub(super) fn want_sender_pictures(&mut self, chat: usize) {
        let jids: Vec<String> = {
            let c = self.chats[chat].borrow();
            if c.jid.is_empty() || !c.is_group() {
                return;
            }
            let mut seen = std::collections::HashSet::new();
            c.messages()
                .iter()
                .rev()
                .take(SENDER_SCAN)
                .filter(|m| !m.mine && !m.sender_jid.is_empty())
                .filter(|m| seen.insert(m.sender_jid.clone()))
                .take(SENDERS)
                .map(|m| m.sender_jid.clone())
                .collect()
        };
        self.want_pictures(jids);
    }

    /// Pictures from the engine. Empty bytes remove a picture.
    pub(super) fn pictures_arrived(&mut self, pictures: Vec<(String, Vec<u8>)>) -> bool {
        let own = self
            .account_card
            .as_ref()
            .map(|c| sup_core::picture_key(&c.jid));
        let mut mine = false;
        for (jid, bytes) in pictures {
            mine |= own.as_deref() == Some(sup_core::picture_key(&jid).as_str());
            let key = sup_core::picture_key(&jid);
            match crate::media::pixels(&bytes, EDGE).filter(|_| !bytes.is_empty()) {
                Some(pixels) => self.photos.insert(key, Image::from_rgba8(pixels)),
                None => self.photos.remove(&key),
            }
        }
        // Rows draw avatars when they render, so every open view redraws.
        self.history.changed_all();
        self.split.changed_all();
        for w in &self.windows {
            w.view.changed_all();
        }
        mine
    }
}
