//! The sticker tab of the emoji picker: favorites, then stickers received
//! lately. Favorites persist in the archive as the chat and message ID of
//! a sticker, and their files stay in the cache. Picking one sends it as a
//! WebP sticker message.

use super::Inbox;
use crate::{App, StickerCell, StickerPane, media};
use slint::{ComponentHandle, Model, VecModel};
use std::{cell::RefCell, rc::Rc};
use sup_core::MediaKind;
use sup_engine::Request;
use sup_store::StoredMessage;

/// The state key for favorites: one "chat<TAB>message" per line.
pub const FAVORITES_KEY: &str = "stickers.favorites";
/// Recent stickers the tab lists.
const RECENT: usize = 32;
/// Favorites kept. WhatsApp keeps a few hundred; the tab stays small.
const MAX_FAVORITES: usize = 64;
/// The tab's index in the picker, after the nine emoji categories.
pub const TAB: i32 = 10;

/// The sticker models, shared with the media store's repaint hook so
/// cells pick up images as they decode.
#[derive(Default)]
pub struct Models {
    pub favorites: Rc<VecModel<StickerCell>>,
    pub recent: Rc<VecModel<StickerCell>>,
}

impl Models {
    /// A sticker's image or frames changed.
    pub fn changed(&self, id: i64, photos: &crate::assets::Photos, store: &media::MediaStore) {
        for model in [&self.favorites, &self.recent] {
            for row in 0..model.row_count() {
                let Some(mut cell) = model.row_data(row) else {
                    continue;
                };
                if cell.id as i64 != id {
                    continue;
                }
                fill(&mut cell, photos, store);
                model.set_row_data(row, cell);
            }
        }
    }
}

fn fill(cell: &mut StickerCell, photos: &crate::assets::Photos, store: &media::MediaStore) {
    let id = cell.id as i64;
    cell.image = photos.get(&media::key(id));
    let frames = store.frames(id);
    cell.frames = frames
        .as_ref()
        .map(|f| f.images.clone())
        .unwrap_or_default();
    cell.frame_ms = frames.map_or(0, |f| f.step_ms);
}

#[derive(Default)]
pub struct Stickers {
    /// Chat and message ID of each favorite, newest first.
    pub favorites: Vec<(String, String)>,
    pub models: Rc<Models>,
    /// Chat and message ID of each listed cell, by archive ID.
    pub keys: RefCell<std::collections::HashMap<i64, (String, String)>>,
}

