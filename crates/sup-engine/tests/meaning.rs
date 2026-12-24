//! Search by meaning against the mock server, with a fake model. No test
//! here downloads anything or runs a real model. For the real one, see
//! `meaning_eval` in sup-bench.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use sup_core::query::SearchFilter;
use sup_embed::{Embedder, model};
use sup_engine::{
    Config, Engine, Request, Status, Update,
    meaning::{Ask, Coverage, Hit, Phase, Setup},
};
use sup_protocol::{Event, Incoming, mock::MockServer};
use sup_store::Unprotected;

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";
const C: &str = "mock-c@s.whatsapp.net";
const MODEL: &[u8] = b"a made-up model";

/// Words with the same meaning share a direction.
const IDEAS: &[&[&str]] = &[
    &["restaurant", "koshary", "مطعم", "dinner"],
    &["doctor", "dentist", "دكتور", "الدكتور"],
    &["car", "عربية", "mechanic"],
    &["rent", "landlord", "ايجار"],
];

struct Fake(Arc<Counts>);

#[derive(Default)]
struct Counts {
    loads: AtomicUsize,
    alive: AtomicUsize,
    texts: AtomicUsize,
    downloads: AtomicUsize,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.0.alive.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Embedder for Fake {
    fn embed(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        self.0.texts.fetch_add(texts.len(), Ordering::SeqCst);
        Ok(texts
            .iter()
            .map(|t| {
                let mut v = vec![0f32; sup_store::DIMS];
                for word in t.split_whitespace() {
                    if let Some(i) = IDEAS.iter().position(|w| w.contains(&word)) {
                        let half = v.len() / 2;
                        v[i * 8..i * 8 + 8].fill(1.0);
                        v[half + i * 8..half + i * 8 + 8].fill(1.0);
                    }
                }
                if v.iter().all(|x| *x == 0.0) {
                    // Everything else points away from all ideas.
                    v[100] = 1.0;
                }
                sup_embed::normalize(&mut v);
                v
            })
            .collect())
    }

    fn dims(&self) -> usize {
        sup_store::DIMS
    }
}

/// The parts a test can turn.
#[derive(Clone, Default)]
struct Knobs {
    counts: Arc<Counts>,
    battery: Arc<AtomicBool>,
    /// The download waits until it is stopped.
    hang: Arc<AtomicBool>,
    /// The next download fails.
    offline: Arc<AtomicBool>,
}

fn fake_model() -> model::Model {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), MODEL).unwrap();
    model::Model {
        id: "fake-1".into(),
        files: vec![model::File {
            name: "model.bin".into(),
            url: "https://models.invalid/model.bin".into(),
            size: MODEL.len() as u64,
            sha256: sup_update::fetch::sha256_file(tmp.path()).unwrap(),
        }],
        min_score: 0.5,
        margin: 1.0,
    }
}

impl Knobs {
    fn setup(&self) -> Setup {
        let (counts, k, battery) = (self.counts.clone(), self.clone(), self.battery.clone());
        Setup {
            model: fake_model(),
            load: Arc::new(move |_| {
                counts.loads.fetch_add(1, Ordering::SeqCst);
                counts.alive.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Fake(counts.clone())))
            }),
            download: Arc::new(move |model, root, stop, progress| {
                k.counts.downloads.fetch_add(1, Ordering::SeqCst);
                let dir = model.dir(root);
                std::fs::create_dir_all(&dir)?;
                std::fs::write(dir.join("model.bin.part"), b"half")?;
                progress(4, model.size());
                while k.hang.load(Ordering::SeqCst) {
                    if stop.load(Ordering::SeqCst) {
                        return Err(sup_update::Error::Stopped);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                if k.offline.swap(false, Ordering::SeqCst) {
                    return Err(sup_update::Error::Network("no route".into()));
                }
                std::fs::remove_file(dir.join("model.bin.part"))?;
                std::fs::write(dir.join("model.bin"), MODEL)?;
                Ok(())
            }),
            pause: Arc::new(move || battery.load(Ordering::SeqCst)),
            pause_check: Duration::from_millis(50),
            sweep: Duration::from_millis(20),
            settle: Duration::from_millis(50),
            rest: Duration::ZERO,
            idle: Duration::from_secs(60),
        }
    }
}

