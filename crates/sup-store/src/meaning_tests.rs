//! The index for search by meaning, with made-up vectors and messages.

use super::*;
use crate::{AccountStore, Archive, NewMessage, Unprotected};
use sup_core::{MediaInfo, MediaKind, query::SearchFilter};

const NOW: i64 = 1_000_000;

/// A fixed direction per word, summed. Texts that share words are close.
fn embed(text: &str) -> Vec<f32> {
    let mut v = vec![0f32; DIMS];
    for word in text.split_whitespace() {
        let mut x = word.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        }) | 1;
        for slot in &mut v {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *slot += (x % 2001) as f32 / 1000.0 - 1.0;
        }
    }
    let len = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    v.iter().map(|x| x / len).collect()
}

struct Case {
    root: tempfile::TempDir,
    account: AccountStore,
}

impl Case {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let account = AccountStore::open(root.path(), "a", &Unprotected).unwrap();
        account.archive.upsert_chat("c1", "One", false).unwrap();
        account.archive.upsert_chat("c2", "Two", true).unwrap();
        Self { root, account }
    }

    fn archive(&self) -> &Archive {
        &self.account.archive
    }

    fn files(&self) -> MeaningFiles {
        self.account.meaning_files(Arc::new(Unprotected))
    }

    fn open(&self) -> MeaningStore {
        MeaningStore::open(&self.files(), "fake-1").unwrap()
    }

    fn add(&self, chat: &str, id: &str, text: &str) -> i64 {
        self.insert(NewMessage {
            chat,
            remote_id: id,
            text,
            ..note()
        })
    }

    fn insert(&self, m: NewMessage) -> i64 {
        self.archive().insert(&m).unwrap();
        self.archive()
            .find(m.chat, m.remote_id)
            .unwrap()
            .unwrap()
            .id
    }

    fn find(&self, store: &mut MeaningStore, text: &str, f: &SearchFilter) -> Vec<i64> {
        let Some(scope) = self.archive().scope(f).unwrap() else {
            return vec![];
        };
        store
            .search(&[embed(text)], &scope, 10, over(0.3), NOW)
            .unwrap()
            .iter()
            .map(|h| h.id)
            .collect()
    }
}

fn note<'a>() -> NewMessage<'a> {
    NewMessage {
        chat: "c1",
        sender: "bo@s.whatsapp.net",
        sender_name: "Bo Mock",
        ts: 1000,
        ..Default::default()
    }
}

fn over(floor: f32) -> Cutoff {
    Cutoff {
        floor,
        ..Cutoff::NONE
    }
}

/// Embed everything that waits. Returns the texts, in order.
fn index(store: &mut MeaningStore) -> Vec<String> {
    let mut texts = vec![];
    store.sweep().unwrap();
    while let Some(batch) = store.next_batch(3, NOW).unwrap() {
        let vectors: Vec<_> = batch.items.iter().map(|(_, t)| embed(t)).collect();
        store.store(&batch, &vectors).unwrap();
        texts.extend(batch.items.into_iter().map(|(_, t)| t));
    }
    texts
}

fn has_vector(store: &MeaningStore, id: i64) -> bool {
    ["vectors", "codes"].iter().any(|table| {
        store
            .vectors
            .prepare(&format!("SELECT 1 FROM {table} WHERE id = ?1"))
            .unwrap()
            .exists([key(id)])
            .unwrap()
    })
}

