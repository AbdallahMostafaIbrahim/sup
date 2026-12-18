//! The encrypted media cache. Files live in `media.db`, a SQLCipher database
//! with its own key, so they are encrypted at rest like the archive. Files
//! are split into 1 MiB chunks, so no single row grows past SQLite's limits.
//!
//! The cache keeps a disk budget, 5 GB by default. When a new file pushes it
//! over, the least recently used files go first. Kept files, the ones the
//! user saved or opened and the ones they sent, are never evicted. They still
//! count toward the total.
//!
//! Identical files are stored once. A copy points at the item that holds
//! the chunks (its `alias`), so a photo forwarded to five chats costs one
//! file. Each file carries its size and a hash; a read that does not match
//! them drops the file, so the next request downloads it again.
//!
//! Writes check the free space on the cache's volume first and refuse with
//! [`StoreError::DiskFull`] when less than [`RESERVE`] would remain.

use crate::{Key, Result, StoreError, migrate, open_keyed};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// The default disk budget: 5 GB.
pub const DEFAULT_BUDGET: u64 = 5 * 1024 * 1024 * 1024;

/// Free space a write must leave on the volume: 256 MiB.
pub const RESERVE: u64 = 256 * 1024 * 1024;

/// The UI state key that holds a custom cache folder.
pub const DIR_STATE: &str = "storage.cache-dir";

/// The cache file inside its folder.
pub const FILE_NAME: &str = "media.db";

const CHUNK: usize = 1 << 20;

/// Migrations for the media cache, in order. Never edit a released step.
const STEPS: &[&str] = &[
    "CREATE TABLE items (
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
    CREATE INDEX items_lru ON items (kept, used_at, id);",
    // Kinds for per-chat usage, hashes for integrity and duplicates, and
    // aliases for files stored once.
    "ALTER TABLE items ADD COLUMN kind TEXT NOT NULL DEFAULT '';
    ALTER TABLE items ADD COLUMN hash INTEGER;
    ALTER TABLE items ADD COLUMN alias INTEGER;
    CREATE INDEX items_hash ON items (hash, size);
    CREATE INDEX items_chat ON items (chat);
    CREATE INDEX items_alias ON items (alias);",
];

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
    /// Bytes stored: each set of identical files counts once.
    pub bytes: u64,
    /// Stored bytes in kept files, which eviction skips.
    pub kept: u64,
    /// Bytes the files would take without sharing.
    pub logical: u64,
}

/// Files of one kind in one chat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KindUsage {
    /// "photo", "video", "audio", "document", "sticker" or "" when unknown.
    pub kind: String,
    pub files: u64,
    pub bytes: u64,
}

/// What one chat's files take, largest kind first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatUsage {
    pub chat: String,
    pub files: u64,
    pub bytes: u64,
    pub kinds: Vec<KindUsage>,
}

/// What a cleanup removed or merged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cleanup {
    pub files: u64,
    /// Stored bytes freed.
    pub bytes: u64,
    /// Files removed outright, so their messages can download them again.
    pub removed: Vec<Cached>,
}

/// Which files [`MediaCache::delete_where`] removes.
#[derive(Clone, Debug, Default)]
pub struct Selection<'a> {
    /// One chat, or every chat.
    pub chat: Option<&'a str>,
    /// Kinds to remove. Empty means every kind.
    pub kinds: &'a [&'a str],
    /// Only files at least this large.
    pub min_size: u64,
    /// Leave kept files alone, as "Clear cache" does.
    pub skip_kept: bool,
}

type SpaceProbe = Box<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

pub struct MediaCache {
    conn: Mutex<Connection>,
    budget: AtomicU64,
    path: PathBuf,
    space: Mutex<SpaceProbe>,
    /// Counts writes, so a copy of the file can tell it went stale.
    writes: AtomicU64,
    /// Reads that found a damaged file and dropped it.
    corrupt: AtomicU64,
}

/// Free bytes on the volume that holds `path`, which need not exist yet.
pub fn free_space_at(path: &Path) -> Option<u64> {
    sup_platform::free_space(path)
}

/// FNV-1a, 64 bits. Duplicates are confirmed byte for byte, so a weak hash
/// only costs a comparison.
pub fn hash(bytes: &[u8]) -> i64 {
    let mut h = Fnv::default();
    h.add(bytes);
    h.done()
}

