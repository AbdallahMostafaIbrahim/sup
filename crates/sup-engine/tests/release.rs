//! Release checks against the mock server: unlinking, erasing local
//! history, an archive that does not open, and view-once media. These are
//! mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::Duration,
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::{Event, Incoming, mock::MockServer};
use sup_store::{AccountStore, Unprotected, VIEW_ONCE_TEXT};

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";

struct Client {
    engine: Option<Engine>,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s
}

fn start(root: &Path, account: &str, server: &MockServer) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), account, Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.max_backoff = Duration::from_millis(120);
    config.send_gap = Duration::ZERO;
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
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(u) => {
                    if let Some(t) = pick(&u) {
                        return t;
                    }
                    if let Update::StoreFailed { reason, .. } = u {
                        panic!("the store failed while waiting for {what}: {reason}");
                    }
                }
                Err(e) => panic!("no {what}: {e}"),
            }
        }
    }

    fn pair(&self, server: &MockServer, jid: &str) {
        let code = self.wait("pairing code", |u| match u {
            Update::Status(Status::Pairing(c)) => Some(c.clone()),
            _ => None,
        });
        assert!(server.scan(&code, jid));
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    fn message(&self, text: &str) -> sup_store::StoredMessage {
        self.wait(text, |u| match u {
            Update::Message(m) if m.text == text => Some(m.clone()),
            _ => None,
        })
    }

    fn stop(&mut self) {
        self.engine.take().unwrap().shutdown();
    }
}

/// Bo sends Ada a message, so Ada's archive has a chat to keep or erase.
fn exchange(a: &Client, b: &Client) {
    b.request(Request::Send {
        chat: A.into(),
        text: "keep or erase".into(),
        quote: None,
    });
    a.message("keep or erase");
}

#[test]
fn unlinking_keeps_history_and_marks_the_session() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    exchange(&a, &b);
    a.request(Request::Logout);
    a.wait("logged out", |u| {
        matches!(u, Update::Status(Status::LoggedOut)).then_some(())
    });
    let dir = da.path().join("accounts").join("a");
    assert!(dir.join("unlinked").exists(), "the next start links again");
    a.stop();
    // Keeping history: the next start shows it and asks to link again.
    let a = start(da.path(), "a", &s);
    a.wait("history", |u| match u {
        Update::History { messages, .. } => messages
            .iter()
            .any(|m| m.text == "keep or erase")
            .then_some(()),
        _ => None,
    });
    a.wait("pairing", |u| {
        matches!(u, Update::Status(Status::Pairing(_))).then_some(())
    });
}

#[test]
fn unlinking_needs_a_connection() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let a = start(da.path(), "a", &s);
    a.wait("pairing", |u| {
        matches!(u, Update::Status(Status::Pairing(_))).then_some(())
    });
    a.request(Request::Logout);
    a.wait("refusal", |u| {
        matches!(u, Update::Error(e) if e.contains("needs a connection")).then_some(())
    });
}

#[test]
fn erasing_after_an_unlink_deletes_the_account_folder() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    exchange(&a, &b);
    let dir = da.path().join("accounts").join("a");
    // Still linked: refused, nothing deleted.
    a.request(Request::EraseLocal);
    a.wait("refusal", |u| {
        matches!(u, Update::Error(e) if e.contains("Unlink this PC")).then_some(())
    });
    assert!(dir.join("history.db").exists());
    s.revoke(A);
    a.wait("logged out", |u| {
        matches!(u, Update::Status(Status::LoggedOut)).then_some(())
    });
    a.request(Request::EraseLocal);
    a.wait("chat removed", |u| {
        matches!(u, Update::ChatRemoved { chat } if chat == B).then_some(())
    });
    a.wait("erased", |u| matches!(u, Update::Erased).then_some(()));
    assert!(!dir.exists(), "archive, session, keys and cache are gone");
    assert!(
        db.path().join("accounts").join("b").exists(),
        "other data stays"
    );
}

