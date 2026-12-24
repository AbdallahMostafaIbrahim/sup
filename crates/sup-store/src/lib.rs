//! Encrypted, account-scoped storage. Each account has a session database,
//! a history archive and a media cache under its own folder, each with its
//! own key. SQLCipher encrypts the pages, the write-ahead log and the FTS5
//! index.

mod archive;
mod keys;
mod meaning;
pub mod media;
pub mod names;
pub mod stats;

/// Archive migrations, for benchmarks that build an archive at an older
/// version. Not part of the stable interface.
#[doc(hidden)]
pub use archive::STEPS as ARCHIVE_STEPS;
pub use archive::{
    Archive, ChatList, ChatRecord, Inserted, LibrarySticker, ListKind, ListRow, MAX_PINNED,
    MAX_STILL, ME, Member, Mention, NewMessage, NewSticker, OutboxRow, PackInfo, QuickReply,
    QuotedPreview, ReceiptChange, ReceiptStatus, Scope, StoredMessage, StoredPicture,
    StoredProfile, StoredReaction, StoredReceipt, VIEW_ONCE_TEXT, file_hash, pack_exif, pack_info,
    sticker_emojis,
};
pub use keys::{Key, KeyFiles, Protector, Unprotected, WindowsUser};
pub use meaning::{Batch, Cutoff, DIMS, MeaningFiles, MeaningHit, MeaningStore};
pub use media::{CacheReader, CacheWriter, MediaCache};
pub use stats::{Stats, Tally, TopChat};

use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the database key is wrong or the file is not a Sup database")]
    WrongKey,
    /// A database exists but its key file is gone. Sup never makes a new
    /// key for an existing database, so putting the key file back works.
    #[error("the key file {purpose}.key is missing")]
    MissingKey { purpose: String },
    /// Another program holds the database.
    #[error("another program is using the database")]
    Locked,
    /// The key opened the database but its pages do not read back.
    #[error("the database is damaged")]
    Corrupt,
    #[error("key protection failed: {0}")]
    Keys(#[from] std::io::Error),
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("account names may contain letters, digits, '-' and '_' only")]
    BadAccount,
    /// A cache write would leave less than [`media::RESERVE`] free.
    #[error("the disk is almost full: {free} bytes free, {need} bytes needed")]
    DiskFull { free: u64, need: u64 },
    /// A streamed file's chunks did not add up to what was written to it,
    /// so it was dropped.
    #[error("the file did not store whole")]
    Incomplete,
}

pub type Result<T> = std::result::Result<T, StoreError>;

impl StoreError {
    /// What the user can do when a database does not open. Sup changes
    /// nothing in the data folder when opening fails.
    pub fn advice(&self) -> &'static str {
        match self {
            Self::WrongKey => {
                "The key does not open the archive, or the file is not a Sup archive. This \
                 happens when the data folder comes from another Windows user or PC, or a key \
                 file was replaced. Put the original key files back, or move the account \
                 folder aside to start fresh."
            }
            Self::MissingKey { .. } => {
                "A key file is missing, so the archive cannot be read. Put the key file back \
                 from a backup, or move the account folder aside to start fresh."
            }
            Self::Locked => {
                "Another program is using the archive, such as a backup or sync tool. Close \
                 it and start Sup again."
            }
            Self::Corrupt => {
                "The archive is damaged. Keep a copy of the account folder, then move it \
                 aside to start fresh. Your phone still has your chats."
            }
            Self::Keys(_) => {
                "Windows could not unlock the key files. Sign in as the Windows user who set \
                 up Sup, or move the account folder aside to start fresh."
            }
            Self::DiskFull { .. } => "The disk is almost full. Free some space and try again.",
            Self::Incomplete => "A file did not store whole. Try again.",
            Self::BadAccount | Self::Sql(_) => {
                "Sup could not open its archive. Start Sup again, or move the account folder \
                 aside to start fresh."
            }
        }
    }
}

