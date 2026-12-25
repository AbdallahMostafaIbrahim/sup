//! Per-recipient receipts and played voice notes against Sup's in-process
//! mock server: group ticks that wait for every member, message info that
//! follows receipts, and played receipts that go once, never for history.
//! Synthetic data only. These are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use sup_core::{Delivery, MediaInfo, MediaKind};
use sup_engine::{Config, Engine, Request, Status, Update, keys};
use sup_protocol::{Event, Incoming, Receipt, mock::MockServer};
use sup_store::{StoredMessage, Unprotected};

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";
const C: &str = "mock-c@s.whatsapp.net";
const G: &str = "mock-g@g.us";

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s.register(C, "Cy Mock");
    s.group(G, "Mock group", &[A, B, C]);
    s
}

fn start(root: &Path, server: &MockServer) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "alpha", Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.read_delay = Duration::from_millis(20);
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client { engine, updates }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.request(r));
    }

    fn find<T>(&self, within: Duration, mut pick: impl FnMut(&Update) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(u) => {
                    if let Some(t) = pick(&u) {
                        return Some(t);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn wait<T>(&self, what: &str, pick: impl FnMut(&Update) -> Option<T>) -> T {
        self.find(Duration::from_secs(5), pick)
            .unwrap_or_else(|| panic!("timed out waiting for {what}"))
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

    /// The next change to message `id`.
    fn changed(&self, id: i64, within: Duration) -> Option<StoredMessage> {
        self.find(within, |u| match u {
            Update::Changed(m) if m.id == id => Some(m.clone()),
            _ => None,
        })
    }

    /// The next state of message `id` that differs in delivery or played.
    fn moved(&self, id: i64) -> Option<(Delivery, bool)> {
        self.changed(id, Duration::from_millis(400))
            .map(|m| (m.delivery, m.played))
    }
}

fn receipt(server: &MockServer, chat: &str, id: &str, from: &str, status: Receipt) {
    server.push(
        A,
        Event::Receipt {
            chat: chat.into(),
            id: id.into(),
            from: from.into(),
            status,
            ts: 1_765_000_000_000,
        },
    );
}

fn voice(id: &str) -> Incoming {
    Incoming {
        id: id.into(),
        chat: B.into(),
        chat_name: "Bo Mock".into(),
        sender: B.into(),
        sender_name: "Bo Mock".into(),
        ts: 1_765_000_000_000,
        media: Some(MediaInfo {
            kind: MediaKind::Voice,
            mime: "audio/ogg; codecs=opus".into(),
            duration: 4,
            handle: format!("mock-{id}"),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn group_ticks_wait_for_every_member_and_message_info_follows() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server);
    c.pair(&server);
    // The members arrive with the connection.
    c.wait("members", |u| {
        matches!(u, Update::Members { chat, members } if chat == G && members.len() == 3)
            .then_some(())
    });
    c.request(Request::Send {
        chat: G.into(),
        text: "Ride at 7? نتقابل عند الكوبري".into(),
        quote: None,
    });
    let sent = c.wait("sent", |u| match u {
        Update::Message(m) if m.from_me => Some(m.clone()),
        _ => None,
    });
    assert_eq!(c.moved(sent.id), Some((Delivery::Sent, false)));
    let rid = sent.remote_id.as_str();
    receipt(&server, G, rid, B, Receipt::Delivered);
    assert_eq!(c.moved(sent.id), None, "one of two members: one grey tick");
    receipt(&server, G, rid, C, Receipt::Delivered);
    assert_eq!(c.moved(sent.id), Some((Delivery::Delivered, false)));
    receipt(&server, G, rid, B, Receipt::Read);
    assert_eq!(c.moved(sent.id), None, "one reader keeps the ticks grey");

    c.request(Request::MessageInfo(Some(sent.id)));
    let info = c.wait("message info", |u| match u {
        Update::MessageInfo { id, receipts } if *id == sent.id => Some(receipts.clone()),
        _ => None,
    });
    let row = |jid: &str| info.iter().find(|r| r.jid == jid).cloned().unwrap();
    assert_eq!(info.len(), 2, "we are not a recipient");
    assert!(row(B).read > 0 && row(B).delivered > 0);
    assert!(row(C).delivered > 0 && row(C).read == 0);
    assert_eq!(row(B).name, "Bo Mock");

    // The open panel hears about the next receipt too.
    receipt(&server, G, rid, C, Receipt::Read);
    let blue = c
        .changed(sent.id, Duration::from_secs(2))
        .expect("every member read it");
    assert_eq!(blue.delivery, Delivery::Read);
    let live = c.wait("live info", |u| match u {
        Update::MessageInfo { id, receipts } if *id == sent.id => Some(receipts.clone()),
        _ => None,
    });
    assert!(live.iter().all(|r| r.read > 0));

    // Closed, it stops listening.
    c.request(Request::MessageInfo(None));
    // Requests and receipts arrive in either order. Requests keep theirs, so
    // an answer to a later one shows that the panel is closed.
    c.request(Request::Send {
        chat: B.into(),
        text: "Later".into(),
        quote: None,
    });
    c.wait("a later request", |u| {
        matches!(u, Update::Message(m) if m.from_me).then_some(())
    });
    receipt(&server, G, rid, C, Receipt::Played);
    assert!(
        c.find(Duration::from_millis(400), |u| {
            matches!(u, Update::MessageInfo { .. }).then_some(())
        })
        .is_none()
    );
}

#[test]
fn a_direct_message_turns_blue_when_the_other_person_reads_it() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server);
    c.pair(&server);
    c.request(Request::Send {
        chat: B.into(),
        text: "Hello".into(),
        quote: None,
    });
    let sent = c.wait("sent", |u| match u {
        Update::Message(m) if m.from_me => Some(m.clone()),
        _ => None,
    });
    assert_eq!(c.moved(sent.id), Some((Delivery::Sent, false)));
    receipt(&server, B, &sent.remote_id, B, Receipt::Delivered);
    assert_eq!(c.moved(sent.id), Some((Delivery::Delivered, false)));
    receipt(&server, B, &sent.remote_id, B, Receipt::Read);
    assert_eq!(c.moved(sent.id), Some((Delivery::Read, false)));
}

#[test]
fn a_played_receipt_goes_once_and_never_for_history() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    server.seed_history(A, vec![voice("old")], 10);
    let c = start(root.path(), &server);
    c.pair(&server);
    let old = c.wait("history", |u| match u {
        Update::History { messages, .. } => messages.iter().find(|m| m.remote_id == "old").cloned(),
        _ => None,
    });
    assert!(old.played, "history shows no unplayed mark");

    server.push(A, Event::Message(voice("v1")));
    let live = c.wait("voice note", |u| match u {
        Update::Message(m) if m.remote_id == "v1" => Some(m.clone()),
        _ => None,
    });
    assert!(!live.played, "a new voice note waits for the user");

    // Read receipts off do not stop played receipts, as in WhatsApp.
    c.request(Request::SaveState {
        key: keys::READ_RECEIPTS.into(),
        value: Some("off".into()),
    });
    c.request(Request::Played(live.id));
    let heard = c.changed(live.id, Duration::from_secs(2)).expect("marked");
    assert!(heard.played);
    let deadline = Instant::now() + Duration::from_secs(3);
    while server.played_receipts().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        server.played_receipts(),
        [(A.to_string(), "v1".to_string())]
    );

    // Playing again, or playing history, sends nothing more.
    c.request(Request::Played(live.id));
    c.request(Request::Played(old.id));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(server.played_receipts().len(), 1);

    // A play on the phone marks the note here and sends nothing.
    server.push(A, Event::Message(voice("v2")));
    let v2 = c.wait("second note", |u| match u {
        Update::Message(m) if m.remote_id == "v2" => Some(m.clone()),
        _ => None,
    });
    server.push(
        A,
        Event::Played {
            chat: B.into(),
            ids: vec!["v2".into()],
        },
    );
    assert!(c.changed(v2.id, Duration::from_secs(2)).unwrap().played);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.played_receipts().len(), 1);
}

