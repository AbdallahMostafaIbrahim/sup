//! Release checks: upgrades from every older schema, recovery when a
//! database does not open, unlinking and erasing an account. All data is
//! synthetic and every test runs in a temporary folder.

use super::*;
use sup_core::{Delivery, index_text};

const TEXT: &str = "Harbor lantern at dusk مرحبا";

/// Build an archive at schema version `version` by running only the first
/// `version` migration steps, then fill it with rows the columns of that
/// version allow.
fn fixture(path: &Path, key: &Key, version: usize) {
    let mut conn = open_keyed(path, key).unwrap();
    assert_eq!(
        migrate(&mut conn, &archive::STEPS[..version]).unwrap(),
        version as u32
    );
    conn.execute(
        "INSERT INTO chats (jid, name, is_group, unread, updated_at)
         VALUES ('c1', 'Fixture chat', 0, 2, 2000)",
        [],
    )
    .unwrap();
    for (id, text, ts) in [("old-1", TEXT, 1000), ("old-2", "Second line", 2000)] {
        conn.execute(
            "INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, quote)
             VALUES ('c1', ?1, 'fixture-2@s.whatsapp.net', 'Fixture two', 0, ?2, ?3, ?4, 0, NULL)",
            rusqlite::params![id, text, index_text(text), ts],
        )
        .unwrap();
    }
    if version >= 3 {
        conn.execute_batch(
            "INSERT INTO ui_state (key, value) VALUES ('draft:c1', 'unsent words');
             INSERT INTO contacts (jid, name) VALUES ('fixture-2@s.whatsapp.net', 'Fixture two');",
        )
        .unwrap();
    }
    if version >= 5 {
        conn.execute(
            "INSERT INTO reactions (message, sender, emoji, ts)
             SELECT id, 'fixture-3@s.whatsapp.net', '👍', 1500 FROM messages WHERE remote_id = 'old-1'",
            [],
        )
        .unwrap();
    }
}

#[test]
fn every_older_schema_upgrades_without_loss() {
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let last = archive::STEPS.len();
    for version in 1..=last {
        let path = root.path().join(format!("v{version}.db"));
        fixture(&path, &key, version);
        let a = Archive::open(&path, &key, 1).unwrap();
        assert_eq!(a.version().unwrap(), last as u32, "from version {version}");
        assert_eq!(a.message_count().unwrap(), 2, "from version {version}");
        let chats = a.chats().unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].unread, 2, "from version {version}");
        let rows = a.messages("c1", None, 10).unwrap();
        let texts: Vec<&str> = rows.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, [TEXT, "Second line"], "from version {version}");
        // Before version 3 there is no address book, so the push name shows.
        assert!(rows[0].sender_name.ends_with("Fixture two"), "v{version}");
        // The search index answers for rows written before the upgrade.
        assert_eq!(a.search("lantern", 10).unwrap().len(), 1, "v{version}");
        assert_eq!(a.search("مرحبا", 10).unwrap().len(), 1, "v{version}");
        if version >= 3 {
            assert!(
                a.states()
                    .unwrap()
                    .contains(&("draft:c1".into(), "unsent words".into())),
                "from version {version}"
            );
        }
        if version >= 5 {
            assert_eq!(rows[0].reactions.len(), 1, "from version {version}");
        }
        // New rows go in after the upgrade and the index stays consistent.
        a.insert(&NewMessage {
            chat: "c1",
            remote_id: "new-1",
            sender: "fixture-2@s.whatsapp.net",
            text: "After the upgrade",
            ts: 3000,
            delivery: Delivery::None,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(a.search("upgrade", 10).unwrap().len(), 1);
        a.read(|c| {
            c.execute(
                "INSERT INTO messages_tri (messages_tri) VALUES ('integrity-check')",
                [],
            )
        })
        .unwrap();
        drop(a);
        // A second open finds nothing left to migrate.
        let again = Archive::open(&path, &key, 1).unwrap();
        assert_eq!(again.message_count().unwrap(), 3);
    }
}

