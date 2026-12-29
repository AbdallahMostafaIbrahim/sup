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
    assert_eq!(s.archive.version().unwrap(), archive::STEPS.len() as u32);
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

    let id = a.messages("c1", None, 10).unwrap()[0].id;
    a.star(id, true).unwrap();
    assert_eq!(a.starred(10).unwrap().len(), 1);

    let revoked = a.revoke("c1", "gone").unwrap().unwrap();
    assert!(revoked.deleted && revoked.text.is_empty());
    assert!(!revoked.starred && a.starred(10).unwrap().is_empty());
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
        members[1].name,
        names::UNKNOWN,
        "unknown contacts never show their address"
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

#[test]
fn structured_search_filters_sender_chat_kind_and_dates() {
    use sup_core::query::{Kind, Query, SearchFilter};
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("f.db"), &Key::random().unwrap(), 2).unwrap();
    a.upsert_chat("work@g.us", "Work Group", true).unwrap();
    a.upsert_chat("trip@g.us", "رحلات الصيف", true).unwrap();
    a.upsert_chat("mira@s", "Mira", false).unwrap();
    a.upsert_contact("ahmed@s", "أحمد سامي").unwrap();
    let day = 86_400_000;
    let rows = [
        // chat, id, sender, sender name, from me, text, day
        (
            "work@g.us",
            "1",
            "ahmed@s",
            "",
            false,
            "Document: plan.pdf",
            1,
        ),
        (
            "work@g.us",
            "2",
            "nadia@s",
            "Nadia Karim",
            false,
            "The plan is ready",
            2,
        ),
        (
            "work@g.us",
            "3",
            "me",
            "You",
            true,
            "Photo: the plan on paper",
            3,
        ),
        (
            "trip@g.us",
            "4",
            "ahmed@s",
            "أحمد سامي",
            false,
            "اشتريت الكتاب للرحلة",
            4,
        ),
        (
            "trip@g.us",
            "5",
            "nadia@s",
            "Nadia Karim",
            false,
            "Photo",
            5,
        ),
        (
            "trip@g.us",
            "6",
            "nadia@s",
            "Nadia Karim",
            false,
            "Voice message",
            6,
        ),
        (
            "mira@s",
            "7",
            "mira@s",
            "Mira",
            false,
            "see https://example.com/plan",
            7,
        ),
        (
            "mira@s",
            "8",
            "mira@s",
            "Mira",
            false,
            "Photographs of the plan",
            8,
        ),
    ];
    for (chat, id, sender, sender_name, from_me, text, d) in rows {
        a.insert(&NewMessage {
            chat,
            remote_id: id,
            sender,
            sender_name,
            from_me,
            text,
            ts: d * day,
            ..Default::default()
        })
        .unwrap();
    }
    // The engine learns the names messages carry, as it does live.
    a.set_push_names(&[
        ("nadia@s".into(), "Nadia Karim".into()),
        ("mira@s".into(), "Mira".into()),
    ])
    .unwrap();
    let ids = |f: &SearchFilter| -> Vec<String> {
        a.search_filtered(f, None, 50)
            .unwrap()
            .into_iter()
            .map(|m| m.remote_id)
            .collect()
    };
    let q = |text: &str| ids(&Query::parse(text).filter(0));

    // "Document: plan.pdf" is a text label here, so plan matches its text.
    assert_eq!(q("plan"), ["8", "7", "3", "2", "1"], "newest first");
    assert_eq!(q("from:nadia"), ["6", "5", "2"]);
    assert_eq!(q("from:me plan"), ["3"]);
    assert_eq!(q("from:احمد"), ["4", "1"], "contact names fold Arabic");
    assert_eq!(q("from:أحمد كتاب"), ["4"]);
    assert_eq!(q(r#"in:"work group" plan"#), ["3", "2", "1"]);
    assert_eq!(q("in:«رحلات الصيف»"), ["6", "5", "4"]);
    assert_eq!(q("in:رحلات has:image"), ["5"]);
    assert_eq!(q("has:image"), ["5", "3"], "Photographs is not a photo");
    assert_eq!(q("has:document plan"), ["1"]);
    assert_eq!(q("has:voice"), ["6"]);
    assert_eq!(q("has:link"), ["7"]);
    // Day d starts at d * 86,400,000 ms. After is inclusive, before is not.
    assert_eq!(q("after:1970-01-04 before:1970-01-07"), ["5", "4", "3"]);
    assert_eq!(q("before:1970-01-03 plan"), ["1"]);
    assert!(q("is:starred").is_empty(), "nothing is starred yet");
    for id in ["2", "7"] {
        let m = &a
            .search_filtered(&Query::parse("plan").filter(0), None, 50)
            .unwrap();
        let m = m.iter().find(|m| m.remote_id == id).unwrap();
        a.star(m.id, true).unwrap();
    }
    assert_eq!(q("is:starred"), ["7", "2"]);
    assert_eq!(q("is:starred from:nadia"), ["2"]);
    assert_eq!(q("is:starred plan"), ["7", "2"]);
    assert!(
        ids(&SearchFilter {
            chat: Some("mira@s".into()),
            ..Default::default()
        })
        .is_empty()
    );
    assert_eq!(
        ids(&SearchFilter {
            text: "plan".into(),
            chat: Some("mira@s".into()),
            kind: Some(Kind::Link),
            ..Default::default()
        }),
        ["7"]
    );

    // Pages continue from the last result.
    let f = Query::parse("plan").filter(0);
    let first = a.search_filtered(&f, None, 2).unwrap();
    assert_eq!(first.len(), 2);
    let next = a.search_filtered(&f, Some(first[1].id), 2).unwrap();
    let ids: Vec<_> = next.iter().map(|m| m.remote_id.as_str()).collect();
    assert_eq!(ids, ["3", "2"]);

    // Deleted messages never match a filter.
    a.revoke("trip@g.us", "5").unwrap();
    assert_eq!(q("from:nadia in:رحلات"), ["6"]);
}

fn document(name: &str) -> sup_core::MediaInfo {
    sup_core::MediaInfo {
        kind: sup_core::MediaKind::Document,
        mime: "application/pdf".into(),
        size: 4096,
        file_name: name.into(),
        handle: format!("doc-{name}"),
        ..Default::default()
    }
}

#[test]
fn files_links_and_text_are_separate_fields() {
    use sup_core::query::{Field, Query, SearchFilter};
    use sup_core::{Extra, Rich, rich::LinkPreview};
    let (_root, a) = archive();
    a.upsert_chat("work@g.us", "Work Group", true).unwrap();
    a.upsert_chat("201001234567@s.whatsapp.net", "", false)
        .unwrap();
    a.upsert_contact("201001234567@s.whatsapp.net", "Salma Fathy")
        .unwrap();
    let preview = Extra {
        rich: Some(Rich::Link(LinkPreview {
            url: "https://news.example.org/budget".into(),
            title: "Budget news".into(),
            description: "Ministry figures".into(),
            thumbnail: vec![],
        })),
        ..Default::default()
    };
    let budget = document("Budget_2026.pdf");
    let video = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Video,
        mime: "video/mp4".into(),
        handle: "v1".into(),
        ..Default::default()
    };
    let rows: Vec<NewMessage> = vec![
        NewMessage {
            text: "التقرير النهائي",
            media: Some(&budget),
            ..note("work@g.us", "1", "")
        },
        NewMessage {
            extra: Some(&preview),
            ..note(
                "work@g.us",
                "2",
                "read this https://news.example.org/budget",
            )
        },
        note("work@g.us", "3", "the budget meeting is at ٥ في المدرسة"),
        NewMessage {
            sender: "201001234567@s.whatsapp.net",
            sender_name: "",
            media: Some(&video),
            ..note("201001234567@s.whatsapp.net", "4", "رحلة المستشفى")
        },
        note("work@g.us", "5", "visit www.example.com/news today"),
    ];
    for m in &rows {
        a.insert(m).unwrap();
    }
    let hits = |text: &str| -> Vec<String> {
        a.search_filtered(&Query::parse(text).filter(0), None, 50)
            .unwrap()
            .into_iter()
            .map(|m| m.remote_id)
            .collect()
    };
    // Plain words match every field, newest first.
    assert_eq!(hits("budget"), ["3", "2", "1"]);
    assert_eq!(hits("file:budget"), ["1"]);
    assert_eq!(hits("link:budget"), ["2"]);
    assert_eq!(hits("link:example.com"), ["5"], "the scheme and www drop");
    assert_eq!(hits("link:news"), ["5", "2"]);
    assert_eq!(hits("file:pdf التقرير"), ["1"]);
    assert_eq!(hits("file:20"), ["1"], "short words match a word start");
    assert_eq!(hits("link:www"), Vec::<String>::new());
    assert_eq!(hits("has:link"), ["5", "2"]);
    assert_eq!(hits("has:video"), ["4"]);
    assert_eq!(hits("file:budget has:link"), Vec::<String>::new());
    // A preview's title is text; its address is a link.
    assert_eq!(hits("ministry"), ["2"]);
    // Arabic forms and digits fold on both sides.
    assert_eq!(hits("مدرسه 5"), ["3"]);
    assert_eq!(hits("المدرسة"), ["3"]);
    assert_eq!(hits("مستشفي"), ["4"]);
    assert_eq!(hits("رحله"), ["4"]);
    assert_eq!(hits("budget في"), ["3"], "mixed Arabic and English");
    // Direct chats match by their address book name, senders by name or
    // phone number.
    assert_eq!(hits("in:salma"), ["4"]);
    assert_eq!(hits("from:سلمى"), Vec::<String>::new());
    assert_eq!(hits("from:salma"), ["4"]);
    assert_eq!(hits("from:1001234"), ["4"]);

    // Results show where they matched.
    let field = |m: &crate::StoredMessage, f: &SearchFilter| {
        let rich = m.extra.rich.as_ref();
        let url = match rich {
            Some(Rich::Link(l)) => l.url.as_str(),
            _ => "",
        };
        let name = m.media.as_ref().map(|m| m.file_name.as_str()).unwrap_or("");
        sup_core::query::Fields::new(&m.text, name, "", &[url]).hit(&f.words())
    };
    let f = Query::parse("budget").filter(0);
    let found = a.search_filtered(&f, None, 50).unwrap();
    let kinds: Vec<_> = found.iter().map(|m| field(m, &f)).collect();
    assert_eq!(
        kinds,
        [Some(Field::Text), Some(Field::Link), Some(Field::File)]
    );

    // Edits, revokes and expiry update every field.
    a.edit("work@g.us", "5", "visit www.sample.net instead")
        .unwrap();
    assert_eq!(hits("link:example.com"), Vec::<String>::new());
    assert_eq!(hits("link:sample"), ["5"]);
    a.edit("work@g.us", "1", "Final report").unwrap();
    assert_eq!(
        hits("file:budget"),
        ["1"],
        "the file name stays after an edit"
    );
    assert_eq!(hits("التقرير"), Vec::<String>::new());
    a.revoke("work@g.us", "1").unwrap();
    assert_eq!(hits("file:budget"), Vec::<String>::new());
    a.insert(&NewMessage {
        expires_at: Some(10),
        media: Some(&budget),
        ..note("work@g.us", "6", "short lived")
    })
    .unwrap();
    assert_eq!(hits("file:budget"), ["6"]);
    a.expire(20).unwrap();
    assert_eq!(hits("file:budget"), Vec::<String>::new());
    assert_eq!(hits("lived"), Vec::<String>::new());
}

