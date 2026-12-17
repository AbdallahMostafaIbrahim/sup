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
    start_with(root, account, server, |_| {})
}

fn start_with(
    root: &Path,
    account: &str,
    server: &MockServer,
    tweak: impl FnOnce(&mut Config),
) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), account, Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.max_backoff = Duration::from_millis(120);
    config.send_gap = Duration::ZERO;
    config.read_delay = Duration::from_millis(20);
    tweak(&mut config);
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

use std::sync::atomic::{AtomicI64, Ordering};
use sup_protocol::Incoming;

fn clock(at: i64) -> (Arc<AtomicI64>, sup_engine::Clock) {
    let now = Arc::new(AtomicI64::new(at));
    let read = now.clone();
    (now, Arc::new(move || read.load(Ordering::SeqCst)))
}

#[test]
fn history_contacts_and_groups_sync_once_in_time_order() {
    let s = server();
    s.group("mock-g@g.us", "Mock group", &[B, A]);
    let old = |i: i64, ts: i64| Incoming {
        id: format!("h{i}"),
        chat: B.into(),
        sender: B.into(),
        text: format!("history {i}"),
        ts,
        ..Default::default()
    };
    // Out of order, with one message repeated across pages.
    let seeded = vec![
        old(3, 3_000),
        old(1, 1_000),
        old(2, 2_000),
        old(4, 4_000),
        old(2, 2_000),
    ];
    s.seed_history(A, seeded, 2);
    let da = tempfile::tempdir().unwrap();
    let a = start(da.path(), "a", &s);
    a.pair(&s, A);
    let updates = a.drain(Duration::from_millis(400));
    let synced: Vec<StoredMessage> = updates
        .iter()
        .filter_map(|u| match u {
            Update::History { chat, messages, .. } if chat == B => Some(messages.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    // Each page re-sends the chat's newest page; the UI keeps one row per
    // archive ID, so count unique IDs.
    let unique: std::collections::BTreeMap<i64, &StoredMessage> =
        synced.iter().map(|m| (m.id, m)).collect();
    let mut texts: Vec<_> = unique.values().map(|m| m.text.clone()).collect();
    texts.sort();
    assert_eq!(
        texts,
        ["history 1", "history 2", "history 3", "history 4"],
        "stored once each"
    );
    assert!(
        synced.iter().all(|m| m.sender_name == "Bo Mock"),
        "names come from contacts"
    );
    let members = updates.iter().find_map(|u| match u {
        Update::Members { chat, members } if chat == "mock-g@g.us" => Some(members.clone()),
        _ => None,
    });
    let members = members.expect("group members");
    assert_eq!(
        (members[0].name.as_str(), members[0].role.as_str()),
        ("Bo Mock", "admin")
    );
    let named = updates.iter().rev().find_map(|u| match u {
        Update::Chats(c) => c.iter().find(|c| c.jid == B).map(|c| c.name.clone()),
        _ => None,
    });
    assert_eq!(named.as_deref(), Some("Bo Mock"));

    // After a restart the cached page comes back in time order.
    let mut a = a;
    a.stop();
    let a = start(da.path(), "a", &s);
    let page = a.wait("cached history", |u| match u {
        Update::History { chat, messages, .. } if chat == B => Some(messages.clone()),
        _ => None,
    });
    let order: Vec<_> = page.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(order, ["history 1", "history 2", "history 3", "history 4"]);
}

#[test]
fn revokes_and_disappearing_messages_leave_the_archive() {
    let s = server();
    let (now, read) = clock(10_000);
    s.seed_history(
        A,
        vec![Incoming {
            id: "timed".into(),
            chat: B.into(),
            sender: B.into(),
            text: "disappearing".into(),
            ts: 9_000,
            expires_at: Some(12_000),
            ..Default::default()
        }],
        10,
    );
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start_with(da.path(), "a", &s, |c| {
        c.clock = read;
        c.sweep = Duration::from_millis(40);
    });
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    b.request(Request::Send {
        chat: A.into(),
        text: "take this back".into(),
        quote: None,
    });
    let got = a.message("take this back");
    s.revoke_message(B, A, &got.remote_id);
    let gone = a.wait("revoked", |u| match u {
        Update::Changed(m) if m.id == got.id && m.deleted => Some(m.clone()),
        _ => None,
    });
    assert!(gone.text.is_empty());
    now.store(12_000, Ordering::SeqCst);
    a.wait("expired", |u| {
        matches!(u, Update::Removed { chat, .. } if chat == B).then_some(())
    });
}

#[test]
fn day_old_queue_waits_for_confirmation() {
    let s = server();
    let (now, read) = clock(1_000_000);
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start_with(da.path(), "a", &s, |c| c.clock = read.clone());
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    s.set_reachable(A, false);
    a.wait("offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    a.request(Request::Send {
        chat: B.into(),
        text: "old one".into(),
        quote: None,
    });
    a.request(Request::Send {
        chat: B.into(),
        text: "old two".into(),
        quote: None,
    });
    let one = a.message("old one");
    let two = a.message("old two");
    a.stop();

    now.store(
        1_000_000 + sup_engine::STALE_AFTER_MS + 60_000,
        Ordering::SeqCst,
    );
    s.set_reachable(A, true);
    let a = start_with(da.path(), "a", &s, |c| c.clock = read.clone());
    let held = a.wait("held", |u| match u {
        Update::Stale(list) => Some(list.clone()),
        _ => None,
    });
    assert_eq!(held.len(), 2);
    assert_eq!(
        s.deliveries(&one.remote_id),
        0,
        "nothing goes out without confirmation"
    );
    a.request(Request::ConfirmStale {
        ids: vec![one.id],
        send: true,
    });
    a.delivery(&one.remote_id, Delivery::Sent);
    b.message("old one");
    a.request(Request::ConfirmStale {
        ids: vec![two.id],
        send: false,
    });
    a.wait("discarded", |u| {
        matches!(u, Update::Removed { id, .. } if *id == two.id).then_some(())
    });
    assert_eq!(s.deliveries(&two.remote_id), 0);
}

#[test]
fn queued_messages_can_change_or_be_withdrawn() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    s.set_reachable(A, false);
    a.wait("offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    a.request(Request::Send {
        chat: B.into(),
        text: "typo heer".into(),
        quote: None,
    });
    a.request(Request::Send {
        chat: B.into(),
        text: "never mind".into(),
        quote: None,
    });
    let typo = a.message("typo heer");
    let gone = a.message("never mind");
    a.request(Request::EditPending {
        id: typo.id,
        text: "typo here".into(),
    });
    a.wait("edited", |u| {
        matches!(u, Update::Changed(m) if m.text == "typo here").then_some(())
    });
    a.request(Request::Cancel(gone.id));
    a.wait("withdrawn", |u| {
        matches!(u, Update::Removed { id, .. } if *id == gone.id).then_some(())
    });
    s.set_reachable(A, true);
    a.delivery(&typo.remote_id, Delivery::Sent);
    b.message("typo here");
    assert_eq!(count(&b.drain(Duration::from_millis(200)), "never mind"), 0);
    a.request(Request::Cancel(typo.id));
    a.wait("refused", |u| {
        matches!(u, Update::Error(e) if e.contains("already went")).then_some(())
    });
}

