//! The conversation model behind the history list. It reports row changes
//! incrementally, so the list keeps its scroll position when a message
//! changes or older history loads above the viewport.

use crate::{
    Chip, Row,
    assets::Photos,
    media::MediaStore,
    rich::{self, Album},
};
use slint::{Color, Model, ModelNotify, ModelRc, ModelTracker, SharedString, VecModel};
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use sup_core::{Chat, Delivery, Media, MediaKind, Message, MessageId, duration, file_size};

pub type Thread = Rc<RefCell<Chat>>;

/// The local calendar day of a Unix millisecond timestamp.
pub fn day_of(ts: i64) -> Option<chrono::NaiveDate> {
    chrono::DateTime::from_timestamp_millis(ts)
        .map(|t| t.with_timezone(&chrono::Local).date_naive())
}

/// "Today", "Yesterday", a weekday within the past week, else the date.
pub fn day_label(ts: i64) -> String {
    let Some(day) = day_of(ts) else {
        return String::new();
    };
    let today = chrono::Local::now().date_naive();
    match (today - day).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => day.format("%A").to_string(),
        _ if day.format("%Y").to_string() == today.format("%Y").to_string() => {
            day.format("%-d %B").to_string()
        }
        _ => day.format("%-d %B %Y").to_string(),
    }
}

pub struct History {
    chat: RefCell<Thread>,
    /// Positions shown when a search filters the conversation.
    filter: RefCell<Option<Vec<usize>>>,
    focused: RefCell<Option<MessageId>>,
    /// The first unread message when the chat opened and how many there
    /// were, for the divider.
    unread_from: RefCell<Option<(MessageId, usize)>>,
    /// What the in-chat search found, when it shows results in place.
    found: RefCell<Found>,
    photos: Photos,
    media: Rc<MediaStore>,
    notify: ModelNotify,
    chips: RefCell<ChipMotion>,
    /// One chip model per message with reactions. Reusing it keeps the chip
    /// items alive across row updates, so their changes animate.
    chip_models: RefCell<HashMap<MessageId, Rc<VecModel<Chip>>>>,
}

/// The in-chat search: its words, the messages that hold them and the one
/// the reader is at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub words: Vec<String>,
    pub hits: Vec<MessageId>,
    pub at: Option<MessageId>,
}

/// Reaction chips that animate. A fresh chip grows in when its row is next
/// drawn. A leaving chip stays in its old place while it shrinks away.
#[derive(Default)]
struct ChipMotion {
    fresh: Option<(MessageId, String)>,
    leaving: Option<(MessageId, usize, Chip)>,
}

const SENDER_COLORS: [(u8, u8, u8); 8] = [
    (0x7f, 0xd6, 0xff),
    (0xff, 0xb8, 0x6b),
    (0xc9, 0xa7, 0xff),
    (0xff, 0x9a, 0xb0),
    (0x8e, 0xe6, 0x9a),
    (0xff, 0xd8, 0x66),
    (0x6f, 0xe0, 0xd5),
    (0xf0, 0xa0, 0xf0),
];

pub fn sender_color(name: &str) -> Color {
    let hash = name
        .bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    let (r, g, b) = SENDER_COLORS[hash as usize % SENDER_COLORS.len()];
    Color::from_rgb_u8(r, g, b)
}

fn wave(id: MessageId) -> ModelRc<f32> {
    let mut seed = id.0.wrapping_mul(2_654_435_761);
    let levels: Vec<f32> = (0..32)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            0.2 + (seed % 80) as f32 / 100.0
        })
        .collect();
    Rc::new(VecModel::from(levels)).into()
}

impl History {
    pub fn new(chat: Thread, photos: Photos, media: Rc<MediaStore>) -> Rc<Self> {
        Rc::new(Self {
            chat: RefCell::new(chat),
            filter: Default::default(),
            focused: Default::default(),
            unread_from: Default::default(),
            found: Default::default(),
            photos,
            media,
            notify: Default::default(),
            chips: Default::default(),
            chip_models: Default::default(),
        })
    }

