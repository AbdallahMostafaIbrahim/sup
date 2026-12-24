//! The index for search by meaning: one vector per message, in its own
//! encrypted file, `meaning.db`, with its own key.
//!
//! The archive does not depend on it. While the feature is on, triggers in
//! the archive note every message that is added, edited or removed in a
//! small queue. This store reads the queue on its own connection, so it
//! never holds up archive writes for longer than one short delete. Turning
//! the feature off drops the triggers and the queue and deletes the file
//! and its key.
//!
//! A vector never outlives its message by more than one pass over the
//! queue ([`MeaningStore::sweep`]), and every search does that pass first.
//! A search also checks each result against the archive.

use crate::{
    Key, KeyFiles, Protector, Result, Scope, StoreError, archive::rich_words, open_keyed,
    remove_if_present,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use sup_core::Rich;

/// Numbers per vector.
pub const DIMS: usize = 256;
/// Best vectors by their one-bit codes that get an exact score.
const CANDIDATES: usize = 2000;
/// Queue entries read at once.
const QUEUE_PAGE: usize = 5000;

type Code = [u8; DIMS / 8];

fn key(id: i64) -> i64 {
    -id
}

/// Rows are keyed by the negative message ID. The first pass goes from the
/// newest message back, so its rows still append and fill their pages.
const TABLES: &str =
    "CREATE TABLE IF NOT EXISTS vectors (id INTEGER PRIMARY KEY, vec BLOB NOT NULL) STRICT;
     CREATE TABLE IF NOT EXISTS codes (id INTEGER PRIMARY KEY, code BLOB NOT NULL) STRICT;
     CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value ANY NOT NULL) STRICT;";

/// The queue in the archive. AUTOINCREMENT keeps numbers from being used
/// twice, so an entry made while a batch runs is always newer than it.
const QUEUE: &str = "CREATE TABLE meaning_queue (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        message INTEGER NOT NULL
     ) STRICT;
     CREATE INDEX meaning_queue_message ON meaning_queue (message);
     CREATE TABLE meaning_epoch (epoch INTEGER NOT NULL) STRICT;
     CREATE TRIGGER meaning_ai AFTER INSERT ON messages
         WHEN new.deleted = 0 AND new.view_once = 0 BEGIN
         INSERT INTO meaning_queue (message) VALUES (new.id);
     END;
     CREATE TRIGGER meaning_ad AFTER DELETE ON messages BEGIN
         INSERT INTO meaning_queue (message) VALUES (old.id);
     END;
     CREATE TRIGGER meaning_au
         AFTER UPDATE OF text, deleted, view_once, media_name, rich ON messages
         WHEN old.text IS NOT new.text OR old.deleted IS NOT new.deleted
             OR old.view_once IS NOT new.view_once OR old.media_name IS NOT new.media_name
             OR old.rich IS NOT new.rich BEGIN
         INSERT INTO meaning_queue (message) VALUES (new.id);
     END;";

const DROP_QUEUE: &str = "DROP TRIGGER IF EXISTS meaning_ai;
     DROP TRIGGER IF EXISTS meaning_ad;
     DROP TRIGGER IF EXISTS meaning_au;
     DROP TABLE IF EXISTS meaning_queue;
     DROP TABLE IF EXISTS meaning_epoch;";

/// Where one account's index lives, and the keys to it.
#[derive(Clone)]
pub struct MeaningFiles {
    dir: PathBuf,
    history_key: Key,
    protector: Arc<dyn Protector>,
}

