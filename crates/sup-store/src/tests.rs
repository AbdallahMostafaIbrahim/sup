use super::*;
use sup_core::Delivery;

const MARKER: &str = "ZEBRA-MARKER-7731 موعدنا في Cairo";

fn note<'a>(chat: &'a str, id: &'a str, text: &'a str) -> NewMessage<'a> {
    NewMessage {
        chat,
        remote_id: id,
        sender: "mock-2@s.whatsapp.net",
        sender_name: "Mock two",
        from_me: false,
        text,
        ts: 1_000,
        delivery: Delivery::None,
        ..Default::default()
    }
}

fn files_containing(dir: &Path, needle: &[u8]) -> Vec<String> {
    let mut hits = vec![];
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let bytes = std::fs::read(&path).unwrap();
        if bytes.windows(needle.len()).any(|w| w == needle) {
            hits.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    hits
}

#[test]
fn history_and_journal_stay_encrypted() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    store
        .archive
        .upsert_chat("c1", "Synthetic chat", false)
        .unwrap();
    store.archive.insert(&note("c1", "m1", MARKER)).unwrap();
    store.session.set("token", b"SESSION-SECRET-4411").unwrap();
    // Keep the connections open so the write-ahead log still holds the rows.
    let dir = store.dir.clone();
    assert!(
        dir.join("history.db-wal").exists(),
        "WAL file exists while open"
    );
    for needle in [
        MARKER.as_bytes(),
        "zebra-marker".as_bytes(),
        b"SESSION-SECRET-4411",
        b"SQLite format 3",
    ] {
        assert_eq!(
            files_containing(&dir, needle),
            Vec::<String>::new(),
            "{}",
            String::from_utf8_lossy(needle)
        );
    }
    // The FTS5 index answers queries, so it exists, and its pages are encrypted too.
    assert_eq!(store.archive.search("zebra", 10).unwrap().len(), 1);
    assert_eq!(store.archive.search("موعدنا", 10).unwrap().len(), 1);
}

#[test]
fn wrong_key_fails_before_migrations() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("h.db");
    let right = Key::random().unwrap();
    {
        let a = Archive::open(&path, &right, 1).unwrap();
        a.upsert_chat("c1", "x", false).unwrap();
    }
    let wrong = Key::random().unwrap();
    assert!(matches!(
        Archive::open(&path, &wrong, 1),
        Err(StoreError::WrongKey)
    ));
    // A plain SQLite open without any key cannot read it either.
    let plain = rusqlite::Connection::open(&path).unwrap();
    assert!(
        plain
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r
                .get::<_, i64>(0))
            .is_err()
    );
    // The right key still works, so the failed attempts changed nothing.
    let a = Archive::open(&path, &right, 1).unwrap();
    assert_eq!(a.chats().unwrap().len(), 1);
}

#[test]
fn restart_restores_history_and_session() {
    let root = tempfile::tempdir().unwrap();
    {
        let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
        s.archive
            .upsert_chat("c1", "Synthetic chat", false)
            .unwrap();
        for i in 0..50 {
            s.archive
                .insert(&note("c1", &format!("m{i}"), &format!("line {i}")))
                .unwrap();
        }
        s.session.set("token", b"t-1").unwrap();
    }
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    assert_eq!(s.archive.version().unwrap(), 6);
    assert_eq!(s.archive.message_count().unwrap(), 50);
    assert_eq!(s.archive.chats().unwrap()[0].unread, 50);
    let page = s.archive.messages("c1", None, 20).unwrap();
    assert_eq!(page.first().unwrap().text, "line 30");
    let older = s.archive.messages("c1", Some(page[0].id), 20).unwrap();
    assert_eq!(older.last().unwrap().text, "line 29");
    assert_eq!(
        s.session.get("token").unwrap().as_deref(),
        Some(&b"t-1"[..])
    );
}

#[test]
fn interrupted_migration_rolls_back_and_retries() {
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("m.db");
    let mut conn = open_keyed(&path, &key).unwrap();
    let good = ["CREATE TABLE a (x INTEGER);", "CREATE TABLE b (y INTEGER);"];
    let broken = [
        "CREATE TABLE a (x INTEGER);",
        "CREATE TABLE b (y INTEGER); SELECT no_such_function();",
    ];
    assert_eq!(migrate(&mut conn, &good[..1]).unwrap(), 1);
    assert!(migrate(&mut conn, &broken).is_err());
    let version: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 1, "the failed step left the version alone");
    let has_b: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_b, 0, "the failed step rolled back");
    drop(conn);
    let mut conn = open_keyed(&path, &key).unwrap();
    assert_eq!(migrate(&mut conn, &good).unwrap(), 2);
}

