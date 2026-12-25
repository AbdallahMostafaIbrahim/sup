//! Message types and chat rules shared by the UI, storage and protocol layers.

use std::collections::{BTreeSet, HashMap};

pub mod create;
pub mod demo;
pub mod query;
pub mod rich;

pub use rich::{Extra, Forward, Header, PollKey, Rich, Rsvp, Vote};

/// The address that stands for this account in stored reactions, votes
/// and notices.
pub const ME: &str = "me";

/// Fold Arabic variants, diacritics and digits so queries match the stored
/// text. Tatweel and diacritics drop out. Alef forms become `ا`, ta marbuta
/// becomes `ه`, alef maqsura and Persian ya become `ي`, Persian kaf becomes
/// `ك`, and Arabic-Indic digits become Western digits. Other letters fold to
/// one letter each, so a match maps back to the original text.
pub fn search_key(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\u{640}' | '\u{64b}'..='\u{65f}' | '\u{670}' => None,
            'أ' | 'إ' | 'آ' | 'ٱ' => Some('ا'),
            'ة' => Some('ه'),
            'ى' | 'ی' => Some('ي'),
            'ک' => Some('ك'),
            '٠'..='٩' | '۰'..='۹' => char::from_digit((c as u32) & 15, 10),
            _ => Some(c),
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// Text as the search index stores it: folded, punctuation turned into
/// spaces and padded with a space on each side, so a short query can match
/// the start of a word.
pub fn index_text(text: &str) -> String {
    let folded: String = search_key(text)
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let words: Vec<&str> = folded.split_whitespace().collect();
    if words.is_empty() {
        String::new()
    } else {
        format!(" {} ", words.join(" "))
    }
}

/// Local identity of a message. It never changes when history loads, results
/// filter or the message is edited. Values stay below `i32::MAX` so the UI can
/// carry them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MessageId(pub u32);

impl MessageId {
    pub fn ui(self) -> i32 {
        self.0 as i32
    }
    pub fn from_ui(id: i32) -> Option<Self> {
        u32::try_from(id).ok().map(Self)
    }
}

/// The kind of a media message, as the protocol and the archive name it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MediaKind {
    #[default]
    Photo,
    Video,
    /// A music or audio file.
    Audio,
    /// A voice note recorded in the chat.
    Voice,
    Document,
    Sticker,
}

impl MediaKind {
    pub const ALL: [MediaKind; 6] = [
        MediaKind::Photo,
        MediaKind::Video,
        MediaKind::Audio,
        MediaKind::Voice,
        MediaKind::Document,
        MediaKind::Sticker,
    ];

    /// The name the archive stores.
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Photo => "photo",
            MediaKind::Video => "video",
            MediaKind::Audio => "audio",
            MediaKind::Voice => "voice",
            MediaKind::Document => "document",
            MediaKind::Sticker => "sticker",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }

    /// A short label for previews and placeholders.
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Photo => "Photo",
            MediaKind::Video => "Video",
            MediaKind::Audio => "Audio",
            MediaKind::Voice => "Voice message",
            MediaKind::Document => "Document",
            MediaKind::Sticker => "Sticker",
        }
    }
}

/// What Sup knows about a media message before its file arrives. The caption
/// travels as the message text.
#[derive(Clone, Default, PartialEq)]
pub struct MediaInfo {
    pub kind: MediaKind,
    pub mime: String,
    /// File size in bytes, as the sender declared it.
    pub size: u64,
    pub file_name: String,
    /// Length in seconds for audio, voice and video.
    pub duration: u32,
    pub width: u32,
    pub height: u32,
    /// A small inline preview, usually JPEG, when the sender included one.
    pub thumbnail: Vec<u8>,
    /// How the protocol adapter finds the file again. Opaque to everything
    /// above the adapter. Empty for our own sends.
    pub handle: String,
    /// A video that plays as a looping GIF.
    pub gif: bool,
    /// A round video: WhatsApp's video note, drawn in a circle.
    pub round: bool,
    /// An animated sticker.
    pub animated: bool,
    /// A Lottie sticker: a vector animation in a `.was` file rather than
    /// a WebP. Sup shows its still preview.
    pub lottie: bool,
    /// How the protocol adapter finds a sticker's sound, a separate audio
    /// file. Opaque like `handle`; empty when the sticker is silent.
    pub sound: String,
    /// Pages of a document, when the sender counted them.
    pub pages: u32,
    /// A voice note's loudness over its length: 64 values from 0 to 100,
    /// as WhatsApp sends them. Empty when the sender left it out.
    pub waveform: Vec<u8>,
}