impl MeaningFiles {
    pub(crate) fn new(dir: &Path, history_key: Key, protector: Arc<dyn Protector>) -> Self {
        Self {
            dir: dir.into(),
            history_key,
            protector,
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("meaning.db")
    }

    fn history(&self) -> Result<Connection> {
        open_keyed(&self.dir.join("history.db"), &self.history_key)
    }

    fn open_vectors(&self) -> Result<Connection> {
        let path = self.path();
        let key = KeyFiles::new(&self.dir, self.protector.as_ref())
            .load_or_create_for("meaning", &[&path])?;
        let conn = open_keyed(&path, &key)?;
        // A finished delete must survive a power cut, because its queue
        // entry goes right after it.
        conn.execute_batch("PRAGMA synchronous = FULL;")?;
        conn.execute_batch(TABLES)?;
        Ok(conn)
    }

    /// Bytes the index takes on disk.
    pub fn disk_bytes(&self) -> u64 {
        ["meaning.db", "meaning.db-wal"]
            .iter()
            .filter_map(|n| std::fs::metadata(self.dir.join(n)).ok())
            .map(|m| m.len())
            .sum()
    }

    fn remove_file(&self) -> std::io::Result<()> {
        // The key first: without it the rest is noise.
        for name in [
            "meaning.key",
            "meaning.db-wal",
            "meaning.db-shm",
            "meaning.db-journal",
            "meaning.db",
        ] {
            remove_if_present(&self.dir.join(name))?;
        }
        Ok(())
    }

    /// Delete the index and stop noting changes. Call it after every
    /// [`MeaningStore`] closed.
    pub fn remove(&self) -> Result<()> {
        self.remove_file()?;
        let mut history = self.history()?;
        let tx = history.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(DROP_QUEUE)?;
        Ok(tx.commit()?)
    }
}

/// Messages to turn into vectors, from [`MeaningStore::next_batch`].
#[derive(Debug, Default)]
pub struct Batch {
    /// Archive ID and the text to embed.
    pub items: Vec<(i64, String)>,
    /// Queue entries this batch settles, as message and newest entry.
    queued: Vec<(i64, i64)>,
    /// The new backfill position, when the batch came from there.
    cursor: Option<i64>,
    /// Backfill rows this batch covers, with those that have no text.
    rows: u64,
}

/// Which matches are good enough to show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cutoff {
    /// Scores under this are weak.
    pub floor: f32,
    /// Scores this far under the best one are noise next to it.
    pub margin: f32,
}

impl Cutoff {
    /// Every match, for measuring.
    pub const NONE: Self = Self {
        floor: f32::MIN,
        margin: f32::INFINITY,
    };
}

/// A message found by meaning. `score` is the cosine, up to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeaningHit {
    pub id: i64,
    /// The message's time, to notice a row ID that was used again.
    pub ts: i64,
    pub score: f32,
}

#[derive(Default)]
struct Codes {
    ids: Vec<i64>,
    codes: Vec<Code>,
}

pub struct MeaningStore {
    history: Connection,
    vectors: Connection,
    /// Every one-bit code, loaded for a search and dropped when idle.
    codes: Option<Codes>,
    /// Queue entries up to here lost their old vectors.
    swept: i64,
    /// Messages below this ID still wait for their first vector.
    cursor: i64,
    /// Messages the first pass covers, and those still to do.
    total: u64,
    left: u64,
}

impl MeaningStore {
    /// Open the index, or make it. A damaged file, a lost key, another
    /// `model` or a gap in the notes about changes all start it over: the
    /// archive has everything needed to build it again.
    pub fn open(files: &MeaningFiles, model: &str) -> Result<Self> {
        let vectors = match files.open_vectors() {
            Err(StoreError::Locked) => return Err(StoreError::Locked),
            Err(_) => {
                files.remove_file()?;
                files.open_vectors()?
            }
            Ok(c) => c,
        };
        let mut history = files.history()?;
        let epoch = watch_changes(&mut history)?;
        let mut store = Self {
            history,
            vectors,
            codes: None,
            swept: 0,
            cursor: 0,
            total: 0,
            left: 0,
        };
        let known = store.meta::<String>("model")?.as_deref() == Some(model)
            && store.meta::<i64>("epoch")? == Some(epoch);
        if !known {
            store.start_over(model, epoch)?;
        }
        store.cursor = store.meta("cursor")?.unwrap_or(0);
        store.count()?;
        Ok(store)
    }