#[test]
fn accounts_are_isolated() {
    let root = tempfile::tempdir().unwrap();
    let a = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let b = AccountStore::open(root.path(), "beta", &Unprotected).unwrap();
    a.archive.upsert_chat("c1", "Alpha chat", false).unwrap();
    a.archive.insert(&note("c1", "m1", "alpha only")).unwrap();
    assert!(b.archive.chats().unwrap().is_empty());
    assert!(b.archive.search("alpha", 10).unwrap().is_empty());
    assert_ne!(a.session_key(), b.session_key());
    // Alpha's key cannot open beta's archive.
    let alpha_key = KeyFiles::new(&a.dir, &Unprotected)
        .load_or_create("history")
        .unwrap();
    assert!(matches!(
        Archive::open(&b.dir.join("history.db"), &alpha_key, 0),
        Err(StoreError::WrongKey)
    ));
    assert!(matches!(
        AccountStore::open(root.path(), "../escape", &Unprotected),
        Err(StoreError::BadAccount)
    ));
}

#[test]
fn pooled_readers_are_keyed_and_concurrent() {
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let archive = Archive::open(&root.path().join("p.db"), &key, 3).unwrap();
    archive.upsert_chat("c1", "Pool", false).unwrap();
    for i in 0..200 {
        archive
            .insert(&note("c1", &format!("m{i}"), &format!("row {i}")))
            .unwrap();
    }
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                for _ in 0..20 {
                    assert_eq!(archive.messages("c1", None, 50).unwrap().len(), 50);
                }
            });
        }
    });
}

#[test]
fn duplicates_and_delivery_order() {
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let a = Archive::open(&root.path().join("d.db"), &key, 1).unwrap();
    a.upsert_chat("c1", "Chat", false).unwrap();
    let first = a.insert(&note("c1", "m1", "hi")).unwrap();
    let Inserted::New(stored) = first else {
        panic!()
    };
    assert_eq!(
        a.insert(&note("c1", "m1", "hi")).unwrap(),
        Inserted::Duplicate(stored.id)
    );
    let mut mine = note("c1", "out-1", "sent by me");
    mine.from_me = true;
    mine.delivery = Delivery::Pending;
    a.insert(&mine).unwrap();
    assert_eq!(a.pending().unwrap().len(), 1);
    assert_eq!(
        a.set_delivery("out-1", Delivery::Delivered)
            .unwrap()
            .unwrap()
            .delivery,
        Delivery::Delivered
    );
    assert!(
        a.set_delivery("out-1", Delivery::Sent).unwrap().is_none(),
        "late acks never move back"
    );
    assert!(a.set_delivery("out-1", Delivery::Failed).unwrap().is_none());
    assert!(a.pending().unwrap().is_empty());
    let unseen = a.mark_read("c1").unwrap();
    assert_eq!(unseen.len(), 1);
    assert!(a.mark_read("c1").unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn windows_protects_key_files() {
    let root = tempfile::tempdir().unwrap();
    {
        let s = AccountStore::open(root.path(), "alpha", &WindowsUser).unwrap();
        s.archive.upsert_chat("c1", "x", false).unwrap();
    }
    let blob = std::fs::read(root.path().join("accounts/alpha/history.key")).unwrap();
    assert!(
        blob.len() > 32,
        "the key file holds a DPAPI blob, not raw bytes"
    );
    // Without DPAPI the blob is useless as a key.
    assert!(AccountStore::open(root.path(), "alpha", &Unprotected).is_err());
    let s = AccountStore::open(root.path(), "alpha", &WindowsUser).unwrap();
    assert_eq!(s.archive.chats().unwrap().len(), 1);
}

#[test]
fn history_pages_follow_time_not_arrival() {
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("t.db"), &Key::random().unwrap(), 1).unwrap();
    a.upsert_chat("c1", "Chat", false).unwrap();
    for (id, ts) in [
        ("new", 3_000),
        ("old", 1_000),
        ("mid", 2_000),
        ("same", 2_000),
    ] {
        let mut m = note("c1", id, id);
        m.ts = ts;
        a.insert(&m).unwrap();
    }
    let order: Vec<_> = a
        .messages("c1", None, 10)
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert_eq!(order, ["old", "mid", "same", "new"]);
    let newest_two = a.messages("c1", None, 2).unwrap();
    let older = a.messages("c1", Some(newest_two[0].id), 10).unwrap();
    assert_eq!(
        older.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
        ["old", "mid"]
    );
}

#[test]
fn revoke_expiry_and_view_once_leave_no_text() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    a.insert(&note("c1", "gone", "REVOKED-SECRET")).unwrap();
    let mut timed = note("c1", "timed", "EXPIRING-SECRET");
    timed.expires_at = Some(5_000);
    a.insert(&timed).unwrap();
    let mut once = note("c1", "once", "VIEW-ONCE-SECRET");
    once.view_once = true;
    a.insert(&once).unwrap();

    let revoked = a.revoke("c1", "gone").unwrap().unwrap();
    assert!(revoked.deleted && revoked.text.is_empty());
    assert!(
        a.revoke("c1", "gone").unwrap().is_none(),
        "revoking twice changes nothing"
    );
    assert!(a.expire(4_999).unwrap().is_empty());
    assert_eq!(a.expire(5_000).unwrap().len(), 1);
    for word in ["revoked", "expiring", "view-once-secret"] {
        assert!(
            a.search(word, 10).unwrap().is_empty(),
            "{word} left the index"
        );
    }
    let texts: Vec<_> = a
        .messages("c1", None, 10)
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert_eq!(texts, ["", VIEW_ONCE_TEXT]);
    drop(store);
    let dir = root.path().join("accounts/alpha");
    // Freed pages may keep old bytes until SQLite reuses them, but SQLCipher
    // encrypts them, so no plaintext appears on disk either way.
    for needle in [
        &b"REVOKED-SECRET"[..],
        b"EXPIRING-SECRET",
        b"VIEW-ONCE-SECRET",
    ] {
        assert!(files_containing(&dir, needle).is_empty());
    }
}