#[test]
fn saved_state_returns_after_restart() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let mut a = start(da.path(), "a", &s);
    a.request(Request::SaveState {
        key: "draft:x".into(),
        value: Some("half a thought".into()),
    });
    a.request(Request::SaveState {
        key: "selected".into(),
        value: Some(B.into()),
    });
    std::thread::sleep(Duration::from_millis(100));
    a.stop();
    let a = start(da.path(), "a", &s);
    let state = a.wait("state", |u| match u {
        Update::State(s) => Some(s.clone()),
        _ => None,
    });
    assert!(state.contains(&("draft:x".to_string(), "half a thought".to_string())));
    assert!(state.contains(&("selected".to_string(), B.to_string())));
}

#[test]
fn search_runs_in_the_engine() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start(da.path(), "a", &s);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    b.request(Request::Send {
        chat: A.into(),
        text: "اشتريت الكتاب".into(),
        quote: None,
    });
    let first = a.message("اشتريت الكتاب");
    let filter = sup_core::query::Query::parse("كتاب").filter(0);
    a.request(Request::Search {
        filter: filter.clone(),
        before: None,
        limit: 20,
    });
    let found = a.wait("results", |u| match u {
        Update::Results {
            filter: f,
            messages,
            ..
        } if *f == filter => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(found.len(), 1);
    // Filters travel with the request.
    let mine = sup_core::query::Query::parse("from:me كتاب").filter(0);
    a.request(Request::Search {
        filter: mine.clone(),
        before: None,
        limit: 20,
    });
    let found = a.wait("filtered results", |u| match u {
        Update::Results {
            filter: f,
            messages,
            ..
        } if *f == mine => Some(messages.clone()),
        _ => None,
    });
    assert!(found.is_empty(), "the message came from B");

    // Loading back to a hit brings everything from it up to `before`.
    for text in ["second", "third"] {
        b.request(Request::Send {
            chat: A.into(),
            text: text.into(),
            quote: None,
        });
    }
    a.message("second");
    let third = a.message("third");
    a.request(Request::LoadRange {
        chat: B.into(),
        from: first.id,
        before: Some(third.id),
    });
    let page = a.wait("history through the hit", |u| match u {
        Update::History {
            messages,
            older: true,
            ..
        } => Some(messages.clone()),
        _ => None,
    });
    let texts: Vec<_> = page.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["اشتريت الكتاب", "second"]);
}