fn queue_len(store: &MeaningStore) -> i64 {
    store
        .history
        .query_row("SELECT count(*) FROM meaning_queue", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn old_and_new_messages_are_indexed_newest_first() {
    let case = Case::new();
    for i in 0..7 {
        case.add("c1", &format!("m{i}"), &format!("message number{i}"));
    }
    let mut store = case.open();
    assert_eq!(store.progress(), (0, 7));
    let texts = index(&mut store);
    assert_eq!(texts.len(), 7);
    assert_eq!(texts[0], "message number6");
    assert!(store.complete());
    assert_eq!(store.progress(), (7, 7));
    let id = case.add("c1", "new", "fresh words");
    assert_eq!(store.sweep().unwrap(), 1);
    assert_eq!(index(&mut store), ["fresh words"]);
    assert_eq!(queue_len(&store), 0);
    assert_eq!(
        case.find(&mut store, "fresh words", &SearchFilter::default()),
        [id]
    );
}

#[test]
fn an_unfinished_pass_resumes_where_it_stopped() {
    let case = Case::new();
    for i in 0..9 {
        case.add("c1", &format!("m{i}"), &format!("message number{i}"));
    }
    let mut store = case.open();
    let batch = store.next_batch(4, NOW).unwrap().unwrap();
    let vectors: Vec<_> = batch.items.iter().map(|(_, t)| embed(t)).collect();
    store.store(&batch, &vectors).unwrap();
    // Read but never stored, as when Sup closes in the middle.
    store.next_batch(4, NOW).unwrap().unwrap();
    case.add("c1", "late", "arrived while closed");
    drop(store);
    let mut store = case.open();
    assert_eq!(store.progress().0, 5, "four, and the new one above them");
    let texts = index(&mut store);
    assert_eq!(texts.len(), 6, "{texts:?}");
    assert_eq!(store.len().unwrap(), 10);
}

#[test]
fn every_kind_of_removal_takes_the_vector_along() {
    let case = Case::new();
    let a = case.archive();
    let edited = case.add("c1", "edit", "meet at noon");
    let revoked = case.add("c1", "revoke", "secret plan");
    let deleted = case.add("c1", "local", "delete me here");
    let expired = case.insert(NewMessage {
        remote_id: "expire",
        text: "gone soon",
        expires_at: Some(NOW + 5),
        ..note()
    });
    let cleared = case.add("c2", "clear", "whole chat goes");
    let kept = case.add("c1", "keep", "stay with me");
    let mut store = case.open();
    index(&mut store);
    let all = [edited, revoked, deleted, expired, cleared, kept];
    assert!(all.iter().all(|id| has_vector(&store, *id)));
    // Load the codes, so memory has to follow too.
    case.find(&mut store, "secret plan", &SearchFilter::default());

    a.edit("c1", "edit", "meet at midnight").unwrap();
    a.revoke("c1", "revoke").unwrap();
    a.delete_local(deleted).unwrap();
    a.expire(NOW + 10).unwrap();
    a.clear_chat("c2", None).unwrap();
    assert_eq!(store.sweep().unwrap(), 1, "only the edit needs a vector");
    for id in [edited, revoked, deleted, expired, cleared] {
        assert!(!has_vector(&store, id));
    }
    assert!(has_vector(&store, kept));
    assert_eq!(store.codes.as_ref().unwrap().ids, [kept]);
    assert_eq!(index(&mut store), ["meet at midnight"]);
    assert_eq!(
        case.find(&mut store, "meet at midnight", &SearchFilter::default()),
        [edited]
    );
    assert_eq!(queue_len(&store), 0);
}

#[test]
fn a_reused_row_id_never_keeps_the_old_vector() {
    let case = Case::new();
    case.add("c1", "first", "alpha beta");
    let old = case.add("c1", "last", "secret plan");
    let mut store = case.open();
    index(&mut store);
    case.archive().delete_local(old).unwrap();
    let new = case.add("c1", "other", "lunch tomorrow");
    assert_eq!(old, new, "SQLite gives the number out again");
    let everything = SearchFilter::default();
    assert!(case.find(&mut store, "secret plan", &everything).is_empty());
    index(&mut store);
    assert_eq!(case.find(&mut store, "lunch tomorrow", &everything), [new]);
    assert!(case.find(&mut store, "secret plan", &everything).is_empty());
}

#[test]
fn only_messages_with_words_are_indexed() {
    let case = Case::new();
    case.insert(NewMessage {
        remote_id: "once",
        text: "look once",
        view_once: true,
        ..note()
    });
    case.insert(NewMessage {
        remote_id: "expired",
        text: "too late now",
        expires_at: Some(NOW - 1),
        ..note()
    });
    case.add("c1", "short", "ok 👍");
    case.add("c1", "link", "https://example.com/some/page");
    case.add("c1", "both", "read https://example.com/x today");
    let media = MediaInfo {
        kind: MediaKind::Document,
        file_name: "rent_contract-2024.pdf".into(),
        ..Default::default()
    };
    case.insert(NewMessage {
        remote_id: "file",
        media: Some(&media),
        ..note()
    });
    let mut store = case.open();
    let mut texts = index(&mut store);
    texts.sort();
    assert_eq!(texts, ["read today", "rent contract 2024 pdf"]);
    // The same rules hold for messages that arrive later.
    case.insert(NewMessage {
        remote_id: "once2",
        text: "look once more",
        view_once: true,
        ..note()
    });
    case.add("c1", "short2", "ok");
    assert!(index(&mut store).is_empty());
    assert_eq!(queue_len(&store), 0);
}

#[test]
fn results_follow_the_filter_and_the_score() {
    let case = Case::new();
    let full = case.add("c1", "a", "blue car keys");
    let half = case.add("c2", "b", "blue car");
    case.add("c1", "c", "nothing alike here");
    let mine = case.insert(NewMessage {
        remote_id: "d",
        text: "blue car keys again",
        from_me: true,
        ts: 5000,
        ..note()
    });
    let mut store = case.open();
    index(&mut store);
    let q = "blue car keys";
    let all = SearchFilter::default();
    assert_eq!(case.find(&mut store, q, &all), [full, mine, half]);
    let only = |f: SearchFilter| f;
    let c1 = only(SearchFilter {
        chat: Some("c1".into()),
        ..Default::default()
    });
    assert_eq!(case.find(&mut store, q, &c1), [full, mine]);
    let me = only(SearchFilter {
        from: Some("me".into()),
        ..Default::default()
    });
    assert_eq!(case.find(&mut store, q, &me), [mine]);
    let bo = only(SearchFilter {
        from: Some("nobody by this name".into()),
        ..Default::default()
    });
    assert!(case.find(&mut store, q, &bo).is_empty());
    let late = only(SearchFilter {
        after: Some(2000),
        ..Default::default()
    });
    assert_eq!(case.find(&mut store, q, &late), [mine]);
    let early = only(SearchFilter {
        before: Some(2000),
        chat_name: Some("two".into()),
        ..Default::default()
    });
    assert_eq!(case.find(&mut store, q, &early), [half]);
    // The floor and the limit cut from the weak end.
    let scope = case.archive().scope(&all).unwrap().unwrap();
    let hits = store
        .search(&[embed(q)], &scope, 10, over(0.95), NOW)
        .unwrap();
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [full]);
    assert!(hits[0].score > 0.99 && hits[0].ts == 1000);
    let one = store
        .search(&[embed(q)], &scope, 1, over(0.0), NOW)
        .unwrap();
    assert_eq!(one.len(), 1);
    // So does the distance from the best match the filter lets through.
    let near = Cutoff {
        floor: 0.0,
        margin: 0.05,
    };
    let hits = store.search(&[embed(q)], &scope, 10, near, NOW).unwrap();
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [full]);
    let scope = case.archive().scope(&me).unwrap().unwrap();
    let hits = store.search(&[embed(q)], &scope, 10, near, NOW).unwrap();
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), [mine]);
    let scope = case.archive().scope(&all).unwrap().unwrap();
    // The closest of several queries counts.
    let two = [embed("unrelated words"), embed(q)];
    let hits = store.search(&two, &scope, 1, over(0.3), NOW).unwrap();
    assert_eq!(hits[0].id, full);
}

