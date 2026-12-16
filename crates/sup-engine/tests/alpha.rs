//! Alpha checks against Sup's in-process mock server. These are mock
//! results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::Duration,
};
use sup_core::Delivery;
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::mock::{Fault, MockServer};
use sup_store::{StoredMessage, Unprotected};

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";

struct Client {
    engine: Option<Engine>,
    updates: mpsc::Receiver<Update>,
}

/// The mock server's tasks need a runtime of their own when a test drives
/// it outside an engine.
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

    /// Wait for an update that `pick` accepts, skipping others.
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
        self.online();
    }

    fn online(&self) {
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

    fn delivery(&self, remote_id: &str, to: Delivery) -> StoredMessage {
        self.wait(&format!("{to:?}"), |u| match u {
            Update::Changed(m) if m.remote_id == remote_id && m.delivery == to => Some(m.clone()),
            _ => None,
        })
    }

    /// Collect everything that arrives within `d`.
    fn drain(&self, d: Duration) -> Vec<Update> {
        let mut out = vec![];
        let deadline = std::time::Instant::now() + d;
        while let Ok(u) = self
            .updates
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        {
            out.push(u);
        }
        out
    }

    fn stop(&mut self) {
        self.engine.take().unwrap().shutdown();
    }
}

fn count(updates: &[Update], text: &str) -> usize {
    updates
        .iter()
        .filter(|u| matches!(u, Update::Message(m) if m.text == text))
        .count()
}

#[test]
fn two_clients_exchange_messages_with_receipts() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    a.request(Request::Send {
        chat: B.into(),
        text: "Hello from A".into(),
        quote: None,
    });
    let sent = a.message("Hello from A");
    assert_eq!(sent.delivery, Delivery::Pending);
    a.delivery(&sent.remote_id, Delivery::Sent);
    let got = b.message("Hello from A");
    assert_eq!(
        (got.chat.as_str(), got.sender_name.as_str()),
        (A, "Ada Mock")
    );
    a.delivery(&sent.remote_id, Delivery::Delivered);
    b.request(Request::MarkRead(A.into()));
    a.delivery(&sent.remote_id, Delivery::Read);
    b.request(Request::Send {
        chat: A.into(),
        text: "رد من B 👍".into(),
        quote: Some(got.remote_id.clone()),
    });
    let reply = a.message("رد من B 👍");
    assert_eq!(reply.quote.as_deref(), Some(sent.remote_id.as_str()));
}

#[test]
fn restart_restores_history_and_resumes_session() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    a.request(Request::Send {
        chat: B.into(),
        text: "before restart".into(),
        quote: None,
    });
    let sent = a.message("before restart");
    a.delivery(&sent.remote_id, Delivery::Delivered);
    a.stop();

    let a = start(da.path(), "a", &s);
    let history = a.wait("history", |u| match u {
        Update::History { chat, messages, .. } if chat == B => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].delivery, Delivery::Delivered);
    let early = a.drain(Duration::from_millis(400));
    assert!(
        early
            .iter()
            .any(|u| matches!(u, Update::Status(Status::Online { .. }))),
        "the saved session resumes"
    );
    assert!(
        !early
            .iter()
            .any(|u| matches!(u, Update::Status(Status::Pairing(_)))),
        "no pairing after restart"
    );
}

#[test]
fn reconnect_and_duplicate_delivery_create_no_duplicates() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    s.inject(Fault::DuplicateNextDelivery);
    a.request(Request::Send {
        chat: B.into(),
        text: "once".into(),
        quote: None,
    });
    b.message("once");
    assert_eq!(
        count(&b.drain(Duration::from_millis(200)), "once"),
        0,
        "the repeat was stored once"
    );

    // B drops off. A sends a burst, then B reconnects on its own.
    s.disconnect(B);
    b.wait("offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    for i in 0..3 {
        a.request(Request::Send {
            chat: B.into(),
            text: format!("burst {i}"),
            quote: None,
        });
    }
    b.online();
    let after = b.drain(Duration::from_millis(400));
    for i in 0..3 {
        assert_eq!(count(&after, &format!("burst {i}")), 1);
    }
    let order: Vec<_> = after
        .iter()
        .filter_map(|u| match u {
            Update::Message(m) => Some(m.text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["burst 0", "burst 1", "burst 2"], "order holds");
}

#[test]
fn offline_queue_and_restart_mid_send() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);

    // No network: the message waits as pending.
    s.set_reachable(A, false);
    a.wait("offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    a.request(Request::Send {
        chat: B.into(),
        text: "queued".into(),
        quote: None,
    });
    let queued = a.message("queued");
    assert_eq!(queued.delivery, Delivery::Pending);
    assert!(
        a.drain(Duration::from_millis(150))
            .iter()
            .all(|u| !matches!(u, Update::Changed(_)))
    );
    s.set_reachable(A, true);
    a.delivery(&queued.remote_id, Delivery::Sent);
    b.message("queued");

    // B is offline, so no delivery receipt can arrive. The server takes the
    // message but the ack is lost, then A quits.
    s.set_reachable(B, false);
    b.wait("B offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    s.inject(Fault::DropNextAck);
    a.request(Request::Send {
        chat: B.into(),
        text: "mid-send".into(),
        quote: None,
    });
    let mid = a.message("mid-send");
    std::thread::sleep(Duration::from_millis(100));
    a.stop();

    // After restart, A resends the same ID. The server acks it again and
    // keeps one copy for B.
    let a = start(da.path(), "a", &s);
    let pending = a.wait("history", |u| match u {
        Update::History { chat, messages, .. } if chat == B => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(pending.last().unwrap().delivery, Delivery::Pending);
    a.delivery(&mid.remote_id, Delivery::Sent);
    s.set_reachable(B, true);
    b.message("mid-send");
    a.delivery(&mid.remote_id, Delivery::Delivered);
    assert_eq!(s.deliveries(&mid.remote_id), 1);
    assert_eq!(count(&b.drain(Duration::from_millis(200)), "mid-send"), 0);
}

#[test]
fn refused_send_can_be_retried() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    s.inject(Fault::FailNextSend);
    a.request(Request::Send {
        chat: B.into(),
        text: "try again".into(),
        quote: None,
    });
    let m = a.message("try again");
    let failed = a.delivery(&m.remote_id, Delivery::Failed);
    a.request(Request::Retry(failed.id));
    a.delivery(&m.remote_id, Delivery::Sent);
    b.message("try again");
}

#[test]
fn logout_clears_the_session() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let mut a = start(da.path(), "a", &s);
    a.pair(&s, A);
    s.revoke(A);
    a.wait("logged out", |u| {
        matches!(u, Update::Status(Status::LoggedOut)).then_some(())
    });
    a.stop();
    let a = start(da.path(), "a", &s);
    a.wait("pairing", |u| {
        matches!(u, Update::Status(Status::Pairing(_))).then_some(())
    });
}