/// [`hash`] a piece at a time, for files read as a stream.
#[derive(Clone, Copy)]
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn add(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= *b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn done(self) -> i64 {
        self.0 as i64
    }
}

/// The `remote_id` a streamed file has until all of it is stored. A crash
/// leaves it behind; [`MediaCache::open`] drops such files.
fn partial_id(remote_id: &str) -> String {
    format!("{remote_id}\u{0}part")
}

/// Numbers writers, so two writers for one file never share a temporary
/// name: a download cut off by a reconnect may still be writing when its
/// retry starts.
static WRITERS: AtomicU64 = AtomicU64::new(0);

/// Chunks written per transaction while streaming a file in, so other
/// cache work goes on between them: 16 MiB.
const STREAM_BATCH: usize = 16;

/// Reads a cached file one chunk at a time. At the end it checks the size
/// and hash and fails with `InvalidData` when they do not match, so a
/// damaged file never goes out as good.
pub struct CacheReader {
    cache: std::sync::Arc<MediaCache>,
    item: i64,
    size: u64,
    digest: Option<i64>,
    seq: i64,
    read: u64,
    chunk: Vec<u8>,
    at: usize,
    fnv: Fnv,
}

impl std::io::Read for CacheReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::{Error, ErrorKind};
        if self.at >= self.chunk.len() {
            let next: Option<Vec<u8>> = self
                .cache
                .conn()
                .query_row(
                    "SELECT data FROM chunks WHERE item = ?1 AND seq = ?2",
                    params![self.item, self.seq],
                    |r| r.get(0),
                )
                .optional()
                .map_err(Error::other)?;
            match next {
                Some(data) => {
                    self.seq += 1;
                    self.chunk = data;
                    self.at = 0;
                }
                None => {
                    let whole =
                        self.read == self.size && self.digest.is_none_or(|d| d == self.fnv.done());
                    return if whole {
                        Ok(0)
                    } else {
                        Err(Error::new(
                            ErrorKind::InvalidData,
                            "the cached file is damaged",
                        ))
                    };
                }
            }
        }
        let n = buf.len().min(self.chunk.len() - self.at);
        buf[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.fnv.add(&buf[..n]);
        self.at += n;
        self.read += n as u64;
        Ok(n)
    }
}

/// Stores a file written to it a piece at a time, without holding all of
/// it in memory. Chunks go in under a temporary name, [`STREAM_BATCH`] at a
/// time, so other cache work goes on meanwhile and no reader sees half a
/// file. [`CacheWriter::finish`] checks that the stored chunks add up to the
/// bytes written, matches the file against duplicates and gives it its real
/// name. Dropping the writer before that drops what it stored.
pub struct CacheWriter<C: std::ops::Deref<Target = MediaCache> = std::sync::Arc<MediaCache>> {
    cache: C,
    chat: String,
    remote_id: String,
    /// The size the writer expects, for the space check.
    len: u64,
    kept: bool,
    item: i64,
    seq: i64,
    /// The chunk being filled.
    chunk: Vec<u8>,
    /// Full chunks waiting for the next transaction.
    batch: Vec<Vec<u8>>,
    fnv: Fnv,
    size: u64,
    done: bool,
}

impl<C: std::ops::Deref<Target = MediaCache>> CacheWriter<C> {
    fn start(
        cache: C,
        chat: &str,
        remote_id: &str,
        len: u64,
        kept: bool,
        now: i64,
        kind: &str,
    ) -> Result<Self> {
        cache.check_space(len)?;
        let n = WRITERS.fetch_add(1, Ordering::Relaxed);
        let part = format!("{}{n}", partial_id(remote_id));
        let item = {
            let conn = cache.conn();
            conn.execute(
                "INSERT INTO items (chat, remote_id, size, kept, used_at, kind)
                 VALUES (?1, ?2, 0, 0, ?3, ?4)",
                params![chat, part, now, kind],
            )?;
            conn.last_insert_rowid()
        };
        Ok(Self {
            cache,
            chat: chat.into(),
            remote_id: remote_id.into(),
            len,
            kept,
            item,
            seq: 0,
            chunk: Vec::with_capacity(CHUNK),
            batch: Vec::with_capacity(STREAM_BATCH),
            fnv: Fnv::default(),
            size: 0,
            done: false,
        })
    }