    pub fn chat(&self) -> Thread {
        self.chat.borrow().clone()
    }

    /// Show another conversation. The list resets.
    pub fn show(&self, chat: Thread) {
        *self.chat.borrow_mut() = chat;
        *self.filter.borrow_mut() = None;
        *self.focused.borrow_mut() = None;
        *self.unread_from.borrow_mut() = None;
        *self.found.borrow_mut() = Found::default();
        self.chip_models.borrow_mut().clear();
        self.notify.reset();
    }

    pub fn set_filter(&self, rows: Option<Vec<usize>>) {
        if *self.filter.borrow() == rows {
            return;
        }
        *self.filter.borrow_mut() = rows;
        self.notify.reset();
    }

    pub fn filter(&self) -> Option<Vec<usize>> {
        self.filter.borrow().clone()
    }

    pub fn is_filtered(&self) -> bool {
        self.filter.borrow().is_some()
    }

    /// Row index of a message in the current view.
    pub fn row_of(&self, id: MessageId) -> Option<usize> {
        let position = self.chat.borrow().borrow().position(id)?;
        match &*self.filter.borrow() {
            Some(rows) => rows.binary_search(&position).ok(),
            None => Some(position),
        }
    }

    pub fn id_at(&self, row: usize) -> Option<MessageId> {
        let position = match &*self.filter.borrow() {
            Some(rows) => *rows.get(row)?,
            None => row,
        };
        let chat = self.chat.borrow();
        let chat = chat.borrow();
        chat.messages().get(position).map(|m| m.id)
    }

    pub fn changed(&self, id: MessageId) {
        if let Some(row) = self.row_of(id) {
            self.notify.row_changed(row);
            // The next row may hide or show its sender name.
            if row + 1 < self.row_count() {
                self.notify.row_changed(row + 1);
            }
            // A later album item draws in its lead's grid and button.
            if let Some(lead) = self.album_lead(row) {
                self.notify.row_changed(lead);
            }
        }
    }

    /// The row of the album lead that draws row `row`, if it is a later
    /// album item.
    fn album_lead(&self, row: usize) -> Option<usize> {
        if self.is_filtered() {
            return None;
        }
        let chat = self.chat.borrow();
        let chat = chat.try_borrow().ok()?;
        rich::album_lead(&chat, row)
    }

    /// Mark the chip for `emoji` on `id` as new, so it grows in.
    /// Returns true when it replaced a fresh chip.
    pub fn set_fresh(&self, fresh: Option<(MessageId, String)>) -> bool {
        std::mem::replace(&mut self.chips.borrow_mut().fresh, fresh).is_some()
    }

    /// Keep a removed chip at `index` on `id` while it shrinks away.
    pub fn set_leaving(&self, leaving: Option<(MessageId, usize, Chip)>) {
        self.chips.borrow_mut().leaving = leaving;
    }

    /// Drop the leaving chip. Returns true when there was one.
    pub fn set_leaving_none(&self) -> bool {
        self.chips.borrow_mut().leaving.take().is_some()
    }

    pub fn changed_all(&self) {
        for row in 0..self.row_count() {
            self.notify.row_changed(row);
        }
    }

    /// Notify about rows whose selection state may have changed.
    pub fn changed_many(&self, ids: impl IntoIterator<Item = MessageId>) {
        for id in ids {
            if let Some(row) = self.row_of(id) {
                self.notify.row_changed(row);
            }
        }
    }

    pub fn appended(&self) {
        if self.is_filtered() {
            return;
        }
        let count = self.row_count();
        if count > 0 {
            self.notify.row_added(count - 1, 1);
            if count > 1 {
                self.notify.row_changed(count - 2);
            }
        }
    }