impl Stickers {
    pub fn load(&mut self, saved: &str) {
        self.favorites = saved
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(c, m)| (c.to_owned(), m.to_owned()))
            .take(MAX_FAVORITES)
            .collect();
    }

    pub fn saved(&self) -> String {
        self.favorites
            .iter()
            .map(|(c, m)| format!("{c}\t{m}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn is_favorite(&self, chat: &str, id: &str) -> bool {
        self.favorites.iter().any(|(c, m)| c == chat && m == id)
    }

    /// Add or remove a favorite. True when it is now a favorite.
    pub fn toggle(&mut self, chat: &str, id: &str) -> bool {
        if self.is_favorite(chat, id) {
            self.favorites.retain(|(c, m)| !(c == chat && m == id));
            false
        } else {
            self.favorites.insert(0, (chat.to_owned(), id.to_owned()));
            self.favorites.truncate(MAX_FAVORITES);
            true
        }
    }
}

impl Inbox {
    /// The sticker tab opened: ask the engine for the stickers.
    pub fn load_stickers(&self, app: &App) {
        let pane = app.global::<StickerPane>();
        if self.backend.is_none() {
            pane.set_loading(false);
            pane.set_note("Stickers show here once Sup is linked to WhatsApp".into());
            return;
        }
        pane.set_loading(true);
        self.ask(
            app,
            Request::Stickers {
                recent: RECENT,
                favorites: self.stickers.favorites.clone(),
            },
        );
    }

    /// Stickers from the archive.
    pub fn stickers_arrived(
        &mut self,
        app: &App,
        recent: Vec<StoredMessage>,
        favorites: Vec<StoredMessage>,
    ) {
        self.register_media(&recent);
        self.register_media(&favorites);
        let mut keys = self.stickers.keys.borrow_mut();
        keys.clear();
        let cells = |list: &[StoredMessage], keys: &mut std::collections::HashMap<_, _>| {
            list.iter()
                .filter(|m| {
                    m.media
                        .as_ref()
                        .is_some_and(|i| i.kind == MediaKind::Sticker)
                })
                .map(|m| {
                    keys.insert(m.id, (m.chat.clone(), m.remote_id.clone()));
                    // Decode the preview and fetch the file, as a row would.
                    self.media.shown(m.id);
                    let mut cell = StickerCell {
                        id: m.id as i32,
                        favorite: self.stickers.is_favorite(&m.chat, &m.remote_id),
                        animated: m.media.as_ref().is_some_and(|i| i.animated),
                        ..Default::default()
                    };
                    fill(&mut cell, &self.photos, &self.media);
                    cell
                })
                .collect::<Vec<_>>()
        };
        let fav = cells(&favorites, &mut keys);
        // A favorite shows once, in Favorites.
        let recent: Vec<StickerCell> = cells(&recent, &mut keys)
            .into_iter()
            .filter(|c| !c.favorite)
            .collect();
        drop(keys);
        self.stickers.models.favorites.set_vec(fav);
        self.stickers.models.recent.set_vec(recent);
        let pane = app.global::<StickerPane>();
        pane.set_favorites(self.stickers.models.favorites.clone().into());
        pane.set_recent(self.stickers.models.recent.clone().into());
        pane.set_loading(false);
        let empty = self.stickers.models.favorites.row_count() == 0
            && self.stickers.models.recent.row_count() == 0;
        pane.set_note(if empty {
            "Stickers you receive show here".into()
        } else {
            "".into()
        });
    }

    /// Send the sticker with archive ID `id` to the open chat.
    pub fn send_sticker(&mut self, app: &App, id: i64) {
        if !self.synced(self.current) {
            self.notify(app, "Stickers send in synced chats");
            return;
        }
        if self.live_blocked(app) {
            return;
        }
        app.set_modal("".into());
        app.invoke_restore_selection();
        let (jid, quote) = {
            let mut c = self.chat();
            let quote = c
                .reply
                .and_then(|r| c.get(r))
                .and_then(|m| m.remote_id.clone());
            c.reply = None;
            (c.jid.clone(), quote)
        };
        app.set_context(Default::default());
        self.media
            .fetch(id, false, Some(media::After::Sticker(jid, quote)));
        app.invoke_type_here();
    }

    /// Star or unstar a sticker in the picker.
    pub fn favorite_cell(&mut self, app: &App, id: i64) {
        let key = self.stickers.keys.borrow().get(&id).cloned();
        if let Some((chat, remote)) = key {
            self.favorite_sticker(app, &chat, &remote);
        }
    }

    /// Add a sticker message to favorites, or remove it.
    pub fn favorite_sticker(&mut self, app: &App, chat: &str, remote: &str) {
        let now = self.stickers.toggle(chat, remote);
        self.save_state(FAVORITES_KEY, Some(self.stickers.saved()));
        self.notify(
            app,
            if now {
                "Added to favorites"
            } else {
                "Removed from favorites"
            },
        );
        if app.get_modal() == "emoji" {
            self.load_stickers(app);
        }
    }

    /// The favorites state for a message's menu: Some when it is a synced
    /// sticker.
    pub(super) fn sticker_favorite(&self, m: &sup_core::Message) -> Option<bool> {
        if !matches!(m.media, Some(sup_core::Media::Sticker { .. })) {
            return None;
        }
        let remote = m.remote_id.as_deref()?;
        m.store_id?;
        let jid = self.chats[self.current].borrow().jid.clone();
        (!jid.is_empty()).then(|| self.stickers.is_favorite(&jid, remote))
    }
}

impl Inbox {
    /// The actions a message's menu offers, for tests.
    #[cfg(test)]
    pub fn menu_entries_for(&self, id: sup_core::MessageId) -> Vec<String> {
        self.menu_entries(id, false)
            .into_iter()
            .map(|e| e.action.to_string())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_toggle_save_and_load_in_order() {
        let mut s = Stickers::default();
        assert!(s.toggle("a@s.whatsapp.net", "1"));
        assert!(s.toggle("b@g.us", "2"));
        assert!(s.is_favorite("a@s.whatsapp.net", "1"));
        let saved = s.saved();
        let mut back = Stickers::default();
        back.load(&saved);
        assert_eq!(back.favorites, s.favorites);
        assert_eq!(back.favorites[0].1, "2", "newest first");
        assert!(!back.toggle("a@s.whatsapp.net", "1"));
        assert_eq!(back.favorites.len(), 1);
        back.load("broken line\nc@s.whatsapp.net\t3");
        assert_eq!(back.favorites, [("c@s.whatsapp.net".into(), "3".into())]);
    }
}