    /// Bytes written since the start or the last [`Self::restart`].
    pub fn written(&self) -> u64 {
        self.size
    }

    /// Add the next bytes of the file.
    pub fn push(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let n = bytes.len().min(CHUNK - self.chunk.len());
            self.chunk.extend_from_slice(&bytes[..n]);
            self.fnv.add(&bytes[..n]);
            self.size += n as u64;
            bytes = &bytes[n..];
            if self.chunk.len() == CHUNK {
                let full = std::mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK));
                self.batch.push(full);
                if self.batch.len() >= STREAM_BATCH {
                    self.flush_batch()?;
                }
            }
        }
        Ok(())
    }

    /// Store the waiting chunks in one transaction.
    fn flush_batch(&mut self) -> Result<()> {
        // A file larger than expected needs the space checked again.
        if self.size > self.len {
            self.cache.check_space(self.size - self.len)?;
        }
        if self.batch.is_empty() {
            return Ok(());
        }
        let mut conn = self.cache.conn();
        let tx = conn.transaction()?;
        {
            let mut insert =
                tx.prepare_cached("INSERT INTO chunks (item, seq, data) VALUES (?1, ?2, ?3)")?;
            for chunk in &self.batch {
                insert.execute(params![self.item, self.seq, chunk])?;
                self.seq += 1;
            }
        }
        tx.commit()?;
        self.batch.clear();
        Ok(())
    }

    /// Forget everything written so far. The next byte starts the file
    /// again, as when a download retries.
    pub fn restart(&mut self) -> Result<()> {
        self.cache
            .conn()
            .execute("DELETE FROM chunks WHERE item = ?1", [self.item])?;
        self.seq = 0;
        self.chunk.clear();
        self.batch.clear();
        self.fnv = Fnv::default();
        self.size = 0;
        Ok(())
    }

    /// The whole file is written. Check it, store it under its name and
    /// evict down to the budget. Returns what eviction removed. A file
    /// whose stored chunks do not add up to the bytes written is dropped
    /// with [`StoreError::Incomplete`].
    pub fn finish(mut self) -> Result<Vec<Cached>> {
        if !self.chunk.is_empty() {
            let last = std::mem::take(&mut self.chunk);
            self.batch.push(last);
        }
        self.flush_batch()?;
        let (item, size, digest) = (self.item, self.size as i64, self.fnv.done());
        {
            let mut conn = self.cache.conn();
            let tx = conn.transaction()?;
            let (chunks, stored): (i64, i64) = tx.query_row(
                "SELECT count(*), coalesce(sum(length(data)), 0) FROM chunks WHERE item = ?1",
                [item],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if chunks != self.seq || stored != size {
                return Err(StoreError::Incomplete);
            }
            let old: Option<(i64, bool)> = tx
                .query_row(
                    "SELECT id, kept FROM items WHERE chat = ?1 AND remote_id = ?2",
                    params![self.chat, self.remote_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((id, _)) = old {
                drop_item(&tx, id)?;
            }
            // A file already here under another message is shared.
            let candidates: Vec<i64> = tx
                .prepare_cached(
                    "SELECT id FROM items
                     WHERE hash = ?1 AND size = ?2 AND alias IS NULL AND id != ?3",
                )?
                .query_map(params![digest, size, item], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut alias = None;
            for c in candidates {
                if same_chunks(&tx, c, item)? {
                    alias = Some(c);
                    break;
                }
            }
            if alias.is_some() {
                tx.execute("DELETE FROM chunks WHERE item = ?1", [item])?;
            }
            // A cleanup can remove the unfinished file under the writer.
            let renamed = tx.execute(
                "UPDATE items SET remote_id = ?2, size = ?3, kept = ?4, hash = ?5, alias = ?6
                 WHERE id = ?1",
                params![
                    item,
                    self.remote_id,
                    size,
                    self.kept || old.is_some_and(|o| o.1),
                    digest,
                    alias
                ],
            )?;
            if renamed != 1 {
                return Err(StoreError::Incomplete);
            }
            tx.commit()?;
        }
        self.done = true;
        self.cache.wrote();
        self.cache.evict()
    }
}

impl<C: std::ops::Deref<Target = MediaCache>> std::io::Write for CacheWriter<C> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.push(buf).map_err(std::io::Error::other)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<C: std::ops::Deref<Target = MediaCache>> Drop for CacheWriter<C> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut conn = self.cache.conn();
        if let Ok(tx) = conn.transaction() {
            let _ = drop_item(&tx, self.item);
            let _ = tx.commit();
        }
    }
}

/// Whether two items hold the same bytes, read a chunk at a time. Files
/// are always split at [`CHUNK`], so equal files have equal chunks.
fn same_chunks(conn: &Connection, a: i64, b: i64) -> rusqlite::Result<bool> {
    let mut select = conn.prepare_cached("SELECT data FROM chunks WHERE item = ?1 AND seq = ?2")?;
    let mut seq = 0i64;
    loop {
        let x: Option<Vec<u8>> = select.query_row(params![a, seq], |r| r.get(0)).optional()?;
        let y: Option<Vec<u8>> = select.query_row(params![b, seq], |r| r.get(0)).optional()?;
        match (x, y) {
            (None, None) => return Ok(true),
            (Some(x), Some(y)) if x == y => seq += 1,
            _ => return Ok(false),
        }
    }
}

fn read_chunks(conn: &Connection, item: i64, size: i64) -> rusqlite::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(size.max(0) as usize);
    let mut select = conn.prepare_cached("SELECT data FROM chunks WHERE item = ?1 ORDER BY seq")?;
    let mut rows = select.query([item])?;
    while let Some(row) = rows.next()? {
        let chunk = row.get_ref(0)?.as_blob().map_err(rusqlite::Error::from)?;
        bytes.extend_from_slice(chunk);
    }
    Ok(bytes)
}