struct Client {
    engine: Option<Engine>,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    for (jid, name) in [(A, "Ada Mock"), (B, "Bo Mock"), (C, "Cy Mock")] {
        s.register(jid, name);
    }
    s
}

fn start(root: &Path, server: &MockServer, setup: Setup) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "a", Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.sweep = Duration::from_millis(100);
    config.meaning = setup;
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client {
        engine: Some(engine),
        updates,
    }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.as_ref().unwrap().request(r));
    }

    fn wait<T>(&self, what: &str, mut pick: impl FnMut(&Update) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(u) => {
                    if let Some(t) = pick(&u) {
                        return t;
                    }
                }
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    fn pair(&self, server: &MockServer) {
        let code = self.wait("pairing code", |u| match u {
            Update::Status(Status::Pairing(c)) => Some(c.clone()),
            _ => None,
        });
        assert!(server.scan(&code, A));
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    fn phase(&self, what: &str, is: impl Fn(&Phase) -> bool) -> sup_engine::meaning::Status {
        self.wait(what, |u| match u {
            Update::Meaning(s) if is(&s.phase) => Some(s.clone()),
            _ => None,
        })
    }

    fn turn_on(&self) {
        self.request(Request::Meaning(Ask::On));
        self.phase("ready", |p| *p == Phase::Ready);
    }

    fn search_in(&self, text: &str, chat: Option<&str>) -> (Vec<Hit>, Coverage) {
        let filter = SearchFilter {
            text: text.into(),
            chat: chat.map(Into::into),
            ..Default::default()
        };
        self.request(Request::SearchMeaning {
            filter: filter.clone(),
            limit: 10,
        });
        self.wait("meaning results", |u| match u {
            Update::MeaningResults {
                filter: f,
                hits,
                coverage,
                ..
            } if *f == filter => Some((hits.clone(), *coverage)),
            _ => None,
        })
    }

    fn found(&self, text: &str) -> Vec<String> {
        let (hits, _) = self.search_in(text, None);
        hits.into_iter().map(|h| h.message.text).collect()
    }

    fn receive(&self, server: &MockServer, from: &str, id: &str, text: &str) -> i64 {
        self.receive_until(server, from, id, text, None)
    }

    fn receive_until(
        &self,
        server: &MockServer,
        from: &str,
        id: &str,
        text: &str,
        expires_at: Option<i64>,
    ) -> i64 {
        server.push(
            A,
            Event::Message(Incoming {
                id: id.into(),
                chat: from.into(),
                chat_name: from.into(),
                sender: from.into(),
                sender_name: from.into(),
                text: text.into(),
                ts: sup_protocol::now_ms(),
                expires_at,
                ..Default::default()
            }),
        );
        self.wait(text, |u| match u {
            Update::Message(m) if m.text == text => Some(m.id),
            _ => None,
        })
    }

    fn stop(&mut self) {
        self.engine.take().unwrap().shutdown();
    }
}

fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn meaning_files(root: &Path) -> Vec<String> {
    let dir = root.join("accounts").join("a");
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("meaning"))
        .collect()
}

#[test]
fn off_by_default_and_then_nothing_runs() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    let a = start(root.path(), &s, k.setup());
    a.pair(&s);
    a.receive(&s, B, "m1", "that koshary place was great");
    assert_eq!(a.search_in("restaurant", None), (vec![], Coverage::Off));
    a.request(Request::Meaning(Ask::Status));
    let status = a.phase("status", |_| true);
    assert_eq!(status.phase, Phase::Off);
    assert_eq!(status.download_bytes, MODEL.len() as u64);
    assert_eq!((status.model_bytes, status.index_bytes), (0, 0));
    assert_eq!(k.counts.loads.load(Ordering::SeqCst), 0);
    assert_eq!(k.counts.downloads.load(Ordering::SeqCst), 0);
    assert!(meaning_files(root.path()).is_empty());
    assert!(!root.path().join("models").exists());
}