#[test]
fn narrow_filters_find_common_words_past_the_index_window() {
    use sup_core::query::{Query, SearchFilter};
    let (_root, a) = archive();
    a.upsert_chat("quiet", "Quiet chat", false).unwrap();
    a.upsert_chat("busy@g.us", "Busy group", true).unwrap();
    let ids: Vec<String> = (0..2600).map(|i| format!("b{i}")).collect();
    // The quiet chat's two matches are older than 2,000 busy ones.
    a.insert(&note("quiet", "q1", "hello there")).unwrap();
    a.insert(&note("quiet", "q2", "hello again")).unwrap();
    let rows: Vec<NewMessage> = ids
        .iter()
        .map(|id| NewMessage {
            ts: 5_000,
            ..note("busy@g.us", id, "hello from the group")
        })
        .collect();
    a.insert_many(&rows).unwrap();
    a.insert(&note("quiet", "q3", "hello at last")).unwrap();
    let scoped = |text: &str, before: Option<i64>, limit: usize| -> Vec<String> {
        let f = SearchFilter {
            text: text.into(),
            chat: Some("quiet".into()),
            ..Default::default()
        };
        a.search_filtered(&f, before, limit)
            .unwrap()
            .into_iter()
            .map(|m| m.remote_id)
            .collect()
    };
    assert_eq!(scoped("hello", None, 40), ["q3", "q2", "q1"]);
    assert_eq!(scoped("he", None, 40), ["q3", "q2", "q1"], "two letters");
    // Pages continue across the window.
    let first = a
        .search_filtered(
            &SearchFilter {
                text: "hello".into(),
                chat: Some("quiet".into()),
                ..Default::default()
            },
            None,
            2,
        )
        .unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(scoped("hello", Some(first[1].id), 40), ["q1"]);
    let named = |text: &str| -> Vec<String> {
        a.search_filtered(&Query::parse(text).filter(0), None, 40)
            .unwrap()
            .into_iter()
            .map(|m| m.remote_id)
            .collect()
    };
    assert_eq!(named("in:quiet hello"), ["q3", "q2", "q1"]);
    assert_eq!(named("from:me hello"), Vec::<String>::new());
    assert_eq!(named("hello").len(), 40);
    assert_eq!(
        named("before:1970-01-01 hello"),
        Vec::<String>::new(),
        "no row is that old"
    );
    a.set_push_names(&[("mock-2@s.whatsapp.net".into(), "Mock two".into())])
        .unwrap();
    assert_eq!(named("from:mock in:quiet hello"), ["q3", "q2", "q1"]);
}

#[test]
fn date_and_starred_searches_page_by_time() {
    use sup_core::query::Query;
    let (_root, a) = archive();
    a.upsert_chat("c", "Chat", false).unwrap();
    // History arrives out of order: row IDs and times disagree.
    for (id, day) in [("a", 5), ("b", 2), ("c", 4), ("d", 1), ("e", 3)] {
        a.insert(&NewMessage {
            ts: day * 86_400_000,
            ..note("c", id, "hello")
        })
        .unwrap();
    }
    for m in a.search("hello", 10).unwrap() {
        a.star(m.id, true).unwrap();
    }
    for query in ["after:1970-01-01", "is:starred"] {
        let f = Query::parse(query).filter(0);
        let first = a.search_filtered(&f, None, 2).unwrap();
        let ids: Vec<_> = first.iter().map(|m| m.remote_id.as_str()).collect();
        assert_eq!(ids, ["a", "c"], "{query}: newest by time");
        let next = a.search_filtered(&f, Some(first[1].id), 2).unwrap();
        let ids: Vec<_> = next.iter().map(|m| m.remote_id.as_str()).collect();
        assert_eq!(ids, ["e", "b"], "{query}: the next page");
        let last = a.search_filtered(&f, Some(next[1].id), 2).unwrap();
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].remote_id, "d");
    }
}

#[test]
fn version_twelve_archive_refolds_and_splits_fields() {
    use sup_core::query::Query;
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("v12.db");
    {
        let mut conn = open_keyed(&path, &key).unwrap();
        assert_eq!(migrate(&mut conn, &archive::STEPS[..12]).unwrap(), 12);
        // Rows as version 12 stored them: the file name and links folded
        // into one search column, with ta marbuta unfolded.
        conn.execute_batch(
            "INSERT INTO chats (jid, name, is_group, updated_at) VALUES ('g@g.us', 'Old group', 1, 1000);
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, media_kind, media_name)
                 VALUES ('g@g.us', 'a', 'old@s', 'Old Sender', 0, 'ملف المدرسة', ' ملف المدرسة plan pdf ', 1000, 0, 'document', 'plan.pdf');
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery)
                 VALUES ('g@g.us', 'b', 'old@s', 'Old Sender', 0, 'see https://example.com/x', ' see https example com x ', 2000, 0);
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery, deleted)
                 VALUES ('g@g.us', 'c', 'old@s', 'Old Sender', 0, '', '', 3000, 0, 1);",
        )
        .unwrap();
        // The version 12 index holds the old rows.
        conn.execute_batch("INSERT INTO messages_tri (messages_tri) VALUES ('rebuild');")
            .unwrap();
    }
    let a = Archive::open(&path, &key, 1).unwrap();
    assert_eq!(a.version().unwrap(), archive::STEPS.len() as u32);
    let hits = |text: &str| -> Vec<String> {
        a.search_filtered(&Query::parse(text).filter(0), None, 50)
            .unwrap()
            .into_iter()
            .map(|m| m.remote_id)
            .collect()
    };
    assert_eq!(hits("مدرسه"), ["a"], "rows refold with the new rules");
    assert_eq!(hits("file:plan"), ["a"]);
    assert_eq!(hits("link:example"), ["b"]);
    assert_eq!(hits("has:link"), ["b"]);
    assert_eq!(hits("plan"), ["a"]);
    assert_eq!(
        hits(r#"from:"old sender""#),
        ["b", "a"],
        "carried names count"
    );
    assert_eq!(
        a.names().unwrap().person("old@s", ""),
        "~ Old Sender",
        "the carried name becomes the push name"
    );
    // New rows keep the index in step after the rebuild.
    a.insert(&note("g@g.us", "d", "مدرسة جديدة")).unwrap();
    assert_eq!(hits("مدرسه"), ["d", "a"]);
    a.edit("g@g.us", "d", "تغيير").unwrap();
    assert_eq!(hits("مدرسه"), ["a"]);
}

#[test]
fn upgrading_an_older_archive_reports_the_reindex_in_order() {
    use sup_core::query::Query;
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("v13.db");
    let rows = 30_000;
    {
        let mut conn = open_keyed(&path, &key).unwrap();
        assert_eq!(migrate(&mut conn, &archive::STEPS[..13]).unwrap(), 13);
        conn.execute_batch(&format!(
            "INSERT INTO chats (jid, name, is_group, updated_at) VALUES ('g@g.us', 'Old group', 1, 1000);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows})
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery)
                 SELECT 'g@g.us', 'r' || i, 'old@s', 'Old Sender', 0, 'مدرسة ' || i || ' meeting',
                     ' مدرسة ' || i || ' meeting ', i, 0 FROM n;",
        ))
        .unwrap();
    }
    let mut heard = vec![];
    let a = Archive::open_with(&path, &key, 1, &mut |u| heard.push(u)).unwrap();
    let last = archive::STEPS.len() as u32;
    assert_eq!(a.version().unwrap(), last);
    assert_eq!(
        heard.first(),
        Some(&Upgrade {
            version: 14,
            last,
            percent: None
        }),
        "the step says it started before any percentage"
    );
    let percents: Vec<u32> = heard.iter().filter_map(|u| u.percent).collect();
    assert_eq!(percents.first(), Some(&0));
    assert_eq!(percents.last(), Some(&100));
    assert!(
        percents.windows(2).all(|w| w[0] < w[1]),
        "each percent once, rising: {percents:?}"
    );
    assert!(
        percents.len() >= 8,
        "chunks report along the way: {percents:?}"
    );
    // Later steps announce themselves; only the reindex counts percents.
    assert!(heard.iter().all(|u| u.last == last && u.version >= 14));
    assert!(
        heard
            .iter()
            .filter(|u| u.percent.is_some())
            .all(|u| u.version == 14)
    );
    // The index filled in chunks holds every row, as a rebuild would.
    let hits = a
        .search_filtered(&Query::parse("مدرسه").filter(0), None, 50)
        .unwrap();
    assert_eq!(hits.len(), 50);
    let count: i64 = a
        .read(|c| {
            c.query_row(
                "SELECT count(*) FROM messages_tri WHERE messages_tri MATCH 'meeting'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(count, rows);
    drop(a);

    // A current archive and a new one have nothing to report.
    let mut again = vec![];
    drop(Archive::open_with(&path, &key, 1, &mut |u| again.push(u)).unwrap());
    let mut fresh = vec![];
    drop(Archive::open_with(&root.path().join("new.db"), &key, 1, &mut |u| fresh.push(u)).unwrap());
    assert!(again.is_empty() && fresh.is_empty(), "{again:?} {fresh:?}");
}

const LID: &str = "100000000000007@lid";
const PHONE: &str = "201001234567@s.whatsapp.net";

fn archive() -> (tempfile::TempDir, Archive) {
    let root = tempfile::tempdir().unwrap();
    let a = Archive::open(&root.path().join("n.db"), &Key::random().unwrap(), 1).unwrap();
    (root, a)
}

#[test]
fn lid_senders_resolve_through_aliases_without_rewriting_rows() {
    let (_root, a) = archive();
    a.upsert_chat("g@g.us", "Synthetic group", true).unwrap();
    let mut m = note("g@g.us", "l1", "hello from a lid");
    m.sender = LID;
    m.sender_name = "";
    a.insert(&m).unwrap();
    a.set_members("g@g.us", &[(LID.into(), "member".into())])
        .unwrap();
    a.set_reaction("g@g.us", "l1", LID, "", "👍", 1).unwrap();
    let page = a.messages("g@g.us", None, 10).unwrap();
    assert_eq!(page[0].sender_name, names::UNKNOWN, "never the raw address");

    assert_eq!(
        a.add_aliases(&[(LID.into(), PHONE.into()), ("bad".into(), PHONE.into())])
            .unwrap(),
        [(LID.to_string(), PHONE.to_string())],
        "malformed pairs are skipped"
    );
    assert!(
        a.add_aliases(&[(LID.into(), PHONE.into())])
            .unwrap()
            .is_empty(),
        "a known pair is not new"
    );
    let page = a.messages("g@g.us", None, 10).unwrap();
    assert_eq!(page[0].sender_name, "+20 100 123 4567");

    a.upsert_contact(PHONE, "Sam Mock").unwrap();
    let page = a.messages("g@g.us", None, 10).unwrap();
    assert_eq!(page[0].sender_name, "Sam Mock");
    assert_eq!(page[0].sender, LID, "the stored address stays as it was");
    assert_eq!(page[0].reactions[0].sender_name, "Sam Mock");
    assert_eq!(a.members("g@g.us").unwrap()[0].name, "Sam Mock");
    assert_eq!(a.groups_with(&[LID.into()]).unwrap(), ["g@g.us"]);
    assert_eq!(
        a.search("lid", 5).unwrap()[0].sender_name,
        "Sam Mock",
        "search results carry names too"
    );
}

#[test]
fn poll_votes_name_their_voters_and_count_lid_and_phone_once() {
    use sup_core::{Extra, Rich, Vote, rich::Poll};
    let (_root, a) = archive();
    const G: &str = "g@g.us";
    const OTHER_LID: &str = "100000000000002@lid";
    a.upsert_chat(G, "Synthetic group", true).unwrap();
    let poll = Extra {
        rich: Some(Rich::Poll(Poll {
            question: "Trail? أي طريق؟".into(),
            options: vec!["Ridge".into(), "Lake · البحيرة".into()],
            selectable: 1,
        })),
        ..Default::default()
    };
    let mut m = note(G, "p1", "");
    m.sender = LID;
    m.sender_name = "";
    m.extra = Some(&poll);
    a.insert(&m).unwrap();
    // Sam votes as their LID before Sup knows who that is, and a stranger
    // votes too.
    a.set_vote(G, "p1", LID, &["Ridge".into()], 10).unwrap();
    a.set_vote(G, "p1", OTHER_LID, &["Ridge".into()], 11)
        .unwrap();
    let page = a.messages(G, None, 10).unwrap();
    let names: Vec<&str> = page[0].votes.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, [names::UNKNOWN, names::UNKNOWN], "never a raw LID");
    assert_eq!(page[0].sender_name, names::UNKNOWN);

    // The alias and a contact arrive: the old LID vote takes Sam's name,
    // and so does the poll's creator.
    a.add_aliases(&[(LID.into(), PHONE.into())]).unwrap();
    a.upsert_contact(PHONE, "Sam Mock").unwrap();
    let page = a.messages(G, None, 10).unwrap();
    assert_eq!(page[0].sender_name, "Sam Mock");
    assert_eq!(page[0].votes[0].name, "Sam Mock");
    assert_eq!(page[0].votes[0].voter, LID, "the stored address stays");

    // Sam changes their vote from their phone number. It replaces the LID
    // vote instead of counting twice.
    let voted = a
        .set_vote(G, "p1", PHONE, &["Lake · البحيرة".into()], 12)
        .unwrap()
        .unwrap();
    assert_eq!(voted.votes.len(), 2);
    let sam = voted.votes.iter().find(|v| v.name == "Sam Mock").unwrap();
    assert_eq!(sam.options, ["Lake · البحيرة"]);
    // An older vote under the LID does not undo it.
    assert!(
        a.set_vote(G, "p1", LID, &["Ridge".into()], 9)
            .unwrap()
            .is_none()
    );

    // Rows written before the alias was known still count once.
    let old = vec![
        Vote {
            voter: LID.into(),
            options: vec!["Ridge".into()],
            ..Default::default()
        },
        Vote {
            voter: ME.into(),
            options: vec!["Ridge".into()],
            ..Default::default()
        },
        Vote {
            voter: PHONE.into(),
            options: vec!["Lake · البحيرة".into()],
            ..Default::default()
        },
    ];
    let merged = crate::archive::merge_votes(old, &a.names().unwrap());
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].voter, ME);
    assert_eq!(merged[0].name, "", "our own vote needs no name");
    assert_eq!(
        (merged[1].voter.as_str(), merged[1].name.as_str()),
        (PHONE, "Sam Mock")
    );
}

