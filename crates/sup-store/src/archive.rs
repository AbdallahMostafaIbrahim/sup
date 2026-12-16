use crate::{Key, Result, migrate, open_keyed};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use sup_core::{Delivery, MediaInfo, MediaKind, index_text};

/// Migrations for the history archive, in order. Never edit a released step.
const STEPS: &[&str] = &[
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
];

/// The sender key for our own reactions.
pub const ME: &str = "me";

/// Text kept for content Sup must not store, such as view-once media.
pub const VIEW_ONCE_TEXT: &str = "View-once message. Open it on your phone.";

#[derive(Clone, Debug, PartialEq)]
pub struct ChatRecord {
    pub jid: String,
    pub name: String,
    pub is_group: bool,
    pub unread: u32,
    pub updated_at: i64,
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub jid: String,
    pub name: String,
    pub role: String,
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
    /// One reaction per sender, oldest first.
    pub reactions: Vec<StoredReaction>,
    pub media: Option<MediaInfo>,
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

const COLUMNS: &str = "id, chat, remote_id, sender, sender_name, from_me, text, ts, delivery, quote, attempts, edited, deleted, view_once, expires_at, media_kind, media_mime, media_size, media_name, media_seconds, media_width, media_height, media_thumb, media_handle";

/// What the search index holds for a message: its text and a file name.
fn searchable(text: &str, media: Option<&MediaInfo>) -> String {
    name_search(text, media.map(|m| m.file_name.as_str()))
}

fn name_search(text: &str, name: Option<&str>) -> String {
    match name.filter(|n| !n.is_empty()) {
        Some(name) => index_text(&format!("{text} {name}")),
        None => index_text(text),
    }
}

fn media(r: &Row) -> rusqlite::Result<Option<MediaInfo>> {
    let Some(kind) = r.get::<_, Option<String>>(15)? else {
        return Ok(None);
    };
    let number =
        |i: usize| -> rusqlite::Result<i64> { Ok(r.get::<_, Option<i64>>(i)?.unwrap_or_default()) };
    Ok(Some(MediaInfo {
        kind: MediaKind::parse(&kind).unwrap_or(MediaKind::Document),
        mime: r.get::<_, Option<String>>(16)?.unwrap_or_default(),
        size: number(17)?.max(0) as u64,
        file_name: r.get::<_, Option<String>>(18)?.unwrap_or_default(),
        duration: number(19)?.clamp(0, u32::MAX as i64) as u32,
        width: number(20)?.clamp(0, u32::MAX as i64) as u32,
        height: number(21)?.clamp(0, u32::MAX as i64) as u32,
        thumbnail: r.get::<_, Option<Vec<u8>>>(22)?.unwrap_or_default(),
        handle: r.get::<_, Option<String>>(23)?.unwrap_or_default(),
    }))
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
        reactions: vec![],
        media: media(r)?,
    })
}

fn set_media(conn: &Connection, id: i64, media: Option<&MediaInfo>) -> rusqlite::Result<()> {
    let Some(m) = media else { return Ok(()) };
    conn.execute(
        "UPDATE messages SET media_kind = ?2, media_mime = ?3, media_size = ?4, media_name = ?5,
             media_seconds = ?6, media_width = ?7, media_height = ?8, media_thumb = ?9,
             media_handle = ?10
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
            (!m.thumbnail.is_empty()).then_some(&m.thumbnail),
            m.handle
        ],
    )?;
    Ok(())
}