#[test]
fn a_receipt_before_the_phone_message_and_a_read_on_the_phone_sync() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server);
    c.pair(&server);
    // The phone sent a message while Sup was closed. On reconnect, Bo's
    // delivery receipt comes before the message itself.
    receipt(&server, B, "phone-1", B, Receipt::Delivered);
    std::thread::sleep(Duration::from_millis(100));
    server.push(
        A,
        Event::Message(Incoming {
            id: "phone-1".into(),
            chat: B.into(),
            chat_name: "Bo Mock".into(),
            sender: A.into(),
            from_me: true,
            text: "Sent from the phone".into(),
            ts: 1_765_000_000_000,
            ..Default::default()
        }),
    );
    let mine = c.wait("phone message", |u| match u {
        Update::Message(m) if m.remote_id == "phone-1" => Some(m.clone()),
        _ => None,
    });
    assert_eq!(mine.delivery, Delivery::Delivered);

    // Bo writes twice; the phone reads the chat. Sup's count drops and
    // Sup sends no read receipts of its own.
    for (id, ts) in [("bo-1", 1_765_000_001_000), ("bo-2", 1_765_000_002_000)] {
        server.push(
            A,
            Event::Message(Incoming {
                id: id.into(),
                chat: B.into(),
                chat_name: "Bo Mock".into(),
                sender: B.into(),
                sender_name: "Bo Mock".into(),
                text: "صباح الخير, morning".into(),
                ts,
                ..Default::default()
            }),
        );
    }
    for id in ["bo-1", "bo-2"] {
        c.wait("Bo's message", |u| match u {
            Update::Message(m) if m.remote_id == id => Some(()),
            _ => None,
        });
    }
    server.push(
        A,
        Event::ReadElsewhere {
            chat: B.into(),
            ids: vec!["bo-1".into(), "bo-2".into()],
            ts: 1_765_000_003_000,
        },
    );
    let unread = c.wait("read on the phone", |u| match u {
        Update::Chats(list) => list.iter().find(|ch| ch.jid == B).map(|ch| ch.unread),
        _ => None,
    });
    assert_eq!(unread, 0);
    // Opening the chat here sends nothing: the phone already sent them.
    c.request(Request::MarkRead(B.into()));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(server.read_commands(), 0);
}
