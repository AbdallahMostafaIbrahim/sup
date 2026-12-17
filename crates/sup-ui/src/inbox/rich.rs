//! Actions on structured messages, the pinned bar, older-history loading
//! and history sync progress. Kept apart from the main inbox code.

use super::Inbox;
use crate::App;
use slint::{ComponentHandle, TimerMode};
use std::time::Duration;
use sup_core::{MessageId, Rich};
use sup_engine::Request;

/// The sync row hides when no progress arrives for this long, in case the
/// phone never reports the end.
const SYNC_QUIET: Duration = Duration::from_secs(90);
/// How long the phone may take to send older messages before Sup gives up.
const PHONE_WAIT: Duration = Duration::from_secs(25);

/// Keep only what the bar needs. A pin can be far above the loaded page.
struct Pin {
    id: i64,
    at: i64,
    text: String,
}

#[derive(Default)]
pub(super) struct Pins {
    entries: Vec<Pin>,
    next: usize,
}

impl Pins {
    pub fn remove(&mut self, id: i64) {
        if let Some(pos) = self.entries.iter().position(|p| p.id == id) {
            self.entries.remove(pos);
            self.next = 0;
        }
    }

    pub(super) fn cycle(&mut self) -> Option<i64> {
        let id = self.entries.get(self.next)?.id;
        self.next = (self.next + 1) % self.entries.len();
        Some(id)
    }
}

impl Inbox {
    pub(super) fn update_pin(&mut self, chat: usize, m: &sup_store::StoredMessage) {
        if m.deleted || m.pinned_at <= 0 {
            if let Some(pins) = self.pins.get_mut(&chat) {
                pins.remove(m.id);
            }
            return;
        }
        let pins = self.pins.entry(chat).or_default();
        let text = Self::to_message(MessageId(0), m, None).preview();
        if let Some(pin) = pins
            .entries
            .iter_mut()
            .find(|p| p.id == m.id && p.at == m.pinned_at)
        {
            pin.text = text;
            return;
        }
        pins.remove(m.id);
        pins.entries.push(Pin {
            id: m.id,
            at: m.pinned_at,
            text,
        });
        pins.entries
            .sort_by_key(|p| std::cmp::Reverse((p.at, p.id)));
        pins.next = 0;
    }

    pub(super) fn pin_bar(&self, chat: usize) -> (i32, &str, i32) {
        let Some(pins) = self.pins.get(&chat) else {
            return (-1, "", 0);
        };
        let Some(pin) = pins.entries.get(pins.next) else {
            return (-1, "", 0);
        };
        let id = self.chats[chat]
            .borrow()
            .by_store_id(pin.id)
            .map_or(-1, MessageId::ui);
        (id, &pin.text, pins.entries.len() as i32)
    }

    pub(super) fn jump_pin(&mut self, app: &App) {
        let Some(id) = self.pins.get_mut(&self.current).and_then(Pins::cycle) else {
            return;
        };
        self.pending_jump = None;
        let loaded = self.chat().by_store_id(id);
        if let Some(mid) = loaded {
            self.jump(app, mid);
        } else {
            self.load_jump(app, id);
            self.render(app);
        }
    }

    /// Card and album actions. Returns false for other actions.
    pub(super) fn rich_action(&mut self, app: &App, action: &str, id: Option<MessageId>) -> bool {
        if let Some(raw) = action.strip_prefix("tile:") {
            if let Ok(tile) = raw.parse::<i32>() {
                self.act(app, "open", tile);
            }
            return true;
        }
        if let Some(raw) = action.strip_prefix("contact:") {
            if let (Some(id), Ok(index)) = (id, raw.parse::<usize>()) {
                self.message_contact(app, id, index);
            }
            return true;
        }
        match action {
            "open-maps" | "open-link" => {
                if let Some(id) = id {
                    self.open_rich(app, id);
                }
                true
            }
            "cancel-download" => {
                if let Some(sid) = self.media_id(id) {
                    self.media.cancel(sid);
                }
                true
            }
            "pinned-jump" => {
                self.jump_pin(app);
                true
            }
            "split-pin" => {
                self.focus_split(app);
                self.jump_pin(app);
                true
            }
            _ => false,
        }
    }

    /// Enter on a card runs its main action: open the map or the link, or
    /// message the first contact on WhatsApp. Returns false for other
    /// messages.
    pub(super) fn open_rich(&mut self, app: &App, id: MessageId) -> bool {
        let rich = self.chat().get(id).and_then(|m| m.extra.rich.clone());
        let url = match rich {
            Some(Rich::Location(l)) => l.maps_url(),
            Some(Rich::Link(l)) if !l.url.is_empty() => l.url,
            Some(Rich::Contacts(cards)) => {
                if let Some(i) = cards.iter().position(|c| c.whatsapp_jid().is_some()) {
                    self.message_contact(app, id, i);
                }
                return true;
            }
            _ => return false,
        };
        if crate::media::open_url(&url).is_err() {
            self.notify(app, "This link could not be opened");
        }
        true
    }

    /// Open the chat with a shared contact, starting one when needed.
    fn message_contact(&mut self, app: &App, id: MessageId, index: usize) {
        let card = match self.chat().get(id).and_then(|m| m.extra.rich.clone()) {
            Some(Rich::Contacts(cards)) => cards.into_iter().nth(index),
            _ => None,
        };
        let Some((card, jid)) = card.and_then(|c| c.whatsapp_jid().map(|j| (c, j))) else {
            return;
        };
        if self.open_jid(app, &jid) {
            return;
        }
        let i = self.chat_index(&jid, &card.name, false);
        if self.backend.is_some() {
            self.ask(
                app,
                Request::OpenChat {
                    jid: jid.clone(),
                    name: card.name.clone(),
                    group: false,
                },
            );
        }
        self.open(app, i);
    }