#[test]
fn contacts_members_state_and_queue_changes() {
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("q.db"), &Key::random().unwrap(), 1).unwrap();
    a.upsert_chat("g@g.us", "Group", true).unwrap();
    a.upsert_contact("x@s", "Xena").unwrap();
    a.set_members(
        "g@g.us",
        &[
            ("y@s".into(), "member".into()),
            ("x@s".into(), "admin".into()),
        ],
    )
    .unwrap();
    let members = a.members("g@g.us").unwrap();
    assert_eq!(
        (members[0].name.as_str(), members[0].role.as_str()),
        ("Xena", "admin")
    );
    assert_eq!(
        members[1].name, "y@s",
        "unknown contacts show their address"
    );
    a.set_state("draft:g@g.us", Some("half a thought")).unwrap();
    assert_eq!(
        a.states().unwrap(),
        [("draft:g@g.us".to_string(), "half a thought".to_string())]
    );
    a.set_state("draft:g@g.us", None).unwrap();
    assert!(a.states().unwrap().is_empty());

    let mut out = note("g@g.us", "q1", "queued");
    out.from_me = true;
    out.delivery = Delivery::Pending;
    let Inserted::New(q) = a.insert(&out).unwrap() else {
        panic!()
    };
    assert_eq!(
        a.edit_pending(q.id, "queued, fixed").unwrap().unwrap().text,
        "queued, fixed"
    );
    assert_eq!(a.search("fixed", 10).unwrap().len(), 1);
    a.count_attempt(q.id).unwrap();
    assert!(
        a.edit_pending(q.id, "too late").unwrap().is_none(),
        "sent once, so no silent edits"
    );
    assert!(a.cancel(q.id).unwrap().is_none());
    out.remote_id = "q2";
    let Inserted::New(q2) = a.insert(&out).unwrap() else {
        panic!()
    };
    assert!(a.cancel(q2.id).unwrap().is_some());
    assert!(a.get(q2.id).unwrap().is_none());
}

#[test]
fn arabic_search_folds_matches_substrings_and_short_words() {
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("s.db"), &Key::random().unwrap(), 1).unwrap();
    a.upsert_chat("c1", "Chat", false).unwrap();
    a.upsert_chat("c2", "Other", false).unwrap();
    for (chat, id, text) in [
        ("c1", "1", "قابلت مُحَمَّد في المحطة"),
        ("c1", "2", "اشتريت الكتاب أمس"),
        ("c1", "3", "Meet me in Cairo at ٥"),
        ("c2", "4", "فيها كلام كثير"),
        ("c2", "5", "100% sure_thing"),
    ] {
        a.insert(&note(chat, id, text)).unwrap();
    }
    let hits = |q: &str| {
        let mut ids: Vec<_> = a
            .search(q, 10)
            .unwrap()
            .into_iter()
            .map(|m| m.remote_id)
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(hits("محمد"), ["1"], "diacritics fold");
    assert_eq!(hits("كتاب"), ["2"], "substrings match inside الكتاب");
    assert_eq!(
        hits("في"),
        ["1", "4"],
        "a two-letter query matches word starts"
    );
    assert_eq!(
        hits("cairo 5"),
        ["3"],
        "English and Arabic-Indic digits fold"
    );
    assert_eq!(hits("airo"), ["3"]);
    assert_eq!(
        hits("%"),
        Vec::<String>::new(),
        "punctuation is not a wildcard"
    );
    assert_eq!(hits("sure thing"), ["5"]);
    assert_eq!(a.search_in("في", Some("c2"), 10).unwrap().len(), 1);
    assert!(hits("").is_empty());
}