/// Recompute the search column with the current folding rules. The update
/// trigger refreshes the index.
fn reindex(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    let rows: Vec<(i64, String, String)> = tx
        .prepare("SELECT id, text, coalesce(media_name, '') FROM messages WHERE deleted = 0 AND view_once = 0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, text, name) in rows {
        let search = name_search(&text, Some(&name));
        tx.execute(
            "UPDATE messages SET search = ?2 WHERE id = ?1",
            params![id, search],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// The message archive. One writer and a few readers, each keyed when it
/// opens, before migrations run.
pub struct Archive {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next: AtomicUsize,
}

impl Archive {
    pub fn open(path: &Path, key: &Key, readers: usize) -> Result<Self> {
        let mut writer = open_keyed(path, key)?;
        let before: u32 = writer.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        migrate(&mut writer, STEPS)?;
        if before > 0 && before < 4 {
            reindex(&mut writer)?;
        }
        let readers = (0..readers)
            .map(|_| open_keyed(path, key).map(Mutex::new))
            .collect::<Result<_>>()?;
        Ok(Self {
            writer: Mutex::new(writer),
            readers,
            next: AtomicUsize::new(0),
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

    fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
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

    pub fn chats(&self) -> Result<Vec<ChatRecord>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT jid, name, is_group, unread, updated_at FROM chats ORDER BY updated_at DESC, jid",
            )?
            .query_map([], |r| {
                Ok(ChatRecord {
                    jid: r.get(0)?,
                    name: r.get(1)?,
                    is_group: r.get(2)?,
                    unread: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            })?
            .collect()
        })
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
                    searchable(m.text, m.media)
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
        Ok(rows)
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
        Ok(())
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
        tx.execute("UPDATE chats SET unread = 0 WHERE jid = ?1", [chat])?;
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
        let folded = index_text(query);
        let words: Vec<&str> = folded.split_whitespace().collect();
        if words.is_empty() {
            return Ok(vec![]);
        }
        // Escape LIKE wildcards with `!`, so `%` in a query is plain text.
        let like = |w: &str| w.replace('!', "!!").replace('%', "!%").replace('_', "!_");
        const LIKE: &str = " AND m.search LIKE ? ESCAPE '!'";
        let columns = COLUMNS
            .split(", ")
            .map(|c| format!("m.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut args: Vec<String> = vec![];
        let mut sql;
        let long: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| w.chars().count() >= 3)
            .collect();
        if let Some(chat) = chat {
            // One chat is small: scan its rows through the chat index and
            // stop at the limit. Long words match anywhere, short words at
            // the start of a word.
            sql = format!("SELECT {columns} FROM messages m WHERE m.chat = ?");
            args.push(chat.into());
            for w in &words {
                sql.push_str(LIKE);
                args.push(if w.chars().count() >= 3 {
                    format!("%{}%", like(w))
                } else {
                    format!("% {}%", like(w))
                });
            }
            sql.push_str(" ORDER BY m.id DESC");
        } else if long.is_empty() {
            // Only short words: walk messages newest first and stop early.
            sql = format!("SELECT {columns} FROM messages m WHERE 1");
            for w in &words {
                sql.push_str(LIKE);
                args.push(format!("% {}%", like(w)));
            }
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
                    .join(" "),
            );
            for w in words.iter().filter(|w| w.chars().count() < 3) {
                sql.push_str(LIKE);
                args.push(format!("% {}%", like(w)));
            }
            sql.push_str(" ORDER BY t.rowid DESC");
        }
        sql.push_str(&format!(" LIMIT {limit}"));
        self.read(|c| {
            c.prepare_cached(&sql)?
                .query_map(rusqlite::params_from_iter(args.iter()), message)?
                .collect()
        })
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<StoredMessage>> {
        self.search_in(query, None, limit)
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
                        searchable(m.text, m.media)
                    },
                    m.ts,
                    rank(m.delivery),
                    m.quote,
                    m.expires_at,
                    m.view_once
                ])?;
                if inserted == 1 && !m.view_once {
                    set_media(&tx, tx.last_insert_rowid(), m.media)?;
                }
                added += inserted;
                touch.execute(params![m.chat, m.ts])?;
            }
        }
        tx.commit()?;
        Ok(added)
    }

    pub fn upsert_contact(&self, jid: &str, name: &str) -> Result<()> {
        self.write().execute(
            "INSERT INTO contacts (jid, name) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET name = excluded.name",
            params![jid, name],
        )?;
        Ok(())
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

    /// Members with names from contacts, admins first.
    pub fn members(&self, chat: &str) -> Result<Vec<Member>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT m.jid, coalesce(nullif(ct.name, ''), m.jid), m.role FROM members m
                 LEFT JOIN contacts ct ON ct.jid = m.jid
                 WHERE m.chat = ?1 ORDER BY m.role != 'admin', 2",
            )?
            .query_map([chat], |r| {
                Ok(Member {
                    jid: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                })
            })?
            .collect()
        })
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

    /// The sender deleted a message for everyone. Its text leaves the
    /// archive and the search index; a placeholder row keeps its place.
    pub fn revoke(&self, chat: &str, remote_id: &str) -> Result<Option<StoredMessage>> {
        let conn = self.write();
        let changed = conn.execute(
            "UPDATE messages SET text = '', search = '', quote = NULL, deleted = 1,
                 media_kind = NULL, media_mime = NULL, media_size = NULL, media_name = NULL,
                 media_seconds = NULL, media_width = NULL, media_height = NULL,
                 media_thumb = NULL, media_handle = NULL
             WHERE chat = ?1 AND remote_id = ?2 AND deleted = 0",
            params![chat, remote_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM messages WHERE chat = ?1 AND remote_id = ?2"),
                params![chat, remote_id],
                message,
            )
            .optional()?)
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

    pub fn message_count(&self) -> Result<i64> {
        self.read(|c| c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0)))
    }
}
