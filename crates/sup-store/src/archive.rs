use crate::names::Names;

mod stickers;
use crate::{Key, Result, Upgrade, migrate_with, open_keyed};

mod lists;
mod outbox;
mod receipts;
pub use lists::{ChatList, ListKind, ListRow, QuickReply};
pub use outbox::OutboxRow;
pub use receipts::{ReceiptChange, ReceiptStatus, StoredReceipt};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
pub use stickers::{
    LibrarySticker, NewSticker, PackInfo, file_hash, pack_exif, pack_info, sticker_emojis,
};
use sup_core::{
    BusinessProfile, Delivery, Extra, Forward, GroupInfo, Header, MediaInfo, MediaKind, PollKey,
    ProfileInfo, Rich, Vote,
    query::{Fields, Kind, SearchFilter, means_me},
    rich::flags,
    search_key,
};

/// Keeps the search index in step with edits. Reindexing drops it while it
/// rewrites rows, then rebuilds the index once.
macro_rules! update_trigger {
    () => {
        "CREATE TRIGGER messages_au AFTER UPDATE OF search, search_file, search_link ON messages BEGIN
         INSERT INTO messages_tri (messages_tri, rowid, search, search_file, search_link)
             VALUES ('delete', old.id, old.search, old.search_file, old.search_link);
         INSERT INTO messages_tri (rowid, search, search_file, search_link)
             VALUES (new.id, new.search, new.search_file, new.search_link);
     END;"
    };
}

/// Migrations for the history archive, in order. Never edit a released step.
pub const STEPS: &[&str] = &[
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
    // File names and links get their own search fields, so `file:` and
    // `link:` match only there. The index drops per-row sizes, which only
    // relevance ranking reads. `from:` reads a sender's rows through their
    // own index. `Archive::open` refolds every row and rebuilds the search
    // index in the same transaction. See `reindex`.
    concat!(
        "ALTER TABLE messages ADD COLUMN search_file TEXT NOT NULL DEFAULT '';
     ALTER TABLE messages ADD COLUMN search_link TEXT NOT NULL DEFAULT '';
     CREATE INDEX messages_by_sender ON messages (sender, id);
     DROP TRIGGER messages_ai;
     DROP TRIGGER messages_ad;
     DROP TRIGGER messages_au;
     DROP TABLE messages_tri;
     CREATE VIRTUAL TABLE messages_tri USING fts5(
         search, search_file, search_link,
         content='messages', content_rowid='id', tokenize='trigram', columnsize=0);
     CREATE TRIGGER messages_ai AFTER INSERT ON messages BEGIN
         INSERT INTO messages_tri (rowid, search, search_file, search_link)
             VALUES (new.id, new.search, new.search_file, new.search_link);
     END;
     CREATE TRIGGER messages_ad AFTER DELETE ON messages BEGIN
         INSERT INTO messages_tri (messages_tri, rowid, search, search_file, search_link)
             VALUES ('delete', old.id, old.search, old.search_file, old.search_link);
     END;
     ",
        update_trigger!(),
        // The new index keeps deleted text out for good, as step 13 set
        // for the old one.
        "INSERT INTO messages_tri (messages_tri, rank) VALUES ('secure-delete', 1);"
    ),
    // Each poll's secret and its author's address, so Sup can vote and
    // read votes after a restart. A poll's key leaves with its message.
    "CREATE TABLE poll_keys (
        message INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
        creator TEXT NOT NULL,
        secret BLOB NOT NULL
    ) STRICT;",
    // The sticker library: favorites and stickers added on this PC, by the
    // SHA-256 of the file, which WhatsApp calls the file hash. `bytes`
    // stays empty until a favorite synced from the phone downloads.
    // `favorite_ts` orders conflicting changes from this PC and the phone.
    // `synced` is 0 while the phone has not heard of the latest change.
    // See src/archive/stickers.rs.
    "CREATE TABLE stickers (
        hash TEXT PRIMARY KEY,
        bytes BLOB,
        handle TEXT NOT NULL DEFAULT '',
        width INTEGER NOT NULL DEFAULT 0,
        height INTEGER NOT NULL DEFAULT 0,
        animated INTEGER NOT NULL DEFAULT 0,
        mine INTEGER NOT NULL DEFAULT 0,
        added INTEGER NOT NULL DEFAULT 0,
        favorite INTEGER NOT NULL DEFAULT 0,
        favorite_ts INTEGER NOT NULL DEFAULT 0,
        synced INTEGER NOT NULL DEFAULT 1
     ) STRICT;",
    // Each recipient's delivered, read and played times for our messages,
    // in Unix milliseconds, 0 until it happens. A message sent from Sup
    // lists its recipients when it is stored, so the ticks wait for every
    // one of them. Receipts leave with their message. `played` marks a
    // voice note played: by us for incoming ones, by every recipient for
    // ours. Voice notes already stored count as played, since nothing
    // recorded whether they were.
    "CREATE TABLE receipts (
        message INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        jid TEXT NOT NULL,
        delivered INTEGER NOT NULL DEFAULT 0,
        read INTEGER NOT NULL DEFAULT 0,
        played INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (message, jid)
     ) STRICT, WITHOUT ROWID;
     ALTER TABLE messages ADD COLUMN played INTEGER NOT NULL DEFAULT 0;
     UPDATE messages SET played = 1 WHERE from_me = 0;",
    // Each chat's disappearing-message timer in seconds, 0 when off, and
    // when it was set in Unix milliseconds. A newer setting replaces an
    // older one, whatever order they arrive in. Messages Sup sends in the
    // chat expire with the timer.
    "ALTER TABLE chats ADD COLUMN timer INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE chats ADD COLUMN timer_at INTEGER NOT NULL DEFAULT 0;",
    // Unseen messages per chat. Marking a chat read visits only these,
    // not every message it holds: with 40 chats of 4,000 messages each,
    // a batch of reads took 600 ms without it and held up the engine.
    "CREATE INDEX messages_unseen ON messages (chat) WHERE seen = 0;",
    // `read_until`: another of our devices read the chat up to this time,
    // in Unix milliseconds. A message received later but sent before it
    // arrives already read. `early_receipts` holds receipts for our
    // messages that are not stored yet, as when a reconnect delivers
    // receipts before the messages they name. Inserting the message
    // applies them. `status` is a `ReceiptStatus` rank.
    "ALTER TABLE chats ADD COLUMN read_until INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE early_receipts (
        remote_id TEXT NOT NULL,
        jid TEXT NOT NULL,
        status INTEGER NOT NULL,
        ts INTEGER NOT NULL,
        PRIMARY KEY (remote_id, jid, status)
     ) STRICT, WITHOUT ROWID;
     CREATE INDEX early_receipts_by_ts ON early_receipts (ts);",
    // Chat changes made in Sup wait in `state_outbox` until WhatsApp takes
    // them, one row per chat and kind, the newest change winning. `key`
    // names the kind: `pin`, `archive`, `mute`, `read`, `clear`, `delete`,
    // or `star:` and `forme:` with a message ID. `state_jid` is the
    // address the phone used for the chat in its own changes.
    "ALTER TABLE chats ADD COLUMN state_jid TEXT NOT NULL DEFAULT '';
     CREATE TABLE state_outbox (
        id INTEGER PRIMARY KEY,
        chat TEXT NOT NULL,
        key TEXT NOT NULL,
        value INTEGER NOT NULL DEFAULT 0,
        target TEXT NOT NULL DEFAULT '',
        sender TEXT NOT NULL DEFAULT '',
        from_me INTEGER NOT NULL DEFAULT 0,
        sent_at INTEGER NOT NULL DEFAULT 0,
        ts INTEGER NOT NULL,
        UNIQUE (chat, key)
     ) STRICT;",
    // Our messages by their WhatsApp ID. Receipts and acks name only that
    // ID, and each one scanned every message without this index. On
    // reconnect, hundreds of receipts arrive at once; with 60,000 messages
    // each took about 140 ms and the catch-up stalled.
    "CREATE INDEX messages_by_remote ON messages (remote_id) WHERE from_me = 1;",
    // A sticker can carry a sound: a second file with its own handle.
    "ALTER TABLE messages ADD COLUMN media_sound TEXT;",
    // Account state that syncs with the phone as app state: chat lists
    // (WhatsApp's labels) and their chats, favorite chats, quick replies
    // and stickers removed from the recent list. Every row keeps the time
    // of its latest change; an older change from the phone never undoes
    // a newer one. `sync_flags` holds numbers such as the favorites' time
    // and whether the account is a business account. See
    // src/archive/lists.rs.
    "CREATE TABLE lists (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL DEFAULT '',
        color INTEGER NOT NULL DEFAULT 0,
        kind INTEGER NOT NULL DEFAULT 0,
        predefined INTEGER NOT NULL DEFAULT -1,
        list_type INTEGER NOT NULL DEFAULT -1,
        ord INTEGER NOT NULL DEFAULT 0,
        deleted INTEGER NOT NULL DEFAULT 0,
        ts INTEGER NOT NULL DEFAULT 0
     ) STRICT;
     CREATE TABLE list_chats (
        list TEXT NOT NULL,
        chat TEXT NOT NULL,
        labeled INTEGER NOT NULL,
        ts INTEGER NOT NULL,
        PRIMARY KEY (list, chat)
     ) STRICT, WITHOUT ROWID;
     CREATE TABLE favorites (chat TEXT PRIMARY KEY, pos INTEGER NOT NULL) STRICT;
     CREATE TABLE quick_replies (
        id TEXT PRIMARY KEY,
        shortcut TEXT NOT NULL DEFAULT '',
        message TEXT NOT NULL DEFAULT '',
        keywords TEXT NOT NULL DEFAULT '',
        count INTEGER NOT NULL DEFAULT 0,
        deleted INTEGER NOT NULL DEFAULT 0,
        ts INTEGER NOT NULL DEFAULT 0,
        synced INTEGER NOT NULL DEFAULT 1
     ) STRICT;
     CREATE TABLE unrecent_stickers (hash TEXT PRIMARY KEY, until INTEGER NOT NULL) STRICT;
     CREATE TABLE sync_flags (key TEXT PRIMARY KEY, value INTEGER NOT NULL) STRICT;",
    // What a voice message, audio file or video says, written down on this
    // PC by the speech model `model`. It leaves with its message.
    "CREATE TABLE transcripts (
        message INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
        text TEXT NOT NULL,
        model TEXT NOT NULL
     ) STRICT;",
];