impl std::fmt::Debug for MediaInfo {
    // The handle carries the file's decryption key, so it never appears in logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaInfo")
            .field("kind", &self.kind)
            .field("mime", &self.mime)
            .field("size", &self.size)
            .field("file_name", &self.file_name)
            .field("duration", &self.duration)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("thumbnail", &self.thumbnail.len())
            .field("handle", &(!self.handle.is_empty()))
            .field("gif", &self.gif)
            .field("round", &self.round)
            .field("animated", &self.animated)
            .field("lottie", &self.lottie)
            .field("sound", &(!self.sound.is_empty()))
            .field("pages", &self.pages)
            .field("waveform", &self.waveform.len())
            .finish()
    }
}

impl MediaInfo {
    /// A file name for saving: the sender's name, or one built from the kind
    /// and MIME type.
    pub fn save_name(&self, fallback_stem: &str) -> String {
        let name = self
            .file_name
            .trim()
            .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
        if !name.is_empty() {
            return name;
        }
        format!("{fallback_stem}.{}", extension_for(&self.mime, self.kind))
    }
}

/// A file extension for a MIME type, with a default per kind.
pub fn extension_for(mime: &str, kind: MediaKind) -> &'static str {
    let base = mime.split(';').next().unwrap_or("").trim();
    match base {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/aac" => "m4a",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        _ => match kind {
            MediaKind::Photo => "jpg",
            MediaKind::Video => "mp4",
            MediaKind::Audio | MediaKind::Voice => "ogg",
            MediaKind::Sticker => "webp",
            MediaKind::Document => "bin",
        },
    }
}

/// A MIME type for a file name, for attachments.
pub fn mime_for(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "ogg" | "opus" => "audio/ogg; codecs=opus",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Media {
    Photo {
        key: String,
    },
    /// A video. `key` names its preview image.
    Video {
        key: String,
        seconds: u32,
    },
    Document {
        name: String,
        bytes: u64,
    },
    Voice {
        seconds: u32,
    },
    Sticker {
        key: String,
    },
}

impl Media {
    /// Whether "Save" writes this item to a file. A sticker saves as its
    /// WebP file.
    pub fn is_file(&self) -> bool {
        matches!(
            self,
            Media::Photo { .. }
                | Media::Video { .. }
                | Media::Document { .. }
                | Media::Voice { .. }
                | Media::Sticker { .. }
        )
    }
    pub fn label(&self) -> String {
        match self {
            Media::Photo { .. } => "Photo".into(),
            Media::Video { seconds, .. } => format!("Video ({})", duration(*seconds)),
            Media::Document { name, .. } => name.clone(),
            Media::Voice { seconds } => format!("Voice message ({})", duration(*seconds)),
            Media::Sticker { .. } => "Sticker".into(),
        }
    }
    pub fn image_key(&self) -> Option<&str> {
        match self {
            Media::Photo { key } | Media::Sticker { key } | Media::Video { key, .. } => Some(key),
            _ => None,
        }
    }
}

/// "Disappearing messages: 7 days" for a chat's timer, or empty when it
/// is off.
pub fn timer_label(seconds: u32) -> String {
    if seconds == 0 {
        String::new()
    } else {
        format!("Disappearing messages: {}", rich::timer(seconds.into()))
    }
}

pub fn duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub fn file_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} B"),
    }
}

/// What a reply shows about its source. WhatsApp sends this with the reply, so
/// it survives when the source is not loaded.
#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    pub id: MessageId,
    pub sender: String,
    pub excerpt: String,
    pub thumb: Option<String>,
    /// The quoted message's protocol ID, so the quote can follow it when
    /// that message is deleted or expires. None for demo chats.
    pub source: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reaction {
    pub emoji: String,
    pub sender: String,
    /// The sender's protocol address, so a later name can replace
    /// `sender`. Empty for our own and demo reactions.
    pub sender_jid: String,
}

pub const YOU: &str = "You";