#[test]
fn push_names_never_replace_address_book_names() {
    let (_root, a) = archive();
    a.upsert_chat(PHONE, "", false).unwrap();
    let mut m = note(PHONE, "p1", "hi");
    m.sender = PHONE;
    m.sender_name = "Carried";
    a.insert(&m).unwrap();
    assert_eq!(
        a.messages(PHONE, None, 1).unwrap()[0].sender_name,
        "~ Carried"
    );
    assert_eq!(a.chats().unwrap()[0].name, "+20 100 123 4567");
    let changed = a
        .set_push_names(&[(PHONE.into(), "سام".into()), ("x@lid".into(), " ".into())])
        .unwrap();
    assert_eq!(changed, [PHONE.to_string()]);
    assert!(
        a.set_push_names(&[(PHONE.into(), "سام".into())])
            .unwrap()
            .is_empty(),
        "an unchanged push name is not a change"
    );
    assert_eq!(a.messages(PHONE, None, 1).unwrap()[0].sender_name, "~ سام");
    assert_eq!(a.chats().unwrap()[0].name, "~ سام");
    a.upsert_contact(PHONE, "Sam Mock").unwrap();
    a.set_push_names(&[(PHONE.into(), "Other".into())]).unwrap();
    assert_eq!(
        a.messages(PHONE, None, 1).unwrap()[0].sender_name,
        "Sam Mock"
    );
    assert_eq!(a.chats().unwrap()[0].name, "Sam Mock");
}

#[test]
fn names_changed_in_place_match_a_rebuild() {
    let (_root, a) = archive();
    let people = [
        "201001234567@s.whatsapp.net",
        "201009999999@s.whatsapp.net",
        "201008888888@s.whatsapp.net",
        "100000000000001@lid",
        "100000000000002@lid",
        "100000000000003@lid",
    ];
    let shown = |a: &Archive| -> Vec<String> {
        let names = a.names().unwrap();
        people.iter().map(|j| names.person(j, "")).collect()
    };
    let check = |a: &Archive, step: &str| {
        let patched = shown(a);
        a.forget_names();
        assert_eq!(patched, shown(a), "after {step}");
    };
    a.add_aliases(&[(people[3].into(), people[0].into())])
        .unwrap();
    // The cache is warm from here on, so each change below patches it.
    let _ = a.names().unwrap();
    a.set_push_names(&[
        (people[3].into(), " سام ".into()),
        (people[1].into(), "Mo".into()),
    ])
    .unwrap();
    check(&a, "push names");
    a.upsert_contact(people[0], "Sam Mock").unwrap();
    a.upsert_contact(people[2], " ").unwrap();
    check(&a, "contacts");
    a.add_aliases(&[(people[4].into(), people[1].into())])
        .unwrap();
    check(&a, "a new alias");
    // A known LID moves to another number and a number gains a second LID.
    a.add_aliases(&[
        (people[4].into(), people[2].into()),
        (people[5].into(), people[0].into()),
    ])
    .unwrap();
    check(&a, "moved aliases");
}

#[test]
fn chat_state_orders_and_persists() {
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("s.db");
    {
        let a = Archive::open(&path, &key, 1).unwrap();
        for (i, jid) in ["a@s.whatsapp.net", "b@s.whatsapp.net", "c@s.whatsapp.net"]
            .iter()
            .enumerate()
        {
            a.upsert_chat(jid, "", false).unwrap();
            let mut m = note(jid, "x", "hi");
            m.sender = jid;
            m.ts = 1_000 * (i as i64 + 1);
            a.insert(&m).unwrap();
        }
        assert_eq!(a.chats().unwrap()[0].jid, "c@s.whatsapp.net");
        assert!(a.set_pinned("a@s.whatsapp.net", 50).unwrap());
        assert!(!a.set_pinned("nobody@s.whatsapp.net", 50).unwrap());
        assert!(a.set_archived("b@s.whatsapp.net", true).unwrap());
        assert!(a.set_muted("c@s.whatsapp.net", -1).unwrap());
        assert!(a.set_marked_unread("c@s.whatsapp.net", true).unwrap());
        assert_eq!(a.pinned_count().unwrap(), 1);
    }
    let a = Archive::open(&path, &key, 1).unwrap();
    let chats = a.chats().unwrap();
    assert_eq!(chats[0].jid, "a@s.whatsapp.net", "pinned chats come first");
    let b = a.chat("b@s.whatsapp.net").unwrap().unwrap();
    assert!(b.archived);
    let c = a.chat("c@s.whatsapp.net").unwrap().unwrap();
    assert!(c.muted(i64::MAX) && c.marked_unread);
    a.set_muted("c@s.whatsapp.net", 5_000).unwrap();
    let c = a.chat("c@s.whatsapp.net").unwrap().unwrap();
    assert!(c.muted(4_999) && !c.muted(5_000));
    a.mark_read("c@s.whatsapp.net").unwrap();
    assert!(!a.chat("c@s.whatsapp.net").unwrap().unwrap().marked_unread);
}

#[test]
fn stars_ranges_and_chat_deletion() {
    let (_root, a) = archive();
    a.upsert_chat(PHONE, "", false).unwrap();
    let mut ids = vec![];
    for i in 0..10 {
        let id = format!("m{i}");
        let mut m = note(PHONE, &id, "text");
        m.ts = 1_000 + i;
        let Inserted::New(s) = a.insert(&m).unwrap() else {
            panic!()
        };
        ids.push(s.id);
    }
    assert!(a.set_starred(PHONE, "m2", true).unwrap().unwrap().starred);
    assert!(
        a.set_starred(PHONE, "m2", true).unwrap().is_none(),
        "no change"
    );
    assert!(a.star(ids[7], true).unwrap().unwrap().starred);
    let starred: Vec<_> = a
        .starred(10)
        .unwrap()
        .into_iter()
        .map(|m| m.remote_id)
        .collect();
    assert_eq!(starred, ["m7", "m2"], "newest first");

    let range = a
        .messages_range(PHONE, ids[5], Some(ids[8]), 2, 100)
        .unwrap();
    let got: Vec<_> = range.iter().map(|m| m.remote_id.as_str()).collect();
    assert_eq!(got, ["m3", "m4", "m5", "m6", "m7"]);

    assert_eq!(a.existing_chat(LID).unwrap(), LID);
    a.add_aliases(&[(LID.into(), PHONE.into())]).unwrap();
    assert_eq!(a.existing_chat(LID).unwrap(), PHONE, "the stored form wins");

    assert_eq!(a.clear_chat(PHONE, Some(1_001)).unwrap(), 2);
    assert!(
        !a.delete_chat(PHONE, Some(1_004)).unwrap(),
        "newer messages keep it"
    );
    assert!(a.chat(PHONE).unwrap().is_some());
    assert!(a.delete_chat(PHONE, None).unwrap());
    assert!(a.chat(PHONE).unwrap().is_none());
    assert_eq!(a.message_count().unwrap(), 0);
    assert!(
        a.search("text", 10).unwrap().is_empty(),
        "the index forgets them"
    );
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
fn shared_media_lists_photos_and_files_newest_first() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    let pic = photo("h1");
    let doc = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Document,
        file_name: "plan.pdf".into(),
        handle: "h2".into(),
        ..Default::default()
    };
    let voice = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Voice,
        handle: "h3".into(),
        ..Default::default()
    };
    for (n, info) in [&pic, &doc, &voice, &pic].into_iter().enumerate() {
        let id = format!("m{n}");
        let mut m = note("c1", &id, "");
        m.media = Some(info);
        m.ts = 1_000 * (n as i64 + 1);
        a.insert(&m).unwrap();
    }
    a.insert(&note("c1", "t1", "text only")).unwrap();
    a.revoke("c1", "m3").unwrap();
    let shared = a.shared_media("c1", 10).unwrap();
    let ids: Vec<&str> = shared.iter().map(|m| m.remote_id.as_str()).collect();
    // Voice notes, text and deleted messages stay out.
    assert_eq!(ids, ["m1", "m0"]);
    assert_eq!(a.shared_media("c1", 1).unwrap().len(), 1);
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
    // Distinct files: identical ones would be stored once.
    let file = |n: u8| vec![n; 100];
    assert!(cache.put("c", "a", &file(1), false, 1).unwrap().is_empty());
    assert!(
        cache
            .put("c", "kept", &file(2), true, 2)
            .unwrap()
            .is_empty()
    );
    assert!(cache.put("c", "b", &file(3), false, 3).unwrap().is_empty());
    // Reading `a` makes `b` the least recently used.
    cache.get("c", "a", 4).unwrap();
    let gone = cache.put("c", "d", &file(4), false, 5).unwrap();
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
            kept: 100,
            logical: 100,
        }
    );
    // Keeping marks a cached file; replacing it keeps the mark.
    cache.set_budget(1000);
    cache.put("c", "e", &file(5), false, 6).unwrap();
    assert!(cache.keep("c", "e").unwrap());
    assert!(!cache.keep("c", "missing").unwrap());
    cache.put("c", "e", &file(5), false, 7).unwrap();
    assert!(cache.is_kept("c", "e").unwrap());
    // Deleting the message drops even a kept file.
    assert!(cache.remove("c", "e").unwrap());
    assert!(!cache.contains("c", "e").unwrap());
    assert_eq!(media::DEFAULT_BUDGET, 5 * 1024 * 1024 * 1024);
}