/// The archive version that refolds rows and rebuilds the search index.
const REINDEX_VERSION: u32 = 14;

/// Batches at least this long get [`BULK_CACHE`].
const BULK_ROWS: usize = 500;

/// Bulk writes touch the search index and the message indexes all over.
/// SQLite's default 2 MB page cache then rereads and decrypts the same
/// pages again and again: a larger cache made history imports about four
/// times faster in `search_scale`. The cache shrinks back after the write,
/// so idle memory stays as it was.
const BULK_CACHE: &str = "PRAGMA cache_size = -65536;";
const NORMAL_CACHE: &str = "PRAGMA cache_size = -2000; PRAGMA shrink_memory;";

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
    /// The disappearing-message timer in seconds. 0 when off.
    pub timer: u32,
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
    /// A voice note was played: by us when it is incoming, by every
    /// recipient when it is ours.
    pub played: bool,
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
    /// People the excerpt mentions as `@123`, resolved as in
    /// [`StoredMessage::mentions`], so a quote names them too.
    pub mentions: Vec<Mention>,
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

const COLUMNS: &str = "id, chat, remote_id, sender, sender_name, from_me, text, ts, delivery, quote, attempts, edited, deleted, view_once, expires_at, starred, media_kind, media_mime, media_size, media_name, media_seconds, media_width, media_height, media_thumb, media_handle, rich, rich_thumb, header, flags, media_pages, pinned_at, played, media_sound";

/// What the search index holds for a message: its text and the words of
/// structured content, such as a place or a poll question; the file name;
/// and web addresses from the text and a link preview.
fn searchable(text: &str, media: Option<&MediaInfo>, extra: Option<&Extra>) -> Fields {
    let rich = extra.and_then(|e| e.rich.as_ref());
    let name = media.map(|m| m.file_name.as_str()).unwrap_or_default();
    fields(text, name, rich)
}

fn fields(text: &str, file_name: &str, rich: Option<&Rich>) -> Fields {
    let words = rich.map(rich_words).unwrap_or_default();
    let url = match rich {
        Some(Rich::Link(l)) => l.url.as_str(),
        _ => "",
    };
    Fields::new(text, file_name, &words, &[url])
}

/// The search fields of a stored row after its text changed. The file name
/// and structured content stay.
fn refold(conn: &Connection, id: i64, text: &str) -> rusqlite::Result<Fields> {
    let (name, rich): (String, Option<String>) = conn
        .query_row(
            "SELECT coalesce(media_name, ''), rich FROM messages WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or_default();
    let rich = rich.and_then(|t| Rich::decode(&t));
    Ok(fields(text, &name, rich.as_ref()))
}

/// Searchable words of structured content. Notices name people by phone
/// number here; display names resolve when read. A link preview's address
/// goes to the link field instead.
pub(crate) fn rich_words(rich: &Rich) -> String {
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
        Rich::Link(l) => format!("{} {}", l.title, l.description),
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
        lottie: bits & flags::LOTTIE != 0,
        sound: r.get::<_, Option<String>>(32)?.unwrap_or_default(),
        round: bits & flags::ROUND != 0,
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
        forward: match (bits & flags::FORWARD_MASK) >> flags::FORWARD_SHIFT {
            0 if bits & flags::FORWARDED_MANY != 0 => Forward::MANY,
            0 if bits & flags::FORWARDED != 0 => Forward::ONCE,
            n => Forward(n as u32),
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
        played: r.get::<_, i64>(31)? != 0,
        quoted: None,
        mentions: vec![],
    })
}

const CHAT_COLUMNS: &str = "jid, name, is_group, unread, updated_at, archived, pinned_at, muted_until, marked_unread, timer";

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
        timer: r.get::<_, i64>(9)?.clamp(0, u32::MAX as i64) as u32,
    })
}

