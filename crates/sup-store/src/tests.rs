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
    let ids = |f: &SearchFilter| -> Vec<String> {
        a.search_filtered(f, None, 50)
            .unwrap()
            .into_iter()
            .map(|m| m.remote_id)
            .collect()
    };
    let q = |text: &str| ids(&Query::parse(text).filter(0));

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
    assert!(q("is:starred").is_empty(), "stars are not stored yet");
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