/// The owner's archive is at version 5. Opening it runs the names step (6),
/// the media step (7), the pictures step (8) and the profiles step (9), and
/// old rows keep working.
#[test]
fn version_five_archive_migrates_through_names_and_media() {
    use sup_core::query::{Kind, SearchFilter};
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("old.db");
    {
        let mut conn = open_keyed(&path, &key).unwrap();
        assert_eq!(migrate(&mut conn, &archive::STEPS[..5]).unwrap(), 5);
        conn.execute_batch(
            "INSERT INTO chats (jid, name, is_group, updated_at) VALUES ('c1', 'Old chat', 0, 1000);
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery)
                 VALUES ('c1', 'old-1', 'mock-2@s', 'Mock two', 0, 'Photo: sunset', 'photo: sunset', 1000, 0);
             INSERT INTO contacts (jid, name) VALUES ('mock-2@s', 'Mock two');",
        )
        .unwrap();
    }
    let a = Archive::open(&path, &key, 1).unwrap();
    assert_eq!(a.version().unwrap(), archive::STEPS.len() as u32);
    assert!(a.picture("mock-2@s").unwrap().is_none());

    // Both steps added their tables and columns.
    let columns = |table: &str| -> Vec<String> {
        let conn = open_keyed(&path, &key).unwrap();
        let mut stmt = conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let chats = columns("chats");
    for c in ["archived", "pinned_at", "muted_until", "marked_unread"] {
        assert!(chats.iter().any(|x| x == c), "chats.{c}");
    }
    assert!(columns("contacts").iter().any(|x| x == "push_name"));
    assert!(!columns("aliases").is_empty(), "aliases table");
    let messages = columns("messages");
    for c in [
        "starred",
        "media_kind",
        "media_mime",
        "media_size",
        "media_name",
        "media_seconds",
        "media_width",
        "media_height",
        "media_thumb",
        "media_handle",
    ] {
        assert!(messages.iter().any(|x| x == c), "messages.{c}");
    }

    // The old row reads back without media and still answers has:image.
    let old = a.find("c1", "old-1").unwrap().unwrap();
    assert!(old.media.is_none());
    assert!(!old.starred);
    let images = SearchFilter {
        kind: Some(Kind::Image),
        ..Default::default()
    };
    assert_eq!(a.search_filtered(&images, None, 10).unwrap().len(), 1);

    // New rows store media details and star; chat state saves.
    let pic = photo("h-new");
    a.insert(&NewMessage {
        media: Some(&pic),
        ..note("c1", "new-1", "beach")
    })
    .unwrap();
    let new = a.find("c1", "new-1").unwrap().unwrap();
    assert_eq!(new.media.as_ref().unwrap().handle, "h-new");
    assert!(a.star(new.id, true).unwrap().unwrap().starred);
    assert_eq!(a.search_filtered(&images, None, 10).unwrap().len(), 2);
    assert!(a.set_archived("c1", true).unwrap());
    assert!(a.chat("c1").unwrap().unwrap().archived);
    a.add_aliases(&[("1@lid".into(), "mock-2@s".into())])
        .unwrap();
}

#[test]
fn pictures_keep_their_id_bytes_and_check_time() {
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    assert!(a.picture("p1@s").unwrap().is_none());
    a.set_picture("p1@s", "pic-1", Some(&[1, 2, 3]), 1000)
        .unwrap();
    a.set_picture("p2@s", "", None, 1000).unwrap();
    assert_eq!(
        a.picture("p1@s").unwrap().unwrap(),
        StoredPicture {
            id: "pic-1".into(),
            bytes: Some(vec![1, 2, 3]),
            checked: 1000,
        }
    );
    // Only addresses with a picture come back for the startup cache.
    assert_eq!(a.pictures().unwrap(), vec![("p1@s".into(), vec![1, 2, 3])]);
    a.picture_checked("p1@s", 5000).unwrap();
    assert_eq!(a.picture("p1@s").unwrap().unwrap().checked, 5000);
    // A removed picture replaces the bytes.
    a.set_picture("p1@s", "", None, 6000).unwrap();
    assert!(a.pictures().unwrap().is_empty());
}

/// Rows stored before media support kept a label. History that carries the
/// same message with media details fills them in.
#[test]
fn history_backfills_media_on_label_only_rows() {
    use sup_core::{MediaInfo, MediaKind};
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    a.insert_many(&[note("c1", "m1", "Photo: sunset")]).unwrap();
    let media = MediaInfo {
        kind: MediaKind::Photo,
        mime: "image/jpeg".into(),
        size: 2048,
        handle: "h-1".into(),
        ..Default::default()
    };
    let again = NewMessage {
        media: Some(&media),
        ..note("c1", "m1", "sunset")
    };
    // The duplicate adds no row but fills the old one.
    assert_eq!(a.insert_many(std::slice::from_ref(&again)).unwrap(), 0);
    let changed = a.backfill_media(std::slice::from_ref(&again)).unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].text, "sunset");
    assert_eq!(changed[0].media.as_ref().unwrap().handle, "h-1");
    // A row that has media already stays as it is.
    assert!(a.backfill_media(&[again]).unwrap().is_empty());
    assert_eq!(a.search("sunset", 5).unwrap().len(), 1);
}

/// An archive at version 8, as the pictures build left it, gains the
/// profile tables. Existing rows stay.
#[test]
fn version_eight_archive_migrates_to_profiles() {
    use sup_core::{BusinessProfile, GroupInfo, ProfileInfo};
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("v8.db");
    {
        let mut conn = open_keyed(&path, &key).unwrap();
        assert_eq!(migrate(&mut conn, &archive::STEPS[..8]).unwrap(), 8);
        conn.execute_batch(
            "INSERT INTO chats (jid, name, is_group) VALUES ('g@g.us', 'Group', 1);
             INSERT INTO members (chat, jid, role) VALUES ('g@g.us', 'p1@s.whatsapp.net', 'admin');
             INSERT INTO members (chat, jid, role) VALUES ('g@g.us', '9@lid', 'member');
             INSERT INTO contacts (jid, name) VALUES ('p1@s.whatsapp.net', 'Saved One');
             INSERT INTO pictures (jid, picture_id, bytes, checked) VALUES ('p1@s.whatsapp.net', 'x', X'01', 5);",
        )
        .unwrap();
    }
    let a = Archive::open(&path, &key, 1).unwrap();
    assert_eq!(a.version().unwrap(), archive::STEPS.len() as u32);
    assert_eq!(a.picture("p1@s.whatsapp.net").unwrap().unwrap().checked, 5);
    assert!(a.profile("p1@s.whatsapp.net").unwrap().is_none());
    assert!(a.group_info("g@g.us").unwrap().is_none());

    // Members carry whether they are saved.
    let members = a.members("g@g.us").unwrap();
    assert_eq!(members[0].name, "Saved One");
    assert!(members[0].saved);
    assert!(!members[1].saved);

    // A profile keeps its business details, list items one per line.
    let info = ProfileInfo {
        about: Some(
            "Line one
سطر"
            .into(),
        ),
        about_at: Some(1234),
        username: Some("saved.one".into()),
        verified_name: Some("Saved Shop".into()),
        business: Some(BusinessProfile {
            description: "Bread".into(),
            category: "Bakery".into(),
            websites: vec!["https://a.example".into(), "https://b.example".into()],
            email: "a@example.com".into(),
            address: "1 Street".into(),
            hours: vec!["Mon  09:00–17:00".into(), "Tue  Open 24 hours".into()],
        }),
    };
    a.set_profile("p1@s.whatsapp.net", &info, 1000).unwrap();
    let stored = a.profile("p1@s.whatsapp.net").unwrap().unwrap();
    assert_eq!(stored.info, info);
    assert_eq!(stored.checked, 1000);
    assert!(!stored.blocked);
    // Blocking keeps the details, and a later answer keeps the block.
    a.set_blocked("p1@s.whatsapp.net", true).unwrap();
    a.set_profile("p1@s.whatsapp.net", &ProfileInfo::default(), 2000)
        .unwrap();
    let stored = a.profile("p1@s.whatsapp.net").unwrap().unwrap();
    assert!(stored.blocked);
    assert_eq!(stored.info, ProfileInfo::default());
    // A block for someone never looked up counts as never checked.
    a.set_blocked("9@lid", true).unwrap();
    assert_eq!(a.profile("9@lid").unwrap().unwrap().checked, 0);

    a.set_full_picture("p1@s.whatsapp.net", "full", Some(&[9, 9]), 10)
        .unwrap();
    a.full_picture_checked("p1@s.whatsapp.net", 20).unwrap();
    let full = a.full_picture("p1@s.whatsapp.net").unwrap().unwrap();
    assert_eq!((full.bytes, full.checked), (Some(vec![9, 9]), 20));

    let group = GroupInfo {
        description: "Plans. خطط".into(),
        creator: "p1@s.whatsapp.net".into(),
        created: 99,
    };
    a.set_group_info("g@g.us", &group).unwrap();
    assert_eq!(a.group_info("g@g.us").unwrap().unwrap(), group);
}

#[test]
fn common_groups_and_media_counts_come_from_the_archive() {
    use sup_core::{MediaInfo, MediaKind};
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    a.upsert_chat("g1@g.us", "Hikers", true).unwrap();
    a.upsert_chat("g2@g.us", "Book club", true).unwrap();
    a.upsert_chat("g3@g.us", "Other", true).unwrap();
    a.set_members("g1@g.us", &[("5@lid".into(), "member".into())])
        .unwrap();
    a.set_members(
        "g2@g.us",
        &[("20100@s.whatsapp.net".into(), "member".into())],
    )
    .unwrap();
    // The LID and the number are the same person.
    a.add_aliases(&[("5@lid".into(), "20100@s.whatsapp.net".into())])
        .unwrap();
    assert_eq!(
        a.common_groups("20100@s.whatsapp.net").unwrap(),
        vec![
            ("g2@g.us".to_owned(), "Book club".to_owned()),
            ("g1@g.us".to_owned(), "Hikers".to_owned()),
        ]
    );
    a.upsert_chat("c1", "Chat", false).unwrap();
    let photo = MediaInfo {
        kind: MediaKind::Photo,
        ..Default::default()
    };
    let voice = MediaInfo {
        kind: MediaKind::Voice,
        ..Default::default()
    };
    a.insert_many(&[
        NewMessage {
            media: Some(&photo),
            ..note("c1", "m1", "")
        },
        NewMessage {
            media: Some(&voice),
            ..note("c1", "m2", "")
        },
        note("c1", "m3", "text"),
    ])
    .unwrap();
    assert_eq!(a.media_count("c1").unwrap(), 1);
}

