use crate::{Key, Result, migrate, open_keyed};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use sup_core::{
    Delivery, index_text,
    query::{Kind, SearchFilter, means_me},
    search_key,
};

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

const COLUMNS: &str = "id, chat, remote_id, sender, sender_name, from_me, text, ts, delivery, quote, attempts, edited, deleted, view_once, expires_at";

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
    })
}

/// Recompute the search column with the current folding rules. The update
/// trigger refreshes the index.
fn reindex(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    let rows: Vec<(i64, String)> = tx
        .prepare("SELECT id, text FROM messages WHERE deleted = 0 AND view_once = 0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, text) in rows {
        tx.execute(
            "UPDATE messages SET search = ?2 WHERE id = ?1",
            params![id, index_text(&text)],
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
fn like(w: &str) -> String {
    w.replace('!', "!!").replace('%', "!%").replace('_', "!_")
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
                if m.view_once { String::new() } else { index_text(m.text) },
                m.ts,
                rank(m.delivery),
                m.quote,
                m.sender_name,
                m.expires_at,
                m.view_once
            ],
        )?;
        let id = tx.last_insert_rowid();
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
        let changed = self.write().execute(
            "UPDATE messages SET text = ?3, search = ?4, edited = 1
             WHERE chat = ?1 AND remote_id = ?2 AND deleted = 0 AND view_once = 0",
            params![chat, remote_id, text, index_text(text)],
        )?;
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
    /// Starring is not stored yet, so a starred filter finds nothing.
    pub fn search_filtered(
        &self,
        f: &SearchFilter,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        use rusqlite::types::Value;
        if f.is_empty() || f.starred {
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
        match f.kind {
            Some(Kind::Image) => {
                filters.push_str(" AND (m.text = 'Photo' OR substr(m.text, 1, 7) = 'Photo: ')")
            }
            Some(Kind::Document) => filters
                .push_str(" AND (m.text = 'Document' OR substr(m.text, 1, 10) = 'Document: ')"),
            Some(Kind::Voice) => filters.push_str(" AND m.text = 'Voice message'"),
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
        self.read(|c| {
            c.prepare_cached(&sql)?
                .query_map(rusqlite::params_from_iter(args.iter()), message)?
                .collect()
        })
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
                added += insert.execute(params![
                    m.chat,
                    m.remote_id,
                    m.sender,
                    m.sender_name,
                    m.from_me,
                    if m.view_once { VIEW_ONCE_TEXT } else { m.text },
                    if m.view_once {
                        String::new()
                    } else {
                        index_text(m.text)
                    },
                    m.ts,
                    rank(m.delivery),
                    m.quote,
                    m.expires_at,
                    m.view_once
                ])?;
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
            "UPDATE messages SET text = '', search = '', quote = NULL, deleted = 1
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
        let changed = self.write().execute(
            "UPDATE messages SET text = ?2, search = ?3
             WHERE id = ?1 AND from_me = 1 AND delivery IN (1, 5) AND attempts = 0",
            params![id, text, index_text(text)],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get(id)
    }

    pub fn message_count(&self) -> Result<i64> {
        self.read(|c| c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0)))
    }
}