impl StoreError {
    /// Whether another connection or program held the database, so trying
    /// again later can work.
    pub fn busy(&self) -> bool {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        match self {
            Self::Locked => true,
            Self::Sql(e) => matches!(e.sqlite_error_code(), Some(DatabaseBusy | DatabaseLocked)),
            _ => false,
        }
    }
}

/// Classify an error from opening or migrating a database: a lock held by
/// another program is not a wrong key, and damage is not a bug.
pub(crate) fn opening_error(e: StoreError) -> StoreError {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseCorrupt, DatabaseLocked, NotADatabase};
    let StoreError::Sql(sql) = &e else {
        return e;
    };
    match sql.sqlite_error_code() {
        Some(DatabaseBusy | DatabaseLocked) => StoreError::Locked,
        Some(DatabaseCorrupt) => StoreError::Corrupt,
        Some(NotADatabase) => StoreError::WrongKey,
        _ => e,
    }
}

/// Finish SQLite's one-time setup before any database opens. SQLite reports
/// itself ready before SQLCipher's part of the setup has run, so a second
/// thread that opened its first database in between could not set its key.
fn set_up() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // The first open runs the setup and returns when all of it is done. If
    // it fails, the open that follows reports why.
    ONCE.call_once(|| drop(Connection::open_in_memory()));
}

/// Open a database and apply its key before any other statement runs.
/// A wrong key fails here, before migrations can touch the file.
pub fn open_keyed(path: &Path, key: &Key) -> Result<Connection> {
    set_up();
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", key.hex()))?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    if let Err(e) = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    }) {
        // Anything but a lock means the key does not fit.
        return Err(match opening_error(e.into()) {
            StoreError::Locked => StoreError::Locked,
            _ => StoreError::WrongKey,
        });
    }
    // Deleted rows are overwritten with zeros, so freed pages keep no
    // deleted, revoked or expired content.
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;",
    )
    .map_err(|e| opening_error(e.into()))?;
    Ok(conn)
}

/// Apply each migration that has not run yet. Every step runs in its own
/// transaction with the version bump, so a crash leaves the previous version
/// intact and the next open retries the step.
pub fn migrate(conn: &mut Connection, steps: &[&str]) -> Result<u32> {
    migrate_with(conn, steps, &mut |_| {}, |_, _, _| Ok(()))
}

/// How far opening an older archive got. Only a file that already had a
/// version reports: a new archive has nothing to convert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Upgrade {
    /// The version the running step brings the file to.
    pub version: u32,
    /// The newest version.
    pub last: u32,
    /// How far the search index rebuild got, from 0 to 100, when this
    /// step rebuilds it. Other steps give no measure.
    pub percent: Option<u32>,
}

/// What a step's Rust work gets: the transaction, the version the step
/// brings the file to and where to report progress.
pub(crate) type After<'a> =
    &'a mut dyn FnMut(&rusqlite::Transaction, u32, &mut dyn FnMut(Upgrade)) -> Result<()>;

/// [`migrate`] with work in Rust after a step's SQL. `after` runs before
/// the version bump, so a crash rolls both back. `progress` hears each
/// step as it starts on a file that already had a version.
pub(crate) fn migrate_with(
    conn: &mut Connection,
    steps: &[&str],
    progress: &mut dyn FnMut(Upgrade),
    mut after: impl FnMut(&rusqlite::Transaction, u32, &mut dyn FnMut(Upgrade)) -> Result<()>,
) -> Result<u32> {
    run_steps(conn, steps, progress, &mut after).map_err(opening_error)
}