#[test]
fn version_nine_archive_migrates_to_rich_content() {
    use sup_core::rich::{Forward, Location, Notice, NoticeKind, Poll};
    use sup_core::{Extra, MediaInfo, MediaKind, Rich, Vote};
    const GROUP: &str = "g1@g.us";
    const BOB: &str = "15550002222@s.whatsapp.net";
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("old.db");
    {
        let mut conn = open_keyed(&path, &key).unwrap();
        assert_eq!(migrate(&mut conn, &archive::STEPS[..9]).unwrap(), 9);
        conn.execute_batch(&format!(
            "INSERT INTO chats (jid, name, is_group, updated_at) VALUES ('{GROUP}', 'Trip', 1, 1000);
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery)
                 VALUES ('{GROUP}', 'loc-1', '{BOB}', 'Bob', 0, 'Location', ' location ', 1000, 0);
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery,
                     media_kind, media_width, media_height)
                 VALUES ('{GROUP}', 'pic-1', '{BOB}', 'Bob', 0, '', '', 1001, 0, 'photo', 800, 600);"
        ))
        .unwrap();
    }
    let a = Archive::open(&path, &key, 1).unwrap();
    assert_eq!(a.version().unwrap(), archive::STEPS.len() as u32);

    // Old rows read back with no rich content, flags or pins.
    let old = a.find(GROUP, "loc-1").unwrap().unwrap();
    assert_eq!(old.extra, Extra::default());
    assert_eq!(old.pinned_at, 0);
    assert!(old.votes.is_empty());
    let pic = a.find(GROUP, "pic-1").unwrap().unwrap().media.unwrap();
    assert_eq!(
        (pic.width, pic.height, pic.gif, pic.pages),
        (800, 600, false, 0)
    );

    // History sends the location again: the label row gets its card,
    // thumbnail and forward label, and search finds the place.
    let place = Extra {
        rich: Some(Rich::Location(Location {
            lat: 30.0459,
            lon: 31.2243,
            name: "Cairo Tower".into(),
            address: "الزمالك".into(),
            thumbnail: vec![1, 2, 3],
            ..Default::default()
        })),
        forward: Forward::MANY,
        header: None,
    };
    let again = NewMessage {
        extra: Some(&place),
        ..note(GROUP, "loc-1", "")
    };
    let changed = a.backfill_media(std::slice::from_ref(&again)).unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].extra, place);
    assert!(a.backfill_media(&[again]).unwrap().is_empty());
    assert_eq!(a.search("tower", 5).unwrap().len(), 1);
    assert_eq!(a.search("الزمالك", 5).unwrap().len(), 1);

    // Polls keep one vote per voter. An older vote never replaces a newer
    // one, and an empty vote withdraws it.
    let poll = Extra {
        rich: Some(Rich::Poll(Poll {
            question: "Lunch?".into(),
            options: vec!["Pizza".into(), "Salad".into()],
            selectable: 1,
        })),
        ..Default::default()
    };
    a.insert(&NewMessage {
        extra: Some(&poll),
        ts: 2_000,
        ..note(GROUP, "poll-1", "")
    })
    .unwrap();
    a.set_vote(GROUP, "poll-1", BOB, &["Pizza".into()], 10)
        .unwrap()
        .unwrap();
    a.set_vote(GROUP, "poll-1", ME, &["Salad".into()], 11)
        .unwrap()
        .unwrap();
    assert!(
        a.set_vote(GROUP, "poll-1", ME, &["Pizza".into()], 5)
            .unwrap()
            .is_none()
    );
    let voted = a.set_vote(GROUP, "poll-1", BOB, &[], 12).unwrap().unwrap();
    assert_eq!(
        voted.votes,
        [Vote {
            voter: ME.into(),
            options: vec!["Salad".into()],
            ..Default::default()
        }]
    );
    assert!(
        a.set_vote(GROUP, "loc-1", BOB, &["x".into()], 1)
            .unwrap()
            .is_none(),
        "not a poll"
    );

    // Pins come and go; a revoke clears content, votes and the pin.
    assert_eq!(
        a.pin_message(GROUP, "poll-1", true, 50)
            .unwrap()
            .unwrap()
            .pinned_at,
        50
    );
    assert!(
        a.pin_message(GROUP, "poll-1", true, 50).unwrap().is_none(),
        "no change"
    );
    assert_eq!(a.pinned_messages(GROUP).unwrap().len(), 1);
    let gone = a.revoke(GROUP, "poll-1").unwrap().unwrap();
    assert_eq!(gone.extra, Extra::default());
    assert!(gone.votes.is_empty());
    assert_eq!(gone.pinned_at, 0);
    assert!(a.pinned_messages(GROUP).unwrap().is_empty());

    // Notices name people when read, so a later contact name applies.
    let added = Extra {
        rich: Some(Rich::Notice(Notice {
            kind: NoticeKind::Added,
            actor: BOB.into(),
            targets: vec![ME.into()],
            value: String::new(),
        })),
        ..Default::default()
    };
    a.insert(&NewMessage {
        extra: Some(&added),
        ts: 3_000,
        ..note(GROUP, "n-1", "")
    })
    .unwrap();
    a.upsert_contact(BOB, "Bob Book").unwrap();
    assert_eq!(
        a.find(GROUP, "n-1").unwrap().unwrap().text,
        "Bob Book added you"
    );

    // GIF and animated sticker marks and page counts round-trip.
    let gif = MediaInfo {
        kind: MediaKind::Video,
        gif: true,
        ..Default::default()
    };
    let doc = MediaInfo {
        kind: MediaKind::Document,
        pages: 12,
        ..Default::default()
    };
    a.insert(&NewMessage {
        media: Some(&gif),
        extra: Some(&Extra {
            forward: Forward::ONCE,
            ..Default::default()
        }),
        ..note(GROUP, "gif-1", "")
    })
    .unwrap();
    a.insert(&NewMessage {
        media: Some(&doc),
        ..note(GROUP, "doc-1", "")
    })
    .unwrap();
    let gif = a.find(GROUP, "gif-1").unwrap().unwrap();
    assert!(gif.media.unwrap().gif);
    assert_eq!(gif.extra.forward, Forward::ONCE);
    assert_eq!(
        a.find(GROUP, "doc-1")
            .unwrap()
            .unwrap()
            .media
            .unwrap()
            .pages,
        12
    );
}

/// A reply far below the message it quotes still reads its sender and text,
/// so the UI never needs the quoted message loaded.
#[test]
fn rows_carry_the_message_they_quote() {
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    a.upsert_contact("mock-2@s.whatsapp.net", "Mona").unwrap();
    a.insert(&note("c1", "q1", "Which trail?\nSecond line"))
        .unwrap();
    a.insert(&NewMessage {
        quote: Some("q1"),
        ts: 2_000,
        ..note("c1", "r1", "The lake one")
    })
    .unwrap();
    a.insert(&NewMessage {
        quote: Some("missing"),
        ts: 3_000,
        ..note("c1", "r2", "Orphan")
    })
    .unwrap();
    let page = a.messages("c1", None, 10).unwrap();
    let reply = page.iter().find(|m| m.remote_id == "r1").unwrap();
    let q = reply.quoted.as_ref().unwrap();
    assert_eq!(
        (q.sender_name.as_str(), q.excerpt.as_str()),
        ("Mona", "Which trail?")
    );
    assert!(!q.from_me);
    let orphan = page.iter().find(|m| m.remote_id == "r2").unwrap();
    assert!(orphan.quoted.is_none());
}

#[test]
fn voice_waveforms_and_recent_stickers_come_back() {
    let (_root, a) = archive();
    a.upsert_chat("c1", "Chat", false).unwrap();
    let voice = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Voice,
        mime: "audio/ogg; codecs=opus".into(),
        duration: 4,
        waveform: (0..64).map(|i| (i * 3 % 100) as u8).collect(),
        handle: "v".into(),
        ..Default::default()
    };
    let mut v = note("c1", "v1", "");
    v.media = Some(&voice);
    a.insert(&v).unwrap();
    let back = a.find("c1", "v1").unwrap().unwrap().media.unwrap();
    assert_eq!(back.waveform, voice.waveform);
    assert!(back.thumbnail.is_empty(), "the waveform is not a thumbnail");

    // The same sticker twice counts once. The newest copy leads.
    let sticker = |size: u64, animated: bool| sup_core::MediaInfo {
        kind: sup_core::MediaKind::Sticker,
        mime: "image/webp".into(),
        size,
        width: 512,
        height: 512,
        animated,
        thumbnail: vec![1, 2, 3],
        ..Default::default()
    };
    let (a1, a2, b) = (
        sticker(900, false),
        sticker(900, false),
        sticker(1200, true),
    );
    for (n, (id, info)) in [("s1", &a1), ("s2", &b), ("s3", &a2)]
        .into_iter()
        .enumerate()
    {
        let mut m = note("c1", id, "");
        m.media = Some(info);
        m.ts = 10_000 + n as i64;
        a.insert(&m).unwrap();
    }
    let mut deleted = note("c1", "s4", "");
    let gone = sticker(4000, false);
    deleted.media = Some(&gone);
    deleted.ts = 20_000;
    a.insert(&deleted).unwrap();
    a.revoke("c1", "s4").unwrap();
    let recent = a.recent_stickers(10).unwrap();
    let ids: Vec<&str> = recent.iter().map(|m| m.remote_id.as_str()).collect();
    assert_eq!(ids, ["s3", "s2"]);
    assert!(recent[1].media.as_ref().unwrap().animated);
    assert_eq!(recent[0].media.as_ref().unwrap().thumbnail, [1, 2, 3]);
}

/// `@123` mentions resolve by LID or phone number when the archive knows
/// the person; an unknown LID stays as digits.
#[test]
fn mentions_resolve_through_aliases() {
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    a.upsert_chat("g@g.us", "Group", true).unwrap();
    a.add_aliases(&[(
        "106833033314342@lid".into(),
        "201006000111@s.whatsapp.net".into(),
    )])
    .unwrap();
    a.upsert_contact("201006000111@s.whatsapp.net", "Yassin")
        .unwrap();
    a.insert(&note(
        "g@g.us",
        "m1",
        "@106833033314342 transfer 445 @999999999999999",
    ))
    .unwrap();
    let m = a.find("g@g.us", "m1").unwrap().unwrap();
    assert_eq!(m.mentions.len(), 1);
    assert_eq!(m.mentions[0].digits, "106833033314342");
    assert_eq!(m.mentions[0].name, "Yassin");
    assert_eq!(m.mentions[0].pn, "201006000111@s.whatsapp.net");
}

/// A reply's quote names the people its original mentions, by LID or
/// phone number, so it never shows the raw digits.
#[test]
fn quotes_resolve_the_mentions_of_their_original() {
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    a.upsert_chat("g@g.us", "Group", true).unwrap();
    a.add_aliases(&[(
        "900000000000123@lid".into(),
        "201000000777@s.whatsapp.net".into(),
    )])
    .unwrap();
    a.upsert_contact("201000000777@s.whatsapp.net", "Mock Mazak")
        .unwrap();
    a.insert(&note("g@g.us", "m1", "@900000000000123 شكرا thanks"))
        .unwrap();
    a.insert(&NewMessage {
        quote: Some("m1"),
        ..note("g@g.us", "m2", "you're welcome")
    })
    .unwrap();
    let m = a.find("g@g.us", "m2").unwrap().unwrap();
    let q = m.quoted.unwrap();
    assert_eq!(q.excerpt, "@900000000000123 شكرا thanks");
    assert_eq!(q.mentions.len(), 1);
    assert_eq!(q.mentions[0].digits, "900000000000123");
    assert_eq!(q.mentions[0].name, "Mock Mazak");
    assert_eq!(q.mentions[0].jid, "900000000000123@lid");
}

