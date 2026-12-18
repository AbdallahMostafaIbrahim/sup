use crate::names::Names;
use crate::{Key, Result, migrate, open_keyed};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use sup_core::{
    BusinessProfile, Delivery, Extra, Forward, GroupInfo, Header, MediaInfo, MediaKind,
    ProfileInfo, Rich, Vote, index_text,
    query::{Kind, SearchFilter, means_me},
    rich::flags,
    search_key,
};

/// Migrations for the history archive, in order. Never edit a released step.
pub(crate) const STEPS: &[&str] = &[
    "CREATE TABLE chats (
        jid TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        is_group INTEGER NOT NULL DEFAULT 0,
        unread INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE messages (
        id INTEGER PRIMARY KEY,
        chat TEXT NOT NULL REFERENCES chats(jid),
        remote_id TEXT NOT NULL,
        sender TEXT NOT NULL,
        sender_name TEXT NOT NULL DEFAULT '',
        from_me INTEGER NOT NULL,
        text TEXT NOT NULL,
        search TEXT NOT NULL,
        ts INTEGER NOT NULL,
        delivery INTEGER NOT NULL,
        quote TEXT,
        UNIQUE (chat, remote_id)
    ) STRICT;
    CREATE INDEX messages_by_chat ON messages (chat, id);
    CREATE VIRTUAL TABLE messages_fts USING fts5(search, content='messages', content_rowid='id');
    CREATE TRIGGER messages_ai AFTER INSERT ON messages BEGIN
        INSERT INTO messages_fts (rowid, search) VALUES (new.id, new.search);
    END;
    CREATE TRIGGER messages_ad AFTER DELETE ON messages BEGIN
        INSERT INTO messages_fts (messages_fts, rowid, search) VALUES ('delete', old.id, old.search);
    END;
    CREATE TRIGGER messages_au AFTER UPDATE OF search ON messages BEGIN
        INSERT INTO messages_fts (messages_fts, rowid, search) VALUES ('delete', old.id, old.search);
        INSERT INTO messages_fts (rowid, search) VALUES (new.id, new.search);
    END;",
    "ALTER TABLE messages ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE messages ADD COLUMN seen INTEGER NOT NULL DEFAULT 0;
     CREATE INDEX messages_pending ON messages (delivery) WHERE from_me = 1;",
    "CREATE TABLE contacts (jid TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '') STRICT;
     CREATE TABLE members (
        chat TEXT NOT NULL,
        jid TEXT NOT NULL,
        role TEXT NOT NULL DEFAULT 'member',
        PRIMARY KEY (chat, jid)
     ) STRICT;
     CREATE TABLE ui_state (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;
     ALTER TABLE messages ADD COLUMN edited INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE messages ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE messages ADD COLUMN view_once INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE messages ADD COLUMN expires_at INTEGER;
     CREATE INDEX messages_by_time ON messages (chat, ts, id);
     CREATE INDEX messages_expiring ON messages (expires_at) WHERE expires_at IS NOT NULL;",
    // A trigram index finds substrings, so `كتاب` matches `الكتاب`. Queries
    // shorter than three characters fall back to word-prefix matching.
    "DROP TRIGGER messages_ai;
     DROP TRIGGER messages_ad;
     DROP TRIGGER messages_au;
     DROP TABLE messages_fts;
     CREATE VIRTUAL TABLE messages_tri USING fts5(search, content='messages', content_rowid='id', tokenize='trigram');
     CREATE TRIGGER messages_ai AFTER INSERT ON messages BEGIN
         INSERT INTO messages_tri (rowid, search) VALUES (new.id, new.search);
     END;
     CREATE TRIGGER messages_ad AFTER DELETE ON messages BEGIN
         INSERT INTO messages_tri (messages_tri, rowid, search) VALUES ('delete', old.id, old.search);
     END;
     CREATE TRIGGER messages_au AFTER UPDATE OF search ON messages BEGIN
         INSERT INTO messages_tri (messages_tri, rowid, search) VALUES ('delete', old.id, old.search);
         INSERT INTO messages_tri (rowid, search) VALUES (new.id, new.search);
     END;
     INSERT INTO messages_tri (messages_tri) VALUES ('rebuild');",
    "CREATE TABLE reactions (
        message INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        sender TEXT NOT NULL,
        sender_name TEXT NOT NULL DEFAULT '',
        emoji TEXT NOT NULL,
        ts INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (message, sender)
     ) STRICT;",
    // Names, aliases and chat state that WhatsApp syncs between devices.
    "CREATE TABLE aliases (lid TEXT PRIMARY KEY, pn TEXT NOT NULL) STRICT;
     CREATE INDEX aliases_by_pn ON aliases (pn);
     ALTER TABLE contacts ADD COLUMN push_name TEXT NOT NULL DEFAULT '';
     ALTER TABLE chats ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE chats ADD COLUMN pinned_at INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE chats ADD COLUMN muted_until INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE chats ADD COLUMN marked_unread INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE messages ADD COLUMN starred INTEGER NOT NULL DEFAULT 0;
     CREATE INDEX messages_starred ON messages (ts) WHERE starred = 1;
     CREATE INDEX members_by_jid ON members (jid);",
    // Media details stay on the message row, so every query returns them.
    // The file itself lives in the media cache.
    "ALTER TABLE messages ADD COLUMN media_kind TEXT;
     ALTER TABLE messages ADD COLUMN media_mime TEXT;
     ALTER TABLE messages ADD COLUMN media_size INTEGER;
     ALTER TABLE messages ADD COLUMN media_name TEXT;
     ALTER TABLE messages ADD COLUMN media_seconds INTEGER;
     ALTER TABLE messages ADD COLUMN media_width INTEGER;
     ALTER TABLE messages ADD COLUMN media_height INTEGER;
     ALTER TABLE messages ADD COLUMN media_thumb BLOB;
     ALTER TABLE messages ADD COLUMN media_handle TEXT;",
    // Small profile pictures by address. `checked` is when WhatsApp last
    // answered for the address, so lookups repeat at most once a day. A row
    // without bytes means the address has no picture Sup may show.
    "CREATE TABLE pictures (
        jid TEXT PRIMARY KEY,
        picture_id TEXT NOT NULL DEFAULT '',
        bytes BLOB,
        checked INTEGER NOT NULL
    ) STRICT;",
    // Profiles the user opened: the about text, username and business
    // details, plus the full-size picture. `checked` is when WhatsApp last
    // answered, so lookups repeat at most once a day. Group details come
    // with group metadata. Lists hold one item per line.
    "CREATE TABLE profiles (
        jid TEXT PRIMARY KEY,
        about TEXT,
        about_at INTEGER,
        username TEXT,
        verified_name TEXT,
        is_business INTEGER NOT NULL DEFAULT 0,
        business_description TEXT NOT NULL DEFAULT '',
        business_category TEXT NOT NULL DEFAULT '',
        business_websites TEXT NOT NULL DEFAULT '',
        business_email TEXT NOT NULL DEFAULT '',
        business_address TEXT NOT NULL DEFAULT '',
        business_hours TEXT NOT NULL DEFAULT '',
        blocked INTEGER NOT NULL DEFAULT 0,
        checked INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE full_pictures (
        jid TEXT PRIMARY KEY,
        picture_id TEXT NOT NULL DEFAULT '',
        bytes BLOB,
        checked INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE group_info (
        jid TEXT PRIMARY KEY,
        description TEXT NOT NULL DEFAULT '',
        creator TEXT NOT NULL DEFAULT '',
        created INTEGER NOT NULL DEFAULT 0
    ) STRICT;",
    // Structured content: locations, contacts, polls, link previews,
    // cards, notices and calls, in `rich` with its small image apart.
    // `flags` holds forward labels and GIF and animated sticker marks.
    // Poll votes keep one row per voter, like reactions.
    "ALTER TABLE messages ADD COLUMN rich TEXT;
     ALTER TABLE messages ADD COLUMN rich_thumb BLOB;
     ALTER TABLE messages ADD COLUMN header TEXT;
     ALTER TABLE messages ADD COLUMN flags INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE messages ADD COLUMN media_pages INTEGER;
     ALTER TABLE messages ADD COLUMN pinned_at INTEGER NOT NULL DEFAULT 0;
     CREATE INDEX messages_pinned ON messages (chat, pinned_at) WHERE pinned_at > 0;
     CREATE TABLE poll_votes (
        message INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        voter TEXT NOT NULL,
        options TEXT NOT NULL,
        ts INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (message, voter)
     ) STRICT;",
    // Stills Sup made on this PC: a video's frame or a document's first
    // page, as a small JPEG. They show on the next start without the file.
    "CREATE TABLE stills (
        message INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
        jpeg BLOB NOT NULL
     ) STRICT;",
    // Home page statistics read recent days across every chat.
    "CREATE INDEX messages_by_ts ON messages (ts);",
    // Deleted, revoked and expired text leaves the search index for good.
    // Without secure-delete, FTS5 only marks entries deleted and keeps
    // their tokens until a merge. The rebuild drops tokens marked before.
    "INSERT INTO messages_tri (messages_tri, rank) VALUES ('secure-delete', 1);
     INSERT INTO messages_tri (messages_tri) VALUES ('rebuild');",
];

/// The largest still the archive keeps. A 640 px JPEG is far smaller.
pub const MAX_STILL: usize = 256 * 1024;

/// WhatsApp allows three pinned chats.
pub const MAX_PINNED: usize = 3;

/// The sender key for our own reactions and votes.
pub const ME: &str = sup_core::ME;

/// Text kept for content Sup must not store, such as view-once media.
pub const VIEW_ONCE_TEXT: &str = "View-once message. Open it on your phone.";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatRecord {
    pub jid: String,
    /// The display name, resolved when read. See [`crate::names`].
    pub name: String,
    pub is_group: bool,
    pub unread: u32,
    pub updated_at: i64,
    pub archived: bool,
    /// When the chat was pinned, in Unix milliseconds. 0 when not pinned.
    pub pinned_at: i64,
    /// 0 when not muted, -1 until changed, otherwise the end in Unix
    /// milliseconds.
    pub muted_until: i64,
    pub marked_unread: bool,
}