#[test]
fn reactions_edits_and_deletes_travel_both_ways() {
    let s = server();
    let (now, read) = clock(sup_protocol::now_ms());
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start_with(da.path(), "a", &s, |c| c.clock = read.clone());
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    a.request(Request::Send {
        chat: B.into(),
        text: "draft wording".into(),
        quote: None,
    });
    let mine = a.message("draft wording");
    a.delivery(&mine.remote_id, Delivery::Sent);
    let theirs = b.message("draft wording");

    b.request(Request::React {
        id: theirs.id,
        emoji: "🔥".into(),
    });
    let reacted = a.wait("reaction", |u| match u {
        Update::Changed(m) if m.id == mine.id && !m.reactions.is_empty() => Some(m.clone()),
        _ => None,
    });
    assert_eq!(
        (
            reacted.reactions[0].emoji.as_str(),
            reacted.reactions[0].sender_name.as_str()
        ),
        ("🔥", "Bo Mock")
    );
    b.request(Request::React {
        id: theirs.id,
        emoji: String::new(),
    });
    a.wait("reaction removed", |u| {
        matches!(u, Update::Changed(m) if m.id == mine.id && m.reactions.is_empty()).then_some(())
    });

    a.request(Request::Edit {
        id: mine.id,
        text: "final wording".into(),
    });
    b.wait("edit arrives", |u| matches!(u, Update::Changed(m) if m.id == theirs.id && m.edited && m.text == "final wording").then_some(()));
    b.request(Request::Edit {
        id: theirs.id,
        text: "not mine".into(),
    });
    b.wait("refused", |u| {
        matches!(u, Update::Error(e) if e.contains("own messages")).then_some(())
    });

    now.fetch_add(sup_engine::EDIT_WINDOW_MS + 1, Ordering::SeqCst);
    a.request(Request::Edit {
        id: mine.id,
        text: "too late".into(),
    });
    a.wait("window closed", |u| {
        matches!(u, Update::Error(e) if e.contains("15 minutes")).then_some(())
    });

    a.request(Request::Delete {
        id: mine.id,
        everyone: true,
    });
    b.wait("deleted for everyone", |u| {
        matches!(u, Update::Changed(m) if m.id == theirs.id && m.deleted).then_some(())
    });
    b.request(Request::Delete {
        id: theirs.id,
        everyone: false,
    });
    b.wait("deleted here", |u| {
        matches!(u, Update::Removed { id, .. } if *id == theirs.id).then_some(())
    });
}