/// One person kept under a LID and a phone number becomes one chat once
/// the alias is known; shared messages stay once.
#[test]
fn twin_chats_merge_into_the_phone_number_chat() {
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    let (lid, pn) = ("555000111@lid", "201000000005@s.whatsapp.net");
    a.upsert_chat(lid, "", false).unwrap();
    a.upsert_chat(pn, "John", false).unwrap();
    a.insert(&note(lid, "m1", "from history")).unwrap();
    a.insert(&note(lid, "dup", "both")).unwrap();
    a.insert(&note(pn, "dup", "both")).unwrap();
    a.insert(&note(pn, "m2", "live")).unwrap();
    assert!(a.merge_twin_chats().unwrap().is_empty(), "no alias yet");
    a.add_aliases(&[(lid.into(), pn.into())]).unwrap();
    assert_eq!(
        a.merge_twin_chats().unwrap(),
        vec![(lid.to_owned(), pn.to_owned())]
    );
    let chats = a.chats().unwrap();
    assert!(chats.iter().all(|c| c.jid != lid));
    let ids: Vec<String> = a
        .messages(pn, None, 10)
        .unwrap()
        .into_iter()
        .map(|m| m.remote_id)
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(a.existing_chat(lid).unwrap(), pn);
}

#[test]
fn transcripts_leave_with_their_message() {
    let root = tempfile::tempdir().unwrap();
    let voice = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Voice,
        mime: "audio/ogg".into(),
        size: 4096,
        ..Default::default()
    };
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &s.archive;
    a.upsert_chat("c1", "Synthetic chat", false).unwrap();
    let new = |m: NewMessage| match a.insert(&m).unwrap() {
        Inserted::New(m) => m.id,
        Inserted::Duplicate(id) => id,
    };
    let said = |remote: &'static str| NewMessage {
        media: Some(&voice),
        ..note("c1", remote, "")
    };
    let (one, two) = (new(said("v1")), new(said("v2")));
    let brief = new(NewMessage {
        expires_at: Some(5),
        ..said("v3")
    });
    let text = new(note("c1", "t1", "hello"));
    let once = new(NewMessage {
        view_once: true,
        ..said("v4")
    });
    for id in [one, two, brief] {
        assert_eq!(a.transcript(id).unwrap(), None);
        assert!(a.set_transcript(id, "first", "m1").unwrap());
        assert!(a.set_transcript(id, "صباح الخير", "m2").unwrap());
        assert_eq!(a.transcript(id).unwrap().as_deref(), Some("صباح الخير"));
    }
    for id in [text, once, 9999] {
        assert!(!a.set_transcript(id, "no", "m1").unwrap());
    }
    a.revoke("c1", "v1").unwrap();
    a.expire(10).unwrap();
    assert_eq!(a.transcript(one).unwrap(), None);
    assert_eq!(a.transcript(brief).unwrap(), None);
    assert!(!a.set_transcript(one, "late", "m1").unwrap());
    assert!(a.transcript(two).unwrap().is_some());
}

#[test]
fn stills_survive_restarts_and_leave_with_their_message() {
    let root = tempfile::tempdir().unwrap();
    let video = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Video,
        mime: "video/mp4".into(),
        size: 4096,
        ..Default::default()
    };
    let new = |s: &AccountStore, m: NewMessage| match s.archive.insert(&m).unwrap() {
        Inserted::New(m) => m.id,
        Inserted::Duplicate(id) => id,
    };
    let id = {
        let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
        s.archive
            .upsert_chat("c1", "Synthetic chat", false)
            .unwrap();
        let id = new(
            &s,
            NewMessage {
                media: Some(&video),
                ..note("c1", "v1", "")
            },
        );
        let text = new(&s, note("c1", "t1", "hello"));
        assert!(s.archive.set_still(id, b"\xff\xd8jpeg").unwrap());
        assert!(
            !s.archive.set_still(text, b"\xff\xd8jpeg").unwrap(),
            "a text message has no still"
        );
        assert!(
            !s.archive.set_still(id, &vec![0; MAX_STILL + 1]).unwrap(),
            "an oversized still is refused"
        );
        assert!(!s.archive.set_still(9999, b"x").unwrap());
        id
    };
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    assert_eq!(
        s.archive.still(id).unwrap().as_deref(),
        Some(&b"\xff\xd8jpeg"[..])
    );
    // A newer still replaces the old one.
    assert!(s.archive.set_still(id, b"\xff\xd8newer").unwrap());
    assert_eq!(
        s.archive.still(id).unwrap().as_deref(),
        Some(&b"\xff\xd8newer"[..])
    );
    // An empty still records a failed try.
    assert!(s.archive.set_still(id, &[]).unwrap());
    assert_eq!(s.archive.still(id).unwrap(), Some(vec![]));
    assert!(s.archive.set_still(id, b"\xff\xd8newer").unwrap());
    // Deleting for everyone drops it with the file details.
    s.archive.revoke("c1", "v1").unwrap();
    assert_eq!(s.archive.still(id).unwrap(), None);
    assert!(!s.archive.set_still(id, b"\xff\xd8jpeg").unwrap());
    // Clearing the chat removes the rest.
    let id = new(
        &s,
        NewMessage {
            media: Some(&video),
            ..note("c1", "v2", "")
        },
    );
    assert!(s.archive.set_still(id, b"\xff\xd8jpeg").unwrap());
    s.archive.clear_chat("c1", None).unwrap();
    assert_eq!(s.archive.still(id).unwrap(), None);
}