impl ChatRecord {
    pub fn muted(&self, now: i64) -> bool {
        self.muted_until == -1 || self.muted_until > now
    }
}

#[derive(Clone, Debug, Default)]
pub struct NewMessage<'a> {
    pub chat: &'a str,
    pub remote_id: &'a str,
    pub sender: &'a str,
    pub sender_name: &'a str,
    pub from_me: bool,
    pub text: &'a str,
    pub ts: i64,
    pub delivery: Delivery,
    pub quote: Option<&'a str>,
    /// Disappearing messages: when to delete, in Unix milliseconds.
    pub expires_at: Option<i64>,
    /// View-once content is never stored. Only a notice is kept.
    pub view_once: bool,
    /// Photo, video, audio, document or sticker details. `text` is the caption.
    pub media: Option<&'a MediaInfo>,
    /// Structured content, forward labels and headers.
    pub extra: Option<&'a Extra>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub jid: String,
    pub name: String,
    pub role: String,
    /// In the address book, under either form of the address.
    pub saved: bool,
}

/// A cached profile. `checked` is 0 when WhatsApp never answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredProfile {
    pub info: ProfileInfo,
    /// Blocked from Sup. Blocks made on the phone are not known.
    pub blocked: bool,
    /// When WhatsApp last answered, in Unix milliseconds.
    pub checked: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredMessage {
    pub id: i64,
    pub chat: String,
    pub remote_id: String,
    pub sender: String,
    pub sender_name: String,
    pub from_me: bool,
    pub text: String,
    pub ts: i64,
    pub delivery: Delivery,
    pub quote: Option<String>,
    pub attempts: u32,
    pub edited: bool,
    pub deleted: bool,
    pub view_once: bool,
    pub expires_at: Option<i64>,
    pub starred: bool,
    /// One reaction per sender, oldest first.
    pub reactions: Vec<StoredReaction>,
    pub media: Option<MediaInfo>,
    pub extra: Extra,
    /// Poll votes, one per voter, oldest first. Voter names are addresses
    /// or [`ME`].
    pub votes: Vec<Vote>,
    /// When someone pinned it for the chat, in Unix milliseconds. 0 when
    /// not pinned.
    pub pinned_at: i64,
    /// The message `quote` points to, when the archive has it. The UI uses
    /// it when the quoted message is not loaded.
    pub quoted: Option<QuotedPreview>,
    /// People the text mentions as `@123`, resolved when read: the digits,
    /// a display name and the phone-number address when known.
    pub mentions: Vec<Mention>,
}

/// A `@123` mention resolved to a person.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mention {
    pub digits: String,
    pub name: String,
    /// The address the digits stand for: a LID or a phone number.
    pub jid: String,
    /// The phone-number address, when known. The UI compares it with the
    /// account to show "@You".
    pub pn: String,
}

/// The digits of `@123` mentions, as WhatsApp writes them: an `@` at the
/// start or after a space or punctuation, then 5 to 20 digits.
fn mention_digits(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(rel) = text[i..].find('@') {
        let at = i + rel;
        let starts = at == 0 || {
            let before = text[..at].chars().next_back().unwrap_or(' ');
            before.is_whitespace() || (before.is_ascii_punctuation() && before != '@')
        };
        let mut end = at + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let ends = text[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '@');
        if starts
            && ends
            && (5..=20).contains(&(end - at - 1))
            && !out.contains(&&text[at + 1..end])
        {
            out.push(&text[at + 1..end]);
        }
        i = end.max(at + 1);
    }
    out
}

/// Resolve one mention. WhatsApp mentions by LID in LID groups and by phone
/// number elsewhere; both forms are tried.
fn resolve_mention(digits: &str, names: &Names) -> Option<Mention> {
    [format!("{digits}@lid"), format!("{digits}@s.whatsapp.net")]
        .into_iter()
        .map(|jid| {
            let name = names.person(&jid, "");
            let pn = names.pn(&jid).unwrap_or_default().to_owned();
            (jid, name, pn)
        })
        // Only a known person counts: a LID with a known number, or a
        // number with a name. Bare digits could be either form, so a
        // guess would show a wrong phone number.
        .find(|(jid, name, pn)| {
            name != crate::names::UNKNOWN
                && (names.book(jid).is_some()
                    || names.push(jid).is_some()
                    || (jid.ends_with("@lid") && !pn.is_empty()))
        })
        .map(|(jid, name, pn)| Mention {
            digits: digits.to_owned(),
            name,
            jid,
            pn,
        })
}

/// A short copy of a quoted message, resolved when read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotedPreview {
    pub sender: String,
    pub sender_name: String,
    pub from_me: bool,
    /// The first line of its text, or a label such as `Photo`.
    pub excerpt: String,
}

/// A cached profile picture.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredPicture {
    /// WhatsApp's ID for the picture. Empty when there is none.
    pub id: String,
    pub bytes: Option<Vec<u8>>,
    /// When WhatsApp last answered for this address, in Unix milliseconds.
    pub checked: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredReaction {
    /// [`ME`] for our own reaction.
    pub sender: String,
    pub sender_name: String,
    pub emoji: String,
}

// Short-lived return value; boxing the stored message would only add an allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq)]
pub enum Inserted {
    New(StoredMessage),
    /// The message was already stored. Repeated deliveries land here.
    Duplicate(i64),
}

fn rank(d: Delivery) -> i64 {
    match d {
        Delivery::None => 0,
        Delivery::Pending => 1,
        Delivery::Sent => 2,
        Delivery::Delivered => 3,
        Delivery::Read => 4,
        Delivery::Failed => 5,
    }
}

fn delivery(rank: i64) -> Delivery {
    match rank {
        1 => Delivery::Pending,
        2 => Delivery::Sent,
        3 => Delivery::Delivered,
        4 => Delivery::Read,
        5 => Delivery::Failed,
        _ => Delivery::None,
    }
}

const COLUMNS: &str = "id, chat, remote_id, sender, sender_name, from_me, text, ts, delivery, quote, attempts, edited, deleted, view_once, expires_at, starred, media_kind, media_mime, media_size, media_name, media_seconds, media_width, media_height, media_thumb, media_handle, rich, rich_thumb, header, flags, media_pages, pinned_at";

/// What the search index holds for a message: its text, a file name and
/// the words of structured content, such as a place or a poll question.
fn searchable(text: &str, media: Option<&MediaInfo>, extra: Option<&Extra>) -> String {
    let words = extra
        .and_then(|e| e.rich.as_ref())
        .map(rich_words)
        .unwrap_or_default();
    let name = media.map(|m| m.file_name.as_str()).unwrap_or_default();
    name_search(text, Some(&format!("{name} {words}")))
}

/// Searchable words of structured content. Notices name people by phone
/// number here; display names resolve when read.
fn rich_words(rich: &Rich) -> String {
    match rich {
        Rich::Location(l) => format!("{} {}", l.name, l.address),
        Rich::Contacts(cards) => cards
            .iter()
            .flat_map(|c| {
                std::iter::once(c.name.clone()).chain(c.phones.iter().map(|p| p.number.clone()))
            })
            .collect::<Vec<_>>()
            .join(" "),
        Rich::Poll(p) => format!("{} {}", p.question, p.options.join(" ")),
        Rich::Link(l) => format!("{} {} {}", l.title, l.description, l.url),
        Rich::Card(c) => format!(
            "{} {} {} {}",
            c.title,
            c.body,
            c.footer,
            c.options.join(" ")
        ),
        Rich::Notice(n) => n.text(&crate::names::fallback),
        Rich::Call(c) => c.text(false),
        Rich::Unsupported(kind) => kind.clone(),
    }
}

fn name_search(text: &str, name: Option<&str>) -> String {
    match name.filter(|n| !n.is_empty()) {
        Some(name) => index_text(&format!("{text} {name}")),
        None => index_text(text),
    }
}

/// A media kind an earlier build used for GIFs. Read as a video.
const GIF: &str = "gif";

fn media(r: &Row) -> rusqlite::Result<Option<MediaInfo>> {
    let Some(kind) = r.get::<_, Option<String>>(16)? else {
        return Ok(None);
    };
    let bits: i64 = r.get(28)?;
    let number =
        |i: usize| -> rusqlite::Result<i64> { Ok(r.get::<_, Option<i64>>(i)?.unwrap_or_default()) };
    // GIFs carry a flag. A kind name of `gif` is read as one too.
    let gif = kind == GIF || bits & flags::GIF != 0;
    Ok(Some(MediaInfo {
        kind: if kind == GIF {
            MediaKind::Video
        } else {
            MediaKind::parse(&kind).unwrap_or(MediaKind::Document)
        },
        gif,
        mime: r.get::<_, Option<String>>(17)?.unwrap_or_default(),
        size: number(18)?.max(0) as u64,
        file_name: r.get::<_, Option<String>>(19)?.unwrap_or_default(),
        duration: number(20)?.clamp(0, u32::MAX as i64) as u32,
        width: number(21)?.clamp(0, u32::MAX as i64) as u32,
        height: number(22)?.clamp(0, u32::MAX as i64) as u32,
        thumbnail: r.get::<_, Option<Vec<u8>>>(23)?.unwrap_or_default(),
        handle: r.get::<_, Option<String>>(24)?.unwrap_or_default(),
        animated: bits & flags::ANIMATED != 0,
        pages: number(29)?.clamp(0, u32::MAX as i64) as u32,
        waveform: Vec::new(),
    })
    .map(|mut m| {
        // Voice notes carry no thumbnail, so the column holds their
        // waveform. See `stored_thumb`.
        if matches!(m.kind, MediaKind::Voice | MediaKind::Audio) {
            m.waveform = std::mem::take(&mut m.thumbnail);
        }
        m
    }))
}

/// What the `media_thumb` column holds: the small preview, or a voice
/// note's waveform.
fn stored_thumb(m: &MediaInfo) -> Option<&Vec<u8>> {
    let bytes = if matches!(m.kind, MediaKind::Voice | MediaKind::Audio) {
        &m.waveform
    } else {
        &m.thumbnail
    };
    (!bytes.is_empty()).then_some(bytes)
}

