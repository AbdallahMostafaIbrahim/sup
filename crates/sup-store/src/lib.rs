//! Encrypted, account-scoped storage. Each account has a session database,
//! a history archive and a media cache under its own folder, each with its
//! own key. SQLCipher encrypts the pages, the write-ahead log and the FTS5
//! index.

mod archive;
mod keys;
pub mod media;
pub mod names;
pub mod stats;

/// Archive migrations, for benchmarks that build an archive at an older
/// version. Not part of the stable interface.
#[doc(hidden)]
pub use archive::STEPS as ARCHIVE_STEPS;
pub use archive::{
    Archive, ChatRecord, Inserted, MAX_PINNED, MAX_STILL, ME, Member, Mention, NewMessage,
    QuotedPreview, StoredMessage, StoredPicture, StoredProfile, StoredReaction, VIEW_ONCE_TEXT,
};
pub use keys::{Key, KeyFiles, Protector, Unprotected, WindowsUser};
pub use media::MediaCache;
pub use stats::{Stats, Tally, TopChat};

use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the database key is wrong or the file is not a Sup database")]
    WrongKey,
    #[error("key protection failed: {0}")]
    Keys(#[from] std::io::Error),
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("account names may contain letters, digits, '-' and '_' only")]
    BadAccount,
    /// A cache write would leave less than [`media::RESERVE`] free.
    #[error("the disk is almost full: {free} bytes free, {need} bytes needed")]
    DiskFull { free: u64, need: u64 },
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Open a database and apply its key before any other statement runs.
/// A wrong key fails here, before migrations can touch the file.
pub fn open_keyed(path: &Path, key: &Key) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", key.hex()))?;
    if conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .is_err()
    {
        return Err(StoreError::WrongKey);
    }
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(conn)
}

/// Apply each migration that has not run yet. Every step runs in its own
/// transaction with the version bump, so a crash leaves the previous version
/// intact and the next open retries the step.
pub fn migrate(conn: &mut Connection, steps: &[&str]) -> Result<u32> {
    migrate_with(conn, steps, |_, _| Ok(()))
}

/// [`migrate`] with work in Rust after a step's SQL. `after` gets the
/// transaction and the version the step brings the file to, and runs
/// before the version bump, so a crash rolls both back.
pub(crate) fn migrate_with(
    conn: &mut Connection,
    steps: &[&str],
    mut after: impl FnMut(&rusqlite::Transaction, u32) -> Result<()>,
) -> Result<u32> {
    let mut version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, sql) in steps.iter().enumerate().skip(version as usize) {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        after(&tx, i as u32 + 1)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
        version = i as u32 + 1;
    }
    Ok(version)
}

const SESSION_STEPS: &[&str] =
    &["CREATE TABLE kv (key TEXT PRIMARY KEY, value BLOB NOT NULL) STRICT;"];

/// The protocol session: identity, keys and tokens. The protocol adapter may
/// open the same file with its own store, using [`AccountStore::session_key`].
pub struct Session {
    conn: Connection,
}

impl Session {
    pub fn open(path: &Path, key: &Key) -> Result<Self> {
        let mut conn = open_keyed(path, key)?;
        migrate(&mut conn, SESSION_STEPS)?;
        Ok(Self { conn })
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set(&self, key: &str, value: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, value],
        )?;
        Ok(())
    }

    pub fn remove(&self, key: &str) -> Result<()> {
        self.conn.execute("DELETE FROM kv WHERE key = ?1", [key])?;
        Ok(())
    }
}

/// One account's folder: `<root>/accounts/<id>/`.
pub struct AccountStore {
    pub dir: PathBuf,
    pub archive: Archive,
    pub session: Session,
    /// Downloaded and sent files, encrypted, within a disk budget.
    pub media: MediaCache,
    session_key: Key,
    media_key: Key,
}

impl AccountStore {
    pub fn open(root: &Path, account: &str, protector: &dyn Protector) -> Result<Self> {
        if account.is_empty()
            || !account
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(StoreError::BadAccount);
        }
        let dir = root.join("accounts").join(account);
        std::fs::create_dir_all(&dir)?;
        let keys = KeyFiles::new(&dir, protector);
        let session_key = keys.load_or_create("session")?;
        let history_key = keys.load_or_create("history")?;
        let media_key = keys.load_or_create("media")?;
        let archive = Archive::open(&dir.join("history.db"), &history_key, 2)?;
        let media_path = Self::media_path_in(&dir, &archive);
        Ok(Self {
            media: MediaCache::open(&media_path, &media_key, media::DEFAULT_BUDGET)?,
            archive,
            session: Session::open(&dir.join("session.db"), &session_key)?,
            session_key,
            media_key,
            dir,
        })
    }

    /// The media cache file: in a folder the user chose under Settings,
    /// or beside the archive. A chosen folder that is gone, such as an
    /// unplugged drive, falls back to the default.
    fn media_path_in(dir: &Path, archive: &Archive) -> PathBuf {
        let chosen = archive.states().ok().and_then(|states| {
            states
                .into_iter()
                .find(|(k, _)| k == media::DIR_STATE)
                .map(|(_, v)| PathBuf::from(v))
        });
        match chosen {
            Some(folder) if folder.is_dir() => folder.join(media::FILE_NAME),
            _ => dir.join(media::FILE_NAME),
        }
    }

    /// The default media cache file, beside the archive.
    pub fn default_media_path(&self) -> PathBuf {
        self.dir.join(media::FILE_NAME)
    }

    /// The archive file, for its size on disk.
    pub fn archive_path(&self) -> PathBuf {
        self.dir.join("history.db")
    }

    /// The media cache's key, to reopen it after a move.
    pub fn media_key(&self) -> &Key {
        &self.media_key
    }

    pub fn session_path(&self) -> PathBuf {
        self.dir.join("session.db")
    }

    pub fn session_key(&self) -> &Key {
        &self.session_key
    }
}

#[cfg(test)]
mod tests;