#[test]
fn many_vectors_still_rank_as_an_exact_search_does() {
    let case = Case::new();
    let texts: Vec<String> = (0..CANDIDATES * 2)
        .map(|i| format!("w{} x{} y{}", i % 40, i % 37, i % 31))
        .collect();
    let ids: Vec<String> = (0..texts.len()).map(|i| format!("m{i}")).collect();
    let rows: Vec<NewMessage> = texts
        .iter()
        .zip(&ids)
        .map(|(text, id)| NewMessage {
            remote_id: id,
            text,
            ..note()
        })
        .collect();
    case.archive().insert_many(&rows).unwrap();
    let mut store = case.open();
    while let Some(batch) = store.next_batch(500, NOW).unwrap() {
        let vectors: Vec<_> = batch.items.iter().map(|(_, t)| embed(t)).collect();
        store.store(&batch, &vectors).unwrap();
    }
    let scope = Scope::default();
    let query = embed("w3 x5 y7");
    let hits = store
        .search(std::slice::from_ref(&query), &scope, 10, over(0.0), NOW)
        .unwrap();
    let mut exact: Vec<f32> = texts
        .iter()
        .map(|t| embed(t).iter().zip(&query).map(|(a, b)| a * b).sum())
        .collect();
    exact.sort_by(|a, b| b.total_cmp(a));
    for (hit, best) in hits.iter().zip(&exact) {
        assert!((hit.score - best).abs() < 0.02, "{hit:?} {best}");
    }
}

