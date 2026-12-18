//! Disappearing chats against Sup's in-process mock server: the chat's
//! timer comes from notices, timed messages and history, and our own
//! messages carry it and expire with it. Synthetic data only. These are
//! mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
        mpsc,
    },
    time::Duration,
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::{Event, mock::MockServer};
use sup_store::{StoredMessage, Unprotected};

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";
const HOUR: u32 = 3600;

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s
}

fn clock(at: i64) -> (Arc<AtomicI64>, sup_engine::Clock) {
    let now = Arc::new(AtomicI64::new(at));
    let read = now.clone();
    (now, Arc::new(move || read.load(Ordering::SeqCst)))
}

fn start(
    root: &Path,
    account: &str,
    server: &MockServer,
    clock: Option<sup_engine::Clock>,
) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), account, Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.max_backoff = Duration::from_millis(120);
    config.send_gap = Duration::ZERO;
    config.sweep = Duration::from_millis(40);
    if let Some(clock) = clock {
        config.clock = clock;
    }
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client { engine, updates }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.request(r));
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
                }
                Err(_) => panic!("timed out waiting for {what}"),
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

    fn message(&self, text: &str) -> StoredMessage {
        self.wait(text, |u| match u {
            Update::Message(m) if m.text == text => Some(m.clone()),
            _ => None,
        })
    }

    /// The timer the chat list reports for `chat`, once it is `timer`.
    fn timer(&self, chat: &str, timer: u32) {
        self.wait(&format!("timer {timer} for {chat}"), |u| match u {
            Update::Chats(list) => list
                .iter()
                .any(|c| c.jid == chat && c.timer == timer)
                .then_some(()),
            _ => None,
        });
    }
}

#[test]
fn our_messages_in_a_disappearing_chat_carry_its_timer_and_expire() {
    let s = server();
    let (now, read) = clock(10_000);
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s, Some(read));
    let b = start(db.path(), "b", &s, None);
    a.pair(&s, A);
    b.pair(&s, B);
    // Bo turns on a one-hour timer. Ada's chat with Bo keeps it.
    s.set_timer(B, A, HOUR);
    a.timer(B, HOUR);

    // Ada's text, file and forward carry the timer and expire with it.
    a.request(Request::Send {
        chat: B.into(),
        text: "gone in an hour".into(),
        quote: None,
    });
    let text = a.message("gone in an hour");
    assert_eq!(text.expires_at, Some(10_000 + i64::from(HOUR) * 1000));
    a.request(Request::SendMedia {
        chat: B.into(),
        media: MediaInfo {
            kind: MediaKind::Photo,
            mime: "image/jpeg".into(),
            ..Default::default()
        },
        bytes: vec![7; 300],
        caption: "timed photo".into(),
        quote: None,
    });
    let photo = a.message("timed photo");
    assert_eq!(photo.expires_at, text.expires_at);

    // Bo's copies disappear too: the timer went with each message, and
    // Bo's chat learns it from the first one, before the message shows.
    b.timer(A, HOUR);
    let got = b.message("gone in an hour");
    let left = got.expires_at.expect("timed on arrival") - got.ts;
    assert_eq!(left, i64::from(HOUR) * 1000);
    assert!(b.message("timed photo").expires_at.is_some());

    // When the hour is up, Ada's own copies and the photo's file go.
    now.store(10_000 + i64::from(HOUR) * 1000, Ordering::SeqCst);
    let mut gone = vec![];
    while gone.len() < 2 {
        let id = a.wait("expired", |u| match u {
            Update::Removed { id, .. } => Some(*id),
            _ => None,
        });
        gone.push(id);
    }
    gone.sort();
    assert_eq!(gone, [text.id, photo.id]);

    // Bo turns the timer off. Ada's next message stays.
    s.set_timer(B, A, 0);
    a.timer(B, 0);
    a.request(Request::Send {
        chat: B.into(),
        text: "this one stays".into(),
        quote: None,
    });
    assert_eq!(a.message("this one stays").expires_at, None);
    assert_eq!(b.message("this one stays").expires_at, None);
}

#[test]
fn history_timers_apply_newest_first_whatever_order_they_arrive() {
    let s = server();
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path(), "a", &s, None);
    a.pair(&s, A);
    a.request(Request::OpenChat {
        jid: B.into(),
        name: "Bo Mock".into(),
        group: false,
    });
    s.push(
        A,
        Event::Timer {
            chat: B.into(),
            seconds: 7 * 86_400,
            ts: 2_000_000,
        },
    );
    a.timer(B, 7 * 86_400);
    // An older setting, as an old history chunk carries, changes nothing.
    s.push(
        A,
        Event::Timer {
            chat: B.into(),
            seconds: 0,
            ts: 1_000_000,
        },
    );
    a.request(Request::Send {
        chat: B.into(),
        text: "still timed".into(),
        quote: None,
    });
    let m = a.message("still timed");
    assert_eq!(
        m.expires_at.map(|at| at - m.ts),
        Some(7 * 86_400 * 1000),
        "the newer week-long timer holds"
    );
    // A newer one wins.
    s.push(
        A,
        Event::Timer {
            chat: B.into(),
            seconds: 86_400,
            ts: 3_000_000,
        },
    );
    a.timer(B, 86_400);
}