#[test]
fn finds_messages_by_meaning_across_languages_and_chats() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    let a = start(root.path(), &s, k.setup());
    a.pair(&s);
    a.receive(&s, B, "m1", "that koshary place was great");
    a.receive(&s, C, "m2", "عندنا مطعم جديد");
    a.receive(&s, B, "m3", "see you tomorrow");
    a.turn_on();
    let mut all = a.found("restaurant");
    all.sort();
    assert_eq!(all, ["that koshary place was great", "عندنا مطعم جديد"]);
    let (hits, coverage) = a.search_in("restaurant", Some(C));
    assert_eq!(coverage, Coverage::Full);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].message.chat, C);
    assert!(hits[0].score > 0.9);
    // Nothing close: no weak matches instead.
    assert!(a.found("rent").is_empty());
    // A message that just arrived is found at once.
    a.receive(&s, B, "m4", "call the landlord");
    assert_eq!(a.found("rent"), ["call the landlord"]);
    // Keyword search is the same as before.
    a.request(Request::Search {
        filter: SearchFilter {
            text: "koshary".into(),
            ..Default::default()
        },
        before: None,
        limit: 10,
    });
    let n = a.wait("results", |u| match u {
        Update::Results { messages, .. } => Some(messages.len()),
        _ => None,
    });
    assert_eq!(n, 1);
}

#[test]
fn edits_deletions_and_expiry_reach_the_index() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let a = start(root.path(), &s, Knobs::default().setup());
    a.pair(&s);
    let gone = a.receive(&s, B, "m1", "dentist at five");
    a.turn_on();
    let soon = sup_protocol::now_ms() + 700;
    a.receive_until(&s, B, "m2", "koshary tonight", Some(soon));
    assert_eq!(a.found("restaurant"), ["koshary tonight"]);
    assert_eq!(a.found("doctor"), ["dentist at five"]);
    a.request(Request::Delete {
        id: gone,
        everyone: false,
    });
    assert!(a.found("doctor").is_empty());
    std::thread::sleep(Duration::from_millis(900));
    assert!(a.found("restaurant").is_empty());
    s.push(
        A,
        Event::Message(Incoming {
            id: "once".into(),
            chat: B.into(),
            sender: B.into(),
            text: "the mechanic".into(),
            ts: sup_protocol::now_ms(),
            view_once: true,
            ..Default::default()
        }),
    );
    a.wait("view once", |u| {
        matches!(u, Update::Message(m) if m.view_once).then_some(())
    });
    assert!(a.found("car").is_empty());
}

#[test]
fn indexing_waits_on_battery_but_removal_does_not() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    let a = start(root.path(), &s, k.setup());
    a.pair(&s);
    let id = a.receive(&s, B, "m1", "dentist at five");
    k.battery.store(true, Ordering::SeqCst);
    a.request(Request::Meaning(Ask::On));
    let paused = a.phase("paused", |p| *p == Phase::Paused);
    assert_eq!((paused.done, paused.total), (0, 1));
    assert_eq!(
        k.counts.loads.load(Ordering::SeqCst),
        0,
        "no model on battery"
    );
    assert!(matches!(
        a.search_in("doctor", None).1,
        Coverage::Partial { done: 0, total: 1 }
    ));
    k.battery.store(false, Ordering::SeqCst);
    a.phase("ready", |p| *p == Phase::Ready);
    assert_eq!(a.found("doctor").len(), 1);
    k.battery.store(true, Ordering::SeqCst);
    a.request(Request::Delete {
        id,
        everyone: false,
    });
    assert!(a.found("doctor").is_empty());
}

#[test]
fn a_cancelled_download_leaves_nothing() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    k.hang.store(true, Ordering::SeqCst);
    let a = start(root.path(), &s, k.setup());
    a.request(Request::Meaning(Ask::On));
    a.phase("downloading", |p| matches!(p, Phase::Downloading { .. }));
    assert_eq!(a.search_in("doctor", None).1, Coverage::Unavailable);
    a.request(Request::Meaning(Ask::Remove));
    let off = a.phase("off", |p| *p == Phase::Off);
    assert_eq!((off.model_bytes, off.index_bytes), (0, 0));
    eventually("no files", || !root.path().join("models").exists());
    k.hang.store(false, Ordering::SeqCst);
    a.turn_on();
}

#[test]
fn a_failed_download_can_be_tried_again() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    k.offline.store(true, Ordering::SeqCst);
    let a = start(root.path(), &s, k.setup());
    a.request(Request::Meaning(Ask::On));
    let failed = a.phase("failed", |p| matches!(p, Phase::Failed(_)));
    assert!(failed.model_bytes > 0, "the part stays to resume");
    assert_eq!(a.search_in("doctor", None).1, Coverage::Unavailable);
    a.request(Request::Meaning(Ask::Retry));
    a.phase("ready", |p| *p == Phase::Ready);
    assert_eq!(k.counts.downloads.load(Ordering::SeqCst), 2);
}