#[test]
fn another_model_a_lost_key_or_damage_starts_over() {
    let case = Case::new();
    case.add("c1", "a", "blue car keys");
    let mut store = case.open();
    index(&mut store);
    drop(store);
    assert_eq!(case.open().len().unwrap(), 1, "the same model keeps it");
    let files = case.files();
    let other = MeaningStore::open(&files, "fake-2").unwrap();
    assert_eq!((other.len().unwrap(), other.complete()), (0, false));
    drop(other);

    let rebuild = || {
        let mut store = case.open();
        index(&mut store);
        assert_eq!(store.len().unwrap(), 1);
    };
    rebuild();
    std::fs::remove_file(case.account.dir.join("meaning.key")).unwrap();
    assert!(case.open().is_empty().unwrap());
    rebuild();
    std::fs::write(case.account.dir.join("meaning.db"), vec![7u8; 9000]).unwrap();
    assert!(case.open().is_empty().unwrap());
    rebuild();
    // A trigger went missing, so changes may have gone unseen.
    let history = files.history().unwrap();
    history.execute_batch("DROP TRIGGER meaning_ad").unwrap();
    drop(history);
    assert!(case.open().is_empty().unwrap());
    rebuild();
}

#[test]
fn the_index_is_encrypted_and_leaves_nothing_behind() {
    let case = Case::new();
    case.add("c1", "a", "blue car keys");
    let mut store = case.open();
    index(&mut store);
    let vec = small(&embed("blue car keys"));
    let path = case.root.path().join("accounts").join("a");
    for name in ["meaning.db", "meaning.db-wal"] {
        let bytes = std::fs::read(path.join(name)).unwrap();
        assert!(
            !bytes
                .windows(16)
                .any(|w| w == &vec[..16] || w == b"SQLite format 3\0")
        );
    }
    assert!(case.files().disk_bytes() > 0);
    drop(store);
    case.files().remove().unwrap();
    let left: Vec<_> = std::fs::read_dir(&path)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("meaning"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let history = case.files().history().unwrap();
    let parts: i64 = history
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE 'meaning%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(parts, 0);
    // The archive works on without it.
    case.add("c1", "b", "after the index");
}

#[test]
fn writes_go_on_while_the_index_reads() {
    let case = Case::new();
    case.add("c1", "a", "blue car keys");
    let mut store = case.open();
    let before = case.archive().changes();
    let batch = store.next_batch(8, NOW).unwrap().unwrap();
    // The archive writes between reading a batch and storing it.
    case.add("c1", "b", "in between");
    case.archive().edit("c1", "a", "red car keys").unwrap();
    assert!(case.archive().changes() > before);
    let vectors: Vec<_> = batch.items.iter().map(|(_, t)| embed(t)).collect();
    store.store(&batch, &vectors).unwrap();
    // The vector of the old text goes before a search can use it.
    let all = SearchFilter::default();
    assert!(case.find(&mut store, "blue", &all).is_empty());
    let mut texts = index(&mut store);
    texts.sort();
    assert_eq!(texts, ["in between", "red car keys"]);
}