#[test]
fn bulk_inserts_skip_duplicates() {
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("b.db"), &Key::random().unwrap(), 1).unwrap();
    a.upsert_chat("c1", "Chat", false).unwrap();
    let batch: Vec<_> = (0..100)
        .map(|i| {
            note(
                "c1",
                Box::leak(format!("m{}", i % 60).into_boxed_str()),
                "bulk",
            )
        })
        .collect();
    assert_eq!(a.insert_many(&batch).unwrap(), 60);
    assert_eq!(a.search("bulk", 1000).unwrap().len(), 60);
}

#[test]
fn reactions_edits_and_local_deletes() {
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("r.db"), &Key::random().unwrap(), 1).unwrap();
    a.upsert_chat("c1", "Chat", false).unwrap();
    a.insert(&note("c1", "m1", "original words")).unwrap();
    a.set_reaction("c1", "m1", ME, "You", "👍", 1).unwrap();
    a.set_reaction("c1", "m1", "x@s", "Xena", "😂", 2).unwrap();
    let m = a
        .set_reaction("c1", "m1", ME, "You", "❤️", 3)
        .unwrap()
        .unwrap();
    let got: Vec<_> = m
        .reactions
        .iter()
        .map(|r| (r.sender.as_str(), r.emoji.as_str()))
        .collect();
    assert_eq!(
        got,
        [("x@s", "😂"), (ME, "❤️")],
        "one reaction per sender, replaced in place"
    );
    a.set_reaction("c1", "m1", "x@s", "Xena", "", 4).unwrap();
    assert_eq!(
        a.messages("c1", None, 10).unwrap()[0].reactions.len(),
        1,
        "pages carry reactions"
    );
    let edited = a.edit("c1", "m1", "better words").unwrap().unwrap();
    assert!(edited.edited);
    assert!(a.search("original", 10).unwrap().is_empty());
    assert_eq!(a.search("better", 10).unwrap().len(), 1);
    assert!(a.delete_local(edited.id).unwrap().is_some());
    assert!(a.find("c1", "m1").unwrap().is_none());
    assert!(
        a.set_reaction("c1", "m1", ME, "You", "👍", 5)
            .unwrap()
            .is_none()
    );
}

#[test]
fn history_never_triggers_read_receipts() {
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("h.db"), &Key::random().unwrap(), 1).unwrap();
    a.upsert_chat("c1", "Chat", false).unwrap();
    let mut old = note("c1", "h1", "old history");
    old.ts = 7_000;
    a.insert_many(&[old]).unwrap();
    assert!(
        a.mark_read("c1").unwrap().is_empty(),
        "history counts as seen"
    );
    assert_eq!(
        a.chats().unwrap()[0].updated_at,
        7_000,
        "bulk inserts move the chat up"
    );
    a.insert(&note("c1", "live1", "arrived while linked"))
        .unwrap();
    assert_eq!(a.mark_read("c1").unwrap().len(), 1);
}

fn photo(handle: &str) -> sup_core::MediaInfo {
    sup_core::MediaInfo {
        kind: sup_core::MediaKind::Photo,
        mime: "image/jpeg".into(),
        size: 2048,
        width: 640,
        height: 480,
        thumbnail: vec![0xFF, 0xD8, 1, 2, 3],
        handle: handle.into(),
        ..Default::default()
    }
}