fn run_steps(
    conn: &mut Connection,
    steps: &[&str],
    progress: &mut dyn FnMut(Upgrade),
    after: After<'_>,
) -> Result<u32> {
    let mut version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let mut quiet = |_: Upgrade| {};
    let report: &mut dyn FnMut(Upgrade) = if version > 0 { progress } else { &mut quiet };
    for (i, sql) in steps.iter().enumerate().skip(version as usize) {
        let next = i as u32 + 1;
        report(Upgrade {
            version: next,
            last: steps.len() as u32,
            percent: None,
        });
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        after(&tx, next, report)?;
        tx.execute_batch(&format!("PRAGMA user_version = {next}"))?;
        tx.commit()?;
        version = next;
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

    /// Hand cached pages back to the allocator.
    pub fn shrink_memory(&self) -> Result<()> {
        Ok(self.conn.execute_batch("PRAGMA shrink_memory;")?)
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
    /// Downloaded and sent files, encrypted, within a disk budget. Shared,
    /// so a large file can stream in or out on another thread.
    pub media: std::sync::Arc<MediaCache>,
    session_key: Key,
    media_key: Key,
    history_key: Key,
}

impl AccountStore {
    pub fn open(root: &Path, account: &str, protector: &dyn Protector) -> Result<Self> {
        Self::open_with(root, account, protector, &mut |_| {})
    }

    /// [`AccountStore::open`] that reports an archive upgrade as it runs.
    /// See [`Upgrade`].
    pub fn open_with(
        root: &Path,
        account: &str,
        protector: &dyn Protector,
        progress: &mut dyn FnMut(Upgrade),
    ) -> Result<Self> {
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
        // A key is made only for a database that does not exist yet.
        let session_key = keys.load_or_create_for("session", &[&dir.join("session.db")])?;
        let history_key = keys.load_or_create_for("history", &[&dir.join("history.db")])?;
        let archive = Archive::open_with(&dir.join("history.db"), &history_key, 2, progress)?;
        let media_path = Self::media_path_in(&dir, &archive);
        let media_key = keys.load_or_create_for("media", &[&media_path])?;
        Ok(Self {
            media: std::sync::Arc::new(MediaCache::open(
                &media_path,
                &media_key,
                media::DEFAULT_BUDGET,
            )?),
            archive,
            session: Session::open(&dir.join("session.db"), &session_key)?,
            session_key,
            media_key,
            history_key,
            dir,
        })
    }

    /// Hand every connection's cached pages back to the allocator.
    pub fn shrink_memory(&self) -> Result<()> {
        self.archive.shrink_memory()?;
        self.session.shrink_memory()?;
        self.media.shrink_memory()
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

    /// Where the index for search by meaning lives. Nothing is made until
    /// [`MeaningStore::open`].
    pub fn meaning_files(&self, protector: std::sync::Arc<dyn Protector>) -> MeaningFiles {
        MeaningFiles::new(&self.dir, self.history_key.clone(), protector)
    }

    pub fn session_path(&self) -> PathBuf {
        self.dir.join("session.db")
    }

    pub fn session_key(&self) -> &Key {
        &self.session_key
    }
}

/// The marker the engine leaves when WhatsApp unlinks this PC. See
/// [`take_unlinked`].
const UNLINKED: &str = "unlinked";

/// Note that WhatsApp unlinked this account, so the next start links again
/// from scratch instead of reusing a dead session.
pub fn mark_unlinked(dir: &Path) -> std::io::Result<()> {
    std::fs::write(dir.join(UNLINKED), b"")
}

/// After an unlink, delete the protocol session files named in `files`,
/// with their journals, and clear the marker. Returns whether there was a
/// marker. Messages, media and keys stay.
pub fn take_unlinked(dir: &Path, files: &[&str]) -> std::io::Result<bool> {
    let marker = dir.join(UNLINKED);
    if !marker.exists() {
        return Ok(false);
    }
    for name in files {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            remove_if_present(&dir.join(format!("{name}{suffix}")))?;
        }
    }
    std::fs::remove_file(marker)?;
    Ok(true)
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Delete one account's local data: the account folder with its archive,
/// session, keys and media cache, plus `media` when the cache lives in a
/// folder the user chose. Call only after every connection closed, and only
/// on the user's explicit request.
pub fn erase_account(dir: &Path, media: &Path) -> std::io::Result<()> {
    if !media.starts_with(dir) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut name = media.as_os_str().to_owned();
            name.push(suffix);
            remove_if_present(Path::new(&name))?;
        }
    }
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod release_tests;
#[cfg(test)]
mod tests;