/// Where one of our messages is on its way to the recipient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Delivery {
    /// No state to show, as for incoming and demo messages.
    #[default]
    None,
    /// Stored locally and waiting for the server.
    Pending,
    /// The server accepted it.
    Sent,
    Delivered,
    Read,
    /// The server refused it. The user can retry.
    Failed,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: MessageId,
    pub sender: String,
    pub text: String,
    pub time: String,
    pub mine: bool,
    pub media: Option<Media>,
    pub quote: Option<Quote>,
    pub reactions: Vec<Reaction>,
    pub edited: bool,
    pub forwardable: bool,
    pub delivery: Delivery,
    /// The protocol's message ID, when the message came from or went to
    /// the network.
    pub remote_id: Option<String>,
    /// Row ID in the encrypted archive.
    pub store_id: Option<i64>,
    /// Unix milliseconds. Zero for demo messages, which keep list order.
    pub ts: i64,
    /// The sender deleted it for everyone.
    pub deleted: bool,
    /// The sender's protocol address, so a later name can replace
    /// `sender`. Empty for demo messages.
    pub sender_jid: String,
    pub starred: bool,
    /// Structured content, forward labels and status or channel headers.
    pub extra: Extra,
    /// Poll votes, one per voter.
    pub votes: Vec<Vote>,
    /// Pinned in the chat.
    pub pinned: bool,
    /// A video that loops like a GIF.
    pub gif: bool,
    /// A round video, drawn in a circle.
    pub round: bool,
    /// Pages of a document. 0 when unknown.
    pub pages: u32,
    /// Width over height of a photo or video, from the sender's numbers.
    /// 0 when unknown.
    pub aspect: f32,
    /// A voice note was played: by the user when it is incoming, by every
    /// recipient when it is ours.
    pub played: bool,
}

impl Message {
    pub fn new(id: MessageId, sender: &str, text: &str, mine: bool, time: &str) -> Self {
        Self {
            id,
            sender: if mine { YOU.into() } else { sender.into() },
            text: text.into(),
            time: time.into(),
            mine,
            media: None,
            quote: None,
            reactions: vec![],
            edited: false,
            forwardable: true,
            delivery: Delivery::None,
            remote_id: None,
            store_id: None,
            ts: 0,
            deleted: false,
            sender_jid: String::new(),
            starred: false,
            extra: Extra::default(),
            votes: vec![],
            pinned: false,
            gif: false,
            round: false,
            pages: 0,
            aspect: 0.0,
            played: false,
        }
    }

    pub fn with_rich(mut self, rich: Rich) -> Self {
        self.extra.rich = Some(rich);
        self
    }

    /// A centered system row: a notice or a call.
    pub fn is_system(&self) -> bool {
        self.extra.rich.as_ref().is_some_and(Rich::is_system)
    }

    pub fn with_media(mut self, media: Media) -> Self {
        self.media = Some(media);
        self
    }

    pub fn preview(&self) -> String {
        let rich = self
            .extra
            .rich
            .as_ref()
            .filter(|r| !matches!(r, Rich::Link(_)));
        match (&self.media, rich, self.text.lines().next()) {
            (_, Some(r @ (Rich::Notice(_) | Rich::Call(_))), _) if self.text.is_empty() => {
                r.label(self.mine, &|j| j.to_owned())
            }
            (Some(m), _, None | Some("")) => m.label(),
            (None, Some(r), None | Some("")) => r.label(self.mine, &|j| j.to_owned()),
            (_, _, Some(line)) => line.into(),
            (None, None, None) => String::new(),
        }
    }

    pub fn photo(&self) -> Option<&str> {
        match &self.media {
            Some(Media::Photo { key }) => Some(key),
            _ => None,
        }
    }

    pub fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Reactions grouped by emoji in the order each emoji first appeared.
    pub fn reaction_groups(&self) -> Vec<(String, Vec<String>)> {
        let mut groups: Vec<(String, Vec<String>)> = vec![];
        for r in &self.reactions {
            match groups.iter_mut().find(|(e, _)| *e == r.emoji) {
                Some((_, who)) => who.push(r.sender.clone()),
                None => groups.push((r.emoji.clone(), vec![r.sender.clone()])),
            }
        }
        groups
    }

    pub fn reaction_of(&self, sender: &str) -> Option<&str> {
        self.reactions
            .iter()
            .find(|r| r.sender == sender)
            .map(|r| r.emoji.as_str())
    }