    pub(super) fn render_pinned(&self, app: &App) {
        let (id, text, count) = self.pin_bar(self.current);
        app.set_pinned_id(id);
        app.set_pinned_text(text.into());
        app.set_pinned_count(count);
    }

    /// History sync progress after linking: a slim row over the chat list.
    pub(super) fn sync_progress(
        &mut self,
        app: &App,
        chats: usize,
        percent: Option<u32>,
        done: bool,
    ) {
        if done {
            app.set_syncing(false);
            self.sync_timer.stop();
            return;
        }
        app.set_syncing(true);
        app.set_sync_text(sync_text(chats).into());
        app.set_sync_progress(percent.map_or(-1.0, |p| p.min(100) as f32 / 100.0));
        let weak = app.as_weak();
        self.sync_timer
            .start(TimerMode::SingleShot, SYNC_QUIET, move || {
                if let Some(app) = weak.upgrade() {
                    app.set_syncing(false);
                }
            });
    }

    /// An older page arrived or the request ended.
    pub(super) fn older_loaded(&mut self, app: &App) {
        if self.asked_phone {
            return;
        }
        app.set_loading_older(false);
        app.set_older_label("Loading older messages".into());
    }

    /// The archive had nothing older, so the engine asked the phone. The
    /// row stays until the phone's page arrives, or gives up after a while.
    pub(super) fn asked_phone(&mut self, app: &App, chat: &str) {
        if self.chats[self.current].borrow().jid != chat {
            return;
        }
        self.asked_phone = true;
        app.set_older_label("Getting older messages from your phone".into());
        app.set_loading_older(true);
        let (me, weak) = (self.me.clone(), app.as_weak());
        self.older_timer
            .start(TimerMode::SingleShot, PHONE_WAIT, move || {
                let (Some(state), Some(app)) = (me.upgrade(), weak.upgrade()) else {
                    return;
                };
                if let Ok(mut s) = state.try_borrow_mut()
                    && s.asked_phone
                {
                    s.asked_phone = false;
                    s.older_loaded(&app);
                    s.notify(&app, "Your phone sent no older messages");
                }
            });
    }

    /// The phone's page arrived.
    pub(super) fn phone_answered(&mut self, app: &App) {
        if std::mem::take(&mut self.asked_phone) {
            self.older_timer.stop();
            self.older_loaded(app);
        }
    }
}

impl Inbox {
    /// Screenshot stages for structured messages: `rich-cards`,
    /// `rich-business`, `rich-system`, `rich-media` and `rich-loading`.
    pub fn stage_rich(&mut self, app: &App, name: &str) {
        let chat = match name {
            "rich-cards" => sup_core::demo::RICH_CHATS[0],
            "rich-business" => sup_core::demo::RICH_CHATS[1],
            "rich-system" => sup_core::demo::RICH_CHATS[2],
            "rich-media" => sup_core::demo::RICH_CHATS[3],
            "rich-loading" => "Weekend hikers",
            _ => return,
        };
        let Some(i) = self.chats.iter().position(|c| c.borrow().name == chat) else {
            return;
        };
        self.open(app, i);
        match name {
            "rich-media" => {
                // Synthetic file states: a photo downloading at the user's
                // request and a document whose download failed.
                let rows: Vec<(MessageId, &'static str)> = self.chats[i]
                    .borrow()
                    .messages()
                    .iter()
                    .filter_map(|m| match &m.media {
                        Some(sup_core::Media::Photo { key }) if key == "missing" => {
                            Some((m.id, "photo"))
                        }
                        Some(sup_core::Media::Document { .. }) => Some((m.id, "document")),
                        _ => None,
                    })
                    .collect();
                for (n, (id, kind)) in rows.into_iter().enumerate() {
                    let store_id = 900_000 + n as i64;
                    let info = sup_core::MediaInfo {
                        kind: if kind == "photo" {
                            sup_core::MediaKind::Photo
                        } else {
                            sup_core::MediaKind::Document
                        },
                        width: 600,
                        height: 800,
                        size: 1_843_200,
                        file_name: "Trail map.pdf".into(),
                        pages: 12,
                        ..Default::default()
                    };
                    if let Some(m) = self.chats[i].borrow_mut().get_mut(id) {
                        m.store_id = Some(store_id);
                    }
                    self.media.stage(store_id, &info, kind == "photo");
                }
                self.history.changed_all();
            }
            "rich-loading" => {
                self.sync_progress(app, 128, Some(42), false);
                app.set_loading_older(true);
            }
            _ => {}
        }
        self.render(app);
        crate::inbox::scroll_bottom(app);
    }
}

/// "Syncing chats…" with how many arrived.
pub fn sync_text(chats: usize) -> String {
    match chats {
        0 => "Syncing chats…".into(),
        1 => "Syncing chats… 1 chat".into(),
        n => format!("Syncing chats… {n} chats"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sync_text_counts_chats() {
        assert_eq!(super::sync_text(0), "Syncing chats…");
        assert_eq!(super::sync_text(1), "Syncing chats… 1 chat");
        assert_eq!(super::sync_text(42), "Syncing chats… 42 chats");
    }
}