#[test]
fn a_blocked_session_stops_reconnecting() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let a = start(da.path(), "a", &s);
    a.pair(&s, A);
    s.block(A, "Temporary ban");
    a.wait("blocked", |u| {
        matches!(u, Update::Status(Status::Blocked(r)) if r == "Temporary ban").then_some(())
    });
    let after = a.drain(Duration::from_millis(400));
    assert!(
        !after
            .iter()
            .any(|u| matches!(u, Update::Status(Status::Connecting))),
        "no automatic reconnect after a block"
    );
    assert!(!s.is_online(A));
    a.request(Request::Connect);
    a.online();
}

#[test]
fn sessions_that_die_after_login_stop_reconnecting() {
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let a = start_with(da.path(), "a", &s, |c| {
        c.short_limit = 3;
        c.stable_after = Duration::from_secs(60);
    });
    a.pair(&s, A);
    for _ in 0..2 {
        s.disconnect(A);
        a.wait("offline", |u| {
            matches!(u, Update::Status(Status::Offline)).then_some(())
        });
        a.online();
    }
    s.disconnect(A);
    a.wait("stopped", |u| {
        matches!(u, Update::Status(Status::Blocked(r)) if r.contains("kept dropping")).then_some(())
    });
    let after = a.drain(Duration::from_millis(400));
    assert!(
        !after
            .iter()
            .any(|u| matches!(u, Update::Status(Status::Connecting)))
    );
}

#[test]
fn a_locked_engine_refuses_outbound_until_unlocked() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start_with(da.path(), "a", &s, |c| c.locked = true);
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    a.request(Request::Send {
        chat: B.into(),
        text: "too early".into(),
        quote: None,
    });
    a.wait("refused", |u| {
        matches!(u, Update::Error(e) if e.contains("Sending is off")).then_some(())
    });
    b.request(Request::Send {
        chat: A.into(),
        text: "hello A".into(),
        quote: None,
    });
    let got = a.message("hello A");
    a.request(Request::React {
        id: got.id,
        emoji: "👍".into(),
    });
    a.wait("reaction refused", |u| {
        matches!(u, Update::Error(e) if e.contains("Sending is off")).then_some(())
    });
    a.request(Request::MarkRead(B.into()));
    b.wait("reading still works", |u| {
        matches!(u, Update::Changed(m) if m.delivery == Delivery::Read).then_some(())
    });
    a.request(Request::Unlock);
    a.request(Request::Send {
        chat: B.into(),
        text: "now allowed".into(),
        quote: None,
    });
    b.message("now allowed");
}

#[test]
fn read_receipts_for_a_burst_go_together() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start_with(da.path(), "a", &s, |c| {
        c.read_delay = Duration::from_millis(200)
    });
    let b = start(db.path(), "b", &s);
    a.pair(&s, A);
    b.pair(&s, B);
    for i in 0..5 {
        b.request(Request::Send {
            chat: A.into(),
            text: format!("burst {i}"),
            quote: None,
        });
    }
    for i in 0..5 {
        a.message(&format!("burst {i}"));
        a.request(Request::MarkRead(B.into()));
    }
    let reads = b
        .drain(Duration::from_millis(600))
        .iter()
        .filter(|u| matches!(u, Update::Changed(m) if m.delivery == Delivery::Read))
        .count();
    assert_eq!(reads, 5, "every message is read");
    assert_eq!(s.read_commands(), 1, "one receipt command for the burst");
}