    /// Add, replace or remove `sender`'s reaction. One reaction per sender,
    /// as WhatsApp allows. Reacting with the current emoji removes it.
    pub fn react(&mut self, sender: &str, emoji: &str) {
        let old = self.reactions.iter().position(|r| r.sender == sender);
        let same = old.is_some_and(|i| self.reactions[i].emoji == emoji);
        if let Some(i) = old {
            self.reactions.remove(i);
        }
        if !same && !emoji.is_empty() {
            self.reactions.push(Reaction {
                emoji: emoji.into(),
                sender: sender.into(),
                ..Default::default()
            });
        }
    }

    /// The key of the sender's profile picture: their address for synced
    /// messages, a first name for demo ones.
    pub fn avatar_key(&self) -> String {
        if self.sender_jid.is_empty() {
            self.sender
                .split(' ')
                .next()
                .unwrap_or_default()
                .to_lowercase()
        } else {
            picture_key(&self.sender_jid)
        }
    }

    pub fn quote_of(&self) -> Quote {
        Quote {
            id: self.id,
            sender: self.sender.clone(),
            excerpt: self.preview().chars().take(90).collect(),
            thumb: self
                .media
                .as_ref()
                .and_then(Media::image_key)
                .map(Into::into),
            source: self.remote_id.clone(),
        }
    }
}

/// Exact counts for actions on a message selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionCounts {
    pub total: usize,
    pub files: usize,
    pub text: usize,
    pub forward: usize,
}

/// The picture key for a person or group address.
pub fn picture_key(jid: &str) -> String {
    format!("pic:{jid}")
}

/// A group member as the UI shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatMember {
    /// The protocol address. Empty for demo members.
    pub jid: String,
    pub name: String,
    pub admin: bool,
    /// In the address book. Demo members count as saved.
    pub saved: bool,
}

impl ChatMember {
    /// A demo member, known by name only.
    pub fn named(name: &str) -> Self {
        Self {
            name: name.into(),
            saved: true,
            ..Default::default()
        }
    }
}

/// What a person shares on their profile: the about text, a username and,
/// for a business, its details. WhatsApp sends it on request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileInfo {
    /// The about text. `None` when hidden or never set.
    pub about: Option<String>,
    /// When the about text was set, in Unix milliseconds, when known.
    pub about_at: Option<i64>,
    /// The WhatsApp username, without the `@`.
    pub username: Option<String>,
    /// The verified business name.
    pub verified_name: Option<String>,
    pub business: Option<BusinessProfile>,
}

/// A business account's public details.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BusinessProfile {
    pub description: String,
    pub category: String,
    pub websites: Vec<String>,
    pub email: String,
    pub address: String,
    /// Opening hours, one line per day, such as `Mon  09:00–17:00`.
    pub hours: Vec<String>,
}

/// Group details beyond the name and members.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupInfo {
    pub description: String,
    /// The creator's address. Empty when unknown.
    pub creator: String,
    /// When the group was created, in Unix milliseconds. 0 when unknown.
    pub created: i64,
}

#[derive(Debug, Default)]
pub struct Chat {
    /// The protocol address. Empty for demo chats.
    pub jid: String,
    pub group: bool,
    pub name: String,
    pub avatar: String,
    pub members: Vec<ChatMember>,
    pub unread: usize,
    messages: Vec<Message>,
    index: HashMap<MessageId, usize>,
    next_id: u32,
    pub draft: String,
    pub reply: Option<MessageId>,
    pub editing: Option<MessageId>,
    pub attachment: Option<String>,
    pub selected: BTreeSet<MessageId>,
    pub anchor: Option<MessageId>,
    /// Chat state synced from WhatsApp or set on this device.
    pub archived: bool,
    /// When it was pinned, in Unix milliseconds. 0 when not pinned.
    pub pinned_at: i64,
    /// 0 when not muted, -1 until changed, otherwise the end in Unix
    /// milliseconds.
    pub muted_until: i64,
    pub marked_unread: bool,
    /// The disappearing-message timer in seconds. 0 when off.
    pub timer: u32,
}

impl Chat {
    pub fn new(name: &str, avatar: &str, members: &[&str]) -> Self {
        Self {
            name: name.into(),
            avatar: avatar.into(),
            members: members.iter().map(|m| ChatMember::named(m)).collect(),
            next_id: 1,
            ..Default::default()
        }
    }

    pub fn is_group(&self) -> bool {
        self.group || !self.members.is_empty()
    }