/// Store structured content, forward labels and the header.
fn set_extra(conn: &Connection, id: i64, extra: Option<&Extra>) -> rusqlite::Result<()> {
    let Some(e) = extra.filter(|e| !e.is_empty()) else {
        return Ok(());
    };
    // The labels stay for older builds; the value holds the score.
    let forward = if e.forward.is_forwarded() {
        flags::FORWARDED
            | if e.forward.is_many() {
                flags::FORWARDED_MANY
            } else {
                0
            }
            | (i64::from(e.forward.0.min(255)) << flags::FORWARD_SHIFT)
    } else {
        0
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
            flags::FORWARDED | flags::FORWARDED_MANY | flags::FORWARD_MASK
        ],
    )?;
    Ok(())
}

fn set_media(conn: &Connection, id: i64, media: Option<&MediaInfo>) -> rusqlite::Result<()> {
    let Some(m) = media else { return Ok(()) };
    let bits = if m.gif { flags::GIF } else { 0 }
        | if m.animated { flags::ANIMATED } else { 0 }
        | if m.round { flags::ROUND } else { 0 }
        | if m.lottie { flags::LOTTIE } else { 0 };
    conn.execute(
        "UPDATE messages SET media_kind = ?2, media_mime = ?3, media_size = ?4, media_name = ?5,
             media_seconds = ?6, media_width = ?7, media_height = ?8, media_thumb = ?9,
             media_handle = ?10, media_pages = ?11, flags = (flags & ~?13) | ?12,
             media_sound = ?14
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
            flags::GIF | flags::ANIMATED | flags::ROUND | flags::LOTTIE,
            (!m.sound.is_empty()).then_some(m.sound.as_str())
        ],
    )?;
    Ok(())
}

