//! Each chat's place across switches and restarts: the draft's cursor and
//! selection, the quoted reply, waiting files and the reading position,
//! plus the window's size. The formats are in src/place.rs; the draft text
//! itself is saved by [`Inbox::save_draft`].
//!
//! Saved values arrive once at startup, before the archive's messages. A
//! chat takes what it can at once and the rest when its messages load.

use super::{Anchor, Inbox};
use crate::{
    App,
    place::{self, Compose, Position},
};
use slint::ComponentHandle;

impl Inbox {
    /// Saved values from the archive. Chats already here take theirs; the
    /// others wait until their messages arrive.
    pub(super) fn load_places(&mut self, app: &App, values: &[(String, String)]) {
        {
            let mut known = self.saved_values.borrow_mut();
            for (k, v) in values {
                known.insert(k.clone(), Some(v.clone()));
            }
        }
        self.places = place::collect(values);
        if let Some(w) = values
            .iter()
            .find(|(k, _)| k == place::WINDOW)
            .and_then(|(_, v)| place::Window::decode(v))
        {
            self.window_size = Some(w);
            if !w.maximized {
                app.window()
                    .set_size(slint::LogicalSize::new(w.width, w.height));
            }
            app.window().set_maximized(w.maximized);
        }
        let here: Vec<usize> = (0..self.chats.len())
            .filter(|&i| self.places.contains_key(&self.chats[i].borrow().jid))
            .collect();
        for i in here {
            self.apply_place(app, i);
        }
    }

    /// Give chat `i` what was saved for it, as far as its loaded messages
    /// allow. A reply or position whose message has not loaded waits.
    pub(super) fn apply_place(&mut self, app: &App, i: usize) {
        let jid = self.chats[i].borrow().jid.clone();
        if jid.is_empty() {
            return;
        }
        let Some(mut saved) = self.places.remove(&jid) else {
            return;
        };
        if let Some(text) = saved.draft.take() {
            let value = self.draft_from_wire(i, &text);
            let mut c = self.chats[i].borrow_mut();
            if c.draft.is_empty() && c.editing.is_none() {
                c.draft = value.clone();
            }
            drop(c);
            if i == self.current && app.get_draft().is_empty() {
                app.set_draft(value.into());
            }
        }
        // Files come back from their original paths, without the editor.
        for file in std::mem::take(&mut saved.attach) {
            if file.path.is_file() {
                *self.restoring.entry(i).or_default() += 1;
                let chat = i;
                let path = file.path;
                if file.document {
                    self.stage_for(app, chat, move || crate::attach::load_document(&path));
                } else {
                    self.stage_for(app, chat, move || crate::attach::load(&path));
                }
            }
        }
        if let Some(c) = saved.compose.take() {
            self.cursors.insert(i, (c.anchor, c.cursor));
            if i == self.current {
                self.apply_cursor(app);
            }
            if let Some(sid) = c.reply {
                let found = self.chats[i].borrow().by_store_id(sid);
                match found {
                    Some(mid) => {
                        let mut chat = self.chats[i].borrow_mut();
                        if chat.reply.is_none() && chat.editing.is_none() {
                            chat.reply = Some(mid);
                        }
                    }
                    None => saved.compose = Some(c),
                }
            }
        }
        if let Some(p) = saved.position {
            let found = self.chats[i].borrow().by_store_id(p.store_id);
            if let Some(id) = found {
                let anchor = Anchor {
                    id,
                    offset: p.offset,
                };
                self.positions.insert(i, anchor);
                if i == self.current {
                    self.restore(app, anchor, false);
                }
                saved.position = None;
            }
        }
        if i == self.current {
            self.render(app);
        }
        if !saved.is_empty() {
            self.places.insert(jid, saved);
        }
    }

    /// Put the open chat's saved cursor and selection back in the composer.
    pub(super) fn apply_cursor(&self, app: &App) {
        let Some(&(anchor, cursor)) = self.cursors.get(&self.current) else {
            return;
        };
        let text = app.get_draft();
        let (a, b) = Compose {
            anchor,
            cursor,
            reply: None,
        }
        .fit(&text);
        app.invoke_composer_select(a as i32, b as i32);
    }

    /// Note the open chat's cursor and selection, before it changes.
    pub(super) fn note_cursor(&mut self, app: &App) {
        let a = app.get_composer_anchor().max(0) as usize;
        let b = app.get_composer_cursor().max(0) as usize;
        self.cursors.insert(self.current, (a, b));
    }