fn extra(r: &Row) -> rusqlite::Result<Extra> {
    let mut rich = r
        .get::<_, Option<String>>(25)?
        .and_then(|t| Rich::decode(&t));
    if let (Some(rich), Some(thumb)) = (rich.as_mut(), r.get::<_, Option<Vec<u8>>>(26)?) {
        rich.set_thumbnail(thumb);
    }
    let bits: i64 = r.get(28)?;
    Ok(Extra {
        rich,
        forward: if bits & flags::FORWARDED_MANY != 0 {
            Forward::Many
        } else if bits & flags::FORWARDED != 0 {
            Forward::Once
        } else {
            Forward::None
        },
        header: r
            .get::<_, Option<String>>(27)?
            .and_then(|t| Header::decode(&t)),
    })
}

fn message(r: &Row) -> rusqlite::Result<StoredMessage> {
    Ok(StoredMessage {
        id: r.get(0)?,
        chat: r.get(1)?,
        remote_id: r.get(2)?,
        sender: r.get(3)?,
        sender_name: r.get(4)?,
        from_me: r.get(5)?,
        text: r.get(6)?,
        ts: r.get(7)?,
        delivery: delivery(r.get(8)?),
        quote: r.get(9)?,
        attempts: r.get(10)?,
        edited: r.get(11)?,
        deleted: r.get(12)?,
        view_once: r.get(13)?,
        expires_at: r.get(14)?,
        starred: r.get(15)?,
        reactions: vec![],
        media: media(r)?,
        extra: extra(r)?,
        votes: vec![],
        pinned_at: r.get(30)?,
        quoted: None,
        mentions: vec![],
    })
}

const CHAT_COLUMNS: &str =
    "jid, name, is_group, unread, updated_at, archived, pinned_at, muted_until, marked_unread";

fn chat_record(r: &Row) -> rusqlite::Result<ChatRecord> {
    Ok(ChatRecord {
        jid: r.get(0)?,
        name: r.get(1)?,
        is_group: r.get(2)?,
        unread: r.get(3)?,
        updated_at: r.get(4)?,
        archived: r.get(5)?,
        pinned_at: r.get(6)?,
        muted_until: r.get(7)?,
        marked_unread: r.get(8)?,
    })
}

/// Store structured content, forward labels and the header.
fn set_extra(conn: &Connection, id: i64, extra: Option<&Extra>) -> rusqlite::Result<()> {
    let Some(e) = extra.filter(|e| !e.is_empty()) else {
        return Ok(());
    };
    let forward = match e.forward {
        Forward::None => 0,
        Forward::Once => flags::FORWARDED,
        Forward::Many => flags::FORWARDED | flags::FORWARDED_MANY,
    };
    let thumb = e
        .rich
        .as_ref()
        .map(Rich::thumbnail)
        .filter(|t| !t.is_empty());
    conn.execute(
        "UPDATE messages SET rich = ?2, rich_thumb = ?3, header = ?4,
             flags = (flags & ~?6) | ?5
         WHERE id = ?1",
        params![
            id,
            e.rich.as_ref().map(Rich::encode),
            thumb,
            e.header.as_ref().map(Header::encode),
            forward,
            flags::FORWARDED | flags::FORWARDED_MANY
        ],
    )?;
    Ok(())
}

fn set_media(conn: &Connection, id: i64, media: Option<&MediaInfo>) -> rusqlite::Result<()> {
    let Some(m) = media else { return Ok(()) };
    let bits = if m.gif { flags::GIF } else { 0 } | if m.animated { flags::ANIMATED } else { 0 };
    conn.execute(
        "UPDATE messages SET media_kind = ?2, media_mime = ?3, media_size = ?4, media_name = ?5,
             media_seconds = ?6, media_width = ?7, media_height = ?8, media_thumb = ?9,
             media_handle = ?10, media_pages = ?11, flags = (flags & ~?13) | ?12
         WHERE id = ?1",
        params![
            id,
            m.kind.as_str(),
            m.mime,
            m.size as i64,
            m.file_name,
            m.duration,
            m.width,
            m.height,
            stored_thumb(m),
            m.handle,
            (m.pages > 0).then_some(m.pages),
            bits,
            flags::GIF | flags::ANIMATED
        ],
    )?;
    Ok(())
}