#[test]
fn a_damaged_model_is_never_loaded() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    let setup = k.setup();
    let dir = setup.model.dir(root.path());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("model.bin"), vec![b'x'; MODEL.len()]).unwrap();
    let a = start(root.path(), &s, setup);
    a.pair(&s);
    a.receive(&s, B, "m1", "dentist at five");
    a.request(Request::Meaning(Ask::On));
    a.phase("failed", |p| matches!(p, Phase::Failed(_)));
    assert_eq!(k.counts.loads.load(Ordering::SeqCst), 0);
    a.request(Request::Meaning(Ask::Retry));
    a.phase("ready", |p| *p == Phase::Ready);
    assert_eq!(a.found("doctor").len(), 1);
}

#[test]
fn turning_off_deletes_the_index_and_remove_the_model_too() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    let a = start(root.path(), &s, k.setup());
    a.pair(&s);
    a.receive(&s, B, "m1", "dentist at five");
    a.turn_on();
    assert_eq!(a.found("doctor").len(), 1);
    a.request(Request::Meaning(Ask::Off));
    let off = a.phase("off", |p| *p == Phase::Off);
    assert_eq!(off.index_bytes, 0);
    assert_eq!(off.model_bytes, MODEL.len() as u64);
    assert!(meaning_files(root.path()).is_empty());
    assert_eq!(k.counts.alive.load(Ordering::SeqCst), 0);
    assert_eq!(a.search_in("doctor", None).1, Coverage::Off);
    a.turn_on();
    assert_eq!(k.counts.downloads.load(Ordering::SeqCst), 1, "kept");
    a.request(Request::Meaning(Ask::Remove));
    a.phase("off", |p| *p == Phase::Off);
    assert!(meaning_files(root.path()).is_empty());
    assert!(!root.path().join("models").exists());
}

#[test]
fn it_stays_on_after_a_restart_and_catches_up() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    let mut a = start(root.path(), &s, k.setup());
    a.pair(&s);
    a.receive(&s, B, "m1", "dentist at five");
    a.turn_on();
    a.stop();
    assert_eq!(k.counts.alive.load(Ordering::SeqCst), 0);
    let before = k.counts.texts.load(Ordering::SeqCst);
    let a = start(root.path(), &s, k.setup());
    a.phase("ready", |p| *p == Phase::Ready);
    assert_eq!(a.found("doctor").len(), 1);
    let asked = k.counts.texts.load(Ordering::SeqCst) - before;
    assert_eq!(asked, 1, "only the query; the index was still there");
}

#[test]
fn the_model_leaves_memory_when_idle() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let k = Knobs::default();
    let mut setup = k.setup();
    setup.idle = Duration::from_millis(100);
    let a = start(root.path(), &s, setup);
    a.pair(&s);
    a.receive(&s, B, "m1", "dentist at five");
    a.turn_on();
    eventually("unloaded", || k.counts.alive.load(Ordering::SeqCst) == 0);
    assert_eq!(a.found("doctor").len(), 1);
    assert!(k.counts.loads.load(Ordering::SeqCst) >= 2);
}

#[test]
fn unlinking_and_erasing_take_the_index_along() {
    let s = server();
    let root = tempfile::tempdir().unwrap();
    let a = start(root.path(), &s, Knobs::default().setup());
    a.pair(&s);
    a.receive(&s, B, "m1", "dentist at five");
    a.turn_on();
    assert!(!meaning_files(root.path()).is_empty());
    s.revoke(A);
    a.phase("off", |p| *p == Phase::Off);
    a.wait("logged out", |u| {
        matches!(u, Update::Status(Status::LoggedOut)).then_some(())
    });
    assert!(meaning_files(root.path()).is_empty());
    // On again for the kept history, then everything goes.
    a.turn_on();
    assert_eq!(a.found("doctor").len(), 1);
    a.request(Request::EraseLocal);
    a.wait("erased", |u| matches!(u, Update::Erased).then_some(()));
    assert!(!root.path().join("accounts").join("a").exists());
    assert!(!root.path().join("models").exists());
}