    fn meta<T: rusqlite::types::FromSql>(&self, key: &str) -> Result<Option<T>> {
        Ok(self
            .vectors
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    fn start_over(&mut self, model: &str, epoch: i64) -> Result<()> {
        // The triggers are in place, so messages above this ID arrive
        // through the queue.
        let top: i64 =
            self.history
                .query_row("SELECT coalesce(max(id), 0) + 1 FROM messages", [], |r| {
                    r.get(0)
                })?;
        let tx = self.vectors.transaction()?;
        tx.execute_batch("DELETE FROM vectors; DELETE FROM codes; DELETE FROM meta;")?;
        let mut set = tx.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")?;
        set.execute(params!["model", model])?;
        set.execute(params!["epoch", epoch])?;
        set.execute(params!["cursor", top])?;
        drop(set);
        Ok(tx.commit()?)
    }

    fn count(&mut self) -> Result<()> {
        (self.total, self.left) = self.history.query_row(
            "SELECT (SELECT count(*) FROM messages),
                    (SELECT count(*) FROM messages WHERE id < ?1)",
            [self.cursor],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)),
        )?;
        Ok(())
    }

    /// Messages covered so far, and all of them, for the first pass.
    pub fn progress(&self) -> (u64, u64) {
        (self.total.saturating_sub(self.left), self.total)
    }

    /// Whether the first pass over the archive is done.
    pub fn complete(&self) -> bool {
        self.left == 0
    }