/// Refold every row's search fields with the current rules, then rebuild
/// the index once. Runs inside the migration's transaction, so a crash
/// leaves the old version and the next open starts again. Rows go in
/// chunks by ID, and only rows whose fields change are written.
///
/// Also records the name each sender's messages carried as their push
/// name when none is stored, so `from:` finds senders that older builds
/// never named.
///
/// `percent` hears how far it got, from 0 to 100. The new index starts
/// empty, so rows go into it in chunks by ID too, which a single
/// `rebuild` could not report.
fn reindex(tx: &rusqlite::Transaction, percent: &mut dyn FnMut(u32)) -> Result<()> {
    const CHUNK: usize = 5000;
    tx.execute_batch(BULK_CACHE)?;
    tx.execute_batch("DROP TRIGGER messages_au;")?;
    let (low, high): (i64, i64) = tx.query_row(
        "SELECT coalesce(min(id), 0), coalesce(max(id), 0) FROM messages",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut meter = Meter::new(low, high, percent);
    {
        let mut read = tx.prepare(
            "SELECT id, text, coalesce(media_name, ''), rich, search FROM messages
             WHERE id > ?1 AND deleted = 0 AND view_once = 0 ORDER BY id LIMIT ?2",
        )?;
        let mut write = tx.prepare(
            "UPDATE messages SET search = ?2, search_file = ?3, search_link = ?4 WHERE id = ?1",
        )?;
        let mut last = 0i64;
        loop {
            let rows: Vec<(i64, String, String, Option<String>, String)> = read
                .query_map(params![last, CHUNK as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let Some(end) = rows.last().map(|r| r.0) else {
                break;
            };
            for (id, text, name, rich, old) in rows {
                let rich = rich.and_then(|t| Rich::decode(&t));
                let f = fields(&text, &name, rich.as_ref());
                if f.body != old || !f.file.is_empty() || !f.link.is_empty() {
                    write.execute(params![id, f.body, f.file, f.link])?;
                }
            }
            last = end;
            meter.refolded(last);
        }
    }
    tx.execute_batch(update_trigger!())?;
    {
        // Every row goes in, as `rebuild` would add them.
        let mut add = tx.prepare(
            "INSERT INTO messages_tri (rowid, search, search_file, search_link)
                 SELECT id, search, search_file, search_link FROM messages
                 WHERE id >= ?1 AND id < ?2 ORDER BY id",
        )?;
        let mut from = low;
        while from <= high {
            let to = from.saturating_add(CHUNK as i64 * 4);
            add.execute(params![from, to])?;
            meter.indexed(to - 1);
            from = to;
        }
    }
    tx.execute(
        "INSERT INTO contacts (jid, push_name)
             SELECT sender, name FROM (
                 SELECT sender, trim(sender_name) AS name, max(id) FROM messages
                 WHERE from_me = 0 AND trim(sender_name) != '' AND instr(sender_name, '@') = 0
                 GROUP BY sender)
             WHERE 1
         ON CONFLICT(jid) DO UPDATE SET push_name = excluded.push_name
             WHERE contacts.push_name = ''",
        [],
    )?;
    meter.done();
    Ok(())
}

/// The share of [`reindex`]'s time spent refolding rows, in percent. The
/// rest fills the index. `search_scale` at 300,000 messages: refolding
/// took about 3 s, filling the index about 8 s.
const REFOLD_SHARE: u32 = 30;

/// Turns [`reindex`]'s place in the ID range into a percentage, and
/// reports each whole percent once.
struct Meter<'a> {
    low: i64,
    span: i64,
    last: Option<u32>,
    report: &'a mut dyn FnMut(u32),
}

impl<'a> Meter<'a> {
    fn new(low: i64, high: i64, report: &'a mut dyn FnMut(u32)) -> Self {
        let mut meter = Self {
            low,
            span: (high - low).max(0) + 1,
            last: None,
            report,
        };
        meter.put(0);
        meter
    }

    /// Fraction of the ID range up to `id`, in thousandths.
    fn part(&self, id: i64) -> u64 {
        let done = (id - self.low + 1).clamp(0, self.span);
        (done as u128 * 1000 / self.span as u128) as u64
    }

    /// Rows up to `id` are refolded.
    fn refolded(&mut self, id: i64) {
        let p = self.part(id) * u64::from(REFOLD_SHARE) / 1000;
        self.put(p as u32);
    }

    /// Rows up to `id` are in the index.
    fn indexed(&mut self, id: i64) {
        let p = u64::from(REFOLD_SHARE) + self.part(id) * u64::from(100 - REFOLD_SHARE) / 1000;
        // 100 waits for the last statement.
        self.put((p as u32).min(99));
    }

    fn done(&mut self) {
        self.put(100);
    }

    fn put(&mut self, p: u32) {
        if self.last.is_none_or(|last| p > last) {
            self.last = Some(p);
            (self.report)(p);
        }
    }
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

/// Votes as people cast them: one per person, with a display name. A
/// vote stored under someone's LID and another under their phone number
/// are one person's; the newer one counts. `votes` come oldest first.
pub(crate) fn merge_votes(votes: Vec<Vote>, names: &Names) -> Vec<Vote> {
    let mut out: Vec<(String, Vote)> = Vec::with_capacity(votes.len());
    for mut vote in votes {
        let person = if vote.voter == ME {
            ME.to_owned()
        } else {
            names.pn(&vote.voter).unwrap_or(&vote.voter).to_owned()
        };
        if vote.voter != ME {
            vote.name = names.person(&vote.voter, &vote.name);
        }
        out.retain(|(p, _)| *p != person);
        out.push((person, vote));
    }
    out.into_iter().map(|(_, v)| v).collect()
}

fn split_options(text: &str) -> Vec<String> {
    if text.is_empty() {
        vec![]
    } else {
        text.split('\n').map(str::to_owned).collect()
    }
}

/// Content that keeps one choice per person in `poll_votes` and a secret
/// in `poll_keys`: polls, and events, whose answers are one-option votes.
fn takes_votes(rich: &Rich) -> bool {
    match rich {
        Rich::Poll(_) => true,
        Rich::Card(c) => c.is_event(),
        _ => false,
    }
}

fn like(w: &str) -> String {
    w.replace('!', "!!").replace('%', "!%").replace('_', "!_")
}

/// A JSON array of strings, for `json_each` in a query.
fn json_list(items: &[String]) -> String {
    let quoted: Vec<String> = items
        .iter()
        .map(|i| format!("\"{}\"", i.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("[{}]", quoted.join(","))
}

/// The search fields, as the archive and its index name them.
const FIELDS: &[&str] = &["search", "search_file", "search_link"];

/// How many word matches a narrow filter checks at a time.
const WINDOW: usize = 2000;

/// The index a search query walks.
#[derive(Clone, Copy, PartialEq)]
enum Drive {
    /// The trigram index, newest match first.
    Words,
    Chat,
    Senders,
    Starred,
    Days,
    Rows,
}

/// Windows of word matches a narrow filter checks before it reads its own
/// rows.
const ROUNDS: usize = 8;

/// How a search query matches words.
#[derive(Clone, Copy)]
enum Check<'a> {
    /// Through the trigram index, which drives the query.
    Index(&'a str),
    /// Among these row IDs, which the trigram index matched.
    Ids(&'a [i64]),
    /// LIKE on each row, newest first by row ID.
    Like,
    /// LIKE on each row, newest first by time.
    LikeByTime,
}

/// A row ID limit on a search query.
#[derive(Clone, Copy)]
enum Bound {
    /// Rows before this one, such as the last result of the previous page.
    Below(i64),
}

/// A filter without its words, as SQL on `messages m`. Every argument
/// belongs to `index`, which comes first.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    /// Chat, sender and date: an index answers them without reading rows.
    pub(crate) index: String,
    /// The rest, which reads each row.
    pub(crate) row: String,
    pub(crate) args: Vec<rusqlite::types::Value>,
}

/// The parts of a search every query plan shares: the words with their
/// fields, and SQL conditions with their arguments.
struct Plan<'a> {
    words: &'a [(String, &'static [&'static str])],
    filters: &'a str,
    args: &'a [rusqlite::types::Value],
}

impl Plan<'_> {
    /// The trigram query for words of two or more characters, or `None`
    /// when there are none. A two-letter word carries the space before it,
    /// so it matches the start of a word.
    fn terms(&self) -> Option<String> {
        let terms: Vec<String> = self
            .words
            .iter()
            .filter(|(w, _)| w.chars().count() >= 2)
            .map(|(w, cols)| {
                let lead = if w.chars().count() == 2 { " " } else { "" };
                let phrase = format!("\"{lead}{}\"", w.replace('"', "\"\""));
                if cols.len() == FIELDS.len() {
                    phrase
                } else {
                    format!("{{{}}} : {phrase}", cols.join(" "))
                }
            })
            .collect();
        (!terms.is_empty()).then(|| terms.join(" AND "))
    }
}

/// The message archive. One writer and a few readers, each keyed when it
/// opens, before migrations run.
pub struct Archive {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next: AtomicUsize,
    /// Names and aliases in memory. Cleared when either changes.
    names: Mutex<Option<Arc<Names>>>,
    /// This account's address, so it never counts as a recipient.
    account: Mutex<String>,
}

impl Archive {
    pub fn open(path: &Path, key: &Key, readers: usize) -> Result<Self> {
        Self::open_with(path, key, readers, &mut |_| {})
    }

    /// [`Archive::open`] that reports an upgrade of an older file as it
    /// runs. See [`Upgrade`].
    pub fn open_with(
        path: &Path,
        key: &Key,
        readers: usize,
        progress: &mut dyn FnMut(Upgrade),
    ) -> Result<Self> {
        let mut writer = open_keyed(path, key)?;
        add_functions(&writer)?;
        migrate_with(&mut writer, STEPS, progress, |tx, version, report| {
            if version == REINDEX_VERSION {
                let last = STEPS.len() as u32;
                reindex(tx, &mut |p| {
                    report(Upgrade {
                        version,
                        last,
                        percent: Some(p),
                    })
                })?;
            }
            Ok(())
        })?;
        writer.execute_batch(NORMAL_CACHE)?;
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
            account: Mutex::new(String::new()),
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

    /// Hand cached pages back to the allocator, as while Sup waits in the
    /// tray. They load again from disk when needed.
    pub fn shrink_memory(&self) -> Result<()> {
        self.write().execute_batch("PRAGMA shrink_memory;")?;
        for reader in &self.readers {
            let conn = reader.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch("PRAGMA shrink_memory;")?;
        }
        Ok(())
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

    /// Record a chat's disappearing-message timer, `seconds` or 0 for off,
    /// as set at `ts` in Unix milliseconds. An older setting than the one
    /// stored changes nothing. Returns whether the timer changed.
    pub fn set_timer(&self, chat: &str, seconds: u32, ts: i64) -> Result<bool> {
        let conn = self.write();
        let before: Option<i64> = conn
            .query_row("SELECT timer FROM chats WHERE jid = ?1", [chat], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(before) = before else {
            return Ok(false);
        };
        conn.execute(
            "UPDATE chats SET timer = ?2, timer_at = ?3 WHERE jid = ?1 AND timer_at <= ?3",
            params![chat, seconds, ts],
        )?;
        let after: i64 = conn.query_row("SELECT timer FROM chats WHERE jid = ?1", [chat], |r| {
            r.get(0)
        })?;
        Ok(before != after)
    }

    /// A chat's disappearing-message timer in seconds. 0 when off or
    /// unknown.
    pub fn timer(&self, chat: &str) -> Result<u32> {
        let timer: Option<i64> = self.read(|c| {
            c.query_row("SELECT timer FROM chats WHERE jid = ?1", [chat], |r| {
                r.get(0)
            })
            .optional()
        })?;
        Ok(timer.unwrap_or(0).clamp(0, u32::MAX as i64) as u32)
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
        // A message we queue in a chat with a timer disappears with it, on
        // this PC and, through the timer it carries, everywhere else.
        let expires_at = match m.expires_at {
            None if m.from_me && m.delivery == Delivery::Pending => {
                let timer: i64 = tx
                    .query_row("SELECT timer FROM chats WHERE jid = ?1", [m.chat], |r| {
                        r.get(0)
                    })
                    .optional()?
                    .unwrap_or(0);
                (timer > 0).then(|| m.ts + timer * 1000)
            }
            given => given,
        };
        let f = if m.view_once {
            Fields::default()
        } else {
            searchable(m.text, m.media, m.extra)
        };
        // Another of our devices already read the chat past this message.
        let seen = m.from_me
            || tx
                .query_row(
                    "SELECT read_until FROM chats WHERE jid = ?1",
                    [m.chat],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
                .is_some_and(|until| m.ts <= until);
        tx.execute(
            "INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, quote, seen, expires_at, view_once, search_file, search_link)
             VALUES (?1, ?2, ?3, ?10, ?4, ?5, ?6, ?7, ?8, ?9, ?15, ?11, ?12, ?13, ?14)",
            params![
                m.chat,
                m.remote_id,
                m.sender,
                m.from_me,
                if m.view_once { VIEW_ONCE_TEXT } else { m.text },
                f.body,
                m.ts,
                rank(m.delivery),
                m.quote,
                m.sender_name,
                expires_at,
                m.view_once,
                f.file,
                f.link,
                seen
            ],
        )?;
        let id = tx.last_insert_rowid();
        if !m.view_once {
            set_media(&tx, id, m.media)?;
            set_extra(&tx, id, m.extra)?;
        }
        tx.execute(
            "UPDATE chats SET updated_at = max(updated_at, ?2), unread = unread + ?3 WHERE jid = ?1",
            params![m.chat, m.ts, !seen as i64],
        )?;
        // Our message, sent from here or another device, waits for these
        // people's receipts. History never lists anyone. Receipts that
        // came before the message apply now.
        if m.from_me {
            self.add_recipients(&tx, id, m.chat)?;
            receipts::apply_early(&tx, id, m.remote_id)?;
        }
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
            if !m.votes.is_empty() {
                m.votes = merge_votes(std::mem::take(&mut m.votes), &names);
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
                        let mentions = if deleted {
                            vec![]
                        } else {
                            mention_digits(&excerpt)
                                .into_iter()
                                .filter_map(|d| resolve_mention(d, names))
                                .collect()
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
                            mentions,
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

    /// Drop the cached names, so the next read rebuilds them.
    #[cfg(test)]
    pub(crate) fn forget_names(&self) {
        *self.names.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Apply a change to the cached names in place. A rebuild reads every
    /// contact and alias, and a reconnect can bring hundreds of new push
    /// names and aliases one by one. `change` returns false when it cannot
    /// match what a rebuild would give; the cache then goes.
    fn patch_names(&self, change: impl FnOnce(&mut Names) -> bool) {
        let mut cached = self.names.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(names) = cached.as_mut()
            && !change(Arc::make_mut(names))
        {
            *cached = None;
        }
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
            .any(|m| m.extra.rich.as_ref().is_some_and(takes_votes))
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
                        ..Default::default()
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
            .filter(|m| m.extra.rich.as_ref().is_some_and(takes_votes))
        else {
            return Ok(None);
        };
        // The same person may have voted under their LID and their phone
        // number. Their newest vote counts once, whichever form it used.
        let names = self.names()?;
        let other = names.counterpart(voter).map(str::to_owned);
        let conn = self.write();
        let newer: Option<i64> = conn
            .query_row(
                "SELECT MAX(ts) FROM poll_votes WHERE message = ?1 AND voter IN (?2, ?3)",
                params![m.id, voter, other.as_deref().unwrap_or(voter)],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if newer.is_some_and(|t| t > ts) {
            return Ok(None);
        }
        if let Some(other) = &other {
            conn.execute(
                "DELETE FROM poll_votes WHERE message = ?1 AND voter = ?2",
                params![m.id, other],
            )?;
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

    /// Keep the secrets of polls and events already stored. Keys for unknown,
    /// deleted or other messages drop. Returns how many were kept.
    pub fn set_poll_keys(&self, keys: &[PollKey]) -> Result<usize> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let mut kept = 0;
        {
            let mut find = tx.prepare_cached(
                "SELECT id, rich FROM messages WHERE chat = ?1 AND remote_id = ?2 AND deleted = 0",
            )?;
            let mut put = tx.prepare_cached(
                "INSERT INTO poll_keys (message, creator, secret) VALUES (?1, ?2, ?3)
                 ON CONFLICT (message) DO UPDATE SET creator = excluded.creator, secret = excluded.secret",
            )?;
            for key in keys.iter().filter(|k| k.secret.len() == 32) {
                let row: Option<(i64, Option<String>)> = find
                    .query_row(params![key.chat, key.id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                let Some((id, Some(rich))) = row else {
                    continue;
                };
                if Rich::decode(&rich).as_ref().is_some_and(takes_votes) {
                    put.execute(params![id, key.creator, key.secret])?;
                    kept += 1;
                }
            }
        }
        tx.commit()?;
        Ok(kept)
    }

    /// The key of poll `remote_id`, with its options.
    pub fn poll_key(&self, chat: &str, remote_id: &str) -> Result<Option<PollKey>> {
        Ok(self
            .poll_keys_where("m.chat = ?1 AND m.remote_id = ?2", params![chat, remote_id])?
            .pop())
    }

    /// The keys of the newest `limit` polls, newest first.
    pub fn recent_poll_keys(&self, limit: usize) -> Result<Vec<PollKey>> {
        self.poll_keys_where(
            "1 ORDER BY m.ts DESC, m.id DESC LIMIT ?1",
            params![limit as i64],
        )
    }

    fn poll_keys_where(&self, filter: &str, args: impl rusqlite::Params) -> Result<Vec<PollKey>> {
        let sql = format!(
            "SELECT m.chat, m.remote_id, k.creator, k.secret, m.rich
             FROM poll_keys k JOIN messages m ON m.id = k.message
             WHERE m.deleted = 0 AND {filter}"
        );
        self.read(|c| {
            c.prepare_cached(&sql)?
                .query_map(args, |r| {
                    let rich: Option<String> = r.get(4)?;
                    let options = match rich.as_deref().and_then(Rich::decode) {
                        Some(Rich::Poll(p)) => p.options,
                        _ => vec![],
                    };
                    Ok(PollKey {
                        chat: r.get(0)?,
                        id: r.get(1)?,
                        creator: r.get(2)?,
                        secret: r.get(3)?,
                        options,
                    })
                })?
                .collect()
        })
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
        let id: Option<i64> = conn
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        let f = refold(&conn, id, text)?;
        let changed = conn.execute(
            "UPDATE messages SET text = ?2, search = ?3, search_file = ?4, search_link = ?5, edited = 1
             WHERE id = ?1 AND deleted = 0 AND view_once = 0",
            params![id, text, f.body, f.file, f.link],
        )?;
        drop(conn);
        if changed == 0 {
            return Ok(None);
        }
        self.find(chat, remote_id)
    }

    /// Replace or remove the link preview of a text message, as an edit
    /// does. Other structured content stays. Returns the changed row.
    pub fn set_link(
        &self,
        chat: &str,
        remote_id: &str,
        preview: Option<&sup_core::rich::LinkPreview>,
    ) -> Result<Option<StoredMessage>> {
        let conn = self.write();
        let row: Option<(i64, String, String, Option<String>)> = conn
            .query_row(
                "SELECT id, text, coalesce(media_name, ''), rich FROM messages
                 WHERE chat = ?1 AND remote_id = ?2 AND deleted = 0 AND view_once = 0",
                params![chat, remote_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((id, text, name, rich)) = row else {
            return Ok(None);
        };
        if !matches!(
            rich.and_then(|t| Rich::decode(&t)),
            None | Some(Rich::Link(_))
        ) {
            return Ok(None);
        }
        let rich = preview.map(|p| Rich::Link(p.clone()));
        let f = fields(&text, &name, rich.as_ref());
        let thumb = rich.as_ref().map(Rich::thumbnail).filter(|t| !t.is_empty());
        conn.execute(
            "UPDATE messages SET rich = ?2, rich_thumb = ?3, search = ?4, search_file = ?5,
                 search_link = ?6
             WHERE id = ?1",
            params![
                id,
                rich.as_ref().map(Rich::encode),
                thumb,
                f.body,
                f.file,
                f.link
            ],
        )?;
        drop(conn);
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

    /// Search with filters, newest first: by archive order, or by time for
    /// starred messages and date ranges without words. `before` continues
    /// from the last result of the previous page. Plain words match the
    /// text, file name or link fields; `file:` and `link:` words match only
    /// their field. Words of three or more characters match anywhere,
    /// shorter words at the start of a word. Senders and chats match by
    /// display name: the address book, push names and aliases. A filter
    /// with only a chat returns nothing.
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
        let mut words: Vec<(String, &[&str])> = vec![];
        words.extend(f.words().into_iter().map(|w| (w, FIELDS)));
        words.extend(f.file_words().into_iter().map(|w| (w, &FIELDS[1..2])));
        words.extend(f.link_words().into_iter().map(|w| (w, &FIELDS[2..3])));
        // Conditions every plan shares. Deleted and view-once rows keep no
        // text, so filters alone must skip them too.
        let Some(Scope { index, row, args }) = self.scope(f)? else {
            return Ok(vec![]);
        };
        let filters = format!(" AND m.deleted = 0 AND m.view_once = 0{index}{row}");
        let senders = f
            .from
            .as_deref()
            .map(str::trim)
            .is_some_and(|n| !n.is_empty() && !means_me(n));
        let chats = f.chat_name.as_deref().is_some_and(|n| !n.trim().is_empty());
        let plan = Plan {
            words: &words,
            filters: &filters,
            args: &args,
        };

        // Pick the index that bounds the work. Words of two or more
        // characters go through the trigram index: the space before every
        // indexed word makes a two-letter word three characters long.
        // Without such words, one chat, a few chats or a few senders read
        // their own rows; starred rows and date ranges walk their time
        // indexes; anything else walks rows newest first.
        let by_rows = if f.chat.is_some() || chats {
            Some(Drive::Chat)
        } else if senders {
            Some(Drive::Senders)
        } else if f.after.is_some() || f.before.is_some() {
            Some(Drive::Days)
        } else {
            None
        };
        let Some(terms) = plan.terms() else {
            let drive = by_rows.unwrap_or(if f.starred {
                Drive::Starred
            } else {
                Drive::Rows
            });
            // Time indexes list rows by time; the rest by row ID.
            let check = if matches!(drive, Drive::Starred | Drive::Days) {
                Check::LikeByTime
            } else {
                Check::Like
            };
            return self.run(&plan, drive, check, before.map(Bound::Below), limit);
        };
        // A date range checks its rows by time, not by ID, so words walk the
        // trigram index with the dates as a condition.
        let Some(drive) = by_rows.filter(|d| *d != Drive::Days) else {
            // Every row older than the range's end has a row ID up to the
            // largest the time index holds for it. Reading that from the
            // index is far cheaper than reading every newer match.
            let ceiling = match f.before {
                Some(end) => Some(self.read(|c| {
                    c.prepare_cached(
                        "SELECT coalesce(max(rowid), 0) + 1 FROM messages
                         INDEXED BY messages_by_ts WHERE ts < ?1",
                    )?
                    .query_row([end], |r| r.get::<_, i64>(0))
                })?),
                None => None,
            };
            let below = match (before, ceiling) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            return self.run(
                &plan,
                Drive::Words,
                Check::Index(&terms),
                below.map(Bound::Below),
                limit,
            );
        };
        // Words under a narrow filter. The trigram index lists the newest
        // matching row IDs, a window at a time, and the filter's own index
        // keeps those it holds, without reading any row's text. Rare words
        // end in the first window. Common words that the filter's rows lack
        // stop after a few windows and read the filter's rows instead,
        // below the last ID checked.
        let mut rows = vec![];
        let mut below = before;
        for _ in 0..ROUNDS {
            let ids: Vec<i64> = self.read(|c| {
                let mut sql =
                    String::from("SELECT rowid FROM messages_tri WHERE messages_tri MATCH ?");
                let mut window: Vec<Value> = vec![terms.clone().into()];
                if let Some(id) = below {
                    sql.push_str(" AND rowid < ?");
                    window.push(id.into());
                }
                sql.push_str(&format!(" ORDER BY rowid DESC LIMIT {WINDOW}"));
                c.prepare_cached(&sql)?
                    .query_map(rusqlite::params_from_iter(window.iter()), |r| r.get(0))?
                    .collect()
            })?;
            let Some(&floor) = ids.last() else {
                return Ok(rows);
            };
            let found = self.run(&plan, drive, Check::Ids(&ids), None, limit - rows.len())?;
            rows.extend(found);
            if rows.len() >= limit || ids.len() < WINDOW {
                return Ok(rows);
            }
            below = Some(floor);
        }
        let rest = self.run(
            &plan,
            drive,
            Check::Like,
            below.map(Bound::Below),
            limit - rows.len(),
        )?;
        rows.extend(rest);
        Ok(rows)
    }

    /// Which messages a filter allows, words aside. `None` when a name in
    /// it matches nobody, so nothing can match.
    pub fn scope(&self, f: &SearchFilter) -> Result<Option<Scope>> {
        use rusqlite::types::Value;
        let (mut index, mut row) = (String::new(), String::new());
        let mut args: Vec<Value> = vec![];
        if f.starred {
            row.push_str(" AND m.starred = 1");
        }
        if let Some(chat) = &f.chat {
            index.push_str(" AND m.chat = ?");
            args.push(chat.clone().into());
        }
        // Senders and chats resolve to addresses first. A name that matches
        // nobody matches no message.
        let mut senders = None;
        if let Some(from) = f.from.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            if means_me(from) {
                row.push_str(" AND m.from_me = 1");
            } else {
                senders = Some(self.names()?.people_named(&search_key(from)));
            }
        }
        let chats = match f.chat_name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => Some(self.chats_named(name)?),
            _ => None,
        };
        if senders.as_ref().is_some_and(Vec::is_empty) || chats.as_ref().is_some_and(Vec::is_empty)
        {
            return Ok(None);
        }
        if let Some(jids) = &senders {
            index.push_str(" AND m.sender IN (SELECT value FROM json_each(?))");
            row.push_str(" AND m.from_me = 0");
            args.push(json_list(jids).into());
        }
        if let Some(jids) = &chats {
            index.push_str(" AND m.chat IN (SELECT value FROM json_each(?))");
            args.push(json_list(jids).into());
        }
        // Media rows carry their kind. Rows stored before media details
        // existed kept a text label such as `Photo: caption` instead.
        match f.kind {
            Some(Kind::Image) => row.push_str(
                " AND (m.media_kind = 'photo' OR (m.media_kind IS NULL
                   AND (m.text = 'Photo' OR substr(m.text, 1, 7) = 'Photo: ')))",
            ),
            Some(Kind::Video) => row.push_str(
                " AND (m.media_kind IN ('video', 'gif') OR (m.media_kind IS NULL
                   AND (m.text = 'Video' OR substr(m.text, 1, 7) = 'Video: ')))",
            ),
            Some(Kind::Document) => row.push_str(
                " AND (m.media_kind = 'document' OR (m.media_kind IS NULL
                   AND (m.text = 'Document' OR substr(m.text, 1, 10) = 'Document: ')))",
            ),
            Some(Kind::Voice) => row.push_str(
                " AND (m.media_kind IN ('voice', 'audio')
                   OR (m.media_kind IS NULL AND m.text = 'Voice message'))",
            ),
            Some(Kind::Link) => row.push_str(" AND m.search_link != ''"),
            None => {}
        }
        if f.file.is_some() {
            row.push_str(" AND m.search_file != ''");
        }
        if f.link.is_some() {
            row.push_str(" AND m.search_link != ''");
        }
        if let Some(after) = f.after {
            index.push_str(" AND m.ts >= ?");
            args.push(after.into());
        }
        if let Some(end) = f.before {
            index.push_str(" AND m.ts < ?");
            args.push(end.into());
        }
        Ok(Some(Scope { index, row, args }))
    }

    /// Rows this connection changed since it opened. Equal numbers mean
    /// nothing was written in between.
    pub fn changes(&self) -> u64 {
        self.write().total_changes()
    }

    /// One search query: `drive` picks the index and `check` how words
    /// match. Results come newest first by row ID, or by time for
    /// [`Check::LikeByTime`].
    fn run(
        &self,
        plan: &Plan,
        drive: Drive,
        check: Check,
        bound: Option<Bound>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        let terms = match check {
            Check::Index(terms) => Some(terms),
            _ => None,
        };
        let by_time = matches!(check, Check::LikeByTime);
        // Words the trigram index already matched skip LIKE.
        let indexed = matches!(check, Check::Index(_) | Check::Ids(_));
        use rusqlite::types::Value;
        let columns = COLUMNS
            .split(", ")
            .map(|c| format!("m.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let index = match drive {
            Drive::Words => "",
            Drive::Chat => " INDEXED BY messages_by_chat",
            Drive::Senders => " INDEXED BY messages_by_sender",
            Drive::Starred => " INDEXED BY messages_starred",
            Drive::Days => " INDEXED BY messages_by_ts",
            Drive::Rows => "",
        };
        let mut args: Vec<Value> = vec![];
        let mut sql = match terms {
            Some(terms) => {
                args.push(terms.to_string().into());
                format!(
                    "SELECT {columns} FROM messages_tri t JOIN messages m ON m.id = t.rowid
                     WHERE messages_tri MATCH ?"
                )
            }
            None => format!("SELECT {columns} FROM messages m{index} WHERE 1"),
        };
        if let Check::Ids(ids) = check {
            let list: Vec<String> = ids.iter().map(i64::to_string).collect();
            sql.push_str(" AND m.id IN (SELECT value FROM json_each(?))");
            args.push(format!("[{}]", list.join(",")).into());
        }
        for (w, cols) in plan.words {
            if indexed && w.chars().count() >= 2 {
                continue;
            }
            // Long words anywhere, short words at the start of a word.
            let pattern: Value = if w.chars().count() >= 3 {
                format!("%{}%", like(w))
            } else {
                format!("% {}%", like(w))
            }
            .into();
            let any = cols
                .iter()
                .map(|c| format!("m.{c} LIKE ? ESCAPE '!'"))
                .collect::<Vec<_>>()
                .join(" OR ");
            sql.push_str(&format!(" AND ({any})"));
            args.extend(std::iter::repeat_n(pattern, cols.len()));
        }
        sql.push_str(plan.filters);
        args.extend(plan.args.iter().cloned());
        // The trigram index honors row ID bounds on its own column.
        let id = if terms.is_some() { "t.rowid" } else { "m.id" };
        match bound {
            Some(Bound::Below(id)) if by_time => {
                sql.push_str(" AND (m.ts, m.id) < (SELECT ts, id FROM messages WHERE id = ?)");
                args.push(id.into());
            }
            Some(Bound::Below(below)) => {
                sql.push_str(&format!(" AND {id} < ?"));
                args.push(below.into());
            }
            None => {}
        }
        sql.push_str(if by_time {
            " ORDER BY m.ts DESC, m.id DESC"
        } else if terms.is_some() {
            " ORDER BY t.rowid DESC"
        } else {
            " ORDER BY m.id DESC"
        });
        sql.push_str(&format!(" LIMIT {limit}"));
        let mut rows: Vec<StoredMessage> = self.read(|c| {
            c.prepare_cached(&sql)?
                .query_map(rusqlite::params_from_iter(args.iter()), message)?
                .collect()
        })?;
        self.name_rows(&mut rows)?;
        Ok(rows)
    }

    /// Chats whose display name contains `name`, folded as search folds.
    /// Direct chats go by the address book first, as the chat list shows
    /// them.
    fn chats_named(&self, name: &str) -> Result<Vec<String>> {
        let key = search_key(name);
        let names = self.names()?;
        let chats: Vec<(String, String)> = self.read(|c| {
            c.prepare_cached("SELECT jid, name FROM chats")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })?;
        Ok(chats
            .into_iter()
            .filter(|(jid, stored)| search_key(&names.chat(jid, stored)).contains(&key))
            .map(|(jid, _)| jid)
            .collect())
    }

    /// Store many messages in one transaction, as history sync and imports
    /// do. Duplicates are skipped. They count as already seen, so opening a
    /// chat never sends read receipts for old history.
    pub fn insert_many(&self, messages: &[NewMessage]) -> Result<usize> {
        let mut conn = self.write();
        let bulk = messages.len() >= BULK_ROWS;
        if bulk {
            conn.execute_batch(BULK_CACHE)?;
        }
        let tx = conn.transaction()?;
        let mut added = 0;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, quote, seen, expires_at, view_once, search_file, search_link, played)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?12, ?13, ?14, NOT ?5)
                 ON CONFLICT (chat, remote_id) DO NOTHING",
            )?;
            let mut touch = tx.prepare_cached(
                "UPDATE chats SET updated_at = max(updated_at, ?2) WHERE jid = ?1",
            )?;
            for m in messages {
                let f = if m.view_once {
                    Fields::default()
                } else {
                    searchable(m.text, m.media, m.extra)
                };
                let inserted = insert.execute(params![
                    m.chat,
                    m.remote_id,
                    m.sender,
                    m.sender_name,
                    m.from_me,
                    if m.view_once { VIEW_ONCE_TEXT } else { m.text },
                    f.body,
                    m.ts,
                    rank(m.delivery),
                    m.quote,
                    m.expires_at,
                    m.view_once,
                    f.file,
                    f.link
                ])?;
                if inserted == 1 {
                    let id = tx.last_insert_rowid();
                    if !m.view_once {
                        set_media(&tx, id, m.media)?;
                        set_extra(&tx, id, m.extra)?;
                    }
                    if m.from_me {
                        receipts::apply_early(&tx, id, m.remote_id)?;
                    }
                }
                added += inserted;
                touch.execute(params![m.chat, m.ts])?;
            }
        }
        tx.commit()?;
        if bulk {
            conn.execute_batch(NORMAL_CACHE)?;
        }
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
                    let f = searchable(m.text, m.media, m.extra);
                    tx.execute(
                        "UPDATE messages SET text = ?2, search = ?3, search_file = ?4, search_link = ?5
                         WHERE id = ?1",
                        params![id, m.text, f.body, f.file, f.link],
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
                    let f = searchable(m.text, None, m.extra);
                    tx.execute(
                        "UPDATE messages SET text = ?2, search = ?3, search_file = ?4, search_link = ?5
                         WHERE id = ?1",
                        params![id, m.text, f.body, f.file, f.link],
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
        self.patch_names(|n| {
            n.set_book(jid, name);
            true
        });
        Ok(())
    }

    /// The address book: each person with an address book name and a
    /// phone number, as (phone-number address, name), sorted by name. An
    /// LID entry counts under its phone number when an alias names it;
    /// otherwise it drops, since it has no number to share.
    pub fn address_book(&self) -> Result<Vec<(String, String)>> {
        let names = self.names()?;
        let rows: Vec<(String, String)> = self.read(|c| {
            c.prepare_cached("SELECT jid, name FROM contacts WHERE name != ''")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })?;
        let mut book: HashMap<String, String> = HashMap::new();
        for (jid, name) in rows {
            if let Some(pn) = names.pn(&jid) {
                book.entry(pn.to_owned()).or_insert(name);
            }
        }
        let mut out: Vec<(String, String)> = book.into_iter().collect();
        out.sort_by(|a, b| {
            sup_core::search_key(&a.1)
                .cmp(&sup_core::search_key(&b.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        Ok(out)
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
                        changed.push((jid.clone(), name));
                    }
                }
            }
            tx.commit()?;
        }
        if !changed.is_empty() {
            self.patch_names(|n| {
                for (jid, name) in &changed {
                    n.set_push(jid, name);
                }
                true
            });
        }
        Ok(changed.into_iter().map(|(jid, _)| jid).collect())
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
            // A rebuild settles a moved alias or a number with two LIDs by
            // table order, so only pairs new on both sides apply in place.
            self.patch_names(|n| {
                for (lid, pn) in &changed {
                    if n.counterpart(lid).is_some() || n.counterpart(pn).is_some() {
                        return false;
                    }
                    n.alias(lid, pn);
                }
                true
            });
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
            "UPDATE messages SET text = '', search = '', search_file = '', search_link = '',
                 quote = NULL, deleted = 1,
                 media_kind = NULL, media_mime = NULL, media_size = NULL, media_name = NULL,
                 media_seconds = NULL, media_width = NULL, media_height = NULL,
                 media_thumb = NULL, media_handle = NULL, rich = NULL, rich_thumb = NULL,
                 header = NULL, flags = 0, media_pages = NULL, pinned_at = 0, played = 0,
                 media_sound = NULL, starred = 0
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
        conn.execute(
            "DELETE FROM transcripts WHERE message IN
                 (SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2)",
            params![chat, remote_id],
        )?;
        conn.execute(
            "DELETE FROM poll_keys WHERE message IN
                 (SELECT id FROM messages WHERE chat = ?1 AND remote_id = ?2)",
            params![chat, remote_id],
        )?;
        conn.execute(
            "DELETE FROM receipts WHERE message IN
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

    /// What message `id` says, if it was written down. Empty when nobody
    /// speaks in it.
    pub fn transcript(&self, id: i64) -> Result<Option<String>> {
        self.read(|c| {
            c.prepare_cached("SELECT text FROM transcripts WHERE message = ?1")?
                .query_row([id], |r| r.get(0))
                .optional()
        })
    }

    /// Keep what message `id` says, as `model` heard it. Returns false when
    /// the message is gone, has no file or can only be viewed once.
    pub fn set_transcript(&self, id: i64, text: &str, model: &str) -> Result<bool> {
        let changed = self.write().execute(
            "INSERT INTO transcripts (message, text, model)
                 SELECT id, ?2, ?3 FROM messages
                 WHERE id = ?1 AND deleted = 0 AND view_once = 0 AND media_kind IS NOT NULL
             ON CONFLICT(message) DO UPDATE SET text = excluded.text, model = excluded.model",
            params![id, text, model],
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
        // Many rows at once, as after days offline, touch the search index
        // all over. See `BULK_CACHE`.
        let bulk = gone.len() >= BULK_ROWS;
        if bulk {
            tx.execute_batch(BULK_CACHE)?;
        }
        tx.execute("DELETE FROM messages WHERE expires_at <= ?1", [now])?;
        tx.commit()?;
        if bulk {
            conn.execute_batch(NORMAL_CACHE)?;
        }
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
        let f = refold(&conn, id, text)?;
        let changed = conn.execute(
            "UPDATE messages SET text = ?2, search = ?3, search_file = ?4, search_link = ?5
             WHERE id = ?1 AND from_me = 1 AND delivery IN (1, 5) AND attempts = 0",
            params![id, text, f.body, f.file, f.link],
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

    /// Put an HD copy's file on the message it upgrades. The row, its
    /// caption, reactions and replies stay.
    pub fn upgrade_media(&self, id: i64, media: &MediaInfo) -> Result<Option<StoredMessage>> {
        {
            let conn = self.write();
            set_media(&conn, id, Some(media))?;
        }
        self.get(id)
    }

    /// Raise a chat's unread count to `count`, never lowering it.
    pub fn raise_unread(&self, jid: &str, count: u32) -> Result<bool> {
        let changed = self.write().execute(
            "UPDATE chats SET unread = ?2 WHERE jid = ?1 AND unread < ?2",
            params![jid, count],
        )?;
        Ok(changed > 0)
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

    /// Another of our devices read messages `ids` in `chat` at `ts`.
    /// Everything received there up to then counts as read, now and when
    /// it arrives later. The unread count keeps only newer messages; a
    /// chat marked unread stays marked. Returns whether the count changed.
    pub fn read_elsewhere_until(&self, chat: &str, ids: &[String], ts: i64) -> Result<bool> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let mut until = ts;
        {
            let mut find = tx.prepare_cached(
                "SELECT ts FROM messages WHERE chat = ?1 AND remote_id = ?2 AND from_me = 0",
            )?;
            for id in ids {
                if let Some(t) = find
                    .query_row(params![chat, id], |r| r.get::<_, i64>(0))
                    .optional()?
                {
                    until = until.max(t);
                }
            }
        }
        if tx.execute(
            "UPDATE chats SET read_until = max(read_until, ?2) WHERE jid = ?1",
            params![chat, until],
        )? == 0
        {
            return Ok(false);
        }
        tx.execute(
            "UPDATE messages SET seen = 1
             WHERE chat = ?1 AND seen = 0 AND from_me = 0 AND ts <= ?2",
            params![chat, until],
        )?;
        let changed = tx.execute(
            "UPDATE chats SET unread = min(unread,
                 (SELECT count(*) FROM messages WHERE chat = ?1 AND seen = 0 AND from_me = 0))
             WHERE jid = ?1 AND unread > (SELECT count(*) FROM messages
                 WHERE chat = ?1 AND seen = 0 AND from_me = 0)",
            [chat],
        )?;
        tx.commit()?;
        Ok(changed > 0)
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
                "SELECT {COLUMNS} FROM messages WHERE starred = 1 AND deleted = 0 ORDER BY ts DESC, id DESC LIMIT ?1"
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

    /// The first message of a chat at or after `ts`, in Unix milliseconds.
    pub fn first_since(&self, chat: &str, ts: i64) -> Result<Option<i64>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT id FROM messages WHERE chat = ?1 AND ts >= ?2
                 ORDER BY ts, id LIMIT 1",
            )?
            .query_row(params![chat, ts], |r| r.get(0))
            .optional()
        })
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