/// Scrolling past the archive asks the phone for older messages, once per
/// gap, and the phone's page lands above what the UI shows.
#[test]
fn older_history_comes_from_the_phone_when_the_archive_runs_out() {
    let s = server();
    let msg = |i: i64, ts: i64| Incoming {
        id: format!("p{i}"),
        chat: B.into(),
        sender: B.into(),
        text: format!("phone {i}"),
        ts,
        ..Default::default()
    };
    s.seed_history(A, vec![msg(10, 10_000), msg(11, 11_000)], 10);
    s.seed_phone_history(A, (1..=9).map(|i| msg(i, i * 1_000)).collect());
    let da = tempfile::tempdir().unwrap();
    let a = start(da.path(), "a", &s);
    a.pair(&s, A);
    let updates = a.drain(Duration::from_millis(300));
    let oldest = updates
        .iter()
        .filter_map(|u| match u {
            Update::History { chat, messages, .. } if chat == B => messages.first().map(|m| m.id),
            _ => None,
        })
        .min()
        .unwrap();
    a.request(Request::LoadOlder {
        chat: B.into(),
        before: oldest,
    });
    let updates = a.drain(Duration::from_millis(400));
    assert!(
        updates
            .iter()
            .any(|u| matches!(u, Update::AskedPhone { chat } if chat == B))
    );
    let older: Vec<String> = updates
        .iter()
        .filter_map(|u| match u {
            Update::History {
                chat,
                messages,
                older: true,
            } if chat == B && !messages.is_empty() => Some(messages.clone()),
            _ => None,
        })
        .flatten()
        .map(|m| m.remote_id)
        .collect();
    assert_eq!(older.len(), 9, "the phone's page goes above");
    assert_eq!(older.first().map(String::as_str), Some("p1"));
    assert_eq!(s.older_requests(), 1);
    // Asking again right away waits for the gap.
    a.request(Request::LoadOlder {
        chat: B.into(),
        before: oldest,
    });
    a.drain(Duration::from_millis(200));
    assert_eq!(s.older_requests(), 1);
}

#[test]
fn an_empty_phone_page_finishes_the_request_for_that_chat() {
    let server = server();
    server.seed_history(
        A,
        vec![Incoming {
            id: "only".into(),
            chat: B.into(),
            sender: B.into(),
            text: "hello".into(),
            ts: 1000,
            ..Default::default()
        }],
        10,
    );
    let root = tempfile::tempdir().unwrap();
    let client = start(root.path(), "a", &server);
    client.pair(&server, A);
    let before = client.wait("first page", |u| match u {
        Update::History { chat, messages, .. } if chat == B => messages.first().map(|m| m.id),
        _ => None,
    });
    client.request(Request::LoadOlder {
        chat: B.into(),
        before,
    });
    client.wait("phone request", |u| {
        matches!(u, Update::AskedPhone { chat } if chat == B).then_some(())
    });
    client.wait("phone reply", |u| matches!(u, Update::History { chat, messages, older: true } if chat == B && messages.is_empty()).then_some(()));
}

/// Re-syncing asks the phone once a session; the repeated history fills in
/// rows without duplicating them.
#[test]
fn history_resyncs_once_a_session() {
    let s = server();
    let msg = Incoming {
        id: "h1".into(),
        chat: B.into(),
        sender: B.into(),
        text: "hello".into(),
        ts: 1_000,
        ..Default::default()
    };
    s.seed_history(A, vec![msg], 10);
    let da = tempfile::tempdir().unwrap();
    let a = start(da.path(), "a", &s);
    a.pair(&s, A);
    a.drain(Duration::from_millis(300));
    a.request(Request::ResyncHistory);
    a.request(Request::ResyncHistory);
    let updates = a.drain(Duration::from_millis(300));
    assert_eq!(s.resyncs(), 1);
    let notes: Vec<&String> = updates
        .iter()
        .filter_map(|u| match u {
            Update::Error(e) => Some(e),
            _ => None,
        })
        .collect();
    assert!(notes[0].starts_with("Asked your phone"));
    assert!(notes[1].starts_with("History was already requested"));
}