    /// A message was inserted at `position` in the chat.
    ///
    /// Slint's list keeps the rows on screen still when a row arrives
    /// wholly above the first row it shows. A row added at that first row
    /// takes its place instead, and the reader's rows slide down. So the
    /// list hears of a row added one place higher, then of the two rows
    /// whose data that swaps. The result is the same model, and a message
    /// that lands at the top row stays out of view above it.
    pub fn inserted(&self, position: usize) {
        if self.is_filtered() {
            return self.notify.reset();
        }
        // The newest message gets its own row, which then rises into view.
        if position + 1 == self.row_count() {
            return self.appended();
        }
        if position == 0 {
            self.notify.row_added(0, 1);
        } else {
            self.notify.row_added(position - 1, 1);
            self.notify.row_changed(position - 1);
            self.notify.row_changed(position);
        }
        if position + 1 < self.row_count() {
            self.notify.row_changed(position + 1);
        }
    }

    /// The message at `position` left the chat.
    pub fn removed(&self, position: usize) {
        if self.is_filtered() {
            return self.notify.reset();
        }
        self.notify.row_removed(position, 1);
        if position < self.row_count() {
            self.notify.row_changed(position);
        }
    }

    /// `count` older messages went above the first one.
    ///
    /// One notice for the whole page would overlap the rows Slint shows
    /// whenever the page is longer than the distance to the top, and the
    /// list would then show the new rows where the reader was. Single rows
    /// at the start each fall above what is on screen, so the reader's rows
    /// stay put. Only a reader at the very first row still moves; the inbox
    /// puts that row back. See `Inbox::hold_place`.
    pub fn prepended(&self, count: usize) {
        if self.is_filtered() {
            self.notify.reset();
        } else {
            for _ in 0..count {
                self.notify.row_added(0, 1);
            }
            if count > 0 && count < self.row_count() {
                // The old first row may now show a day pill or a sender name.
                self.notify.row_changed(count);
            }
        }
    }

    /// Mark where unread messages start. The count is of the messages other
    /// people sent up to now, and it stays: messages that arrive while the
    /// chat is open are not unread. The divider goes when the chat changes
    /// or the user answers.
    pub fn set_unread_from(&self, id: Option<MessageId>) {
        let mark = id.and_then(|id| {
            let chat = self.chat.borrow();
            let chat = chat.borrow();
            let from = chat.position(id)?;
            let count = chat.messages()[from..]
                .iter()
                .filter(|m| counts_unread(m))
                .count();
            (count > 0).then_some((id, count))
        });
        let old = self.unread_from.replace(mark);
        if old == mark {
            return;
        }
        for (id, _) in [old, mark].into_iter().flatten() {
            self.changed(id);
        }
    }

    /// Show what the search found: its words are marked and the current
    /// result stands out.
    pub fn set_found(&self, found: Found) {
        if *self.found.borrow() == found {
            return;
        }
        let old = self.found.replace(found.clone());
        if old.words != found.words || old.hits != found.hits {
            self.changed_many(old.hits.iter().chain(&found.hits).copied());
        } else {
            self.changed_many([old.at, found.at].into_iter().flatten());
        }
    }

    pub fn found(&self) -> Found {
        self.found.borrow().clone()
    }

    pub fn focused(&self) -> Option<MessageId> {
        *self.focused.borrow()
    }

    pub fn focus(&self, id: Option<MessageId>) {
        let old = self.focused.replace(id);
        if let Some(old) = old {
            self.changed(old);
        }
        if let Some(id) = id {
            self.changed(id);
        }
    }