    pub fn muted(&self, now: i64) -> bool {
        self.muted_until == -1 || self.muted_until > now
    }

    /// "Disappearing messages: 7 days", or empty when the timer is off.
    pub fn timer_label(&self) -> String {
        timer_label(self.timer)
    }

    /// Drop every message, as when the chat is cleared.
    pub fn clear(&mut self) {
        self.messages.clear();
        self.index.clear();
        self.selected.clear();
        self.anchor = None;
        self.reply = None;
        self.editing = None;
        self.unread = 0;
    }

    pub fn by_store_id(&self, store_id: i64) -> Option<MessageId> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.store_id == Some(store_id))
            .map(|m| m.id)
    }

    pub fn by_remote_id(&self, remote_id: &str) -> Option<MessageId> {
        self.messages
            .iter()
            .rev()
            .find(|m| m.remote_id.as_deref() == Some(remote_id))
            .map(|m| m.id)
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn last(&self) -> Option<&Message> {
        self.messages.last()
    }

    pub fn position(&self, id: MessageId) -> Option<usize> {
        self.index.get(&id).copied()
    }

    pub fn get(&self, id: MessageId) -> Option<&Message> {
        self.position(id).map(|i| &self.messages[i])
    }

    pub fn get_mut(&mut self, id: MessageId) -> Option<&mut Message> {
        self.position(id).map(|i| &mut self.messages[i])
    }

    fn allocate(&mut self) -> MessageId {
        let id = MessageId(self.next_id);
        self.next_id += 1;
        id
    }

    /// Append a new message and return its identity.
    pub fn push(&mut self, build: impl FnOnce(MessageId) -> Message) -> MessageId {
        let id = self.allocate();
        let message = build(id);
        debug_assert_eq!(message.id, id);
        self.index.insert(id, self.messages.len());
        self.messages.push(message);
        id
    }

    /// Insert a message at its place in time, after any message with the
    /// same timestamp. Returns its identity and position.
    pub fn insert_by_time(
        &mut self,
        ts: i64,
        build: impl FnOnce(MessageId) -> Message,
    ) -> (MessageId, usize) {
        let position = self.messages.partition_point(|m| m.ts <= ts);
        if position == self.messages.len() {
            let len = self.messages.len();
            return (self.push(build), len);
        }
        let id = self.allocate();
        self.messages.insert(position, build(id));
        self.reindex();
        (id, position)
    }

    /// Remove a message. Returns its former position.
    pub fn remove(&mut self, id: MessageId) -> Option<usize> {
        let position = self.position(id)?;
        self.messages.remove(position);
        self.selected.remove(&id);
        if self.reply == Some(id) {
            self.reply = None;
        }
        if self.editing == Some(id) {
            self.editing = None;
        }
        self.reindex();
        Some(position)
    }

    /// Keep only the newest `n` messages, to free memory. The kept ones
    /// keep their identities; a selection, reply or edit of a dropped one
    /// ends.
    pub fn keep_newest(&mut self, n: usize) {
        let cut = self.messages.len().saturating_sub(n);
        if cut == 0 {
            return;
        }
        self.messages.drain(..cut);
        self.messages.shrink_to_fit();
        self.reindex();
        let index = &self.index;
        self.selected.retain(|id| index.contains_key(id));
        for slot in [&mut self.anchor, &mut self.reply, &mut self.editing] {
            if slot.is_some_and(|id| !index.contains_key(&id)) {
                *slot = None;
            }
        }
    }

    /// Insert older history above the loaded messages. Existing identities
    /// keep pointing at the same messages.
    pub fn prepend(&mut self, count: usize, mut build: impl FnMut(usize, MessageId) -> Message) {
        let older: Vec<_> = (0..count)
            .map(|i| {
                let id = self.allocate();
                build(i, id)
            })
            .collect();
        self.messages.splice(..0, older);
        self.reindex();
    }

    fn reindex(&mut self) {
        self.index = self
            .messages
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id, i))
            .collect();
    }

    pub fn matches(&self, filter: usize, query: &str) -> bool {
        (match filter {
            1 => self.unread > 0 || self.marked_unread,
            2 => self.is_group(),
            _ => true,
        }) && (query.is_empty()
            || search_key(&self.name).contains(query)
            || self.messages.iter().rev().any(|m| m.matches(query)))
    }

    /// Positions of messages that match every folded word, oldest first.
    /// The rules are the archive's, so the in-chat filter and the archive
    /// agree. See [`query::words_match`].
    pub fn search(&self, words: &[String]) -> Vec<usize> {
        self.messages
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.deleted && m.matches_words(words))
            .map(|(i, _)| i)
            .collect()
    }

    /// Toggle one message, or extend from the anchor to `id` across the rows
    /// the reader can see. `visible` lists those positions when a filter hides
    /// some rows.
    pub fn select(&mut self, id: MessageId, range: bool, visible: Option<&[usize]>) {
        let Some(target) = self.position(id) else {
            return;
        };
        if range && let Some(anchor) = self.anchor.and_then(|a| self.position(a)) {
            let (lo, hi) = (anchor.min(target), anchor.max(target));
            let ids: Vec<_> = match visible {
                Some(rows) => rows
                    .iter()
                    .filter(|&&p| (lo..=hi).contains(&p))
                    .map(|&p| self.messages[p].id)
                    .collect(),
                None => self.messages[lo..=hi].iter().map(|m| m.id).collect(),
            };
            self.selected.extend(ids);
            return;
        }
        if !self.selected.insert(id) {
            self.selected.remove(&id);
        }
        self.anchor = (!self.selected.is_empty()).then_some(id);
    }

    /// Replace the selection with the rows between `from` and `to`, limited to
    /// `visible` rows. Drag selection calls this on every move so the range
    /// shrinks when the pointer reverses.
    pub fn select_span(
        &mut self,
        base: &BTreeSet<MessageId>,
        from: MessageId,
        to: MessageId,
        visible: Option<&[usize]>,
    ) {
        let span = self.span(from, to, visible);
        let mut next = base.clone();
        next.extend(span);
        self.selected = next;
        self.anchor = Some(from);
    }

    /// Like [`Chat::select_span`], but removes the rows from `base`. A drag
    /// that starts on a selected row calls this.
    pub fn unselect_span(
        &mut self,
        base: &BTreeSet<MessageId>,
        from: MessageId,
        to: MessageId,
        visible: Option<&[usize]>,
    ) {
        let span = self.span(from, to, visible);
        let mut next = base.clone();
        for id in span {
            next.remove(&id);
        }
        self.selected = next;
        self.anchor = (!self.selected.is_empty()).then_some(from);
    }

    /// Message IDs between `from` and `to`, limited to `visible` rows.
    fn span(&self, from: MessageId, to: MessageId, visible: Option<&[usize]>) -> Vec<MessageId> {
        let (Some(a), Some(b)) = (self.position(from), self.position(to)) else {
            return vec![];
        };
        let (lo, hi) = (a.min(b), a.max(b));
        match visible {
            Some(rows) => rows
                .iter()
                .filter(|&&p| (lo..=hi).contains(&p))
                .map(|&p| self.messages[p].id)
                .collect(),
            None => self.messages[lo..=hi].iter().map(|m| m.id).collect(),
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    /// Selected messages in conversation order.
    pub fn selection(&self) -> Vec<&Message> {
        let mut rows: Vec<_> = self
            .selected
            .iter()
            .filter_map(|&id| self.get(id))
            .collect();
        rows.sort_by_key(|m| self.position(m.id));
        rows
    }

    pub fn counts(&self) -> SelectionCounts {
        let rows = self.selection();
        SelectionCounts {
            total: rows.len(),
            files: rows
                .iter()
                .filter(|m| m.media.as_ref().is_some_and(Media::is_file))
                .count(),
            text: rows.iter().filter(|m| m.has_text() && !m.deleted).count(),
            forward: rows.iter().filter(|m| m.forwardable && !m.deleted).count(),
        }
    }

    pub fn submit(&mut self, text: &str, time: &str) -> Option<MessageId> {
        let text = text.trim();
        if let Some(id) = self.editing {
            let m = self.get_mut(id).filter(|m| m.mine)?;
            if text.is_empty() && m.media.is_none() {
                return None;
            }
            m.text = text.into();
            m.edited = true;
            self.editing = None;
            return Some(id);
        }
        if text.is_empty() && self.attachment.is_none() {
            return None;
        }
        let quote = self
            .reply
            .take()
            .and_then(|id| self.get(id))
            .map(Message::quote_of);
        let media = self.attachment.take().map(|key| Media::Photo { key });
        let id = self.push(|id| {
            let mut m = Message::new(id, YOU, text, true, time);
            m.media = media;
            m.quote = quote;
            m
        });
        self.draft.clear();
        Some(id)
    }
}

impl Message {
    pub fn matches(&self, query: &str) -> bool {
        search_key(&self.text).contains(query)
            || matches!(&self.media, Some(Media::Document { name, .. }) if search_key(name).contains(query))
    }

    /// Whether every folded word matches with the archive's rules: long
    /// words anywhere, short words at the start of a word. Text and file
    /// names count.
    pub fn matches_words(&self, words: &[String]) -> bool {
        let file = match &self.media {
            Some(Media::Document { name, .. }) => name.as_str(),
            _ => "",
        };
        query::words_match(words, &index_text(&format!("{} {file}", self.text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabic_letter_forms_fold_one_to_one() {
        assert_eq!(search_key("مدرسة"), "مدرسه");
        assert_eq!(search_key("مستشفى"), "مستشفي");
        assert_eq!(search_key("إسلام آمن أحمد ٱلله"), "اسلام امن احمد الله");
        assert_eq!(search_key("کتاب فارسی"), "كتاب فارسي");
        assert_eq!(search_key("جـــميل"), "جميل");
        assert_eq!(search_key("٢٠٢٦ ۱۲"), "2026 12");
        assert_eq!(
            search_key("Meeting في الـمدرسة ٥PM"),
            "meeting في المدرسه 5pm"
        );
        assert_eq!(index_text("غرفة٣، Room-5!"), " غرفه3 room 5 ");
    }

    #[test]
    fn arabic_search_keeps_words_and_folds_variants() {
        let keys = search_key("فِي الـكِتاب مُحَمَّد أحمد ١٢٣ ۴٥۶ Rust");
        for s in ["في", "كتاب", "محمد", "احمد", "123", "456", "rust"] {
            assert!(keys.contains(s), "{s}");
        }
    }

    #[test]
    fn local_send_quote_edit_and_drafts() {
        let mut chats = demo::chats();
        let c = &mut chats[0];
        assert!(c.submit("  ", "10:00").is_none());
        let first = c.messages()[0].id;
        c.reply = Some(first);
        let sent = c.submit(" hello ", "10:01").unwrap();
        let quote = c.get(sent).unwrap().quote.clone().unwrap();
        assert_eq!(quote.id, first);
        assert_eq!(quote.excerpt, c.messages()[0].preview());
        c.draft = "keep".into();
        c.editing = Some(sent);
        assert_eq!(c.submit("مرحبا", "10:02"), Some(sent));
        assert_eq!(c.draft, "keep");
        assert!(c.get(sent).unwrap().edited);
        assert!(chats[1].draft.is_empty());
    }

    #[test]
    fn filter_and_range_selection() {
        let mut c = demo::chats().remove(0);
        assert!(c.matches(0, "nadia"));
        assert!(!c.matches(2, ""));
        let id = |c: &Chat, p: usize| c.messages()[p].id;
        let (a, b, d) = (id(&c, 4), id(&c, 1), id(&c, 2));
        c.select(a, false, None);
        c.select(b, true, None);
        c.select(d, false, None);
        let picked: Vec<_> = c
            .selection()
            .iter()
            .map(|m| c.position(m.id).unwrap())
            .collect();
        assert_eq!(picked, [1, 3, 4]);
    }

    #[test]
    fn keeping_the_newest_messages_keeps_their_identities() {
        let mut c = Chat::new("Mira", "", &[]);
        let ids: Vec<MessageId> = (0..5)
            .map(|i| c.push(|id| Message::new(id, "Mira", &format!("m{i}"), false, "")))
            .collect();
        c.select(ids[0], false, None);
        c.reply = Some(ids[1]);
        c.editing = Some(ids[4]);
        c.keep_newest(2);
        assert_eq!(c.len(), 2);
        assert_eq!(c.position(ids[3]), Some(0));
        assert_eq!(c.get(ids[4]).unwrap().text, "m4");
        assert!(c.get(ids[0]).is_none());
        assert!(c.selected.is_empty() && c.anchor.is_none());
        assert_eq!((c.reply, c.editing), (None, Some(ids[4])));
        // New messages take fresh identities.
        let next = c.push(|id| Message::new(id, "Mira", "m5", false, ""));
        assert!(!ids.contains(&next));
    }

    #[test]
    fn identity_survives_prepend_and_edits() {
        let mut c = demo::chats().remove(0);
        let photo = c
            .messages()
            .iter()
            .find(|m| m.photo().is_some())
            .unwrap()
            .id;
        let before = c.position(photo).unwrap();
        c.select(photo, false, None);
        c.get_mut(photo).unwrap().react("Omar Nabil", "🔥");
        c.reply = Some(photo);
        let reply = c.submit("Look", "10:00").unwrap();
        c.prepend(500, |i, id| demo::history_row(id, i));
        assert_eq!(c.position(photo), Some(before + 500));
        assert!(c.selected.contains(&photo));
        assert_eq!(c.get(photo).unwrap().reaction_of("Omar Nabil"), Some("🔥"));
        assert_eq!(c.get(reply).unwrap().quote.as_ref().unwrap().id, photo);
        let ids: BTreeSet<_> = c.messages().iter().map(|m| m.id).collect();
        assert_eq!(ids.len(), c.len(), "identities are unique");
    }

    #[test]
    fn range_selection_skips_hidden_rows() {
        let mut c = demo::chats().remove(0);
        let visible = [1, 4, 6];
        let (a, b) = (c.messages()[1].id, c.messages()[6].id);
        c.select(a, false, Some(&visible));
        c.select(b, true, Some(&visible));
        let picked: Vec<_> = c
            .selection()
            .iter()
            .map(|m| c.position(m.id).unwrap())
            .collect();
        assert_eq!(picked, visible);
    }

    #[test]
    fn drag_span_shrinks_when_reversing() {
        let mut c = demo::chats().remove(0);
        let id = |c: &Chat, p: usize| c.messages()[p].id;
        let base = BTreeSet::new();
        let (from, far, near) = (id(&c, 2), id(&c, 6), id(&c, 3));
        c.select_span(&base, from, far, None);
        assert_eq!(c.selected.len(), 5);
        c.select_span(&base, from, near, None);
        assert_eq!(c.selected.len(), 2);
        let up = id(&c, 0);
        c.select_span(&base, from, up, None);
        assert_eq!(c.selected.len(), 3);
    }

    #[test]
    fn drag_from_a_selected_row_unselects_its_span() {
        let mut c = demo::chats().remove(0);
        let id = |c: &Chat, p: usize| c.messages()[p].id;
        let base: BTreeSet<_> = (1..=6).map(|p| id(&c, p)).collect();
        c.unselect_span(&base, id(&c, 2), id(&c, 4), None);
        let left: Vec<_> = c.selection().iter().map(|m| m.id).collect();
        assert_eq!(left, [id(&c, 1), id(&c, 5), id(&c, 6)]);
        c.unselect_span(&base, id(&c, 2), id(&c, 3), None);
        assert_eq!(c.selected.len(), 4, "reversing gives rows back");
        c.unselect_span(&base, id(&c, 0), id(&c, 7), None);
        assert!(c.selected.is_empty());
        assert_eq!(c.anchor, None);
    }

    #[test]
    fn reactions_add_replace_remove_and_group() {
        let mut m = Message::new(MessageId(1), "Omar", "Hi", false, "09:00");
        m.react(YOU, "👍");
        m.react("Sara", "👍");
        m.react("Omar", "❤️");
        assert_eq!(
            m.reaction_groups(),
            [
                ("👍".to_string(), vec![YOU.to_string(), "Sara".into()]),
                ("❤️".to_string(), vec!["Omar".to_string()]),
            ]
        );
        m.react(YOU, "😂");
        assert_eq!(m.reaction_of(YOU), Some("😂"));
        assert_eq!(m.reaction_groups()[0].1, ["Sara"]);
        m.react(YOU, "😂");
        assert_eq!(m.reaction_of(YOU), None);
        assert_eq!(m.reactions.len(), 2);
    }

    #[test]
    fn mixed_selection_counts() {
        let mut c = demo::mixed_media();
        let ids: Vec<_> = c.messages().iter().take(6).map(|m| m.id).collect();
        for id in &ids {
            c.select(*id, false, None);
        }
        assert_eq!(
            c.counts(),
            SelectionCounts {
                total: 6,
                files: 4,
                text: 2,
                forward: 6
            }
        );
    }
}
