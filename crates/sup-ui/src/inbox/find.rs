//! Search inside the open chat. It marks the words in place and steps from
//! one result to the next, so the reader keeps the conversation around each
//! one. "Only matches" hides the rest instead. Both check the loaded
//! messages; "Search whole chat" looks further back in the archive.

use super::{Inbox, JUMP_OFFSET};
use crate::App;
use crate::history::Found;
use sup_core::MessageId;

/// The search as it last ran, to tell a new one from a redraw.
#[derive(Debug, Default)]
pub(super) struct Find {
    words: Vec<String>,
    only: bool,
}

impl Find {
    pub fn active(&self) -> bool {
        !self.words.is_empty()
    }
}

impl Inbox {
    /// Apply the in-chat search box and the sender filter. A changed search
    /// moves to the result nearest above where the reader started.
    pub fn refresh(&mut self, app: &App) {
        let words: Vec<String> = sup_core::index_text(&app.get_query())
            .split_whitespace()
            .map(String::from)
            .collect();
        let only = app.get_find_only();
        let changed = words != self.find.words;
        let was = self.history.is_filtered() || self.find.active();
        let was_filtered = self.history.is_filtered();
        let old_place = self.anchor(app);
        self.find = Find { words, only };
        if !was {
            self.before_search = old_place;
        }
        if changed {
            // Start again from where the reader was, not from the last hit.
            self.history.set_found(Found::default());
        }
        self.refind(app);
        let now_filtered = self.history.is_filtered();
        if !now_filtered && !self.find.active() {
            match self.before_search.take() {
                Some(anchor) if was_filtered => self.restore(app, anchor, false),
                // The reader stays at the result, with a way back.
                Some(anchor) if was && old_place.is_some_and(|p| p.id != anchor.id) => {
                    self.remember_at(app, Some(anchor), true);
                }
                _ => {}
            }
        } else if !now_filtered
            && (changed || was_filtered)
            && let Some(id) = self.history.found().at
        {
            if was_filtered {
                self.put(app, id, JUMP_OFFSET, false);
            } else {
                self.seek(app, id);
            }
        }
        self.render(app);
    }

    /// Look again after messages came, changed or went. The reader's place
    /// and the current result stay.
    pub(super) fn refind(&mut self, app: &App) {
        let from = self.sender.as_ref().map(|(jid, name)| {
            let chat = self.chat();
            chat.messages()
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    !m.mine
                        && !m.is_system()
                        && (m.sender_jid == *jid || (jid.is_empty() && m.sender == *name))
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        });
        if let Some(from) = &from {
            app.set_sender_count(from.len() as i32);
        }
        if !self.find.active() {
            self.history.set_found(Found::default());
            self.history.set_filter(from);
            self.show_find(app);
            return;
        }
        let mut rows = self.chat().search(&self.find.words);
        if let Some(from) = &from {
            rows.retain(|r| from.binary_search(r).is_ok());
        }
        let hits: Vec<MessageId> = {
            let chat = self.chat();
            rows.iter().map(|&r| chat.messages()[r].id).collect()
        };
        let at = self
            .history
            .found()
            .at
            .filter(|id| hits.contains(id))
            .or_else(|| self.nearest(app, &hits));
        self.history
            .set_filter(if self.find.only { Some(rows) } else { from });
        self.history.set_found(Found {
            words: self.find.words.clone(),
            hits,
            at: at.filter(|_| !self.find.only),
        });
        self.show_find(app);
    }

    /// The newest result at or above the reader's place, or the newest one
    /// for a reader at the bottom.
    fn nearest(&self, app: &App, hits: &[MessageId]) -> Option<MessageId> {
        let newest = hits.last().copied();
        if app.get_following() {
            return newest;
        }
        let chat = self.chat();
        let Some(place) = self.before_search.and_then(|a| chat.position(a.id)) else {
            return newest;
        };
        // The place is the top row on screen. A result just under it is
        // on screen too, so it comes first.
        hits.iter()
            .copied()
            .find(|&id| chat.position(id).is_some_and(|p| p >= place))
            .or(newest)
    }

    /// Move to the next result up or down. Past the last one it starts over.
    pub(super) fn find_step(&mut self, app: &App, older: bool) -> bool {
        let mut found = self.history.found();
        if found.hits.is_empty() || self.find.only {
            return false;
        }
        let count = found.hits.len();
        let at = found
            .at
            .and_then(|id| found.hits.iter().position(|&h| h == id))
            .unwrap_or(count - 1);
        let next = if older { at + count - 1 } else { at + 1 } % count;
        let id = found.hits[next];
        found.at = Some(id);
        self.history.set_found(found);
        self.show_find(app);
        self.seek(app, id);
        true
    }

    /// Glide to a result, unless it is on screen already.
    fn seek(&self, app: &App, id: MessageId) {
        if let Some(row) = self.history.row_of(id) {
            app.invoke_seek(id.ui(), row as i32, JUMP_OFFSET);
        }
    }

    /// The count in the search bar: how many results, and which one this is,
    /// counted from the newest.
    fn show_find(&self, app: &App) {
        let found = self.history.found();
        app.set_find_count(if self.find.active() {
            found.hits.len() as i32
        } else {
            -1
        });
        let at = found
            .at
            .and_then(|id| found.hits.iter().position(|&h| h == id));
        app.set_find_at(at.map_or(0, |i| (found.hits.len() - i) as i32));
    }

    /// Forget the search without moving the reader.
    pub(super) fn reset_find(&mut self, app: &App) {
        self.find = Find::default();
        self.history.set_found(Found::default());
        self.show_find(app);
    }

    /// Close the search: sending, or opening a result, ends it.
    pub(super) fn end_find(&mut self, app: &App) {
        app.set_query("".into());
        app.set_is_search(false);
        if self.find.active() || self.history.is_filtered() {
            self.before_search = None;
            self.reset_find(app);
            self.history.set_filter(None);
        }
    }

    /// Message `id` just came in at the bottom: its bubble rises into place.
    pub(super) fn arrive(&self, app: &App, id: MessageId) {
        app.set_arrive_id(id.ui());
    }
}