fn write_chunks(tx: &Transaction, item: i64, bytes: &[u8]) -> rusqlite::Result<()> {
    let mut insert =
        tx.prepare_cached("INSERT INTO chunks (item, seq, data) VALUES (?1, ?2, ?3)")?;
    for (seq, chunk) in bytes.chunks(CHUNK).enumerate() {
        insert.execute(params![item, seq as i64, chunk])?;
    }
    Ok(())
}

/// Delete one item. When copies point at it, the oldest copy takes over its
/// chunks, so they keep their file.
fn drop_item(tx: &Transaction, id: i64) -> rusqlite::Result<()> {
    let heir: Option<i64> = tx
        .query_row("SELECT min(id) FROM items WHERE alias = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    if let Some(heir) = heir {
        tx.execute("UPDATE chunks SET item = ?2 WHERE item = ?1", [id, heir])?;
        tx.execute("UPDATE items SET alias = NULL WHERE id = ?1", [heir])?;
        tx.execute(
            "UPDATE items SET alias = ?2 WHERE alias = ?1 AND id != ?2",
            [id, heir],
        )?;
    }
    tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
    Ok(())
}

/// The item that holds a file's chunks: the file itself or what it copies.
fn source(alias: Option<i64>, id: i64) -> i64 {
    alias.unwrap_or(id)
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
        // Files a crash left half stored.
        conn.execute("DELETE FROM items WHERE instr(remote_id, char(0)) > 0", [])?;
        Ok(Self {
            conn: Mutex::new(conn),
            budget: AtomicU64::new(budget),
            path: path.to_path_buf(),
            space: Mutex::new(Box::new(sup_platform::free_space)),
            writes: AtomicU64::new(0),
            corrupt: AtomicU64::new(0),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hand cached pages back to the allocator.
    pub fn shrink_memory(&self) -> Result<()> {
        Ok(self.conn().execute_batch("PRAGMA shrink_memory;")?)
    }

    /// The cache file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn budget(&self) -> u64 {
        self.budget.load(Ordering::Relaxed)
    }

    /// Change the budget. Call [`MediaCache::evict`] to apply it now.
    pub fn set_budget(&self, bytes: u64) {
        self.budget.store(bytes, Ordering::Relaxed);
    }

    /// Replace how free space is measured. Tests simulate a full disk.
    pub fn set_space_probe(&self, probe: impl Fn(&Path) -> Option<u64> + Send + Sync + 'static) {
        *self.space.lock().unwrap_or_else(|e| e.into_inner()) = Box::new(probe);
    }

    /// Free bytes on the cache's volume, when Windows says.
    pub fn free_space(&self) -> Option<u64> {
        (self.space.lock().unwrap_or_else(|e| e.into_inner()))(&self.path)
    }

    /// How many writes the cache took since it opened.
    pub fn writes(&self) -> u64 {
        self.writes.load(Ordering::Relaxed)
    }

    /// Damaged files found and dropped since the cache opened.
    pub fn corrupt_reads(&self) -> u64 {
        self.corrupt.load(Ordering::Relaxed)
    }

    fn wrote(&self) {
        self.writes.fetch_add(1, Ordering::Relaxed);
    }

    /// Refuse a write of `len` bytes that would leave less than [`RESERVE`].
    pub fn check_space(&self, len: u64) -> Result<()> {
        match self.free_space() {
            Some(free) if free < len.saturating_add(RESERVE) => {
                Err(StoreError::DiskFull { free, need: len })
            }
            _ => Ok(()),
        }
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
        self.put_as(chat, remote_id, bytes, kept, now, "")
    }

    /// [`MediaCache::put`] with the file's kind, for per-chat usage.
    pub fn put_as(
        &self,
        chat: &str,
        remote_id: &str,
        bytes: &[u8],
        kept: bool,
        now: i64,
        kind: &str,
    ) -> Result<Vec<Cached>> {
        self.check_space(bytes.len() as u64)?;
        let digest = hash(bytes);
        let size = bytes.len() as i64;
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let old: Option<(i64, bool, String)> = tx
                .query_row(
                    "SELECT id, kept, kind FROM items WHERE chat = ?1 AND remote_id = ?2",
                    params![chat, remote_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let kind = match (&old, kind) {
                (Some((_, _, k)), "") => k.clone(),
                _ => kind.to_string(),
            };
            if let Some((id, ..)) = &old {
                drop_item(&tx, *id)?;
            }
            let was_kept = old.is_some_and(|o| o.1);
            // A file already here under another message is shared.
            let candidates: Vec<i64> = tx
                .prepare_cached(
                    "SELECT id FROM items WHERE hash = ?1 AND size = ?2 AND alias IS NULL",
                )?
                .query_map(params![digest, size], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut alias = None;
            for c in candidates {
                if read_chunks(&tx, c, size)? == bytes {
                    alias = Some(c);
                    break;
                }
            }
            tx.execute(
                "INSERT INTO items (chat, remote_id, size, kept, used_at, kind, hash, alias)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    chat,
                    remote_id,
                    size,
                    kept || was_kept,
                    now,
                    kind,
                    digest,
                    alias
                ],
            )?;
            let item = tx.last_insert_rowid();
            if alias.is_none() {
                write_chunks(&tx, item, bytes)?;
            }
            tx.commit()?;
        }
        self.wrote();
        self.evict()
    }

    /// Store a file read from `reader`, about `len` bytes, without holding
    /// all of it in memory. See [`CacheWriter`]. Returns what eviction
    /// removed.
    #[allow(clippy::too_many_arguments)]
    pub fn put_reader(
        &self,
        chat: &str,
        remote_id: &str,
        mut reader: impl std::io::Read,
        len: u64,
        kept: bool,
        now: i64,
        kind: &str,
    ) -> Result<Vec<Cached>> {
        let mut writer = CacheWriter::start(self, chat, remote_id, len, kept, now, kind)?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => writer.push(&buf[..n])?,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // Dropping the writer drops what it stored.
                Err(e) => return Err(e.into()),
            }
        }
        writer.finish()
    }

    /// A [`CacheWriter`] for a file of about `len` bytes, for a download
    /// that arrives a piece at a time on another thread.
    pub fn writer(
        self: &std::sync::Arc<Self>,
        chat: &str,
        remote_id: &str,
        len: u64,
        kept: bool,
        now: i64,
        kind: &str,
    ) -> Result<CacheWriter> {
        CacheWriter::start(self.clone(), chat, remote_id, len, kept, now, kind)
    }

    /// A cached file's size, without reading it.
    pub fn size_of(&self, chat: &str, remote_id: &str) -> Result<Option<u64>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT size FROM items WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|s| s.max(0) as u64))
    }

    /// A reader over a cached file, one chunk at a time, for files too
    /// large to read whole. Opening it counts as a use for eviction.
    pub fn reader(
        self: &std::sync::Arc<Self>,
        chat: &str,
        remote_id: &str,
        now: i64,
    ) -> Result<Option<CacheReader>> {
        let conn = self.conn();
        let found: Option<(i64, i64, Option<i64>, Option<i64>)> = conn
            .query_row(
                "SELECT id, size, alias, hash FROM items WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((item, size, alias, digest)) = found else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE items SET used_at = max(used_at, ?2) WHERE id = ?1",
            params![item, now],
        )?;
        Ok(Some(CacheReader {
            cache: self.clone(),
            item: source(alias, item),
            size: size.max(0) as u64,
            digest,
            seq: 0,
            read: 0,
            chunk: vec![],
            at: 0,
            fnv: Fnv::default(),
        }))
    }

    /// The file, when cached. Reading counts as a use for eviction. A file
    /// whose size or hash no longer matches is dropped and reads as missing.
    pub fn get(&self, chat: &str, remote_id: &str, now: i64) -> Result<Option<Vec<u8>>> {
        let mut conn = self.conn();
        let found: Option<(i64, i64, Option<i64>, Option<i64>)> = conn
            .query_row(
                "SELECT id, size, alias, hash FROM items WHERE chat = ?1 AND remote_id = ?2",
                params![chat, remote_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((item, size, alias, digest)) = found else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE items SET used_at = max(used_at, ?2) WHERE id = ?1",
            params![item, now],
        )?;
        let from = source(alias, item);
        let bytes = read_chunks(&conn, from, size)?;
        let damaged = bytes.len() as i64 != size || digest.is_some_and(|d| d != hash(&bytes));
        if damaged {
            // Every copy shares the damaged chunks.
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM items WHERE id = ?1 OR alias = ?1", [from])?;
            tx.commit()?;
            drop(conn);
            self.corrupt.fetch_add(1, Ordering::Relaxed);
            self.wrote();
            return Ok(None);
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

    /// Record a file's kind, for files cached before kinds were stored.
    pub fn set_kind(&self, chat: &str, remote_id: &str, kind: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE items SET kind = ?3 WHERE chat = ?1 AND remote_id = ?2",
            params![chat, remote_id, kind],
        )?;
        Ok(())
    }

    /// Files with no kind yet, up to `limit`.
    pub fn untyped(&self, limit: usize) -> Result<Vec<(String, String)>> {
        Ok(self
            .conn()
            .prepare_cached("SELECT chat, remote_id FROM items WHERE kind = '' LIMIT ?1")?
            .query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Files of chat `from` now belong to `into`, as when two chats for one
    /// person merge. A file `into` already has stays as it is.
    pub fn rename_chat(&self, from: &str, into: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE OR IGNORE items SET chat = ?2 WHERE chat = ?1",
            params![from, into],
        )?;
        Ok(())
    }

    /// Drop a file, as when its message is deleted, revoked or expires.
    /// Kept files go too: the message they belong to is gone.
    pub fn remove(&self, chat: &str, remote_id: &str) -> Result<bool> {
        let removed = {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM items WHERE chat = ?1 AND remote_id = ?2",
                    params![chat, remote_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = id {
                drop_item(&tx, id)?;
            }
            tx.commit()?;
            id.is_some()
        };
        if removed {
            self.wrote();
            self.vacuum()?;
        }
        Ok(removed)
    }

    pub fn usage(&self) -> Result<Usage> {
        Ok(self.conn().query_row(
            "SELECT count(*),
                coalesce(sum(CASE WHEN alias IS NULL THEN size ELSE 0 END), 0),
                coalesce(sum(CASE WHEN kept AND alias IS NULL THEN size ELSE 0 END), 0),
                coalesce(sum(size), 0)
             FROM items",
            [],
            |r| {
                Ok(Usage {
                    items: r.get::<_, i64>(0)? as u64,
                    bytes: r.get::<_, i64>(1)? as u64,
                    kept: r.get::<_, i64>(2)? as u64,
                    logical: r.get::<_, i64>(3)? as u64,
                })
            },
        )?)
    }

    /// What each chat's files take, largest chat first. Shared files count
    /// in every chat that has them.
    pub fn chat_usage(&self) -> Result<Vec<ChatUsage>> {
        let rows: Vec<(String, String, i64, i64)> = self
            .conn()
            .prepare_cached(
                "SELECT chat, kind, count(*), sum(size) FROM items GROUP BY chat, kind",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut chats: BTreeMap<String, ChatUsage> = BTreeMap::new();
        for (chat, kind, files, bytes) in rows {
            let entry = chats.entry(chat.clone()).or_insert_with(|| ChatUsage {
                chat,
                ..Default::default()
            });
            entry.files += files as u64;
            entry.bytes += bytes as u64;
            entry.kinds.push(KindUsage {
                kind,
                files: files as u64,
                bytes: bytes as u64,
            });
        }
        let mut out: Vec<ChatUsage> = chats.into_values().collect();
        for c in &mut out {
            c.kinds
                .sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.kind.cmp(&b.kind)));
        }
        out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.chat.cmp(&b.chat)));
        Ok(out)
    }

    /// Remove the files a selection names, except those `protect` claims,
    /// such as files of messages still waiting to send. Returns what went.
    pub fn delete_where(
        &self,
        what: &Selection<'_>,
        protect: &dyn Fn(&str, &str) -> bool,
    ) -> Result<Cleanup> {
        let before = self.usage()?.bytes;
        let mut out = Cleanup::default();
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let rows: Vec<(i64, Cached, String)> = tx
                .prepare(
                    "SELECT id, chat, remote_id, size, kept, kind FROM items
                     WHERE (?1 IS NULL OR chat = ?1) AND size >= ?2 AND (?3 = 0 OR kept = 0)
                       AND instr(remote_id, char(0)) = 0",
                )?
                .query_map(
                    params![what.chat, what.min_size as i64, what.skip_kept],
                    |r| {
                        Ok((
                            r.get(0)?,
                            Cached {
                                chat: r.get(1)?,
                                remote_id: r.get(2)?,
                                size: r.get::<_, i64>(3)? as u64,
                                kept: r.get(4)?,
                            },
                            r.get(5)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<_>>()?;
            for (id, item, kind) in rows {
                if !what.kinds.is_empty() && !what.kinds.contains(&kind.as_str()) {
                    continue;
                }
                if protect(&item.chat, &item.remote_id) {
                    continue;
                }
                drop_item(&tx, id)?;
                out.files += 1;
                out.removed.push(item);
            }
            tx.commit()?;
        }
        if out.files > 0 {
            self.wrote();
            self.vacuum()?;
        }
        out.bytes = before.saturating_sub(self.usage()?.bytes);
        Ok(out)
    }

    /// Store identical files once. Files cached before hashes existed are
    /// hashed first; a damaged one is dropped. Copies keep their messages:
    /// only the duplicate chunks go.
    pub fn dedupe(&self) -> Result<Cleanup> {
        let before = self.usage()?.bytes;
        let mut out = Cleanup::default();
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let unhashed: Vec<(i64, i64, String, String, bool)> = tx
                .prepare("SELECT id, size, chat, remote_id, kept FROM items WHERE hash IS NULL AND alias IS NULL")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (id, size, chat, remote_id, kept) in unhashed {
                let bytes = read_chunks(&tx, id, size)?;
                if bytes.len() as i64 != size {
                    tx.execute("DELETE FROM items WHERE id = ?1 OR alias = ?1", [id])?;
                    out.removed.push(Cached {
                        chat,
                        remote_id,
                        size: size as u64,
                        kept,
                    });
                    continue;
                }
                tx.execute(
                    "UPDATE items SET hash = ?2 WHERE id = ?1 OR alias = ?1",
                    params![id, hash(&bytes)],
                )?;
            }
            let groups: Vec<(i64, i64)> = tx
                .prepare(
                    "SELECT hash, size FROM items WHERE alias IS NULL AND hash IS NOT NULL
                     GROUP BY hash, size HAVING count(*) > 1",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (digest, size) in groups {
                let ids: Vec<i64> = tx
                    .prepare_cached(
                        "SELECT id FROM items WHERE hash = ?1 AND size = ?2 AND alias IS NULL ORDER BY id",
                    )?
                    .query_map(params![digest, size], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                // Each distinct content in the group keeps one holder.
                let mut holders: Vec<(i64, Vec<u8>)> = vec![];
                for id in ids {
                    let bytes = read_chunks(&tx, id, size)?;
                    match holders.iter().find(|(_, b)| *b == bytes) {
                        Some((keep, _)) => {
                            tx.execute("DELETE FROM chunks WHERE item = ?1", [id])?;
                            tx.execute(
                                "UPDATE items SET alias = ?2 WHERE id = ?1 OR alias = ?1",
                                [id, *keep],
                            )?;
                            out.files += 1;
                        }
                        None => holders.push((id, bytes)),
                    }
                }
            }
            tx.commit()?;
        }
        if out.files > 0 || !out.removed.is_empty() {
            self.wrote();
            self.vacuum()?;
        }
        out.bytes = before.saturating_sub(self.usage()?.bytes);
        Ok(out)
    }

    /// Remove the least recently used files that are not kept until the
    /// total fits the budget. Returns what it removed. A file shared with a
    /// kept copy stays; the copies of an evicted file go with it.
    pub fn evict(&self) -> Result<Vec<Cached>> {
        let budget = self.budget() as i64;
        let mut gone = vec![];
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            let mut total: i64 = tx.query_row(
                "SELECT coalesce(sum(size), 0) FROM items WHERE alias IS NULL",
                [],
                |r| r.get(0),
            )?;
            if total > budget {
                let candidates: Vec<(i64, i64)> = tx
                    .prepare(
                        "SELECT i.id, i.size FROM items i
                         WHERE i.kept = 0 AND i.alias IS NULL AND instr(i.remote_id, char(0)) = 0
                           AND NOT EXISTS (SELECT 1 FROM items a WHERE a.alias = i.id AND a.kept = 1)
                         ORDER BY (SELECT max(g.used_at) FROM items g WHERE g.id = i.id OR g.alias = i.id), i.id",
                    )?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                for (id, size) in candidates {
                    if total <= budget {
                        break;
                    }
                    let group: Vec<Cached> = tx
                        .prepare_cached(
                            "SELECT chat, remote_id, size FROM items WHERE id = ?1 OR alias = ?1 ORDER BY id",
                        )?
                        .query_map([id], |r| {
                            Ok(Cached {
                                chat: r.get(0)?,
                                remote_id: r.get(1)?,
                                size: r.get::<_, i64>(2)? as u64,
                                kept: false,
                            })
                        })?
                        .collect::<rusqlite::Result<_>>()?;
                    tx.execute("DELETE FROM items WHERE id = ?1 OR alias = ?1", [id])?;
                    total -= size;
                    gone.extend(group);
                }
            }
            tx.commit()?;
        }
        if !gone.is_empty() {
            self.wrote();
            self.vacuum()?;
        }
        Ok(gone)
    }

    /// Fold the write-ahead log into the file, so the file alone holds
    /// everything. Run before copying it.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn()
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// Return freed pages to the file system.
    fn vacuum(&self) -> Result<()> {
        self.conn().execute_batch("PRAGMA incremental_vacuum;")?;
        Ok(())
    }
}

/// Copy a checkpointed cache file to `to` in 4 MiB steps, reporting bytes
/// copied after each. The copy goes to a temporary name first, so a
/// half-copied file is never mistaken for a cache.
pub fn copy_file(
    from: &Path,
    to: &Path,
    mut progress: impl FnMut(u64, u64),
) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let total = std::fs::metadata(from)?.len();
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = to.with_extension("part");
    let result = (|| {
        let mut src = std::fs::File::open(from)?;
        let mut dst = std::fs::File::create(&part)?;
        let mut buf = vec![0u8; 4 << 20];
        let mut done = 0u64;
        progress(0, total);
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])?;
            done += n as u64;
            progress(done, total);
        }
        dst.sync_all()?;
        drop(dst);
        std::fs::rename(&part, to)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