    pub(crate) fn row(&self, chat: &Chat, position: usize) -> Option<Row> {
        let m = chat.messages().get(position)?;
        let prev = position.checked_sub(1).and_then(|p| chat.messages().get(p));
        // A run is consecutive messages from one sender. Search results
        // stand alone, so each shows its sender.
        let unread_mark = match *self.unread_from.borrow() {
            Some((first, n)) if first == m.id && !self.is_filtered() => {
                if n == 1 {
                    "1 unread message".to_string()
                } else {
                    format!("{n} unread messages")
                }
            }
            _ => String::new(),
        };
        let new_day = m.ts > 0 && prev.is_none_or(|p| p.ts <= 0 || day_of(p.ts) != day_of(m.ts));
        let system = rich::system(m);
        let album = if self.is_filtered() {
            Album::None
        } else {
            rich::album(chat, position)
        };
        let grouped = !self.is_filtered()
            && !new_day
            && unread_mark.is_empty()
            && system.is_none()
            && prev.is_some_and(|p| p.sender == m.sender && p.mine == m.mine && !p.is_system());
        let indent = chat.is_group() && !m.mine && system.is_none();
        let show_sender = indent && !grouped && !matches!(m.media, Some(Media::Sticker { .. }));
        let card = rich::card(m, |bytes| self.rich_image(&chat.name, m, bytes)).unwrap_or_default();
        let (tiles, files) = match album {
            Album::Lead(start, end) => (
                rich::tiles(chat, start, end, &self.photos, &self.media),
                rich::album_files(chat, start, end, &self.media),
            ),
            _ => (vec![], rich::AlbumFiles::default()),
        };
        let header = m.extra.header.as_ref();
        let avatar_key = m.avatar_key();
        let avatar = if indent && !grouped {
            self.photos.get(&avatar_key)
        } else {
            Default::default()
        };
        // Synced media: draw its thumbnail and ask for its file.
        let synced = m.store_id.filter(|_| m.media.is_some()).and_then(|id| {
            self.media.shown(id);
            self.media.row_view(id)
        });
        // Synced details tell GIFs from videos and music from voice notes.
        let info = m.store_id.and_then(|id| self.media.info(id));
        // Animated stickers and GIFs play in their bubbles.
        let frames = m
            .store_id
            .filter(|_| {
                matches!(m.media, Some(Media::Sticker { .. }))
                    || info.as_ref().is_some_and(|i| i.gif)
            })
            .and_then(|id| self.media.frames(id));
        let (kind, file_name, file_meta) = match &m.media {
            None => ("text", String::new(), String::new()),
            Some(Media::Photo { .. }) => ("photo", String::new(), String::new()),
            Some(Media::Video { .. }) if info.as_ref().is_some_and(|i| i.gif) => {
                ("gif", String::new(), "GIF".into())
            }
            Some(Media::Video { seconds, .. }) => ("video", String::new(), duration(*seconds)),
            Some(Media::Voice { seconds })
                if info.as_ref().is_some_and(|i| i.kind == MediaKind::Audio) =>
            {
                let info = info.as_ref().expect("audio details");
                let name = info.file_name.trim();
                let title = match name.rsplit_once('.') {
                    Some((stem, _)) if !stem.is_empty() => stem.to_string(),
                    _ if !name.is_empty() => name.to_string(),
                    _ => "Audio".to_string(),
                };
                let meta = match info.size {
                    0 => duration(*seconds),
                    bytes => format!("{}  ·  {}", duration(*seconds), file_size(bytes)),
                };
                ("audio", title, meta)
            }
            Some(Media::Document { name, bytes }) => (
                "document",
                name.clone(),
                match m.pages {
                    0 => format!("{}  ·  {}", file_size(*bytes), extension(name)),
                    1 => format!("1 page  ·  {}  ·  {}", file_size(*bytes), extension(name)),
                    n => format!(
                        "{n} pages  ·  {}  ·  {}",
                        file_size(*bytes),
                        extension(name)
                    ),
                },
            ),
            Some(Media::Voice { seconds }) => ("voice", String::new(), duration(*seconds)),
            Some(Media::Sticker { .. }) => ("sticker", String::new(), String::new()),
        };
        let quote = m.quote.as_ref();
        Some(Row {
            id: m.id.ui(),
            kind: kind.into(),
            body: m.text.as_str().into(),
            gone: m.deleted,
            tall: m.text.contains('\n') && crate::compose::rtl(&m.text),
            styled: match &*self.found.borrow() {
                _ if m.deleted => styled(&format!("_{}_", m.text)),
                f if f.words.is_empty() => styled(&m.text),
                f => crate::compose::marking(&f.words, || styled(&m.text)),
            },
            found: self.found.borrow().at == Some(m.id),
            emoji: if m.media.is_none()
                && quote.is_none()
                && header.is_none()
                && system.is_none()
                && card.card.is_empty()
                && !m.deleted
            {
                crate::text::emoji_only(&m.text)
            } else {
                0
            },
            starred: m.starred,
            rtl: crate::compose::rtl(&m.text),
            // An album shows when its last item arrived.
            time: match album {
                Album::Lead(_, end) => chat.messages()[end - 1].time.as_str().into(),
                _ => m.time.as_str().into(),
            },
            mine: m.mine,
            edited: m.edited,
            sender: m.sender.as_str().into(),
            show_sender,
            sender_color: sender_color(&m.sender),
            grouped,
            indent,
            show_avatar: indent && !grouped,
            has_avatar: avatar.size().width > 0,
            avatar,
            initials: initials(&m.sender).into(),
            unsaved: show_sender
                && !m.sender_jid.is_empty()
                && sup_store::names::unsaved(&m.sender),
            selected: chat.selected.contains(&m.id),
            focused: *self.focused.borrow() == Some(m.id),
            quote_id: quote.map_or(-1, |q| q.id.ui()),
            quote_sender: quote.map(|q| q.sender.as_str()).unwrap_or_default().into(),
            // Mentions in the quote read as names, as in the body.
            quote_text: quote.map(|q| plain(&q.excerpt)).unwrap_or_default().into(),
            quote_styled: quote.map(|q| styled(&q.excerpt)).unwrap_or_default(),
            quote_rtl: quote.is_some_and(|q| crate::compose::rtl(&q.excerpt)),
            quote_thumb: quote
                .and_then(|q| q.thumb.as_deref())
                .map(|k| self.photos.get(k))
                .unwrap_or_default(),
            has_quote_thumb: quote.is_some_and(|q| q.thumb.is_some()),
            picture: match (&m.media, m.store_id) {
                // A document's first page, when the sender included one.
                (Some(Media::Document { .. }), Some(id)) => self.photos.get(&crate::media::key(id)),
                _ => m
                    .media
                    .as_ref()
                    .and_then(Media::image_key)
                    .map(|k| self.photos.get(k))
                    .unwrap_or_default(),
            },
            file_name: file_name.into(),
            file_meta: file_meta.into(),
            wave: match info.as_ref().filter(|_| kind == "voice") {
                // The sender's waveform, at 32 bars. 0 to 100 becomes 0 to 1.
                Some(i) if !i.waveform.is_empty() => {
                    let levels: Vec<f32> = i.waveform.iter().map(|&v| v as f32 / 100.0).collect();
                    Rc::new(VecModel::from(crate::voice::bars(&levels, 32))).into()
                }
                _ if kind == "voice" => wave(m.id),
                _ => ModelRc::default(),
            },
            frames: frames
                .as_ref()
                .map(|f| f.images.clone())
                .unwrap_or_default(),
            frame_ms: frames.as_ref().map_or(0, |f| f.step_ms),
            sound: m.store_id.is_some_and(|id| self.media.has_sound(id)),
            sound_on: m.store_id.is_some_and(|id| self.media.unmuted(id)),
            reactions: self.chips(m),
            day: if new_day {
                day_label(m.ts).into()
            } else {
                SharedString::default()
            },
            unread_mark: unread_mark.into(),
            media_state: synced.as_ref().map(|v| v.state).unwrap_or_default().into(),
            media_note: synced
                .as_ref()
                .map(|v| v.note.as_str())
                .unwrap_or_default()
                .into(),
            playing: synced.as_ref().is_some_and(|v| v.playing),
            preparing: synced.as_ref().is_some_and(|v| v.preparing),
            progress: synced.as_ref().map_or(0.0, |v| v.progress),
            download: synced.as_ref().map_or(0.0, |v| v.download),
            play_time: match &synced {
                Some(v) => v.time.as_str().into(),
                None => SharedString::default(),
            },
            speed: synced
                .as_ref()
                .map(|v| v.speed.as_str())
                .unwrap_or("1x")
                .into(),
            asked: synced.as_ref().is_some_and(|v| v.asked),
            played: m.played,
            aspect: m.aspect,
            gif: m.gif,
            round: m.round,
            pinned: m.pinned,
            forward: m.extra.forward.label().into(),
            header_title: header.map(|h| h.title.as_str()).unwrap_or_default().into(),
            header_text: header.map(|h| h.text.as_str()).unwrap_or_default().into(),
            header_channel: header.is_some_and(|h| h.channel),
            card: card.card.into(),
            card_kind: card.kind.as_str().into(),
            card_icon: card.icon.clone(),
            card_title: card.title.as_str().into(),
            card_body: card.body.as_str().into(),
            card_footer: card.footer.as_str().into(),
            card_note: card.note.as_str().into(),
            card_alert: card.alert,
            has_card_image: card.image.size().width > 0,
            card_image: card.image.clone(),
            card_lines: card.lines(),
            system: system.is_some(),
            system_alert: system.as_ref().is_some_and(|(_, alert)| *alert),
            system_icon: system.map(|(icon, _)| icon).unwrap_or_default(),
            hidden: album == Album::Member,
            album_get: files.missing as i32,
            album_here: files.here as i32,
            album_count: files.count as i32,
            album_busy: files.busy,
            album_phone: files.phone,
            tiles: if tiles.is_empty() {
                ModelRc::default()
            } else {
                Rc::new(VecModel::from(tiles)).into()
            },
            delivery: match m.delivery {
                Delivery::None if m.mine => "sent",
                Delivery::None => "",
                Delivery::Pending => "pending",
                Delivery::Sent => "sent",
                Delivery::Delivered => "delivered",
                Delivery::Read => "read",
                Delivery::Failed => "failed",
            }
            .into(),
        })
    }
}