#[test]
fn search_index_deletes_for_good() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    let secure: i64 = a
        .read(|c| {
            c.query_row(
                "SELECT v FROM messages_tri_config WHERE k = 'secure-delete'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(secure, 1, "FTS5 removes tokens instead of marking them");
    let pragma: i64 = a
        .read(|c| c.query_row("PRAGMA secure_delete", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(pragma, 1, "freed pages are zeroed");
    a.upsert_chat("c1", "Chat", false).unwrap();
    a.insert(&NewMessage {
        chat: "c1",
        remote_id: "r1",
        sender: "fixture-2@s.whatsapp.net",
        text: "quixotic zephyr",
        ts: 1000,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(a.search("zephyr", 10).unwrap().len(), 1);
    a.revoke("c1", "r1").unwrap().unwrap();
    assert!(a.search("zephyr", 10).unwrap().is_empty());
    a.read(|c| {
        c.execute(
            "INSERT INTO messages_tri (messages_tri) VALUES ('integrity-check')",
            [],
        )
    })
    .unwrap();
}

/// The bytes of every file in an account folder, to show a failed open
/// changed nothing.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

/// An account with one chat and one message, closed cleanly.
fn account(root: &Path) -> PathBuf {
    let store = AccountStore::open(root, "alpha", &Unprotected).unwrap();
    store.archive.upsert_chat("c1", "Chat", false).unwrap();
    store
        .archive
        .insert(&NewMessage {
            chat: "c1",
            remote_id: "r1",
            sender: "fixture-2@s.whatsapp.net",
            text: "kept safe",
            ts: 1000,
            ..Default::default()
        })
        .unwrap();
    let dir = store.dir.clone();
    drop(store);
    dir
}

#[test]
fn a_missing_key_file_is_reported_and_never_replaced() {
    let root = tempfile::tempdir().unwrap();
    let dir = account(root.path());
    let saved = std::fs::read(dir.join("history.key")).unwrap();
    std::fs::remove_file(dir.join("history.key")).unwrap();
    let before = snapshot(&dir);
    let err = AccountStore::open(root.path(), "alpha", &Unprotected)
        .err()
        .unwrap();
    assert!(
        matches!(&err, StoreError::MissingKey { purpose } if purpose == "history"),
        "{err}"
    );
    assert!(err.advice().contains("key file"));
    assert_eq!(snapshot(&dir), before, "nothing was written or removed");
    assert!(!dir.join("history.key").exists(), "no new key replaced it");
    // Putting the key back restores everything.
    std::fs::write(dir.join("history.key"), saved).unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    assert_eq!(store.archive.message_count().unwrap(), 1);
}

#[test]
fn a_wrong_key_is_reported_and_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let dir = account(root.path());
    let other = tempfile::tempdir().unwrap();
    let other_dir = account(other.path());
    let saved = std::fs::read(dir.join("history.key")).unwrap();
    std::fs::copy(other_dir.join("history.key"), dir.join("history.key")).unwrap();
    let before = snapshot(&dir);
    let err = AccountStore::open(root.path(), "alpha", &Unprotected)
        .err()
        .unwrap();
    assert!(matches!(err, StoreError::WrongKey), "{err}");
    assert_eq!(snapshot(&dir), before);
    std::fs::write(dir.join("history.key"), saved).unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    assert_eq!(store.archive.message_count().unwrap(), 1);
}

#[test]
fn a_damaged_archive_is_reported_and_kept() {
    let root = tempfile::tempdir().unwrap();
    let dir = account(root.path());
    let path = dir.join("history.db");
    let mut bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() > 8192, "more than one page");
    // Scramble the first page after its salt. SQLCipher's page check
    // catches it before anything else runs. Damage deeper in the file
    // shows when a query reads it, as an error, and deletes nothing.
    for b in &mut bytes[16..4096] {
        *b ^= 0x5a;
    }
    std::fs::write(&path, &bytes).unwrap();
    let before = snapshot(&dir);
    let err = AccountStore::open(root.path(), "alpha", &Unprotected)
        .err()
        .unwrap();
    assert!(
        matches!(err, StoreError::Corrupt | StoreError::WrongKey),
        "{err:?}"
    );
    assert!(!err.advice().is_empty());
    assert_eq!(
        snapshot(&dir),
        before,
        "the damaged file stays for recovery"
    );
}

#[test]
fn a_locked_archive_is_not_a_wrong_key() {
    let root = tempfile::tempdir().unwrap();
    let dir = account(root.path());
    let key = KeyFiles::new(&dir, &Unprotected)
        .load_or_create("history")
        .unwrap();
    // Another program holds the file exclusively.
    let holder = open_keyed(&dir.join("history.db"), &key).unwrap();
    holder
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;")
        .unwrap();
    let err = AccountStore::open(root.path(), "alpha", &Unprotected)
        .err()
        .unwrap();
    assert!(matches!(err, StoreError::Locked), "{err:?}");
    assert!(err.advice().contains("Another program"));
    holder.execute_batch("COMMIT;").unwrap();
    drop(holder);
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    assert_eq!(store.archive.message_count().unwrap(), 1);
}

#[test]
fn every_open_error_has_advice() {
    for e in [
        StoreError::WrongKey,
        StoreError::MissingKey {
            purpose: "history".into(),
        },
        StoreError::Locked,
        StoreError::Corrupt,
        StoreError::Keys(std::io::Error::other("dpapi")),
        StoreError::BadAccount,
        StoreError::DiskFull { free: 1, need: 2 },
    ] {
        assert!(e.advice().ends_with('.'), "{e}");
    }
}

#[test]
fn unlinking_clears_only_the_protocol_session() {
    let root = tempfile::tempdir().unwrap();
    let dir = account(root.path());
    std::fs::write(dir.join("whatsapp.db"), b"dead session").unwrap();
    std::fs::write(dir.join("whatsapp.db-wal"), b"dead journal").unwrap();
    assert!(
        !take_unlinked(&dir, &["whatsapp.db"]).unwrap(),
        "no marker yet"
    );
    assert!(dir.join("whatsapp.db").exists());
    mark_unlinked(&dir).unwrap();
    assert!(take_unlinked(&dir, &["whatsapp.db"]).unwrap());
    assert!(!dir.join("whatsapp.db").exists());
    assert!(!dir.join("whatsapp.db-wal").exists());
    assert!(
        !take_unlinked(&dir, &["whatsapp.db"]).unwrap(),
        "marker gone"
    );
    // History and keys stay.
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    assert_eq!(store.archive.message_count().unwrap(), 1);
}

#[test]
fn erasing_removes_the_account_and_a_moved_cache() {
    let root = tempfile::tempdir().unwrap();
    let dir = account(root.path());
    let elsewhere = tempfile::tempdir().unwrap();
    let moved = elsewhere.path().join(media::FILE_NAME);
    std::fs::write(&moved, b"cache").unwrap();
    std::fs::write(elsewhere.path().join("keep.txt"), b"not Sup's").unwrap();
    let other = account(&root.path().join("other-root"));
    erase_account(&dir, &moved).unwrap();
    assert!(!dir.exists());
    assert!(!moved.exists());
    assert!(elsewhere.path().join("keep.txt").exists());
    assert!(other.exists(), "another account stays");
    // Erasing twice is fine.
    erase_account(&dir, &moved).unwrap();
}

#[test]
fn expired_and_revoked_messages_leave_the_statistics() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    // Noon, so a minute ago is still today.
    let now = 10 * 86_400_000 + 43_200_000;
    for (id, expires) in [("keep", None), ("timed", Some(now - 1)), ("gone", None)] {
        a.insert(&NewMessage {
            chat: "c1",
            remote_id: id,
            sender: "fixture-2@s.whatsapp.net",
            text: "count me",
            ts: now - 60_000,
            expires_at: expires,
            ..Default::default()
        })
        .unwrap();
    }
    assert_eq!(a.stats(now, 0, 5).unwrap().today.received, 3);
    a.expire(now).unwrap();
    a.revoke("c1", "gone").unwrap();
    let s = a.stats(now, 0, 5).unwrap();
    assert_eq!(s.today.received, 1);
    assert_eq!(s.total.total(), 1);
    assert_eq!(s.top[0].messages, 1);
}