    /// Vectors stored.
    pub fn len(&self) -> Result<u64> {
        Ok(self
            .vectors
            .query_row("SELECT count(*) FROM codes", [], |r| r.get::<_, i64>(0))? as u64)
    }

    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Delete the vectors of every message that changed or left since the
    /// last call. Needs no model. Returns how many messages now wait for a
    /// new vector.
    pub fn sweep(&mut self) -> Result<u64> {
        loop {
            let page: Vec<(i64, i64, bool)> = self
                .history
                .prepare_cached(
                    "SELECT q.seq, q.message, m.id IS NOT NULL FROM meaning_queue q
                     LEFT JOIN messages m
                         ON m.id = q.message AND m.deleted = 0 AND m.view_once = 0
                     WHERE q.seq > ?1 ORDER BY q.seq LIMIT ?2",
                )?
                .query_map(params![self.swept, QUEUE_PAGE as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let Some(&(last, ..)) = page.last() else {
                break;
            };
            self.forget(page.iter().map(|(_, id, _)| *id))?;
            let gone: Vec<i64> = page.iter().filter(|p| !p.2).map(|p| p.0).collect();
            if !gone.is_empty() {
                let tx = self
                    .history
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                {
                    let mut drop = tx.prepare_cached("DELETE FROM meaning_queue WHERE seq = ?1")?;
                    for seq in gone {
                        drop.execute([seq])?;
                    }
                }
                tx.commit()?;
            }
            self.swept = last;
        }
        Ok(self.history.query_row(
            "SELECT count(DISTINCT message) FROM meaning_queue",
            [],
            |r| r.get::<_, i64>(0),
        )? as u64)
    }

    fn forget(&mut self, ids: impl Iterator<Item = i64>) -> Result<()> {
        let ids: HashSet<i64> = ids.collect();
        let tx = self.vectors.transaction()?;
        let mut removed = false;
        {
            let mut vec = tx.prepare_cached("DELETE FROM vectors WHERE id = ?1")?;
            let mut code = tx.prepare_cached("DELETE FROM codes WHERE id = ?1")?;
            for id in &ids {
                removed |= vec.execute([key(*id)])? > 0;
                removed |= code.execute([key(*id)])? > 0;
            }
        }
        tx.commit()?;
        if let Some(c) = self.codes.as_mut().filter(|_| removed) {
            let mut keep = c.ids.iter().map(|id| !ids.contains(id));
            c.codes.retain(|_| keep.next().unwrap_or(false));
            c.ids.retain(|id| !ids.contains(id));
        }
        Ok(())
    }

    /// The next messages to embed: changed and new ones first, then the
    /// archive from the newest message back. `None` when nothing is left.
    /// `now` skips messages that expired but are not swept yet.
    pub fn next_batch(&mut self, limit: usize, now: i64) -> Result<Option<Batch>> {
        let queued: Vec<(i64, i64)> = self
            .history
            .prepare_cached(
                "SELECT message, max(seq) FROM meaning_queue WHERE seq <= ?1
                 GROUP BY message ORDER BY max(seq) DESC LIMIT ?2",
            )?
            .query_map(params![self.swept, limit as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        if !queued.is_empty() {
            let mut items = vec![];
            for (id, _) in &queued {
                let row = self
                    .history
                    .prepare_cached(&format!("{ROW} WHERE id = ?1 AND {LIVE}"))?
                    .query_row(params![id, now], text_of)
                    .optional()?;
                items.extend(row.and_then(|(id, text)| Some((id, text?))));
            }
            return Ok(Some(Batch {
                items,
                queued,
                ..Default::default()
            }));
        }
        if self.left == 0 {
            return Ok(None);
        }
        let rows: Vec<(i64, Option<String>)> = self
            .history
            .prepare_cached(&format!(
                "{ROW} WHERE id < ?1 AND {LIVE} ORDER BY id DESC LIMIT ?3"
            ))?
            .query_map(params![self.cursor, now, limit as i64], text_of)?
            .collect::<rusqlite::Result<_>>()?;
        let cursor = rows.last().map_or(0, |r| r.0);
        let covered: i64 = self
            .history
            .prepare_cached("SELECT count(*) FROM messages WHERE id >= ?1 AND id < ?2")?
            .query_row([cursor, self.cursor], |r| r.get(0))?;
        let mut items = vec![];
        for (id, text) in rows {
            // One that was edited during the first pass already has its
            // vector.
            let done = self
                .vectors
                .prepare_cached("SELECT 1 FROM codes WHERE id = ?1")?
                .exists([key(id)])?;
            items.extend(text.filter(|_| !done).map(|t| (id, t)));
        }
        Ok(Some(Batch {
            items,
            queued: vec![],
            cursor: Some(cursor),
            rows: covered as u64,
        }))
    }

    /// Store a batch's vectors, in the order of its items, and move on. The
    /// vectors are on disk before the queue forgets the messages, so a
    /// crash repeats work instead of losing it.
    pub fn store(&mut self, batch: &Batch, vectors: &[Vec<f32>]) -> Result<()> {
        if vectors.len() != batch.items.len() || vectors.iter().any(|v| v.len() != DIMS) {
            return Err(StoreError::Incomplete);
        }
        let tx = self.vectors.transaction()?;
        {
            let mut vec = tx.prepare_cached("INSERT OR REPLACE INTO vectors VALUES (?1, ?2)")?;
            let mut code = tx.prepare_cached("INSERT OR REPLACE INTO codes VALUES (?1, ?2)")?;
            for ((id, _), v) in batch.items.iter().zip(vectors) {
                let c = code_of(v);
                vec.execute(params![key(*id), small(v)])?;
                code.execute(params![key(*id), c.as_slice()])?;
                if let Some(all) = &mut self.codes {
                    all.ids.push(*id);
                    all.codes.push(c);
                }
            }
            if let Some(cursor) = batch.cursor {
                tx.execute("UPDATE meta SET value = ?1 WHERE key = 'cursor'", [cursor])?;
            }
        }
        if let Err(e) = tx.commit() {
            // The codes in memory may be ahead of the file now.
            self.codes = None;
            return Err(e.into());
        }
        if let Some(cursor) = batch.cursor {
            self.cursor = cursor;
            self.left = if cursor == 0 {
                0
            } else {
                self.left.saturating_sub(batch.rows)
            };
        }
        if !batch.queued.is_empty() {
            let tx = self
                .history
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            {
                let mut done = tx
                    .prepare_cached("DELETE FROM meaning_queue WHERE message = ?1 AND seq <= ?2")?;
                for (id, seq) in &batch.queued {
                    done.execute([id, seq])?;
                }
            }
            tx.commit()?;
        }
        Ok(())
    }

    /// The closest messages to any of `queries` that pass `cutoff`, best
    /// first. Sweeps first. One-bit codes pick the candidates and full vectors
    /// rank them.
    pub fn search(
        &mut self,
        queries: &[Vec<f32>],
        scope: &Scope,
        limit: usize,
        cutoff: Cutoff,
        now: i64,
    ) -> Result<Vec<MeaningHit>> {
        self.sweep()?;
        if queries.iter().any(|q| q.len() != DIMS) {
            return Err(StoreError::Incomplete);
        }
        let allowed: Option<HashSet<i64>> = if scope.index.is_empty() {
            None
        } else {
            Some(
                self.history
                    .prepare_cached(&format!(
                        "SELECT m.id FROM messages m WHERE 1{}",
                        scope.index
                    ))?
                    .query_map(rusqlite::params_from_iter(scope.args.iter()), |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?,
            )
        };
        self.load_codes()?;
        let Some(codes) = &self.codes else {
            return Ok(vec![]);
        };
        let near = nearest(codes, queries, allowed.as_ref());
        let mut scored: Vec<(f32, i64)> = vec![];
        {
            let mut read = self
                .vectors
                .prepare_cached("SELECT vec FROM vectors WHERE id = ?1")?;
            for id in near {
                let score = read
                    .query_row([key(id)], |r| {
                        Ok(best_cosine(queries, r.get_ref(0)?.as_blob()?))
                    })
                    .optional()?;
                scored.extend(score.filter(|s| *s >= cutoff.floor).map(|s| (s, id)));
            }
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        // The archive has the last word on what exists and passes the
        // filter. The best match that does sets the margin.
        let mut best = None;
        let mut check = self.history.prepare_cached(&format!(
            "SELECT m.ts FROM messages m WHERE 1{}{} AND m.id = ? AND m.deleted = 0
                 AND m.view_once = 0 AND (m.expires_at IS NULL OR m.expires_at > ?)",
            scope.index, scope.row
        ))?;
        let mut hits = vec![];
        for (score, id) in scored {
            if best.is_some_and(|b| score < b - cutoff.margin) {
                break;
            }
            let mut args = scope.args.clone();
            args.extend([id.into(), now.into()]);
            let ts = check
                .query_row(rusqlite::params_from_iter(args.iter()), |r| r.get(0))
                .optional()?;
            if let Some(ts) = ts {
                best.get_or_insert(score);
                hits.push(MeaningHit { id, ts, score });
            }
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }

    fn load_codes(&mut self) -> Result<()> {
        if self.codes.is_some() {
            return Ok(());
        }
        let mut all = Codes::default();
        {
            let mut read = self.vectors.prepare("SELECT id, code FROM codes")?;
            let mut rows = read.query([])?;
            while let Some(r) = rows.next()? {
                let blob = r.get_ref(1)?.as_blob().map_err(rusqlite::Error::from)?;
                let code = blob.try_into().map_err(|_| StoreError::Incomplete)?;
                all.ids.push(key(r.get(0)?));
                all.codes.push(code);
            }
        }
        self.codes = Some(all);
        Ok(())
    }

    /// Whether the codes are in memory.
    pub fn loaded(&self) -> bool {
        self.codes.is_some()
    }

    /// Give memory back. The next search loads what it needs.
    pub fn rest(&mut self) -> Result<()> {
        self.codes = None;
        self.vectors.execute_batch("PRAGMA shrink_memory;")?;
        Ok(self.history.execute_batch("PRAGMA shrink_memory;")?)
    }
}

/// Start noting changes in the archive, unless that already runs whole.
/// Returns the number of this run of notes. A new one means changes may
/// have gone unseen.
fn watch_changes(history: &mut Connection) -> Result<i64> {
    let tx = history.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let parts: i64 = tx.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name IN ('meaning_ai', 'meaning_ad',
             'meaning_au', 'meaning_queue', 'meaning_epoch')",
        [],
        |r| r.get(0),
    )?;
    if parts == 5
        && let Some(epoch) = tx
            .query_row("SELECT epoch FROM meaning_epoch", [], |r| r.get(0))
            .optional()?
    {
        return Ok(epoch);
    }
    tx.execute_batch(DROP_QUEUE)?;
    tx.execute_batch(QUEUE)?;
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    let epoch = i64::from_le_bytes(bytes);
    tx.execute("INSERT INTO meaning_epoch VALUES (?1)", [epoch])?;
    tx.commit()?;
    Ok(epoch)
}

const ROW: &str = "SELECT id, text, media_name, rich FROM messages";
const LIVE: &str = "deleted = 0 AND view_once = 0 AND (expires_at IS NULL OR expires_at > ?2)";

fn text_of(r: &rusqlite::Row) -> rusqlite::Result<(i64, Option<String>)> {
    let (text, name): (String, Option<String>) = (r.get(1)?, r.get(2)?);
    let rich = r
        .get::<_, Option<String>>(3)?
        .and_then(|t| Rich::decode(&t));
    Ok((
        r.get(0)?,
        meaning_text(&text, name.as_deref(), rich.as_ref()),
    ))
}

/// What a message means in words: its text, file name, and the words of a
/// place, poll, contact or link preview. Web addresses, notices and calls
/// say nothing. `None` when under three letters are left.
fn meaning_text(text: &str, file: Option<&str>, rich: Option<&Rich>) -> Option<String> {
    let extra = match rich {
        Some(Rich::Notice(_) | Rich::Call(_) | Rich::Unsupported(_)) => return None,
        Some(rich) => rich_words(rich),
        None => String::new(),
    };
    let file = file.unwrap_or_default().replace(['_', '-', '.'], " ");
    let words: Vec<&str> = [text, &file, &extra]
        .into_iter()
        .flat_map(str::split_whitespace)
        .filter(|w| !(w.contains("://") || w.starts_with("www.")))
        .collect();
    let all = words.join(" ");
    let letters = all.chars().filter(|c| c.is_alphabetic()).take(3).count();
    (letters == 3).then_some(all)
}

/// One bit per number: its sign.
fn code_of(v: &[f32]) -> Code {
    let mut code = Code::default();
    for (i, x) in v.iter().enumerate() {
        code[i / 8] |= u8::from(*x > 0.0) << (i % 8);
    }
    code
}

/// One byte per number. The largest becomes 127, and scoring divides by the
/// length, so the scale drops out.
fn small(v: &[f32]) -> Vec<u8> {
    let top = v
        .iter()
        .fold(0f32, |a, b| a.max(b.abs()))
        .max(f32::MIN_POSITIVE);
    v.iter()
        .map(|x| (x / top * 127.0).round() as i8 as u8)
        .collect()
}

fn best_cosine(queries: &[Vec<f32>], vec: &[u8]) -> f32 {
    let len = vec
        .iter()
        .map(|b| f32::from(*b as i8).powi(2))
        .sum::<f32>()
        .sqrt()
        .max(f32::MIN_POSITIVE);
    queries
        .iter()
        .map(|q| {
            let dot: f32 = q
                .iter()
                .zip(vec)
                .map(|(a, b)| a * f32::from(*b as i8))
                .sum();
            dot / len
        })
        .fold(f32::MIN, f32::max)
}

/// What each byte of a code adds to its score for one query: the query's
/// numbers with the signs that byte stands for, as whole numbers. This
/// keeps the query's sizes, which comparing two codes would lose.
struct Signs(Vec<[i16; 256]>);

impl Signs {
    fn new(query: &[f32]) -> Self {
        let table = |eight: &[f32]| {
            std::array::from_fn(|byte| {
                let sum: f32 = eight
                    .iter()
                    .enumerate()
                    .map(|(bit, x)| if byte >> bit & 1 == 1 { *x } else { -*x })
                    .sum();
                // A unit vector's eight numbers add up to under 3.
                (sum * 8000.0) as i16
            })
        };
        Self(query.chunks(8).map(table).collect())
    }

    fn score(&self, code: &Code) -> i32 {
        self.0
            .iter()
            .zip(code)
            .map(|(table, byte)| i32::from(table[usize::from(*byte)]))
            .sum()
    }
}

/// The [`CANDIDATES`] messages whose codes suit a query best, in the order
/// of their rows, so reading the vectors goes through the file once.
fn nearest(codes: &Codes, queries: &[Vec<f32>], allowed: Option<&HashSet<i64>>) -> Vec<i64> {
    let signs: Vec<Signs> = queries.iter().map(|q| Signs::new(q)).collect();
    let mut all: Vec<(i32, i64)> = codes
        .ids
        .iter()
        .zip(&codes.codes)
        .filter(|(id, _)| allowed.is_none_or(|a| a.contains(id)))
        .map(|(id, c)| {
            let best = signs.iter().map(|s| s.score(c)).max();
            (best.unwrap_or(i32::MIN), *id)
        })
        .collect();
    if all.len() > CANDIDATES {
        all.select_nth_unstable_by(CANDIDATES, |a, b| b.cmp(a));
        all.truncate(CANDIDATES);
    }
    let mut ids: Vec<i64> = all.into_iter().map(|(_, id)| id).collect();
    ids.sort_unstable_by_key(|id| key(*id));
    ids
}

#[cfg(test)]
#[path = "meaning_tests.rs"]
mod tests;