#[test]
fn poll_keys_survive_a_reopen_and_leave_with_their_poll() {
    use sup_core::rich::Poll;
    use sup_core::{Extra, PollKey, Rich};
    const SECRET: [u8; 32] = *b"POLL-SECRET-0123456789-abcdefghi";
    let root = tempfile::tempdir().unwrap();
    let poll = Extra {
        rich: Some(Rich::Poll(Poll {
            question: "Lunch?".into(),
            options: vec!["Pizza".into(), "كشري".into()],
            selectable: 1,
        })),
        ..Default::default()
    };
    let key = |id: &str, secret: &[u8]| PollKey {
        chat: "c1".into(),
        id: id.into(),
        creator: "15550001111@s.whatsapp.net".into(),
        secret: secret.to_vec(),
        options: vec![],
    };
    {
        let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
        s.archive.upsert_chat("c1", "Synthetic chat", true).unwrap();
        for (id, ts) in [("poll-1", 1_000), ("poll-2", 2_000)] {
            s.archive
                .insert(&NewMessage {
                    extra: Some(&poll),
                    ts,
                    ..note("c1", id, "")
                })
                .unwrap();
        }
        s.archive.insert(&note("c1", "text-1", "hi")).unwrap();
        let kept = s
            .archive
            .set_poll_keys(&[
                key("poll-1", &SECRET),
                key("poll-2", &SECRET),
                key("text-1", &SECRET),
                key("missing", &SECRET),
                key("poll-1", &[1; 31]),
            ])
            .unwrap();
        assert_eq!(kept, 2, "only stored polls with whole secrets keep a key");
        // The secret never reaches the files in plain form.
        assert_eq!(
            files_containing(&s.dir, b"POLL-SECRET"),
            Vec::<String>::new()
        );
    }
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let found = s.archive.poll_key("c1", "poll-1").unwrap().unwrap();
    assert_eq!(found.secret, SECRET);
    assert_eq!(found.creator, "15550001111@s.whatsapp.net");
    assert_eq!(found.options, ["Pizza", "كشري"]);
    let recent: Vec<String> = s
        .archive
        .recent_poll_keys(10)
        .unwrap()
        .into_iter()
        .map(|k| k.id)
        .collect();
    assert_eq!(recent, ["poll-2", "poll-1"], "newest first");
    assert_eq!(s.archive.recent_poll_keys(1).unwrap().len(), 1);
    // A revoke and a clear take the key with the poll.
    s.archive.revoke("c1", "poll-2").unwrap();
    assert_eq!(s.archive.poll_key("c1", "poll-2").unwrap(), None);
    s.archive.clear_chat("c1", None).unwrap();
    assert!(s.archive.recent_poll_keys(10).unwrap().is_empty());
    let rows: i64 = s
        .archive
        .read(|c| c.query_row("SELECT count(*) FROM poll_keys", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(rows, 0);
}

fn ours<'a>(chat: &'a str, id: &'a str) -> NewMessage<'a> {
    NewMessage {
        chat,
        remote_id: id,
        sender_name: "You",
        from_me: true,
        text: "Ride at 7? نتقابل عند الكوبري",
        ts: 2_000,
        delivery: Delivery::Pending,
        ..Default::default()
    }
}

fn receipt_rows(a: &Archive) -> i64 {
    a.read(|c| c.query_row("SELECT count(*) FROM receipts", [], |r| r.get(0)))
        .unwrap()
}

const BEA: &str = "15550100201@s.whatsapp.net";
const CY: &str = "15550100202@s.whatsapp.net";

#[test]
fn group_ticks_wait_for_every_member_and_receipts_persist() {
    use archive::ReceiptStatus as S;
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.set_account("15550100200@s.whatsapp.net");
    a.upsert_chat("g@g.us", "Group", true).unwrap();
    // The group lists us and Bea by LID, Cy by number.
    a.add_aliases(&[
        ("900200@lid".into(), "15550100200@s.whatsapp.net".into()),
        ("900201@lid".into(), BEA.into()),
    ])
    .unwrap();
    a.set_members(
        "g@g.us",
        &[
            ("900200@lid".into(), "admin".into()),
            ("900201@lid".into(), "member".into()),
            (CY.into(), "member".into()),
        ],
    )
    .unwrap();
    a.upsert_contact(BEA, "Bea").unwrap();
    let Inserted::New(m) = a.insert(&ours("g@g.us", "g1")).unwrap() else {
        panic!("stored once")
    };
    let mut listed: Vec<String> = a
        .receipts(m.id)
        .unwrap()
        .into_iter()
        .map(|r| r.jid)
        .collect();
    listed.sort();
    assert_eq!(listed, [CY, "900201@lid"], "we never count as a recipient");
    a.set_delivery("g1", Delivery::Sent).unwrap();
    // Bea's phone answers by number. The row listed by her LID takes it.
    let one = a
        .record_receipt("g1", BEA, S::Delivered, 3_000)
        .unwrap()
        .unwrap();
    assert!(
        one.message.is_none(),
        "one of two members keeps one grey tick"
    );
    let all = a
        .record_receipt("g1", CY, S::Delivered, 3_100)
        .unwrap()
        .unwrap();
    assert_eq!(all.message.unwrap().delivery, Delivery::Delivered);
    // One reader is not everyone.
    let read = a
        .record_receipt("g1", "900201@lid", S::Read, 4_000)
        .unwrap()
        .unwrap();
    assert!(read.message.is_none());
    // A play implies a read. Now every member read it, but Bea never
    // played it, so the played mark stays off.
    let played = a
        .record_receipt("g1", CY, S::Played, 5_000)
        .unwrap()
        .unwrap();
    let after = played.message.unwrap();
    assert_eq!(after.delivery, Delivery::Read);
    assert!(!after.played);
    // Late or repeated receipts never move anything back.
    let late = a
        .record_receipt("g1", CY, S::Delivered, 9_000)
        .unwrap()
        .unwrap();
    assert!(late.message.is_none());
    assert_eq!(a.get(m.id).unwrap().unwrap().delivery, Delivery::Read);
    // Receipts for messages that are not ours, or not here, do nothing.
    assert!(a.record_receipt("nope", CY, S::Read, 1).unwrap().is_none());
    drop(store);

    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let rows = store.archive.receipts(m.id).unwrap();
    let cy = rows.iter().find(|r| r.jid == CY).unwrap();
    assert_eq!((cy.delivered, cy.read, cy.played), (3_100, 5_000, 5_000));
    let bea = rows.iter().find(|r| r.jid == "900201@lid").unwrap();
    assert_eq!((bea.delivered, bea.read, bea.played), (3_000, 4_000, 0));
    assert_eq!(bea.name, "Bea", "names come from the address book");
    assert!(
        !cy.name.contains('@'),
        "an unsaved number shows as a number"
    );
}

#[test]
fn direct_and_older_messages_follow_their_receipts() {
    use archive::ReceiptStatus as S;
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat(BEA, "Bea", false).unwrap();
    let info = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Voice,
        duration: 4,
        ..Default::default()
    };
    let voice = NewMessage {
        media: Some(&info),
        ..ours(BEA, "v1")
    };
    let Inserted::New(m) = a.insert(&voice).unwrap() else {
        panic!()
    };
    assert_eq!(a.receipts(m.id).unwrap().len(), 1, "the other person");
    let heard = a
        .record_receipt("v1", BEA, S::Played, 7_000)
        .unwrap()
        .unwrap();
    let heard = heard.message.unwrap();
    assert_eq!(heard.delivery, Delivery::Read);
    assert!(heard.played, "our voice note turns blue once played");
    // A message from history lists nobody, so its first receipt decides.
    a.insert_many(&[NewMessage {
        delivery: Delivery::Sent,
        ..ours(BEA, "old")
    }])
    .unwrap();
    let old = a
        .record_receipt("old", BEA, S::Delivered, 8_000)
        .unwrap()
        .unwrap();
    assert_eq!(old.message.unwrap().delivery, Delivery::Delivered);
}

#[test]
fn a_receipt_before_its_message_applies_when_the_message_lands() {
    use archive::ReceiptStatus as S;
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat(BEA, "Bea", false).unwrap();
    // A reconnect hands over receipts before the messages they name, as
    // for a message sent from the phone while Sup was closed.
    assert!(
        a.record_receipt("p1", BEA, S::Delivered, 3_000)
            .unwrap()
            .is_none()
    );
    assert!(
        a.record_receipt("p1", BEA, S::Read, 3_500)
            .unwrap()
            .is_none()
    );
    assert!(
        a.record_receipt("h1", BEA, S::Delivered, 3_600)
            .unwrap()
            .is_none()
    );
    let phone = NewMessage {
        delivery: Delivery::None,
        ..ours(BEA, "p1")
    };
    let Inserted::New(m) = a.insert(&phone).unwrap() else {
        panic!("stored once")
    };
    assert_eq!(m.delivery, Delivery::Read, "the kept receipts apply");
    let rows = a.receipts(m.id).unwrap();
    assert_eq!(rows.len(), 1, "one row for the other person");
    assert_eq!((rows[0].delivered, rows[0].read), (3_000, 3_500));
    // History takes kept receipts too.
    a.insert_many(&[NewMessage {
        delivery: Delivery::Sent,
        ..ours(BEA, "h1")
    }])
    .unwrap();
    assert_eq!(
        a.find(BEA, "h1").unwrap().unwrap().delivery,
        Delivery::Delivered
    );
    let left: i64 = a
        .read(|c| c.query_row("SELECT count(*) FROM early_receipts", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(left, 0, "applied receipts are forgotten");
}

#[test]
fn a_direct_read_by_an_unlinked_lid_and_a_read_of_a_later_message_count() {
    use archive::ReceiptStatus as S;
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat(BEA, "Bea", false).unwrap();
    let mut ids = vec![];
    for (n, id) in ["d1", "d2", "d3"].into_iter().enumerate() {
        let Inserted::New(m) = a
            .insert(&NewMessage {
                ts: 2_000 + n as i64,
                ..ours(BEA, id)
            })
            .unwrap()
        else {
            panic!()
        };
        a.set_delivery(id, Delivery::Sent).unwrap();
        ids.push(m.id);
    }
    // Bea answers by a LID Sup has not linked to her number yet. In a
    // direct chat she is the only recipient, so the ticks still move.
    let got = a
        .record_receipt("d1", "900301@lid", S::Delivered, 3_000)
        .unwrap()
        .unwrap();
    assert_eq!(got.message.unwrap().delivery, Delivery::Delivered);
    assert_eq!(a.receipts(ids[0]).unwrap().len(), 1, "no second row");
    // Reading the newest message means she saw the ones above it.
    let read = a
        .record_receipt("d3", BEA, S::Read, 4_000)
        .unwrap()
        .unwrap();
    assert_eq!(read.message.unwrap().delivery, Delivery::Read);
    let mut earlier: Vec<i64> = read.earlier.iter().map(|m| m.id).collect();
    earlier.sort();
    assert_eq!(earlier, [ids[0], ids[1]]);
    assert!(read.earlier.iter().all(|m| m.delivery == Delivery::Read));
    let first = &a.receipts(ids[0]).unwrap()[0];
    assert_eq!((first.delivered, first.read), (3_000, 4_000));
    // A message still waiting for the server stays as it is.
    a.insert(&NewMessage {
        ts: 1_000,
        ..ours(BEA, "q1")
    })
    .unwrap();
    a.record_receipt("d3", BEA, S::Played, 5_000).unwrap();
    assert_eq!(
        a.find(BEA, "q1").unwrap().unwrap().delivery,
        Delivery::Pending
    );
}

#[test]
fn a_read_on_the_phone_clears_unread_now_and_for_late_messages() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat(BEA, "Bea", false).unwrap();
    let theirs = |id: &'static str, ts: i64| NewMessage {
        chat: BEA,
        remote_id: id,
        sender: BEA,
        sender_name: "Bea",
        from_me: false,
        text: "وصلت؟ are you there",
        ts,
        ..Default::default()
    };
    for (id, ts) in [("i1", 1_000), ("i2", 2_000), ("i3", 3_000)] {
        a.insert(&theirs(id, ts)).unwrap();
    }
    let unread = |a: &Archive| a.chat(BEA).unwrap().unwrap().unread;
    assert_eq!(unread(a), 3);
    // The phone read up to i2 at 2,500.
    assert!(a.read_elsewhere_until(BEA, &["i2".into()], 2_500).unwrap());
    assert_eq!(unread(a), 1, "only the newer message stays unread");
    // A message sent before that read arrives late, already read.
    a.insert(&theirs("i0", 2_200)).unwrap();
    assert_eq!(unread(a), 1);
    // A newer one counts.
    a.insert(&theirs("i4", 4_000)).unwrap();
    assert_eq!(unread(a), 2);
    // An older read changes nothing; an unknown chat changes nothing.
    assert!(!a.read_elsewhere_until(BEA, &[], 1_500).unwrap());
    assert!(!a.read_elsewhere_until(CY, &[], 9_000).unwrap());
    // A chat marked unread stays marked.
    a.set_marked_unread(BEA, true).unwrap();
    a.read_elsewhere_until(BEA, &[], 5_000).unwrap();
    let chat = a.chat(BEA).unwrap().unwrap();
    assert_eq!(chat.unread, 0);
    assert!(chat.marked_unread);
}

#[test]
fn receipts_leave_with_their_message() {
    use archive::ReceiptStatus as S;
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat(BEA, "Bea", false).unwrap();
    let mut ids = vec![];
    for (id, expires) in [
        ("rv", None),
        ("me", None),
        ("ex", Some(5_000)),
        ("cl", None),
    ] {
        let mut m = ours(BEA, id);
        m.expires_at = expires;
        let Inserted::New(m) = a.insert(&m).unwrap() else {
            panic!()
        };
        a.record_receipt(id, BEA, S::Read, 3_000).unwrap();
        ids.push(m.id);
    }
    assert_eq!(receipt_rows(a), 4);
    // Deleted for everyone: the placeholder keeps no receipts.
    a.revoke(BEA, "rv").unwrap().unwrap();
    assert!(a.receipts(ids[0]).unwrap().is_empty());
    assert!(
        a.record_receipt("rv", BEA, S::Played, 4_000)
            .unwrap()
            .is_none(),
        "a deleted message takes no new receipts"
    );
    a.delete_local(ids[1]).unwrap();
    a.expire(5_000).unwrap();
    assert_eq!(receipt_rows(a), 1);
    a.clear_chat(BEA, None).unwrap();
    assert_eq!(receipt_rows(a), 0);
}

#[test]
fn a_voice_note_counts_as_played_once_and_history_never_asks() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat(BEA, "Bea", false).unwrap();
    let info = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Voice,
        duration: 3,
        ..Default::default()
    };
    let voice = |id: &'static str| NewMessage {
        media: Some(&info),
        sender: BEA,
        ..note(BEA, id, "")
    };
    let Inserted::New(live) = a.insert(&voice("live")).unwrap() else {
        panic!()
    };
    assert!(!live.played, "a new voice note waits for the user");
    assert!(a.set_played(live.id).unwrap().unwrap().played);
    assert!(
        a.set_played(live.id).unwrap().is_none(),
        "the first play counts"
    );
    a.insert_many(&[voice("history")]).unwrap();
    let history = a.find(BEA, "history").unwrap().unwrap();
    assert!(history.played, "history shows no unplayed mark");
    assert!(
        a.set_played(history.id).unwrap().is_none(),
        "and sends nothing"
    );
    let Inserted::New(text) = a.insert(&note(BEA, "text", "hi")).unwrap() else {
        panic!()
    };
    assert!(a.set_played(text.id).unwrap().is_none(), "only voice notes");
    // A play on the phone marks it here too.
    a.insert(&voice("phone")).unwrap();
    let changed = a
        .played_elsewhere(BEA, &["phone".into(), "missing".into()])
        .unwrap();
    assert_eq!(changed.len(), 1);
    assert!(a.find(BEA, "phone").unwrap().unwrap().played);
}

#[test]
fn voice_notes_stored_before_receipts_count_as_played() {
    let root = tempfile::tempdir().unwrap();
    let key = Key::random().unwrap();
    let path = root.path().join("before.db");
    // The version before the receipts step.
    let steps = archive::STEPS
        .iter()
        .position(|s| s.contains("CREATE TABLE receipts"))
        .unwrap();
    {
        let mut conn = open_keyed(&path, &key).unwrap();
        migrate(&mut conn, &archive::STEPS[..steps]).unwrap();
        conn.execute_batch(
            "INSERT INTO chats (jid, name) VALUES ('c1', 'Chat');
             INSERT INTO messages (chat, remote_id, sender, from_me, text, search, ts, delivery, media_kind)
                 VALUES ('c1', 'in', 'b@s.whatsapp.net', 0, '', '', 1, 0, 'voice'),
                        ('c1', 'out', '', 1, '', '', 2, 3, 'voice');",
        )
        .unwrap();
    }
    let a = Archive::open(&path, &key, 1).unwrap();
    assert_eq!(a.version().unwrap(), archive::STEPS.len() as u32);
    assert!(a.find("c1", "in").unwrap().unwrap().played);
    assert!(
        !a.find("c1", "out").unwrap().unwrap().played,
        "nobody said ours was played"
    );
}

