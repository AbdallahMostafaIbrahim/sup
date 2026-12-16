//! The encrypted media cache. Files live in `media.db`, a SQLCipher database
//! with its own key, so they are encrypted at rest like the archive. Files
//! are split into 1 MiB chunks, so no single row grows past SQLite's limits.
//!
//! The cache keeps a disk budget, 5 GB by default. When a new file pushes it
//! over, the least recently used files go first. Kept files, the ones the
//! user saved or opened and the ones they sent, are never evicted. They still
//! count toward the total.

use crate::{Key, Result, migrate, open_keyed};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// The default disk budget: 5 GB.
pub const DEFAULT_BUDGET: u64 = 5 * 1024 * 1024 * 1024;

const CHUNK: usize = 1 << 20;

/// Migrations for the media cache, in order. Never edit a released step.
const STEPS: &[&str] = &["CREATE TABLE items (
        id INTEGER PRIMARY KEY,
        chat TEXT NOT NULL,
        remote_id TEXT NOT NULL,
        size INTEGER NOT NULL,
        kept INTEGER NOT NULL DEFAULT 0,
        used_at INTEGER NOT NULL,
        UNIQUE (chat, remote_id)
    ) STRICT;
    CREATE TABLE chunks (
        item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        data BLOB NOT NULL,
        PRIMARY KEY (item, seq)
    ) STRICT;
    CREATE INDEX items_lru ON items (kept, used_at, id);"];

/// One cached file, as eviction reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    pub chat: String,
    pub remote_id: String,
    pub size: u64,
    pub kept: bool,
}

/// How much the cache holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub items: u64,
    pub bytes: u64,
    /// Bytes in kept files, which eviction skips.
    pub kept: u64,
}

pub struct MediaCache {
    conn: Mutex<Connection>,
    budget: AtomicU64,
}

impl MediaCache {
    pub fn open(path: &Path, key: &Key, budget: u64) -> Result<Self> {
        let mut conn = open_keyed(path, key)?;
        let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            // Freed pages return to the file system after eviction. This only
            // takes effect before the first table exists.
            conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")?;
        }
        migrate(&mut conn, STEPS)?;
        Ok(Self {
            conn: Mutex::new(conn),
            budget: AtomicU64::new(budget),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn budget(&self) -> u64 {
        self.budget.load(Ordering::Relaxed)
    }

    /// Change the budget. Call [`MediaCache::evict`] to apply it now.
    pub fn set_budget(&self, bytes: u64) {
        self.budget.store(bytes, Ordering::Relaxed);
    }

    /// Store a file, replacing any earlier copy, then evict down to the
    /// budget. Returns what eviction removed. `kept` files are never
    /// evicted. `now` orders files for eviction.
    pub fn put(
        &self,
        chat: &str,
        remote_id: &str,
        bytes: &[u8],
        kept: bool,
        now: i64,
    ) -> Result<Vec<Cached>> {
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let was_kept: bool = tx
                .query_row(
                    "SELECT kept FROM items WHERE chat = ?1 AND remote_id = ?2",
                    params![chat, remote_id],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(false);
            tx.execute(
                "DELETE FROM items WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
            )?;
            tx.execute(
                "INSERT INTO items (chat, remote_id, size, kept, used_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![chat, remote_id, bytes.len() as i64, kept || was_kept, now],
            )?;
            let item = tx.last_insert_rowid();
            {
                let mut insert =
                    tx.prepare_cached("INSERT INTO chunks (item, seq, data) VALUES (?1, ?2, ?3)")?;
                for (seq, chunk) in bytes.chunks(CHUNK).enumerate() {
                    insert.execute(params![item, seq as i64, chunk])?;
                }
            }
            tx.commit()?;
        }
        self.evict()
    }

    /// The file, when cached. Reading counts as a use for eviction.
    pub fn get(&self, chat: &str, remote_id: &str, now: i64) -> Result<Option<Vec<u8>>> {
        let conn = self.conn();
        let found: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, size FROM items WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((item, size)) = found else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE items SET used_at = max(used_at, ?2) WHERE id = ?1",
            params![item, now],
        )?;
        let mut bytes = Vec::with_capacity(size.max(0) as usize);
        let mut select =
            conn.prepare_cached("SELECT data FROM chunks WHERE item = ?1 ORDER BY seq")?;
        let mut rows = select.query([item])?;
        while let Some(row) = rows.next()? {
            let chunk = row.get_ref(0)?.as_blob().map_err(rusqlite::Error::from)?;
            bytes.extend_from_slice(chunk);
        }
        Ok(Some(bytes))
    }

    pub fn contains(&self, chat: &str, remote_id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM items WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn is_kept(&self, chat: &str, remote_id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .query_row(
                "SELECT kept FROM items WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Keep a cached file out of eviction, as for a file the user saved or
    /// opened. Returns false when the file is not cached.
    pub fn keep(&self, chat: &str, remote_id: &str) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE items SET kept = 1 WHERE chat = ?1 AND remote_id = ?2",
            params![chat, remote_id],
        )? > 0)
    }

    /// Drop a file, as when its message is deleted, revoked or expires.
    /// Kept files go too: the message they belong to is gone.
    pub fn remove(&self, chat: &str, remote_id: &str) -> Result<bool> {
        let removed = self.conn().execute(
            "DELETE FROM items WHERE chat = ?1 AND remote_id = ?2",
            params![chat, remote_id],
        )? > 0;
        if removed {
            self.vacuum()?;
        }
        Ok(removed)
    }

    pub fn usage(&self) -> Result<Usage> {
        Ok(self.conn().query_row(
            "SELECT count(*), coalesce(sum(size), 0), coalesce(sum(CASE WHEN kept THEN size ELSE 0 END), 0) FROM items",
            [],
            |r| {
                Ok(Usage {
                    items: r.get::<_, i64>(0)? as u64,
                    bytes: r.get::<_, i64>(1)? as u64,
                    kept: r.get::<_, i64>(2)? as u64,
                })
            },
        )?)
    }

    /// Remove the least recently used files that are not kept until the
    /// total fits the budget. Returns what it removed.
    pub fn evict(&self) -> Result<Vec<Cached>> {
        let budget = self.budget() as i64;
        let mut gone = vec![];
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let mut total: i64 =
                tx.query_row("SELECT coalesce(sum(size), 0) FROM items", [], |r| r.get(0))?;
            if total > budget {
                let candidates: Vec<(i64, Cached)> = tx
                    .prepare(
                        "SELECT id, chat, remote_id, size FROM items WHERE kept = 0
                         ORDER BY used_at, id",
                    )?
                    .query_map([], |r| {
                        Ok((
                            r.get(0)?,
                            Cached {
                                chat: r.get(1)?,
                                remote_id: r.get(2)?,
                                size: r.get::<_, i64>(3)? as u64,
                                kept: false,
                            },
                        ))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                for (id, item) in candidates {
                    if total <= budget {
                        break;
                    }
                    tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
                    total -= item.size as i64;
                    gone.push(item);
                }
            }
            tx.commit()?;
        }
        if !gone.is_empty() {
            self.vacuum()?;
        }
        Ok(gone)
    }

    /// Return freed pages to the file system.
    fn vacuum(&self) -> Result<()> {
        self.conn().execute_batch("PRAGMA incremental_vacuum;")?;
        Ok(())
    }
}