    /// Save a UI value unless the archive already holds it.
    pub(super) fn save_once(&self, key: String, value: Option<String>) {
        if self.saved_values.borrow().get(&key) == Some(&value) {
            return;
        }
        if self.save_state(&key, value.clone()) {
            self.saved_values.borrow_mut().insert(key, value);
        }
    }

    /// Keep chat `i`'s cursor, reply, waiting files and, when given,
    /// reading position for the next start. `position` is `None` to leave
    /// the saved one alone and `Some(None)` when the reader was at the
    /// newest message.
    pub(super) fn save_chat_place(&self, i: usize, position: Option<Option<Anchor>>) {
        if !self.synced(i) {
            return;
        }
        let jid = self.chats[i].borrow().jid.clone();
        let (reply, has_draft) = {
            let c = self.chats[i].borrow();
            let reply = c.reply.and_then(|id| c.get(id)).and_then(|m| m.store_id);
            (reply, !c.draft.is_empty())
        };
        let (anchor, cursor) = self.cursors.get(&i).copied().unwrap_or_default();
        // A saved reply or position whose message has not loaded yet stays
        // as saved.
        let waiting = self.places.get(&jid);
        let reply = reply.or(waiting.and_then(|w| w.compose).and_then(|c| c.reply));
        let compose = Compose {
            anchor: if has_draft { anchor } else { 0 },
            cursor: if has_draft { cursor } else { 0 },
            reply,
        };
        self.save_once(
            format!("{}{jid}", place::COMPOSE),
            (!compose.is_empty()).then(|| compose.encode()),
        );
        self.save_attachments(i);
        let position = position.filter(|_| waiting.is_none_or(|w| w.position.is_none()));
        if let Some(anchor) = position {
            let value = anchor.and_then(|a| {
                let store_id = self.chats[i].borrow().get(a.id)?.store_id?;
                Some(
                    Position {
                        store_id,
                        offset: a.offset,
                    }
                    .encode(),
                )
            });
            self.save_once(format!("{}{jid}", place::POSITION), value);
        }
    }

    /// Keep the paths of chat `i`'s waiting files. Pasted images have no
    /// path and are not kept.
    pub(super) fn save_attachments(&self, i: usize) {
        if !self.synced(i) {
            return;
        }
        let jid = self.chats[i].borrow().jid.clone();
        let paths: Vec<_> = self
            .staged
            .get(&i)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|s| {
                        Some(place::Attached {
                            path: s.source.clone()?,
                            document: crate::attach::picked_as_document(s),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.save_once(
            format!("{}{jid}", place::ATTACH),
            (!paths.is_empty()).then(|| place::encode_paths(&paths)),
        );
    }

    /// Remember the reading position for when the chat opens again. A
    /// reader at the end comes back to the end, not to an old top row.
    pub(super) fn keep_position(&mut self, app: &App) {
        if app.get_following() && !self.history.is_filtered() {
            self.positions.remove(&self.current);
        } else if let Some(anchor) = self.anchor(app) {
            self.positions.insert(self.current, anchor);
        }
    }

    #[cfg(test)]
    pub(crate) fn kept_position(&self, chat: usize) -> Option<Anchor> {
        self.positions.get(&chat).copied()
    }

    /// The reading position worth keeping: none at the newest message, so
    /// the chat opens at the bottom.
    pub(super) fn lasting_anchor(&self, app: &App) -> Option<Anchor> {
        if app.get_following() || self.history.is_filtered() {
            return None;
        }
        self.anchor(app)
    }

    /// Keep the window's size and whether it is maximized. A maximized
    /// window keeps the size it had before.
    pub fn save_window(&mut self, app: &App) {
        if self.backend.is_none() {
            return;
        }
        let window = app.window();
        let maximized = window.is_maximized();
        let size = window.size().to_logical(window.scale_factor());
        let w = match (maximized, self.window_size) {
            (true, Some(before)) => place::Window {
                maximized: true,
                ..before
            },
            _ => place::Window {
                width: size.width,
                height: size.height,
                maximized,
            },
        };
        if place::Window::decode(&w.encode()).is_some() {
            self.window_size = Some(w);
            self.save_once(place::WINDOW.into(), Some(w.encode()));
        }
    }
}