/// Recompute the search column with the current folding rules. The update
/// trigger refreshes the index.
fn reindex(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    let rows: Vec<(i64, String, String, Option<String>)> = tx
        .prepare("SELECT id, text, coalesce(media_name, ''), rich FROM messages WHERE deleted = 0 AND view_once = 0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, text, name, rich) in rows {
        let words = rich
            .and_then(|t| Rich::decode(&t))
            .map(|r| rich_words(&r))
            .unwrap_or_default();
        let search = name_search(&text, Some(&format!("{name} {words}")));
        tx.execute(
            "UPDATE messages SET search = ?2 WHERE id = ?1",
            params![id, search],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// `sup_fold(text)` folds text as search does, so names compare the way
/// queries are typed: case, Arabic variants and digits aside.
fn add_functions(conn: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "sup_fold",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let text: Option<String> = ctx.get(0)?;
            Ok(search_key(text.as_deref().unwrap_or("")))
        },
    )?;
    Ok(())
}

/// Escape LIKE wildcards with `!`, so `%` in a query is plain text.
/// Poll options as stored: one per line. Option names never hold a line
/// break in WhatsApp; any that do lose it.
fn join_options(options: &[String]) -> String {
    options
        .iter()
        .map(|o| o.replace(['\n', '\r'], " "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn split_options(text: &str) -> Vec<String> {
    if text.is_empty() {
        vec![]
    } else {
        text.split('\n').map(str::to_owned).collect()
    }
}

fn like(w: &str) -> String {
    w.replace('!', "!!").replace('%', "!%").replace('_', "!_")
}

/// The message archive. One writer and a few readers, each keyed when it
/// opens, before migrations run.
pub struct Archive {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next: AtomicUsize,
    /// Names and aliases in memory. Cleared when either changes.
    names: Mutex<Option<Arc<Names>>>,
}

impl Archive {
    pub fn open(path: &Path, key: &Key, readers: usize) -> Result<Self> {
        let mut writer = open_keyed(path, key)?;
        add_functions(&writer)?;
        let before: u32 = writer.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        migrate(&mut writer, STEPS)?;
        if before > 0 && before < 4 {
            reindex(&mut writer)?;
        }
        let readers = (0..readers)
            .map(|_| {
                let conn = open_keyed(path, key)?;
                add_functions(&conn)?;
                Ok(Mutex::new(conn))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            writer: Mutex::new(writer),
            readers,
            next: AtomicUsize::new(0),
            names: Mutex::new(None),
        })
    }

    pub fn version(&self) -> Result<u32> {
        Ok(self
            .write()
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    fn write(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.writer.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        if self.readers.is_empty() {
            return Ok(f(&self.write())?);
        }
        let i = self.next.fetch_add(1, Ordering::Relaxed) % self.readers.len();
        let conn = self.readers[i].lock().unwrap_or_else(|e| e.into_inner());
        Ok(f(&conn)?)
    }

    /// Create a chat, or rename it when a name is known.
    pub fn upsert_chat(&self, jid: &str, name: &str, is_group: bool) -> Result<()> {
        self.write().execute(
            "INSERT INTO chats (jid, name, is_group) VALUES (?1, ?2, ?3)
             ON CONFLICT(jid) DO UPDATE SET
                 name = CASE WHEN excluded.name = '' THEN chats.name ELSE excluded.name END",
            params![jid, name, is_group],
        )?;
        Ok(())
    }

    /// Chats with display names, pinned first, then by latest activity.
    pub fn chats(&self) -> Result<Vec<ChatRecord>> {
        let names = self.names()?;
        let mut chats: Vec<ChatRecord> = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {CHAT_COLUMNS} FROM chats WHERE updated_at >= 0
                 ORDER BY pinned_at DESC, updated_at DESC, jid"
            ))?
            .query_map([], chat_record)?
            .collect()
        })?;
        for chat in &mut chats {
            chat.name = names.chat(&chat.jid, &chat.name);
        }
        Ok(chats)
    }

    pub fn chat(&self, jid: &str) -> Result<Option<ChatRecord>> {
        let found = self.read(|c| {
            c.query_row(
                &format!("SELECT {CHAT_COLUMNS} FROM chats WHERE jid = ?1"),
                [jid],
                chat_record,
            )
            .optional()
        })?;
        let names = self.names()?;
        Ok(found.map(|mut chat| {
            chat.name = names.chat(&chat.jid, &chat.name);
            chat
        }))
    }

    /// Store a message once. The chat must exist.
    pub fn insert(&self, m: &NewMessage) -> Result<Inserted> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2",
                params![m.chat, m.remote_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            return Ok(Inserted::Duplicate(id));
        }
        tx.execute(
            "INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, quote, seen, expires_at, view_once)
             VALUES (?1, ?2, ?3, ?10, ?4, ?5, ?6, ?7, ?8, ?9, ?4, ?11, ?12)",
            params![
                m.chat,
                m.remote_id,
                m.sender,
                m.from_me,
                if m.view_once { VIEW_ONCE_TEXT } else { m.text },
                if m.view_once {
                    String::new()
                } else {
                    searchable(m.text, m.media, m.extra)
                },
                m.ts,
                rank(m.delivery),
                m.quote,
                m.sender_name,
                m.expires_at,
                m.view_once
            ],
        )?;
        let id = tx.last_insert_rowid();
        if !m.view_once {
            set_media(&tx, id, m.media)?;
            set_extra(&tx, id, m.extra)?;
        }
        tx.execute(
            "UPDATE chats SET updated_at = max(updated_at, ?2), unread = unread + ?3 WHERE jid = ?1",
            params![m.chat, m.ts, !m.from_me as i64],
        )?;
        let stored = tx.query_row(
            &format!("SELECT {COLUMNS} FROM messages WHERE id = ?1"),
            [id],
            message,
        )?;
        tx.commit()?;
        drop(conn);
        let mut rows = [stored];
        self.name_rows(&mut rows)?;
        let [stored] = rows;
        Ok(Inserted::New(stored))
    }

    /// A page of a chat in time order, oldest first, ending before the
    /// message `before` when given. History can arrive out of order, so
    /// pages follow timestamps, not arrival.
    pub fn messages(
        &self,
        chat: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        let mut rows = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE chat = ?1 AND (?2 IS NULL OR (ts, id) <
                     (SELECT ts, id FROM messages WHERE id = ?2))
                 ORDER BY ts DESC, id DESC LIMIT ?3"
            ))?
            .query_map(params![chat, before, limit as i64], message)?
            .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.reverse();
        self.attach_reactions(&mut rows)?;
        self.name_rows(&mut rows)?;
        Ok(rows)
    }

    /// Replace stored sender names with display names: the address book
    /// first, then push names, then phone numbers.
    fn name_rows(&self, rows: &mut [StoredMessage]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let names = self.names()?;
        self.resolve_quotes(rows, &names)?;
        for m in rows
            .iter_mut()
            .filter(|m| !m.deleted && m.text.contains('@'))
        {
            m.mentions = mention_digits(&m.text)
                .into_iter()
                .filter_map(|d| resolve_mention(d, &names))
                .collect();
        }
        for m in rows {
            if !m.from_me {
                m.sender_name = names.person(&m.sender, &m.sender_name);
            }
            match &m.extra.rich {
                Some(Rich::Notice(n)) if !m.deleted => {
                    m.text = n.text(&|jid| names.person(jid, ""));
                }
                Some(Rich::Call(c)) if !m.deleted => m.text = c.text(m.from_me),
                _ => {}
            }
            for r in &mut m.reactions {
                if r.sender != ME {
                    r.sender_name = names.person(&r.sender, &r.sender_name);
                }
            }
        }
        Ok(())
    }

    /// Find the messages that rows quote, so a quote reads well even when
    /// its message is far above what the UI loaded.
    fn resolve_quotes(&self, rows: &mut [StoredMessage], names: &Names) -> Result<()> {
        if rows.iter().all(|m| m.quote.is_none()) {
            return Ok(());
        }
        self.read(|c| {
            let mut find = c.prepare_cached(
                "SELECT sender, sender_name, from_me, text, media_kind, deleted
                 FROM messages WHERE chat = ?1 AND remote_id = ?2",
            )?;
            for m in rows.iter_mut() {
                let Some(q) = m.quote.as_deref() else {
                    continue;
                };
                m.quoted = find
                    .query_row(params![m.chat, q], |r| {
                        let (sender, name, from_me): (String, String, bool) =
                            (r.get(0)?, r.get(1)?, r.get(2)?);
                        let text: String = r.get(3)?;
                        let kind: Option<String> = r.get(4)?;
                        let deleted: bool = r.get(5)?;
                        let line = text.lines().next().unwrap_or_default().trim();
                        let excerpt = if deleted {
                            "This message was deleted".to_owned()
                        } else if !line.is_empty() {
                            line.chars().take(90).collect()
                        } else {
                            kind.as_deref()
                                .and_then(MediaKind::parse)
                                .map(|k| k.label().to_owned())
                                .unwrap_or_else(|| {
                                    if kind.as_deref() == Some("gif") {
                                        "GIF".into()
                                    } else {
                                        "Message".into()
                                    }
                                })
                        };
                        Ok(QuotedPreview {
                            sender_name: if from_me {
                                String::new()
                            } else {
                                names.person(&sender, &name)
                            },
                            sender,
                            from_me,
                            excerpt,
                        })
                    })
                    .optional()?;
            }
            Ok(())
        })
    }

    /// Names and aliases, loaded once and kept until either changes.
    pub fn names(&self) -> Result<Arc<Names>> {
        let mut cached = self.names.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(names) = &*cached {
            return Ok(names.clone());
        }
        let mut names = Names::default();
        self.read(|c| {
            let mut contacts = c.prepare_cached("SELECT jid, name, push_name FROM contacts")?;
            let mut rows = contacts.query([])?;
            while let Some(r) = rows.next()? {
                let jid: String = r.get(0)?;
                names.set_book(&jid, &r.get::<_, String>(1)?);
                names.set_push(&jid, &r.get::<_, String>(2)?);
            }
            let mut aliases = c.prepare_cached("SELECT lid, pn FROM aliases")?;
            let mut rows = aliases.query([])?;
            while let Some(r) = rows.next()? {
                names.alias(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
            }
            Ok(())
        })?;
        let names = Arc::new(names);
        *cached = Some(names.clone());
        Ok(names)
    }

    fn forget_names(&self) {
        *self.names.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn attach_reactions(&self, rows: &mut [StoredMessage]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let (lo, hi) = rows.iter().fold((i64::MAX, i64::MIN), |(lo, hi), m| {
            (lo.min(m.id), hi.max(m.id))
        });
        let found: Vec<(i64, StoredReaction)> = self.read(|c| {
            c.prepare_cached(
                "SELECT message, sender, sender_name, emoji FROM reactions
                 WHERE message BETWEEN ?1 AND ?2 ORDER BY ts, rowid",
            )?
            .query_map(params![lo, hi], |r| {
                Ok((
                    r.get(0)?,
                    StoredReaction {
                        sender: r.get(1)?,
                        sender_name: r.get(2)?,
                        emoji: r.get(3)?,
                    },
                ))
            })?
            .collect()
        })?;
        for (id, reaction) in found {
            if let Some(m) = rows.iter_mut().find(|m| m.id == id) {
                m.reactions.push(reaction);
            }
        }
        if !rows
            .iter()
            .any(|m| matches!(m.extra.rich, Some(Rich::Poll(_))))
        {
            return Ok(());
        }
        let votes: Vec<(i64, Vote)> = self.read(|c| {
            c.prepare_cached(
                "SELECT message, voter, options FROM poll_votes
                 WHERE message BETWEEN ?1 AND ?2 ORDER BY ts, rowid",
            )?
            .query_map(params![lo, hi], |r| {
                Ok((
                    r.get(0)?,
                    Vote {
                        voter: r.get(1)?,
                        options: split_options(&r.get::<_, String>(2)?),
                    },
                ))
            })?
            .collect()
        })?;
        for (id, vote) in votes {
            if let Some(m) = rows.iter_mut().find(|m| m.id == id) {
                m.votes.push(vote);
            }
        }
        Ok(())
    }

    /// Store `voter`'s choice in poll `remote_id`. It replaces an older
    /// vote; an empty list withdraws it. A vote older than the stored one
    /// is ignored. Returns the poll with its votes.
    pub fn set_vote(
        &self,
        chat: &str,
        remote_id: &str,
        voter: &str,
        options: &[String],
        ts: i64,
    ) -> Result<Option<StoredMessage>> {
        let Some(m) = self
            .find(chat, remote_id)?
            .filter(|m| matches!(m.extra.rich, Some(Rich::Poll(_))))
        else {
            return Ok(None);
        };
        let conn = self.write();
        let newer: Option<i64> = conn
            .query_row(
                "SELECT ts FROM poll_votes WHERE message = ?1 AND voter = ?2",
                params![m.id, voter],
                |r| r.get(0),
            )
            .optional()?;
        if newer.is_some_and(|t| t > ts) {
            return Ok(None);
        }
        if options.is_empty() {
            conn.execute(
                "DELETE FROM poll_votes WHERE message = ?1 AND voter = ?2",
                params![m.id, voter],
            )?;
        } else {
            conn.execute(
                "INSERT INTO poll_votes (message, voter, options, ts) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (message, voter) DO UPDATE SET options = excluded.options, ts = excluded.ts",
                params![m.id, voter, join_options(options), ts],
            )?;
        }
        drop(conn);
        self.get(m.id)
    }

    /// Pin or unpin a message for the chat. Returns it when it changed.
    pub fn pin_message(
        &self,
        chat: &str,
        remote_id: &str,
        pinned: bool,
        ts: i64,
    ) -> Result<Option<StoredMessage>> {
        let changed = self.write().execute(
            "UPDATE messages SET pinned_at = ?3
             WHERE chat = ?1 AND remote_id = ?2 AND deleted = 0 AND pinned_at != ?3",
            params![chat, remote_id, if pinned { ts.max(1) } else { 0 }],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.find(chat, remote_id)
    }

    /// Pinned messages of a chat, newest pin first.
    pub fn pinned_messages(&self, chat: &str) -> Result<Vec<StoredMessage>> {
        let mut rows = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE chat = ?1 AND pinned_at > 0
                 ORDER BY pinned_at DESC LIMIT 3"
            ))?
            .query_map([chat], message)?
            .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        self.name_rows(&mut rows)?;
        Ok(rows)
    }

    pub fn get(&self, id: i64) -> Result<Option<StoredMessage>> {
        let found = self.read(|c| {
            c.query_row(
                &format!("SELECT {COLUMNS} FROM messages WHERE id = ?1"),
                [id],
                message,
            )
            .optional()
        })?;
        let mut rows: Vec<_> = found.into_iter().collect();
        self.attach_reactions(&mut rows)?;
        self.name_rows(&mut rows)?;
        Ok(rows.pop())
    }

    /// Find any message in a chat by its protocol ID.
    pub fn find(&self, chat: &str, remote_id: &str) -> Result<Option<StoredMessage>> {
        let id: Option<i64> = self.read(|c| {
            c.query_row(
                "SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| r.get(0),
            )
            .optional()
        })?;
        match id {
            Some(id) => self.get(id),
            None => Ok(None),
        }
    }

    /// Set, replace or clear (empty `emoji`) one sender's reaction.
    /// Returns the message with its reactions.
    pub fn set_reaction(
        &self,
        chat: &str,
        remote_id: &str,
        sender: &str,
        sender_name: &str,
        emoji: &str,
        ts: i64,
    ) -> Result<Option<StoredMessage>> {
        let Some(m) = self.find(chat, remote_id)? else {
            return Ok(None);
        };
        let conn = self.write();
        if emoji.is_empty() {
            conn.execute(
                "DELETE FROM reactions WHERE message = ?1 AND sender = ?2",
                params![m.id, sender],
            )?;
        } else {
            conn.execute(
                "INSERT INTO reactions (message, sender, sender_name, emoji, ts) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (message, sender) DO UPDATE SET emoji = excluded.emoji, ts = excluded.ts",
                params![m.id, sender, sender_name, emoji, ts],
            )?;
        }
        drop(conn);
        self.get(m.id)
    }

    /// Replace a message's text after its author edited it.
    pub fn edit(&self, chat: &str, remote_id: &str, text: &str) -> Result<Option<StoredMessage>> {
        let conn = self.write();
        let name: Option<String> = conn
            .query_row(
                "SELECT coalesce(media_name, '') FROM messages WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| r.get(0),
            )
            .optional()?;
        let search = name_search(text, name.as_deref());
        let changed = conn.execute(
            "UPDATE messages SET text = ?3, search = ?4, edited = 1
             WHERE chat = ?1 AND remote_id = ?2 AND deleted = 0 AND view_once = 0",
            params![chat, remote_id, text, search],
        )?;
        drop(conn);
        if changed == 0 {
            return Ok(None);
        }
        self.find(chat, remote_id)
    }

    /// Delete a message from this device only.
    pub fn delete_local(&self, id: i64) -> Result<Option<StoredMessage>> {
        let found = self.get(id)?;
        if found.is_some() {
            self.write()
                .execute("DELETE FROM messages WHERE id = ?1", [id])?;
        }
        Ok(found)
    }

    pub fn by_remote(&self, remote_id: &str) -> Result<Option<StoredMessage>> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {COLUMNS} FROM messages WHERE remote_id = ?1 AND from_me = 1"),
                [remote_id],
                message,
            )
            .optional()
        })
    }

    /// Move one of our messages forward through pending, sent, delivered
    /// and read. Late or repeated receipts never move it back. Returns the
    /// message when its state changed.
    pub fn set_delivery(&self, remote_id: &str, to: Delivery) -> Result<Option<StoredMessage>> {
        let conn = self.write();
        let changed = conn.execute(
            "UPDATE messages SET delivery = ?2
             WHERE remote_id = ?1 AND from_me = 1 AND (
                 (?2 BETWEEN 1 AND 4 AND delivery < ?2) OR
                 (?2 = 2 AND delivery = 5) OR
                 (?2 = 5 AND delivery = 1))",
            params![remote_id, rank(to)],
        )?;
        drop(conn);
        if changed == 0 {
            return Ok(None);
        }
        self.by_remote(remote_id)
    }

    /// Put a failed message back in the queue.
    pub fn retry(&self, id: i64) -> Result<Option<StoredMessage>> {
        let changed = self.write().execute(
            "UPDATE messages SET delivery = 1 WHERE id = ?1 AND from_me = 1 AND delivery = 5",
            [id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get(id)
    }

    /// Our messages that still wait for the server, oldest first.
    pub fn pending(&self) -> Result<Vec<StoredMessage>> {
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE from_me = 1 AND delivery = 1 ORDER BY id"
            ))?
            .query_map([], message)?
            .collect()
        })
    }

    pub fn count_attempt(&self, id: i64) -> Result<u32> {
        let conn = self.write();
        conn.execute(
            "UPDATE messages SET attempts = attempts + 1 WHERE id = ?1",
            [id],
        )?;
        Ok(
            conn.query_row("SELECT attempts FROM messages WHERE id = ?1", [id], |r| {
                r.get(0)
            })?,
        )
    }

    /// Mark a chat read. Returns the incoming messages that were unseen, so
    /// the caller can send read receipts.
    pub fn mark_read(&self, chat: &str) -> Result<Vec<StoredMessage>> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let unseen = tx
            .prepare(&format!(
                "SELECT {COLUMNS} FROM messages WHERE chat = ?1 AND from_me = 0 AND seen = 0 ORDER BY id"
            ))?
            .query_map([chat], message)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.execute(
            "UPDATE messages SET seen = 1 WHERE chat = ?1 AND seen = 0",
            [chat],
        )?;
        tx.execute(
            "UPDATE chats SET unread = 0, marked_unread = 0 WHERE jid = ?1",
            [chat],
        )?;
        tx.commit()?;
        Ok(unseen)
    }

    /// Search folded text, newest first. Words of three or more characters
    /// match anywhere through the trigram index; shorter words match the
    /// start of a word. `chat` limits the search to one conversation.
    pub fn search_in(
        &self,
        query: &str,
        chat: Option<&str>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        self.search_filtered(
            &SearchFilter {
                text: query.into(),
                chat: chat.map(Into::into),
                ..Default::default()
            },
            None,
            limit,
        )
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<StoredMessage>> {
        self.search_in(query, None, limit)
    }

    /// Search with filters, newest first by archive order. `before` continues
    /// from the last result of the previous page. Text words match as in
    /// [`Archive::search_in`]. A filter with only a chat returns nothing.
    pub fn search_filtered(
        &self,
        f: &SearchFilter,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        use rusqlite::types::Value;
        if f.is_empty() {
            return Ok(vec![]);
        }
        let folded = index_text(&f.text);
        let words: Vec<&str> = folded.split_whitespace().collect();
        const LIKE: &str = " AND m.search LIKE ? ESCAPE '!'";
        let columns = COLUMNS
            .split(", ")
            .map(|c| format!("m.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        // Conditions every path shares. Deleted and view-once rows keep no
        // text, so filters alone must skip them too.
        let mut filters = String::from(" AND m.deleted = 0 AND m.view_once = 0");
        let mut filter_args: Vec<Value> = vec![];
        if f.starred {
            filters.push_str(" AND m.starred = 1");
        }
        if let Some(chat) = &f.chat {
            filters.push_str(" AND m.chat = ?");
            filter_args.push(chat.clone().into());
        }
        if let Some(name) = f
            .chat_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            filters.push_str(
                " AND m.chat IN (SELECT jid FROM chats WHERE sup_fold(name) LIKE ? ESCAPE '!')",
            );
            filter_args.push(format!("%{}%", like(&search_key(name))).into());
        }
        if let Some(from) = f.from.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            if means_me(from) {
                filters.push_str(" AND m.from_me = 1");
            } else {
                filters.push_str(
                    " AND m.from_me = 0 AND (sup_fold(m.sender_name) LIKE ? ESCAPE '!'
                       OR m.sender IN (SELECT jid FROM contacts WHERE sup_fold(name) LIKE ? ESCAPE '!'))",
                );
                let pattern: Value = format!("%{}%", like(&search_key(from))).into();
                filter_args.push(pattern.clone());
                filter_args.push(pattern);
            }
        }
        // Media rows carry their kind. Rows stored before media details
        // existed kept a text label such as `Photo: caption` instead.
        match f.kind {
            Some(Kind::Image) => filters.push_str(
                " AND (m.media_kind = 'photo' OR (m.media_kind IS NULL
                   AND (m.text = 'Photo' OR substr(m.text, 1, 7) = 'Photo: ')))",
            ),
            Some(Kind::Document) => filters.push_str(
                " AND (m.media_kind = 'document' OR (m.media_kind IS NULL
                   AND (m.text = 'Document' OR substr(m.text, 1, 10) = 'Document: ')))",
            ),
            Some(Kind::Voice) => filters.push_str(
                " AND (m.media_kind IN ('voice', 'audio')
                   OR (m.media_kind IS NULL AND m.text = 'Voice message'))",
            ),
            Some(Kind::Link) => filters.push_str(
                " AND (m.text LIKE '%http://%' OR m.text LIKE '%https://%' OR m.text LIKE '%www.%')",
            ),
            None => {}
        }
        if let Some(after) = f.after {
            filters.push_str(" AND m.ts >= ?");
            filter_args.push(after.into());
        }
        if let Some(end) = f.before {
            filters.push_str(" AND m.ts < ?");
            filter_args.push(end.into());
        }
        if let Some(id) = before {
            filters.push_str(" AND m.id < ?");
            filter_args.push(id.into());
        }

        let mut args: Vec<Value> = vec![];
        let long: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| w.chars().count() >= 3)
            .collect();
        let short = |w: &str| format!("% {}%", like(w));
        let mut sql;
        if f.chat.is_some() || long.is_empty() {
            // One chat is small, and short words cannot use the trigram
            // index: walk rows newest first and stop at the limit. Long
            // words match anywhere, short words at the start of a word.
            sql = format!("SELECT {columns} FROM messages m WHERE 1");
            for w in &words {
                sql.push_str(LIKE);
                args.push(
                    if w.chars().count() >= 3 {
                        format!("%{}%", like(w))
                    } else {
                        short(w)
                    }
                    .into(),
                );
            }
            sql.push_str(&filters);
            args.extend(filter_args);
            sql.push_str(" ORDER BY m.id DESC");
        } else {
            // The trigram index returns rows newest first by row ID, so the
            // limit stops the scan instead of sorting every match.
            sql = format!(
                "SELECT {columns} FROM messages_tri t JOIN messages m ON m.id = t.rowid
                 WHERE messages_tri MATCH ?"
            );
            args.push(
                long.iter()
                    .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .into(),
            );
            for w in words.iter().filter(|w| w.chars().count() < 3) {
                sql.push_str(LIKE);
                args.push(short(w).into());
            }
            sql.push_str(&filters);
            args.extend(filter_args);
            sql.push_str(" ORDER BY t.rowid DESC");
        }
        sql.push_str(&format!(" LIMIT {limit}"));
        let mut rows: Vec<StoredMessage> = self.read(|c| {
            c.prepare_cached(&sql)?
                .query_map(rusqlite::params_from_iter(args.iter()), message)?
                .collect()
        })?;
        self.name_rows(&mut rows)?;
        Ok(rows)
    }

    /// Store many messages in one transaction, as history sync and imports
    /// do. Duplicates are skipped. They count as already seen, so opening a
    /// chat never sends read receipts for old history.
    pub fn insert_many(&self, messages: &[NewMessage]) -> Result<usize> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let mut added = 0;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, quote, seen, expires_at, view_once)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?12)
                 ON CONFLICT (chat, remote_id) DO NOTHING",
            )?;
            let mut touch = tx.prepare_cached(
                "UPDATE chats SET updated_at = max(updated_at, ?2) WHERE jid = ?1",
            )?;
            for m in messages {
                let inserted = insert.execute(params![
                    m.chat,
                    m.remote_id,
                    m.sender,
                    m.sender_name,
                    m.from_me,
                    if m.view_once { VIEW_ONCE_TEXT } else { m.text },
                    if m.view_once {
                        String::new()
                    } else {
                        searchable(m.text, m.media, m.extra)
                    },
                    m.ts,
                    rank(m.delivery),
                    m.quote,
                    m.expires_at,
                    m.view_once
                ])?;
                if inserted == 1 && !m.view_once {
                    let id = tx.last_insert_rowid();
                    set_media(&tx, id, m.media)?;
                    set_extra(&tx, id, m.extra)?;
                }
                added += inserted;
                touch.execute(params![m.chat, m.ts])?;
            }
        }
        tx.commit()?;
        Ok(added)
    }

    /// Add media details to stored rows that lack them. Messages stored
    /// before Sup understood media kept only a label such as `Photo`. When
    /// WhatsApp sends one again, as history after a new link does, the row
    /// gets its details and caption. Returns the changed rows.
    pub fn backfill_media(&self, messages: &[NewMessage]) -> Result<Vec<StoredMessage>> {
        let mut changed = vec![];
        {
            let mut conn = self.write();
            let tx = conn.transaction()?;
            {
                let mut find = tx.prepare_cached(
                    "SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2
                         AND media_kind IS NULL AND deleted = 0 AND view_once = 0",
                )?;
                for m in messages
                    .iter()
                    .filter(|m| m.media.is_some() && !m.view_once)
                {
                    let Some(id) = find
                        .query_row(params![m.chat, m.remote_id], |r| r.get::<_, i64>(0))
                        .optional()?
                    else {
                        continue;
                    };
                    tx.execute(
                        "UPDATE messages SET text = ?2, search = ?3 WHERE id = ?1",
                        params![id, m.text, searchable(m.text, m.media, m.extra)],
                    )?;
                    set_media(&tx, id, m.media)?;
                    set_extra(&tx, id, m.extra)?;
                    changed.push(id);
                }
                // Rows stored as a label, such as `Location`, before Sup
                // understood the content.
                let mut find_rich = tx.prepare_cached(
                    "SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2
                         AND rich IS NULL AND media_kind IS NULL AND deleted = 0 AND view_once = 0",
                )?;
                for m in messages.iter().filter(|m| {
                    m.media.is_none() && !m.view_once && m.extra.is_some_and(|e| e.rich.is_some())
                }) {
                    let Some(id) = find_rich
                        .query_row(params![m.chat, m.remote_id], |r| r.get::<_, i64>(0))
                        .optional()?
                    else {
                        continue;
                    };
                    tx.execute(
                        "UPDATE messages SET text = ?2, search = ?3 WHERE id = ?1",
                        params![id, m.text, searchable(m.text, None, m.extra)],
                    )?;
                    set_extra(&tx, id, m.extra)?;
                    changed.push(id);
                }
            }
            tx.commit()?;
        }
        changed
            .into_iter()
            .filter_map(|id| self.get(id).transpose())
            .collect()
    }

    /// Store an address book name. Push names stay as they are.
    pub fn upsert_contact(&self, jid: &str, name: &str) -> Result<()> {
        self.write().execute(
            "INSERT INTO contacts (jid, name) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET name = excluded.name",
            params![jid, name],
        )?;
        self.forget_names();
        Ok(())
    }

    /// Store names people chose for themselves, in one transaction. They
    /// never replace address book names. Returns the JIDs whose push name
    /// changed.
    pub fn set_push_names(&self, names: &[(String, String)]) -> Result<Vec<String>> {
        let mut changed = vec![];
        {
            let mut conn = self.write();
            let tx = conn.transaction()?;
            {
                let mut set = tx.prepare_cached(
                    "INSERT INTO contacts (jid, push_name) VALUES (?1, ?2)
                     ON CONFLICT(jid) DO UPDATE SET push_name = excluded.push_name
                     WHERE contacts.push_name != excluded.push_name",
                )?;
                for (jid, name) in names {
                    let name = name.trim();
                    if jid.is_empty() || name.is_empty() {
                        continue;
                    }
                    if set.execute(params![jid, name])? > 0 {
                        changed.push(jid.clone());
                    }
                }
            }
            tx.commit()?;
        }
        if !changed.is_empty() {
            self.forget_names();
        }
        Ok(changed)
    }

    /// Link LIDs to phone-number JIDs, as `(lid, pn)` pairs. Pairs in any
    /// other shape are skipped. Returns the pairs that were new or changed.
    pub fn add_aliases(&self, pairs: &[(String, String)]) -> Result<Vec<(String, String)>> {
        let mut changed = vec![];
        {
            let mut conn = self.write();
            let tx = conn.transaction()?;
            {
                let mut set = tx.prepare_cached(
                    "INSERT INTO aliases (lid, pn) VALUES (?1, ?2)
                     ON CONFLICT(lid) DO UPDATE SET pn = excluded.pn WHERE aliases.pn != excluded.pn",
                )?;
                for (lid, pn) in pairs {
                    if !lid.ends_with("@lid") || !pn.ends_with("@s.whatsapp.net") {
                        continue;
                    }
                    if set.execute(params![lid, pn])? > 0 {
                        changed.push((lid.clone(), pn.clone()));
                    }
                }
            }
            tx.commit()?;
        }
        if !changed.is_empty() {
            self.forget_names();
        }
        Ok(changed)
    }

    /// Merge direct chats kept under both forms of one person. History often
    /// arrives under a LID before Sup learns the phone number it stands for,
    /// while live messages use the number, so one person shows twice. The
    /// LID chat's messages and state move into the phone-number chat, which
    /// address book names and sends use. Returns `(lid, pn)` for each merge.
    pub fn merge_twin_chats(&self) -> Result<Vec<(String, String)>> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let pairs: Vec<(String, String)> = tx
            .prepare(
                "SELECT a.lid, a.pn FROM aliases a
                 JOIN chats l ON l.jid = a.lid AND l.is_group = 0
                 JOIN chats p ON p.jid = a.pn AND p.is_group = 0",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (lid, pn) in &pairs {
            // A message both chats hold stays once, in the number's chat.
            tx.execute(
                "DELETE FROM messages WHERE chat = ?1
                   AND remote_id IN (SELECT remote_id FROM messages WHERE chat = ?2)",
                params![lid, pn],
            )?;
            tx.execute(
                "UPDATE messages SET chat = ?2 WHERE chat = ?1",
                params![lid, pn],
            )?;
            tx.execute(
                "UPDATE chats SET
                     unread = unread + (SELECT unread FROM chats WHERE jid = ?1),
                     updated_at = max(updated_at, (SELECT updated_at FROM chats WHERE jid = ?1)),
                     pinned_at = max(pinned_at, (SELECT pinned_at FROM chats WHERE jid = ?1)),
                     muted_until = CASE WHEN muted_until = -1
                         OR (SELECT muted_until FROM chats WHERE jid = ?1) = -1 THEN -1
                         ELSE max(muted_until, (SELECT muted_until FROM chats WHERE jid = ?1)) END,
                     marked_unread = marked_unread OR (SELECT marked_unread FROM chats WHERE jid = ?1),
                     name = CASE WHEN name = '' THEN (SELECT name FROM chats WHERE jid = ?1) ELSE name END
                 WHERE jid = ?2",
                params![lid, pn],
            )?;
            tx.execute("DELETE FROM members WHERE chat = ?1", [lid])?;
            tx.execute("DELETE FROM chats WHERE jid = ?1", [lid])?;
        }
        tx.commit()?;
        Ok(pairs)
    }

    /// Groups that list any of these members.
    pub fn groups_with(&self, members: &[String]) -> Result<Vec<String>> {
        let mut out = std::collections::BTreeSet::new();
        self.read(|c| {
            let mut find = c.prepare_cached("SELECT DISTINCT chat FROM members WHERE jid = ?1")?;
            for jid in members {
                for chat in find.query_map([jid], |r| r.get::<_, String>(0))? {
                    out.insert(chat?);
                }
            }
            Ok(())
        })?;
        Ok(out.into_iter().collect())
    }

    /// The stored chat for `jid`. A chat kept under the other form of the
    /// same person (LID or phone number) wins over a new one.
    pub fn existing_chat(&self, jid: &str) -> Result<String> {
        let exists = |j: &str| -> Result<bool> {
            self.read(|c| {
                c.query_row("SELECT 1 FROM chats WHERE jid = ?1", [j], |_| Ok(()))
                    .optional()
            })
            .map(|r| r.is_some())
        };
        if exists(jid)? {
            return Ok(jid.into());
        }
        let names = self.names()?;
        match names.counterpart(jid) {
            Some(other) if exists(other)? => Ok(other.into()),
            _ => Ok(jid.into()),
        }
    }

    pub fn contact_name(&self, jid: &str) -> Result<Option<String>> {
        self.read(|c| {
            c.query_row("SELECT name FROM contacts WHERE jid = ?1", [jid], |r| {
                r.get(0)
            })
            .optional()
        })
    }

    /// Replace a group's member list.
    pub fn set_members(&self, chat: &str, members: &[(String, String)]) -> Result<()> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM members WHERE chat = ?1", [chat])?;
        for (jid, role) in members {
            tx.execute(
                "INSERT INTO members (chat, jid, role) VALUES (?1, ?2, ?3)",
                params![chat, jid, role],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Members with display names, admins first, then by name.
    pub fn members(&self, chat: &str) -> Result<Vec<Member>> {
        let names = self.names()?;
        let mut members: Vec<Member> = self.read(|c| {
            c.prepare_cached("SELECT jid, role FROM members WHERE chat = ?1")?
                .query_map([chat], |r| {
                    let jid: String = r.get(0)?;
                    Ok(Member {
                        name: names.person(&jid, ""),
                        saved: names.book(&jid).is_some(),
                        jid,
                        role: r.get(1)?,
                    })
                })?
                .collect()
        })?;
        members.sort_by(|a, b| {
            (
                a.role != "admin",
                a.name.starts_with('~') || a.name.starts_with('+'),
            )
                .cmp(&(
                    b.role != "admin",
                    b.name.starts_with('~') || b.name.starts_with('+'),
                ))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(members)
    }

    pub fn set_state(&self, key: &str, value: Option<&str>) -> Result<()> {
        let conn = self.write();
        match value {
            Some(v) => conn.execute(
                "INSERT INTO ui_state (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => conn.execute("DELETE FROM ui_state WHERE key = ?1", [key])?,
        };
        Ok(())
    }

    pub fn states(&self) -> Result<Vec<(String, String)>> {
        self.read(|c| {
            c.prepare_cached("SELECT key, value FROM ui_state ORDER BY key")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
    }

    pub fn picture(&self, jid: &str) -> Result<Option<StoredPicture>> {
        self.read(|c| {
            c.prepare_cached("SELECT picture_id, bytes, checked FROM pictures WHERE jid = ?1")?
                .query_row([jid], |r| {
                    Ok(StoredPicture {
                        id: r.get(0)?,
                        bytes: r.get(1)?,
                        checked: r.get(2)?,
                    })
                })
                .optional()
        })
    }

    /// Every cached picture with bytes, as address and bytes.
    pub fn pictures(&self) -> Result<Vec<(String, Vec<u8>)>> {
        self.read(|c| {
            c.prepare_cached("SELECT jid, bytes FROM pictures WHERE bytes IS NOT NULL")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
    }

    /// Store WhatsApp's answer for `jid`. `None` bytes record that it has no
    /// picture Sup may show.
    pub fn set_picture(
        &self,
        jid: &str,
        id: &str,
        bytes: Option<&[u8]>,
        checked: i64,
    ) -> Result<()> {
        self.write().execute(
            "INSERT INTO pictures (jid, picture_id, bytes, checked) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(jid) DO UPDATE SET picture_id = excluded.picture_id,
                 bytes = excluded.bytes, checked = excluded.checked",
            params![jid, id, bytes, checked],
        )?;
        Ok(())
    }

    /// WhatsApp confirmed the cached picture is current.
    pub fn picture_checked(&self, jid: &str, checked: i64) -> Result<()> {
        self.write().execute(
            "UPDATE pictures SET checked = ?2 WHERE jid = ?1",
            params![jid, checked],
        )?;
        Ok(())
    }

    /// The cached full-size picture of `jid`.
    pub fn full_picture(&self, jid: &str) -> Result<Option<StoredPicture>> {
        self.read(|c| {
            c.prepare_cached("SELECT picture_id, bytes, checked FROM full_pictures WHERE jid = ?1")?
                .query_row([jid], |r| {
                    Ok(StoredPicture {
                        id: r.get(0)?,
                        bytes: r.get(1)?,
                        checked: r.get(2)?,
                    })
                })
                .optional()
        })
    }

    /// Store WhatsApp's full-size picture answer for `jid`. `None` bytes
    /// record that there is none to show.
    pub fn set_full_picture(
        &self,
        jid: &str,
        id: &str,
        bytes: Option<&[u8]>,
        checked: i64,
    ) -> Result<()> {
        self.write().execute(
            "INSERT INTO full_pictures (jid, picture_id, bytes, checked) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(jid) DO UPDATE SET picture_id = excluded.picture_id,
                 bytes = excluded.bytes, checked = excluded.checked",
            params![jid, id, bytes, checked],
        )?;
        Ok(())
    }

    /// WhatsApp confirmed the cached full-size picture is current.
    pub fn full_picture_checked(&self, jid: &str, checked: i64) -> Result<()> {
        self.write().execute(
            "UPDATE full_pictures SET checked = ?2 WHERE jid = ?1",
            params![jid, checked],
        )?;
        Ok(())
    }

    /// The cached profile of `jid`.
    pub fn profile(&self, jid: &str) -> Result<Option<StoredProfile>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT about, about_at, username, verified_name, is_business,
                        business_description, business_category, business_websites,
                        business_email, business_address, business_hours, blocked, checked
                 FROM profiles WHERE jid = ?1",
            )?
            .query_row([jid], |r| {
                let lines = |s: String| -> Vec<String> {
                    s.lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(Into::into)
                        .collect()
                };
                let business = r.get::<_, bool>(4)?.then(|| -> rusqlite::Result<_> {
                    Ok(BusinessProfile {
                        description: r.get(5)?,
                        category: r.get(6)?,
                        websites: lines(r.get(7)?),
                        email: r.get(8)?,
                        address: r.get(9)?,
                        hours: lines(r.get(10)?),
                    })
                });
                Ok(StoredProfile {
                    info: ProfileInfo {
                        about: r.get(0)?,
                        about_at: r.get(1)?,
                        username: r.get(2)?,
                        verified_name: r.get(3)?,
                        business: business.transpose()?,
                    },
                    blocked: r.get(11)?,
                    checked: r.get(12)?,
                })
            })
            .optional()
        })
    }

    /// Store WhatsApp's profile answer for `jid`. The block state stays.
    pub fn set_profile(&self, jid: &str, info: &ProfileInfo, checked: i64) -> Result<()> {
        let b = info.business.clone().unwrap_or_default();
        self.write().execute(
            "INSERT INTO profiles (jid, about, about_at, username, verified_name, is_business,
                 business_description, business_category, business_websites, business_email,
                 business_address, business_hours, checked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(jid) DO UPDATE SET about = excluded.about,
                 about_at = excluded.about_at, username = excluded.username,
                 verified_name = excluded.verified_name, is_business = excluded.is_business,
                 business_description = excluded.business_description,
                 business_category = excluded.business_category,
                 business_websites = excluded.business_websites,
                 business_email = excluded.business_email,
                 business_address = excluded.business_address,
                 business_hours = excluded.business_hours, checked = excluded.checked",
            params![
                jid,
                info.about,
                info.about_at,
                info.username,
                info.verified_name,
                info.business.is_some(),
                b.description,
                b.category,
                b.websites.join("\n"),
                b.email,
                b.address,
                b.hours.join("\n"),
                checked
            ],
        )?;
        Ok(())
    }

    /// Record that Sup blocked or unblocked `jid`.
    pub fn set_blocked(&self, jid: &str, blocked: bool) -> Result<()> {
        self.write().execute(
            "INSERT INTO profiles (jid, blocked) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET blocked = excluded.blocked",
            params![jid, blocked],
        )?;
        Ok(())
    }

    pub fn group_info(&self, jid: &str) -> Result<Option<GroupInfo>> {
        self.read(|c| {
            c.prepare_cached("SELECT description, creator, created FROM group_info WHERE jid = ?1")?
                .query_row([jid], |r| {
                    Ok(GroupInfo {
                        description: r.get(0)?,
                        creator: r.get(1)?,
                        created: r.get(2)?,
                    })
                })
                .optional()
        })
    }

    pub fn set_group_info(&self, jid: &str, info: &GroupInfo) -> Result<()> {
        self.write().execute(
            "INSERT INTO group_info (jid, description, creator, created) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(jid) DO UPDATE SET description = excluded.description,
                 creator = excluded.creator, created = excluded.created",
            params![jid, info.description, info.creator, info.created],
        )?;
        Ok(())
    }

    /// Groups that list `jid` or the other form of its address, with their
    /// names, sorted by name.
    pub fn common_groups(&self, jid: &str) -> Result<Vec<(String, String)>> {
        let names = self.names()?;
        let mut forms = vec![jid.to_owned()];
        forms.extend(names.counterpart(jid).map(str::to_owned));
        let mut groups: Vec<(String, String)> = self
            .groups_with(&forms)?
            .into_iter()
            .map(|g| {
                let stored = self
                    .read(|c| {
                        c.query_row("SELECT name FROM chats WHERE jid = ?1", [&g], |r| {
                            r.get::<_, String>(0)
                        })
                        .optional()
                    })
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let name = names.chat(&g, &stored);
                (g, name)
            })
            .collect();
        groups.sort_by_key(|(_, name)| name.to_lowercase());
        Ok(groups)
    }

    /// Photos, videos and documents kept in a chat.
    pub fn media_count(&self, chat: &str) -> Result<usize> {
        self.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM messages WHERE chat = ?1 AND deleted = 0
                     AND media_kind IN ('photo', 'video', 'document')",
                [chat],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n as usize)
    }

    /// The sender deleted a message for everyone. Its text leaves the
    /// archive and the search index; a placeholder row keeps its place.
    pub fn revoke(&self, chat: &str, remote_id: &str) -> Result<Option<StoredMessage>> {
        let conn = self.write();
        let changed = conn.execute(
            "UPDATE messages SET text = '', search = '', quote = NULL, deleted = 1,
                 media_kind = NULL, media_mime = NULL, media_size = NULL, media_name = NULL,
                 media_seconds = NULL, media_width = NULL, media_height = NULL,
                 media_thumb = NULL, media_handle = NULL, rich = NULL, rich_thumb = NULL,
                 header = NULL, flags = 0, media_pages = NULL, pinned_at = 0
             WHERE chat = ?1 AND remote_id = ?2 AND deleted = 0",
            params![chat, remote_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        conn.execute(
            "DELETE FROM poll_votes WHERE message IN
                 (SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2)",
            params![chat, remote_id],
        )?;
        conn.execute(
            "DELETE FROM stills WHERE message IN
                 (SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2)",
            params![chat, remote_id],
        )?;
        drop(conn);
        self.find(chat, remote_id)
    }

    /// The still Sup made for message `id`, if any. Empty when Sup tried
    /// and could not make one, so it does not try again.
    pub fn still(&self, id: i64) -> Result<Option<Vec<u8>>> {
        self.read(|c| {
            c.prepare_cached("SELECT jpeg FROM stills WHERE message = ?1")?
                .query_row([id], |r| r.get(0))
                .optional()
        })
    }

    /// Keep a still for message `id`, or an empty one when none could be
    /// made. Returns false when the message is gone, has no media, or the
    /// still is past [`MAX_STILL`].
    pub fn set_still(&self, id: i64, jpeg: &[u8]) -> Result<bool> {
        if jpeg.len() > MAX_STILL {
            return Ok(false);
        }
        let changed = self.write().execute(
            "INSERT INTO stills (message, jpeg)
                 SELECT id, ?2 FROM messages WHERE id = ?1 AND deleted = 0 AND media_kind IS NOT NULL
             ON CONFLICT(message) DO UPDATE SET jpeg = excluded.jpeg",
            params![id, jpeg],
        )?;
        Ok(changed > 0)
    }

    /// Delete disappearing messages whose time has come, with their search
    /// entries. Returns what was removed.
    pub fn expire(&self, now: i64) -> Result<Vec<StoredMessage>> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let gone = tx
            .prepare(&format!(
                "SELECT {COLUMNS} FROM messages WHERE expires_at <= ?1"
            ))?
            .query_map([now], message)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.execute("DELETE FROM messages WHERE expires_at <= ?1", [now])?;
        tx.commit()?;
        Ok(gone)
    }

    /// Withdraw a queued message that was never handed to the network.
    pub fn cancel(&self, id: i64) -> Result<Option<StoredMessage>> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let found = tx
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM messages WHERE id = ?1 AND from_me = 1
                     AND delivery IN (1, 5) AND attempts = 0"
                ),
                [id],
                message,
            )
            .optional()?;
        if found.is_some() {
            tx.execute("DELETE FROM messages WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(found)
    }

    /// Change the text of a queued message that was never handed to the network.
    pub fn edit_pending(&self, id: i64, text: &str) -> Result<Option<StoredMessage>> {
        let conn = self.write();
        let name: Option<String> = conn
            .query_row(
                "SELECT coalesce(media_name, '') FROM messages WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let changed = conn.execute(
            "UPDATE messages SET text = ?2, search = ?3
             WHERE id = ?1 AND from_me = 1 AND delivery IN (1, 5) AND attempts = 0",
            params![id, text, name_search(text, name.as_deref())],
        )?;
        drop(conn);
        if changed == 0 {
            return Ok(None);
        }
        self.get(id)
    }

    /// Archive or unarchive a chat. Returns false when the chat is unknown.
    pub fn set_archived(&self, jid: &str, archived: bool) -> Result<bool> {
        Ok(self.write().execute(
            "UPDATE chats SET archived = ?2 WHERE jid = ?1",
            params![jid, archived],
        )? > 0)
    }

    /// Pin a chat at `at` (Unix milliseconds), or unpin it with 0.
    pub fn set_pinned(&self, jid: &str, at: i64) -> Result<bool> {
        Ok(self.write().execute(
            "UPDATE chats SET pinned_at = ?2 WHERE jid = ?1",
            params![jid, at.max(0)],
        )? > 0)
    }

    /// Pinned chats in the list. Chats known only from synced state do
    /// not count.
    pub fn pinned_count(&self) -> Result<usize> {
        self.read(|c| {
            c.query_row(
                "SELECT count(*) FROM chats WHERE pinned_at > 0 AND updated_at >= 0",
                [],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n as usize)
    }

    /// Whether the chat is kept only for synced state. See
    /// [`Archive::ensure_chat`].
    pub fn chat_hidden(&self, jid: &str) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT updated_at < 0 FROM chats WHERE jid = ?1",
                [jid],
                |r| r.get::<_, bool>(0),
            )
            .optional()
        })
        .map(|h| h.unwrap_or(false))
    }

    /// Keep state for a chat that has no messages here yet, such as an
    /// archived chat that synced before its history. It stays out of
    /// [`Archive::chats`] until a message arrives.
    pub fn ensure_chat(&self, jid: &str, is_group: bool) -> Result<()> {
        self.write().execute(
            "INSERT INTO chats (jid, name, is_group, updated_at) VALUES (?1, '', ?2, -1)
             ON CONFLICT(jid) DO NOTHING",
            params![jid, is_group],
        )?;
        Ok(())
    }

    /// See [`ChatRecord::muted_until`].
    pub fn set_muted(&self, jid: &str, until: i64) -> Result<bool> {
        Ok(self.write().execute(
            "UPDATE chats SET muted_until = ?2 WHERE jid = ?1",
            params![jid, until.max(-1)],
        )? > 0)
    }

    pub fn set_marked_unread(&self, jid: &str, unread: bool) -> Result<bool> {
        Ok(self.write().execute(
            "UPDATE chats SET marked_unread = ?2 WHERE jid = ?1",
            params![jid, unread],
        )? > 0)
    }

    /// Mark a chat read because another device read it. Nothing is
    /// returned for receipts: that device already sent them.
    pub fn read_elsewhere(&self, jid: &str) -> Result<()> {
        self.mark_read(jid).map(drop)
    }

    /// Star or unstar a message by its protocol ID.
    pub fn set_starred(
        &self,
        chat: &str,
        remote_id: &str,
        starred: bool,
    ) -> Result<Option<StoredMessage>> {
        let changed = self.write().execute(
            "UPDATE messages SET starred = ?3 WHERE chat = ?1 AND remote_id = ?2 AND starred != ?3",
            params![chat, remote_id, starred],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.find(chat, remote_id)
    }

    /// Star or unstar a stored message.
    pub fn star(&self, id: i64, starred: bool) -> Result<Option<StoredMessage>> {
        let changed = self.write().execute(
            "UPDATE messages SET starred = ?2 WHERE id = ?1 AND starred != ?2",
            params![id, starred],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get(id)
    }

    /// Starred messages across chats, newest first.
    pub fn starred(&self, limit: usize) -> Result<Vec<StoredMessage>> {
        let mut rows: Vec<StoredMessage> = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE starred = 1 ORDER BY ts DESC, id DESC LIMIT ?1"
            ))?
            .query_map([limit as i64], message)?
            .collect()
        })?;
        self.name_rows(&mut rows)?;
        Ok(rows)
    }

    /// Recent stickers across chats, newest first, one row per sticker.
    /// The same sticker sent again shares its size and dimensions, which
    /// stand in for its file hash: the hash lives inside the opaque handle.
    pub fn recent_stickers(&self, limit: usize) -> Result<Vec<StoredMessage>> {
        let mut rows: Vec<StoredMessage> = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE id IN (
                     SELECT max(id) FROM messages
                     WHERE media_kind = 'sticker' AND deleted = 0 AND view_once = 0
                     GROUP BY media_size, media_width, media_height, flags & {anim}
                 ) ORDER BY ts DESC, id DESC LIMIT ?1",
                anim = flags::ANIMATED
            ))?
            .query_map([limit as i64], message)?
            .collect()
        })?;
        self.name_rows(&mut rows)?;
        Ok(rows)
    }

    /// Messages from `from` up to, but not including, `before`, in time
    /// order, with `margin` older messages above `from`. At most `cap`
    /// rows, so a jump far back stays bounded.
    pub fn messages_range(
        &self,
        chat: &str,
        from: i64,
        before: Option<i64>,
        margin: usize,
        cap: usize,
    ) -> Result<Vec<StoredMessage>> {
        let mut rows = self.messages(chat, Some(from), margin)?;
        let mut tail: Vec<StoredMessage> = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE chat = ?1
                     AND (ts, id) >= (SELECT ts, id FROM messages WHERE id = ?2)
                     AND (?3 IS NULL OR (ts, id) < (SELECT ts, id FROM messages WHERE id = ?3))
                 ORDER BY ts, id LIMIT ?4"
            ))?
            .query_map(params![chat, from, before, cap as i64], message)?
            .collect()
        })?;
        self.attach_reactions(&mut tail)?;
        self.name_rows(&mut tail)?;
        rows.extend(tail);
        Ok(rows)
    }

    /// A chat's photos, videos and documents, newest first, up to `limit`,
    /// for the chat details panel. Deleted messages are left out.
    pub fn shared_media(&self, chat: &str, limit: usize) -> Result<Vec<StoredMessage>> {
        let mut rows: Vec<StoredMessage> = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE chat = ?1 AND deleted = 0
                     AND media_kind IN ('photo', 'video', 'document')
                 ORDER BY ts DESC, id DESC LIMIT ?2"
            ))?
            .query_map(params![chat, limit as i64], message)?
            .collect()
        })?;
        self.name_rows(&mut rows)?;
        Ok(rows)
    }

    /// Remote IDs of a chat's media messages up to `until`, so their files
    /// can leave the cache before the rows go.
    pub fn media_ids(&self, jid: &str, until: Option<i64>) -> Result<Vec<String>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT remote_id FROM messages
                 WHERE chat = ?1 AND media_kind IS NOT NULL AND (?2 IS NULL OR ts <= ?2)",
            )?
            .query_map(params![jid, until], |r| r.get(0))?
            .collect()
        })
    }

    /// Delete a chat's messages, up to `until` (Unix milliseconds) when
    /// given. Returns how many left.
    pub fn clear_chat(&self, jid: &str, until: Option<i64>) -> Result<usize> {
        Ok(self.write().execute(
            "DELETE FROM messages WHERE chat = ?1 AND (?2 IS NULL OR ts <= ?2)",
            params![jid, until],
        )?)
    }

    /// Delete a chat from this device: its messages up to `until`, and the
    /// chat itself when nothing newer is left. Returns true when the chat
    /// row went.
    pub fn delete_chat(&self, jid: &str, until: Option<i64>) -> Result<bool> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM messages WHERE chat = ?1 AND (?2 IS NULL OR ts <= ?2)",
            params![jid, until],
        )?;
        let left: i64 = tx.query_row(
            "SELECT count(*) FROM messages WHERE chat = ?1",
            [jid],
            |r| r.get(0),
        )?;
        let gone = left == 0;
        if gone {
            tx.execute("DELETE FROM members WHERE chat = ?1", [jid])?;
            tx.execute("DELETE FROM chats WHERE jid = ?1", [jid])?;
        }
        tx.commit()?;
        Ok(gone)
    }

    pub fn message_count(&self) -> Result<i64> {
        self.read(|c| c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0)))
    }
}