impl History {
    /// The small image of a location or link card, decoded once and kept
    /// with the photos.
    fn rich_image(&self, chat: &str, m: &Message, bytes: &[u8]) -> slint::Image {
        let key = match m.store_id {
            Some(id) => format!("rich:{id}"),
            None => format!("rich:{chat}:{}", m.id.0),
        };
        if !self.photos.contains(&key) {
            self.photos.insert(key.clone(), rich::decode(bytes));
        }
        self.photos.get(&key)
    }
}

/// Who `@123` mentions name: the user part of each known address and its
/// name, and the user's own user parts. The inbox fills it.
#[derive(Default)]
pub struct Directory {
    pub people: HashMap<String, (String, String)>,
    pub me: Vec<String>,
    /// Mentions the archive resolved in messages, often by LID: the digits,
    /// then name, address and phone-number user part. They outlive
    /// directory refreshes.
    pub learned: HashMap<String, (String, String, String)>,
}

thread_local! {
    pub static MENTIONS: RefCell<Directory> = RefCell::new(Directory::default());
}

fn named(digits: &str) -> Option<crate::compose::Named> {
    MENTIONS.with(|d| {
        let d = d.borrow();
        if d.me.iter().any(|m| m == digits) {
            return Some(crate::compose::Named::Me);
        }
        if let Some((name, jid, pn)) = d.learned.get(digits) {
            if !pn.is_empty() && d.me.iter().any(|m| m == pn) {
                return Some(crate::compose::Named::Me);
            }
            // An address book or member name beats the archive's guess.
            let known = d.people.get(digits).or_else(|| d.people.get(pn));
            return Some(crate::compose::Named::Person {
                name: known.map_or_else(|| name.clone(), |(n, _)| n.clone()),
                jid: jid.clone(),
            });
        }
        d.people
            .get(digits)
            .map(|(name, jid)| crate::compose::Named::Person {
                name: name.clone(),
                jid: jid.clone(),
            })
    })
}