#[test]
fn media_details_survive_reload_and_leave_with_revokes() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    let pic = photo("HANDLE-SECRET-1");
    let mut m = note("c1", "p1", "sunset caption");
    m.media = Some(&pic);
    let Inserted::New(stored) = a.insert(&m).unwrap() else {
        panic!()
    };
    assert_eq!(stored.media.as_ref(), Some(&pic));
    let doc = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Document,
        file_name: "Quarterly تقرير.pdf".into(),
        mime: "application/pdf".into(),
        size: 10,
        handle: "h2".into(),
        ..Default::default()
    };
    let mut d = note("c1", "d1", "");
    d.media = Some(&doc);
    d.ts = 2_000;
    assert_eq!(a.insert_many(&[d.clone(), d]).unwrap(), 1);
    let mut once = note("c1", "o1", "");
    once.view_once = true;
    once.media = Some(&pic);
    once.ts = 3_000;
    a.insert(&once).unwrap();

    let page = a.messages("c1", None, 10).unwrap();
    assert_eq!(page[1].media.as_ref().unwrap().file_name, doc.file_name);
    assert!(page[2].media.is_none(), "view-once media is never stored");
    // File names are searchable, and edits keep them in the index.
    assert_eq!(a.search("quarterly", 10).unwrap().len(), 1);
    assert_eq!(a.search("تقرير", 10).unwrap().len(), 1);
    a.edit("c1", "d1", "new caption").unwrap();
    assert_eq!(a.search("quarterly", 10).unwrap().len(), 1);
    assert_eq!(a.search("caption", 10).unwrap().len(), 2);

    let revoked = a.revoke("c1", "p1").unwrap().unwrap();
    assert!(revoked.media.is_none());
    assert!(a.get(stored.id).unwrap().unwrap().media.is_none());
    drop(store);
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let page = store.archive.messages("c1", None, 10).unwrap();
    assert_eq!(
        page[1].media.as_ref().unwrap().kind,
        sup_core::MediaKind::Document
    );
    drop(store);
    assert!(files_containing(&root.path().join("accounts/alpha"), b"HANDLE-SECRET-1").is_empty());
}

#[test]
fn media_cache_is_encrypted_and_chunked() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    // A file larger than one chunk, with a marker at the start and the end.
    let mut file = b"MEDIA-MARKER-5521".to_vec();
    file.resize(3 * 1024 * 1024 + 17, 0x5a);
    file.extend_from_slice(b"TAIL-MARKER-9930");
    store.media.put("c1", "m1", &file, false, 1).unwrap();
    assert_eq!(store.media.get("c1", "m1", 2).unwrap().unwrap(), file);
    assert!(store.media.get("c1", "other", 2).unwrap().is_none());
    let dir = store.dir.clone();
    assert!(dir.join("media.key").exists());
    for needle in [
        &b"MEDIA-MARKER-5521"[..],
        b"TAIL-MARKER-9930",
        b"SQLite format 3",
    ] {
        assert_eq!(files_containing(&dir, needle), Vec::<String>::new());
    }
    drop(store);
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    assert_eq!(
        store.media.get("c1", "m1", 3).unwrap().unwrap().len(),
        file.len()
    );
    drop(store);
    // Another key cannot open the cache.
    let wrong = MediaCache::open(&dir.join("media.db"), &Key::random().unwrap(), 10);
    assert!(matches!(wrong, Err(StoreError::WrongKey)));
}

#[test]
fn media_cache_evicts_least_recent_and_never_kept() {
    let root = tempfile::tempdir().unwrap();
    let cache = MediaCache::open(&root.path().join("m.db"), &Key::random().unwrap(), 300).unwrap();
    let file = vec![1u8; 100];
    assert!(cache.put("c", "a", &file, false, 1).unwrap().is_empty());
    assert!(cache.put("c", "kept", &file, true, 2).unwrap().is_empty());
    assert!(cache.put("c", "b", &file, false, 3).unwrap().is_empty());
    // Reading `a` makes `b` the least recently used.
    cache.get("c", "a", 4).unwrap();
    let gone = cache.put("c", "d", &file, false, 5).unwrap();
    assert_eq!(
        gone.iter()
            .map(|g| g.remote_id.as_str())
            .collect::<Vec<_>>(),
        ["b"]
    );
    assert!(cache.contains("c", "a").unwrap() && cache.contains("c", "kept").unwrap());
    // A smaller budget evicts every file that is not kept.
    cache.set_budget(50);
    let gone = cache.evict().unwrap();
    assert_eq!(gone.len(), 2);
    assert!(
        cache.contains("c", "kept").unwrap(),
        "kept files stay over budget"
    );
    assert_eq!(
        cache.usage().unwrap(),
        media::Usage {
            items: 1,
            bytes: 100,
            kept: 100
        }
    );
    // Keeping marks a cached file; replacing it keeps the mark.
    cache.set_budget(1000);
    cache.put("c", "e", &file, false, 6).unwrap();
    assert!(cache.keep("c", "e").unwrap());
    assert!(!cache.keep("c", "missing").unwrap());
    cache.put("c", "e", &file, false, 7).unwrap();
    assert!(cache.is_kept("c", "e").unwrap());
    // Deleting the message drops even a kept file.
    assert!(cache.remove("c", "e").unwrap());
    assert!(!cache.contains("c", "e").unwrap());
    assert_eq!(media::DEFAULT_BUDGET, 5 * 1024 * 1024 * 1024);
}
