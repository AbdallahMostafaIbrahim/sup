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
        if let Some(raw) = action.strip_prefix("vote:") {
            if let (Some(id), Ok(index)) = (id, raw.parse::<usize>()) {
                self.vote(app, id, index);
            }
            return true;
        }
        if let Some(raw) = action.strip_prefix("rsvp:") {
            if let (Some(id), Ok(index)) = (id, raw.parse::<usize>()) {
                self.respond(app, id, index);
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
            "album-get" => {
                if let Some(id) = id {
                    self.album_get(id);
                }
                true
            }
            "album-cancel" => {
                for sid in id
                    .map(|id| self.album_files(id, &["loading"]))
                    .unwrap_or_default()
                {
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

    /// The files of the album that message `id` leads, in one of `states`.
    pub(super) fn album_files(&self, id: MessageId, states: &[&str]) -> Vec<i64> {
        let chat = self.chat();
        let Some(position) = chat.position(id) else {
            return vec![];
        };
        match crate::rich::album(&chat, position) {
            crate::rich::Album::Lead(start, end) => {
                crate::rich::album_ids(&chat, start, end, &self.media, states)
            }
            _ => vec![],
        }
    }

    /// Get every file of an album that is not on this PC. Each is a
    /// download the user asked for, so an expired one comes from the
    /// phone. The engine runs them a few at a time and asks the phone for
    /// one file at a time. The first file is asked for last: the engine
    /// starts the newest request first.
    pub(super) fn album_get(&self, id: MessageId) {
        let files = self.album_files(id, &["remote", "expired", "failed"]);
        for sid in files.into_iter().rev() {
            self.media.fetch(sid, false, None);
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

    /// A tap on option `index` of a poll. In a synced chat the engine
    /// applies our vote at once, sends it and publishes the poll back. The
    /// offline demo changes the poll here.
    fn vote(&mut self, app: &App, id: MessageId, index: usize) {
        let target = self.chat().get(id).and_then(|m| match &m.extra.rich {
            Some(Rich::Poll(p)) if !m.deleted => p
                .options
                .get(index)
                .map(|o| (m.store_id, p.clone(), o.clone())),
            _ => None,
        });
        let Some((store_id, poll, option)) = target else {
            return;
        };
        if self.synced(self.current) {
            if self.live_blocked(app) {
                return;
            }
            if let Some(store_id) = store_id {
                self.ask(
                    app,
                    Request::Vote {
                        id: store_id,
                        option,
                    },
                );
            }
            return;
        }
        if let Some(m) = self.chat().get_mut(id) {
            let mine = m.votes.iter().position(|v| v.voter == sup_core::ME);
            let before = mine.map(|i| m.votes[i].options.clone()).unwrap_or_default();
            let options = sup_core::rich::toggle_vote(&poll, &before, &option);
            match (mine, options.is_empty()) {
                (Some(i), true) => {
                    m.votes.remove(i);
                }
                (Some(i), false) => m.votes[i].options = options,
                (None, false) => m.votes.push(sup_core::Vote {
                    voter: sup_core::ME.into(),
                    options,
                    ..Default::default()
                }),
                (None, true) => {}
            }
        }
        self.history.changed(id);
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

    /// An older archive is converting before chats load. The sync banner
    /// shows it with the search rebuild's percentage, and the empty list
    /// says chats are on the way.
    pub(super) fn upgrade_progress(&mut self, app: &App, percent: Option<u32>, done: bool) {
        app.set_upgrading(!done);
        if done {
            app.set_syncing(false);
            return;
        }
        self.sync_timer.stop();
        app.set_syncing(true);
        app.set_sync_text(upgrade_text(percent).into());
        app.set_sync_progress(percent.map_or(-1.0, |p| p.min(100) as f32 / 100.0));
    }

    /// An older page arrived or the request ended.
    pub(super) fn older_loaded(&mut self, app: &App) {
        self.asked_phone = false;
        self.older_timer.stop();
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
                    s.older_loaded(&app);
                    s.notify(&app, "Your phone sent no older messages");
                }
            });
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
            "rich-media" | "doc-preview" | "album-get" | "album-progress" => {
                sup_core::demo::RICH_CHATS[3]
            }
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
            "doc-preview" => self.stage_documents(i),
            "album-get" | "album-progress" => self.stage_album(i, name == "album-progress"),
            _ => {}
        }
        self.render(app);
        crate::inbox::scroll_bottom(app);
        if name.starts_with("album-") {
            // The album sits above the newest messages: scroll up to it
            // once the rows have their heights, as the wheel would.
            let weak = app.as_weak();
            slint::Timer::single_shot(Duration::from_millis(700), move || {
                if let Some(app) = weak.upgrade() {
                    app.window()
                        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                            position: slint::LogicalPosition::new(700.0, 400.0),
                            delta_x: 0.0,
                            delta_y: 820.0,
                        });
                }
            });
        }
    }

    /// Synthetic documents on this PC: a PDF with the sender's first-page
    /// thumbnail, a PDF whose first page Windows draws here, and a sheet
    /// with no preview.
    fn stage_documents(&mut self, i: usize) {
        use crate::media::State;
        use sup_core::{Media, MediaInfo, MediaKind, Message};
        for (minutes, name, bytes) in [
            (40, "Route notes.pdf", 96_256),
            (41, "Budget 2027.xlsx", 48_128),
        ] {
            self.chats[i].borrow_mut().push(|id| {
                let time = format!("09:{minutes}");
                let mut m =
                    Message::new(id, sup_core::YOU, "", true, &time).with_media(Media::Document {
                        name: name.into(),
                        bytes,
                    });
                m.ts = 1_797_498_000_000 + minutes * 60_000;
                m.pages = if name.ends_with(".pdf") { 1 } else { 0 };
                m
            });
        }
        let rows: Vec<(MessageId, String, u64)> = self.chats[i]
            .borrow()
            .messages()
            .iter()
            .filter_map(|m| match &m.media {
                Some(Media::Document { name, bytes }) => Some((m.id, name.clone(), *bytes)),
                _ => None,
            })
            .collect();
        for (n, (id, name, size)) in rows.into_iter().enumerate() {
            let store_id = 910_000 + n as i64;
            let pdf = name.ends_with(".pdf");
            let thumbnail = if name == "Trail map.pdf" {
                crate::media::sample_page(360, 510)
            } else {
                vec![]
            };
            let info = MediaInfo {
                kind: MediaKind::Document,
                mime: if pdf {
                    "application/pdf"
                } else {
                    "application/vnd.ms-excel"
                }
                .into(),
                size,
                file_name: name,
                pages: if pdf { 12 } else { 0 },
                thumbnail,
                ..Default::default()
            };
            if let Some(m) = self.chats[i].borrow_mut().get_mut(id) {
                m.store_id = Some(store_id);
            }
            self.media.stage_as(store_id, &info, State::Ready, false);
            if pdf && info.thumbnail.is_empty() {
                // As if it had just downloaded: its first page is drawn.
                self.media.downloaded(store_id, crate::pdf::sample_pdf());
            }
        }
        self.history.changed_all();
    }

    /// The album in the photo walk chat with files not on this PC: two
    /// here and four expired, or downloading at the user's request.
    fn stage_album(&mut self, i: usize, busy: bool) {
        use crate::media::State;
        use sup_core::{Media, MediaInfo, MediaKind};
        let start = {
            let chat = self.chats[i].borrow();
            (0..chat.len())
                .find(|&p| matches!(crate::rich::album(&chat, p), crate::rich::Album::Lead(..)))
        };
        let Some(start) = start else { return };
        let rows: Vec<(MessageId, bool)> = {
            let chat = self.chats[i].borrow();
            let end = match crate::rich::album(&chat, start) {
                crate::rich::Album::Lead(_, end) => end,
                _ => start,
            };
            chat.messages()[start..end]
                .iter()
                .map(|m| (m.id, matches!(m.media, Some(Media::Video { .. }))))
                .collect()
        };
        for (n, (id, video)) in rows.into_iter().enumerate() {
            let store_id = 920_000 + n as i64;
            let info = MediaInfo {
                kind: if video {
                    MediaKind::Video
                } else {
                    MediaKind::Photo
                },
                width: 1200,
                height: 800,
                size: 2_400_000,
                ..Default::default()
            };
            let state = match n {
                0 | 1 => State::Ready,
                2 if busy => State::Ready,
                3 | 4 if busy => State::Loading,
                _ => State::Failed(sup_protocol::MEDIA_EXPIRED.into()),
            };
            if let Some(m) = self.chats[i].borrow_mut().get_mut(id) {
                m.store_id = Some(store_id);
            }
            self.media.stage_as(store_id, &info, state, busy);
        }
        self.history.changed_all();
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

/// What the banner says while an older archive converts.
pub fn upgrade_text(percent: Option<u32>) -> String {
    match percent {
        Some(p) => format!("Updating search… {}%", p.min(100)),
        None => "Updating the archive…".into(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn upgrade_text_shows_the_percent_when_known() {
        assert_eq!(super::upgrade_text(Some(42)), "Updating search… 42%");
        assert_eq!(super::upgrade_text(Some(140)), "Updating search… 100%");
        assert_eq!(super::upgrade_text(None), "Updating the archive…");
    }

    #[test]
    fn sync_text_counts_chats() {
        assert_eq!(super::sync_text(0), "Syncing chats…");
        assert_eq!(super::sync_text(1), "Syncing chats… 1 chat");
        assert_eq!(super::sync_text(42), "Syncing chats… 42 chats");
    }
}