/// A message preview without formatting marks, with mentions written as
/// names.
pub fn plain(text: &str) -> String {
    let text = crate::compose::unmarked(text);
    if !text.contains('@') {
        return text;
    }
    crate::compose::plain_with(&text, &named)
}

/// A message body with WhatsApp formatting and named mentions, for
/// `StyledText`.
pub fn styled(text: &str) -> slint::StyledText {
    if text.is_empty() {
        return slint::StyledText::default();
    }
    slint::StyledText::from_markdown(&crate::compose::to_markdown_with(text, &named))
        .unwrap_or_else(|_| slint::StyledText::from_plain_text(text))
}

/// Whether a message counts as unread: other people's, not notices.
pub fn counts_unread(m: &Message) -> bool {
    !m.mine && !m.is_system()
}

fn initials(name: &str) -> String {
    // Skip the "~" before push names and the "+" of phone numbers.
    name.split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_uppercase())
        .unwrap_or_else(|| "File".into())
}

/// Reaction chips for `m`, one per emoji.
pub fn chip_list(m: &Message) -> Vec<Chip> {
    m.reaction_groups()
        .into_iter()
        .map(|(emoji, who)| Chip {
            emoji: emoji.into(),
            count: who.len() as i32,
            mine: who.iter().any(|w| w == sup_core::YOU),
            who: SharedString::from(who.join(", ")),
            fresh: false,
            leaving: false,
        })
        .collect()
}

