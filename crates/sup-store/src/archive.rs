use crate::{Key, Result, migrate, open_keyed};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use sup_core::{Delivery, search_key};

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
];

#[derive(Clone, Debug, PartialEq)]
pub struct ChatRecord {
    pub jid: String,
    pub name: String,
    pub is_group: bool,
    pub unread: u32,
    pub updated_at: i64,
}

#[derive(Clone, Debug)]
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
}

#[derive(Clone, Debug, PartialEq)]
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
}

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

const COLUMNS: &str =
    "id, chat, remote_id, sender, sender_name, from_me, text, ts, delivery, quote, attempts";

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
    })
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
        migrate(&mut writer, STEPS)?;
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
            "INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, quote, seen)
             VALUES (?1, ?2, ?3, ?10, ?4, ?5, ?6, ?7, ?8, ?9, ?4)",
            params![
                m.chat,
                m.remote_id,
                m.sender,
                m.from_me,
                m.text,
                search_key(m.text),
                m.ts,
                rank(m.delivery),
                m.quote,
                m.sender_name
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

    /// A page of a chat, oldest first, ending before `before` when given.
    pub fn messages(
        &self,
        chat: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        let mut rows = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM messages WHERE chat = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3"
            ))?
            .query_map(params![chat, before.unwrap_or(i64::MAX), limit as i64], message)?
            .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.reverse();
        Ok(rows)
    }

    pub fn get(&self, id: i64) -> Result<Option<StoredMessage>> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {COLUMNS} FROM messages WHERE id = ?1"),
                [id],
                message,
            )
            .optional()
        })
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

    /// Full-text search over folded text. Each word matches as a prefix.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<StoredMessage>> {
        let terms: Vec<String> = search_key(query)
            .split_whitespace()
            .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
            .collect();
        if terms.is_empty() {
            return Ok(vec![]);
        }
        let fts = terms.join(" ");
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {} FROM messages_fts f JOIN messages m ON m.id = f.rowid
                 WHERE messages_fts MATCH ?1 ORDER BY m.id DESC LIMIT ?2",
                COLUMNS
                    .split(", ")
                    .map(|col| format!("m.{col}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))?
            .query_map(params![fts, limit as i64], message)?
            .collect()
        })
    }

    pub fn message_count(&self) -> Result<i64> {
        self.read(|c| c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0)))
    }
}