#[test]
fn events_keep_a_key_and_one_answer_per_person() {
    use sup_core::rich::{Card, Rsvp, rsvp_tally};
    use sup_core::{Extra, PollKey, Rich};
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    s.archive
        .upsert_chat("g1@g.us", "Synthetic group", true)
        .unwrap();
    let event = Extra {
        rich: Some(Rich::Card(Card {
            kind: Card::EVENT.into(),
            title: "Iftar".into(),
            time: 1_800_000_000_000,
            end: 1_800_003_600_000,
            ..Default::default()
        })),
        ..Default::default()
    };
    let order = Extra {
        rich: Some(Rich::Card(Card {
            kind: "Order".into(),
            ..Default::default()
        })),
        ..Default::default()
    };
    s.archive
        .insert(&NewMessage {
            extra: Some(&event),
            ..note("g1@g.us", "event-1", "")
        })
        .unwrap();
    s.archive
        .insert(&NewMessage {
            extra: Some(&order),
            ..note("g1@g.us", "order-1", "")
        })
        .unwrap();
    let key = |id: &str| PollKey {
        chat: "g1@g.us".into(),
        id: id.into(),
        creator: sup_core::ME.into(),
        secret: vec![7; 32],
        options: vec![],
    };
    assert_eq!(
        s.archive
            .set_poll_keys(&[key("event-1"), key("order-1")])
            .unwrap(),
        1,
        "an event keeps a key, an order does not"
    );
    assert_eq!(
        s.archive
            .poll_key("g1@g.us", "event-1")
            .unwrap()
            .unwrap()
            .creator,
        sup_core::ME
    );
    let answer = |who: &str, r: Rsvp, ts: i64| {
        s.archive
            .set_vote("g1@g.us", "event-1", who, &[r.code().to_string()], ts)
            .unwrap()
    };
    answer("a@s.whatsapp.net", Rsvp::Going, 10).unwrap();
    answer(sup_core::ME, Rsvp::Maybe, 11).unwrap();
    answer("a@s.whatsapp.net", Rsvp::NotGoing, 12).unwrap();
    assert!(
        answer("a@s.whatsapp.net", Rsvp::Going, 5).is_none(),
        "an older answer is ignored"
    );
    let m = s.archive.find("g1@g.us", "event-1").unwrap().unwrap();
    assert_eq!(rsvp_tally(&m.votes), ([0, 1, 1], Some(Rsvp::Maybe)));
    assert!(
        s.archive
            .set_vote("g1@g.us", "order-1", "a", &["going".into()], 1)
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_address_book_lists_numbers_by_name() {
    let root = tempfile::tempdir().unwrap();
    let s = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    s.archive
        .upsert_contact("201000000002@s.whatsapp.net", "Zeina")
        .unwrap();
    s.archive
        .upsert_contact("201000000001@s.whatsapp.net", "أحمد")
        .unwrap();
    s.archive.upsert_contact("555@lid", "Bassem").unwrap();
    s.archive.upsert_contact("777@lid", "No number").unwrap();
    s.archive
        .add_aliases(&[("555@lid".into(), "201000000003@s.whatsapp.net".into())])
        .unwrap();
    let book = s.archive.address_book().unwrap();
    let names: Vec<&str> = book.iter().map(|(_, n)| n.as_str()).collect();
    assert_eq!(names, ["Bassem", "Zeina", "أحمد"]);
    assert_eq!(book[0].0, "201000000003@s.whatsapp.net");
}

#[test]
fn chat_timers_keep_the_newest_setting_and_time_our_messages() {
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    assert_eq!(a.timer("c1").unwrap(), 0);
    assert!(!a.set_timer("missing", 60, 1).unwrap(), "no chat, no timer");
    assert!(a.set_timer("c1", 604_800, 5_000).unwrap());
    assert_eq!(a.chats().unwrap()[0].timer, 604_800);
    // An older setting, such as an old history chunk, changes nothing.
    assert!(!a.set_timer("c1", 0, 4_000).unwrap());
    assert_eq!(a.timer("c1").unwrap(), 604_800);
    let ours = |id: &'static str, ts: i64| NewMessage {
        from_me: true,
        sender: "",
        delivery: Delivery::Pending,
        ts,
        ..note("c1", id, "ours")
    };
    let Inserted::New(sent) = a.insert(&ours("o1", 6_000)).unwrap() else {
        panic!("stored")
    };
    assert_eq!(sent.expires_at, Some(6_000 + 604_800_000));
    // Incoming rows keep what they carried.
    let Inserted::New(got) = a.insert(&note("c1", "i1", "theirs")).unwrap() else {
        panic!("stored")
    };
    assert_eq!(got.expires_at, None);
    // Off: our next message stays.
    assert!(a.set_timer("c1", 0, 7_000).unwrap());
    let Inserted::New(kept) = a.insert(&ours("o2", 8_000)).unwrap() else {
        panic!("stored")
    };
    assert_eq!(kept.expires_at, None);
    // The timed row goes with the existing expiry, file and all.
    let gone = a.expire(6_000 + 604_800_000).unwrap();
    assert_eq!(
        gone.iter()
            .map(|m| m.remote_id.as_str())
            .collect::<Vec<_>>(),
        ["o1"]
    );
    assert!(a.search("ours", 10).unwrap().len() == 1, "only o2 is left");
}

#[test]
fn forward_scores_and_round_videos_survive_the_archive() {
    use sup_core::rich::Forward;
    use sup_core::{Extra, MediaInfo, MediaKind};
    let root = tempfile::tempdir().unwrap();
    let store = AccountStore::open(root.path(), "alpha", &Unprotected).unwrap();
    let a = &store.archive;
    a.upsert_chat("c1", "Chat", false).unwrap();
    let round = MediaInfo {
        kind: MediaKind::Video,
        round: true,
        ..Default::default()
    };
    for (id, forward) in [("f3", Forward(3)), ("f128", Forward(128))] {
        a.insert(&NewMessage {
            media: Some(&round),
            extra: Some(&Extra {
                forward,
                ..Default::default()
            }),
            ..note("c1", id, "")
        })
        .unwrap();
        let m = a.find("c1", id).unwrap().unwrap();
        assert_eq!(m.extra.forward, forward);
        assert!(m.media.unwrap().round);
    }
    assert!(
        a.find("c1", "f128")
            .unwrap()
            .unwrap()
            .extra
            .forward
            .is_many()
    );
    // Rows from builds that kept only the labels read as the lowest score
    // each label stands for.
    a.read(|c| {
        c.execute_batch(
            "UPDATE messages SET flags = 1 WHERE remote_id = 'f3';
             UPDATE messages SET flags = 3 WHERE remote_id = 'f128';",
        )
    })
    .unwrap();
    assert_eq!(
        a.find("c1", "f3").unwrap().unwrap().extra.forward,
        Forward::ONCE
    );
    assert_eq!(
        a.find("c1", "f128").unwrap().unwrap().extra.forward,
        Forward::MANY
    );
}

#[test]
fn lists_keep_the_newest_change_and_their_chats() {
    let (_dir, a) = archive();
    let row = |id: &str, name: &str, ts: i64| ListRow {
        id: id.into(),
        name: name.into(),
        color: 3,
        ts,
        ..Default::default()
    };
    assert!(a.put_list(&row("4", "Work", 100)).unwrap());
    assert!(a.put_list(&row("2", "عائلة", 100)).unwrap());
    // An older change, such as an echo, never undoes a newer one.
    assert!(!a.put_list(&row("4", "Old name", 50)).unwrap());
    assert!(a.put_list(&row("4", "Work · 2", 150)).unwrap());
    assert!(
        a.put_list_chat("4", "mira@s.whatsapp.net", true, 100)
            .unwrap()
    );
    assert!(a.put_list_chat("4", "g1@g.us", true, 110).unwrap());
    assert!(!a.put_list_chat("4", "g1@g.us", false, 90).unwrap());
    let lists = a.lists().unwrap();
    let names: Vec<&str> = lists.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(
        names,
        ["عائلة", "Work · 2"],
        "ordered by ID when the order ties"
    );
    assert_eq!(lists[1].chats, ["mira@s.whatsapp.net", "g1@g.us"]);
    assert!(
        a.put_list_chat("4", "mira@s.whatsapp.net", false, 200)
            .unwrap()
    );
    assert_eq!(a.lists().unwrap()[1].chats, ["g1@g.us"]);
    // Hidden and deleted lists stay as rows but do not show.
    let mut builtin = row("1", "Unread", 10);
    builtin.kind = ListKind::Hidden;
    a.put_list(&builtin).unwrap();
    let mut gone = row("2", "عائلة", 300);
    gone.deleted = true;
    assert!(a.put_list(&gone).unwrap());
    let shown: Vec<String> = a.lists().unwrap().into_iter().map(|l| l.id).collect();
    assert_eq!(shown, ["4"]);
    assert!(a.list("2").unwrap().unwrap().deleted);
    assert_eq!(a.next_list_id().unwrap(), "5", "deleted IDs stay taken");
}

#[test]
fn favorites_quick_replies_and_recent_stickers_sync_state() {
    let (_dir, a) = archive();
    let chats = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(!a.favorites_known().unwrap());
    assert!(a.put_favorites(&chats(&["b", "a", "b"]), 0).unwrap());
    assert!(a.favorites_known().unwrap());
    assert_eq!(a.favorites().unwrap(), ["b", "a"]);
    assert!(a.put_favorites(&chats(&["c"]), 500).unwrap());
    assert!(!a.put_favorites(&chats(&["old"]), 400).unwrap());
    assert_eq!(a.favorites().unwrap(), ["c"]);
    assert!(a.put_favorites(&[], 600).unwrap());
    assert!(a.favorites().unwrap().is_empty());

    let reply = QuickReply {
        id: a.next_quick_reply_id().unwrap(),
        shortcut: "thanks".into(),
        message: "شكرا! Thanks for your order".into(),
        keywords: vec!["thanks".into(), "order".into()],
        ts: 100,
        synced: false,
        ..Default::default()
    };
    assert_eq!(reply.id, "1");
    assert!(a.put_quick_reply(&reply).unwrap());
    assert_eq!(a.quick_replies().unwrap(), std::slice::from_ref(&reply));
    assert_eq!(a.unsynced_quick_replies().unwrap().len(), 1);
    a.quick_reply_synced("1", 99).unwrap();
    assert_eq!(
        a.unsynced_quick_replies().unwrap().len(),
        1,
        "an older send"
    );
    a.quick_reply_synced("1", 100).unwrap();
    assert!(a.unsynced_quick_replies().unwrap().is_empty());
    let mut gone = reply.clone();
    gone.deleted = true;
    gone.ts = 200;
    assert!(a.put_quick_reply(&gone).unwrap());
    assert!(a.quick_replies().unwrap().is_empty());
    assert!(!a.put_quick_reply(&reply).unwrap(), "the delete is newer");
    assert_eq!(a.next_quick_reply_id().unwrap(), "2");

    a.hide_recent_sticker("ab", 500).unwrap();
    a.hide_recent_sticker("ab", 300).unwrap();
    assert_eq!(a.hidden_recent_stickers().unwrap()["ab"], 500);

    assert_eq!(a.sync_flag("business").unwrap(), 0);
    a.set_sync_flag("business", 1).unwrap();
    assert_eq!(a.sync_flag("business").unwrap(), 1);

    a.upsert_contact("mira@s.whatsapp.net", "Mira Haddad")
        .unwrap();
    assert_eq!(
        a.names().unwrap().book("mira@s.whatsapp.net"),
        Some("Mira Haddad")
    );
    a.remove_contact("mira@s.whatsapp.net").unwrap();
    assert_eq!(a.names().unwrap().book("mira@s.whatsapp.net"), None);
}