impl History {
    fn chips(&self, m: &Message) -> ModelRc<Chip> {
        let motion = self.chips.borrow();
        let leaving = motion.leaving.as_ref().filter(|(id, ..)| *id == m.id);
        if m.reactions.is_empty() && leaving.is_none() {
            self.chip_models.borrow_mut().remove(&m.id);
            return ModelRc::default();
        }
        let mut chips = chip_list(m);
        if let Some((id, emoji)) = &motion.fresh
            && *id == m.id
            && let Some(chip) = chips.iter_mut().find(|c| c.emoji == emoji.as_str())
        {
            chip.fresh = true;
        }
        if let Some((_, index, chip)) = leaving {
            let chip = Chip {
                leaving: true,
                fresh: false,
                ..chip.clone()
            };
            chips.insert((*index).min(chips.len()), chip);
        }
        let model = self
            .chip_models
            .borrow_mut()
            .entry(m.id)
            .or_default()
            .clone();
        reconcile(&model, &chips);
        model.into()
    }
}

/// Make `model` hold `want` with the fewest row changes. Rows keep their
/// items when only their data changes.
fn reconcile(model: &VecModel<Chip>, want: &[Chip]) {
    let mut i = 0;
    while i < model.row_count() {
        let emoji = model.row_data(i).map(|c| c.emoji).unwrap_or_default();
        if want.iter().any(|w| w.emoji == emoji) {
            i += 1;
        } else {
            model.remove(i);
        }
    }
    for (j, w) in want.iter().enumerate() {
        match model.row_data(j) {
            Some(c) if c.emoji == w.emoji => {
                if c != *w {
                    model.set_row_data(j, w.clone());
                }
            }
            _ => model.insert(j, w.clone()),
        }
    }
    while model.row_count() > want.len() {
        model.remove(want.len());
    }
    if model.iter().ne(want.iter().cloned()) {
        model.set_vec(want.to_vec());
    }
}

impl Model for History {
    type Data = Row;

    fn row_count(&self) -> usize {
        match &*self.filter.borrow() {
            Some(rows) => rows.len(),
            None => self.chat.borrow().borrow().len(),
        }
    }

    fn row_data(&self, row: usize) -> Option<Row> {
        let position = match &*self.filter.borrow() {
            Some(rows) => *rows.get(row)?,
            None => row,
        };
        let chat = self.chat.borrow();
        let chat = chat.borrow();
        self.row(&chat, position)
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}