#[test]
fn an_older_archive_reports_its_upgrade_before_chats_load() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let dir = da.path().join("accounts").join("a");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("history.db");
    let key = sup_store::KeyFiles::new(&dir, &Unprotected)
        .load_or_create_for("history", &[&path])
        .unwrap();
    {
        // A version 13 archive with synthetic rows, as an older build left it.
        let mut conn = sup_store::open_keyed(&path, &key).unwrap();
        sup_store::migrate(&mut conn, &sup_store::ARCHIVE_STEPS[..13]).unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO chats (jid, name, is_group, updated_at) VALUES ('{B}', 'Bo Mock', 0, 1000);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO messages (chat, remote_id, sender, sender_name, from_me, text, search, ts, delivery)
                 SELECT '{B}', 'r' || i, '{B}', 'Bo Mock', 0, 'synthetic ' || i,
                     ' synthetic ' || i || ' ', i, 0 FROM n;"
        ))
        .unwrap();
    }
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(da.path().to_path_buf(), "a", Arc::new(Unprotected));
    config.upgrade_quiet = Duration::ZERO;
    let _engine = Engine::start(config, Arc::new(s.clone()), move |u| {
        let _ = tx.send(u);
    });
    let mut heard = vec![];
    loop {
        match updates.recv_timeout(Duration::from_secs(20)) {
            Ok(Update::Upgrading { percent, done }) => heard.push((percent, done)),
            Ok(Update::Chats(chats)) if chats.iter().any(|c| c.jid == B) => break,
            Ok(_) => {}
            Err(_) => panic!("timed out waiting for chats; heard {heard:?}"),
        }
    }
    assert_eq!(heard.first(), Some(&(None, false)), "{heard:?}");
    assert_eq!(heard.last(), Some(&(Some(100), true)), "{heard:?}");
    let percents: Vec<u32> = heard.iter().filter_map(|(p, _)| *p).collect();
    assert!(percents.windows(2).all(|w| w[0] <= w[1]), "{percents:?}");
    assert!(percents.len() >= 4, "progress along the way: {percents:?}");
}

#[test]
fn an_archive_that_does_not_open_stops_the_engine_and_changes_nothing() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let dir = da.path().join("accounts").join("a");
    {
        let store = AccountStore::open(da.path(), "a", &Unprotected).unwrap();
        store.archive.upsert_chat(B, "Bo Mock", false).unwrap();
    }
    std::fs::remove_file(dir.join("history.key")).unwrap();
    let before = std::fs::read(dir.join("history.db")).unwrap();
    let a = start(da.path(), "a", &s);
    let (advice, folder) = a.wait("store failure", |u| match u {
        Update::StoreFailed { advice, folder, .. } => Some((advice.clone(), folder.clone())),
        Update::Status(Status::Connecting) => panic!("connected without an archive"),
        _ => None,
    });
    assert!(advice.contains("key file"), "{advice}");
    assert_eq!(folder, dir);
    assert_eq!(std::fs::read(dir.join("history.db")).unwrap(), before);
    assert!(!dir.join("history.key").exists());
}

#[test]
fn view_once_media_is_never_stored_or_downloaded() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let mut a = start(da.path(), "a", &s);
    a.pair(&s, A);
    s.push(
        A,
        Event::Message(Incoming {
            id: "once-1".into(),
            chat: B.into(),
            chat_name: "Bo Mock".into(),
            sender: B.into(),
            sender_name: "Bo Mock".into(),
            text: "ONCE-CAPTION-5521".into(),
            ts: sup_protocol::now_ms(),
            view_once: true,
            media: Some(MediaInfo {
                kind: MediaKind::Photo,
                mime: "image/jpeg".into(),
                size: 1000,
                thumbnail: vec![1, 2, 3],
                handle: "once-handle".into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    let m = a.message(VIEW_ONCE_TEXT);
    assert!(m.view_once && m.media.is_none());
    a.request(Request::Download {
        id: m.id,
        keep: true,
    });
    a.request(Request::Search {
        filter: sup_core::query::SearchFilter {
            text: "ONCE-CAPTION".into(),
            ..Default::default()
        },
        before: None,
        limit: 10,
    });
    let found = a.wait("results", |u| match u {
        Update::Results { messages, .. } => Some(messages.len()),
        Update::Downloaded { id, .. } if *id == m.id => panic!("view-once file downloaded"),
        _ => None,
    });
    assert_eq!(found, 0);
    a.stop();
    let store = AccountStore::open(da.path(), "a", &Unprotected).unwrap();
    assert!(!store.media.contains(B, "once-1").unwrap());
    let row = store.archive.get(m.id).unwrap().unwrap();
    assert_eq!(row.text, VIEW_ONCE_TEXT);
    assert!(row.media.is_none());
}
