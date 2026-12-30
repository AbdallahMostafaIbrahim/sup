//! Soak checks against Sup's in-process mock server: bursts of thousands
//! of messages, hours of idle time on a fast clock, and a network outage.
//! These are mock results, not live WhatsApp results.

use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use sup_core::Delivery;
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::{Event, Incoming, mock::Fault, mock::MockServer};
use sup_store::{AccountStore, StoredMessage, Unprotected};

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

    fn drain(&self, d: Duration) -> Vec<Update> {
        let mut out = vec![];
        let deadline = Instant::now() + d;
        while let Ok(u) = self
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            out.push(u);
        }
        out
    }

    /// Collect incoming message texts that start with `prefix` until
    /// `count` arrived or `limit` passed. Repeats stay in the list.
    fn collect(&self, prefix: &str, count: usize, limit: Duration) -> Vec<String> {
        let mut got = vec![];
        let deadline = Instant::now() + limit;
        while got.len() < count {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(Update::Message(m)) if m.text.starts_with(prefix) => got.push(m.text),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        // Anything late would be a repeat.
        for u in self.drain(Duration::from_millis(300)) {
            if let Update::Message(m) = u
                && m.text.starts_with(prefix)
            {
                got.push(m.text);
            }
        }
        got
    }

    fn stop(&mut self) {
        self.engine.take().unwrap().shutdown();
    }
}

/// Private bytes of this test process. Each nextest test runs in its own
/// process, so this measures the engine, the archive and the mock.
#[cfg(windows)]
fn private_bytes() -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_non_paged: usize,
        quota_non_paged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            cb: u32,
        ) -> i32;
    }
    let mut c = Counters {
        cb: size_of::<Counters>() as u32,
        ..Default::default()
    };
    // SAFETY: the struct matches PROCESS_MEMORY_COUNTERS_EX and lives for
    // the call; the pseudo handle needs no closing.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.private as u64
}

#[cfg(not(windows))]
fn private_bytes() -> u64 {
    0
}

/// B's phone sends `count` messages to A as fast as the server takes
/// them. Every 500th is delivered twice. A drops off at `cut` and comes
/// back on its own.
fn burst(s: &MockServer, a: &Client, round: usize, count: usize, cut: Option<usize>) {
    for i in 0..count {
        if i % 500 == 250 {
            s.inject(Fault::DuplicateNextDelivery);
        }
        if Some(i) == cut {
            s.disconnect(A);
        }
        s.send_as(B, A, &format!("r{round} m{i:05}"), None);
    }
    // Only a hang takes this long: a desktop needs about four seconds, a busy
    // CI machine over a minute.
    let got = a.collect(&format!("r{round} "), count, Duration::from_secs(240));
    let unique: HashSet<&String> = got.iter().collect();
    assert_eq!(unique.len(), count, "round {round}: every message arrived");
    assert_eq!(got.len(), count, "round {round}: none arrived twice");
    let mut sorted = got.clone();
    sorted.sort();
    assert_eq!(got, sorted, "round {round}: order holds");
}

#[test]
fn bursts_of_thousands_arrive_once_in_order_without_runaway_memory() {
    const ROUNDS: usize = 4;
    let s = server();
    let da = tempfile::tempdir().unwrap();
    let mut a = start_with(da.path(), "a", &s, |_| {});
    a.pair(&s, A);

    // A warm-up round fills caches before the first reading.
    burst(&s, &a, 0, 1_000, None);
    let mb = |b: u64| b as f64 / 1_048_576.0;
    let mut before = private_bytes();
    let base = before;
    let mut growth = vec![];
    for round in 1..=ROUNDS {
        let started = Instant::now();
        // The first round loses the connection halfway.
        burst(&s, &a, round, 5_000, (round == 1).then_some(2_500));
        let took = started.elapsed();
        let now = private_bytes();
        growth.push(now.saturating_sub(before));
        eprintln!(
            "Round {round}: 5,000 messages in {:.1} s, private bytes +{:.1} MB",
            took.as_secs_f64(),
            mb(now.saturating_sub(before))
        );
        before = now;
    }
    eprintln!("Private bytes {:.0} MB before the rounds", mb(base));
    // Measured: about 1 KB per message per round, part of it the mock
    // server's own record of each message. A copy of every message kept
    // in memory would cost several times that, and grow faster each round.
    for (i, g) in growth.iter().enumerate() {
        assert!(
            *g < 24 << 20,
            "round {} grew {:.1} MB: {growth:?}",
            i + 1,
            mb(*g)
        );
    }

    a.stop();
    let total = 1_000 + ROUNDS * 5_000;
    let store = AccountStore::open(da.path(), "a", &Unprotected).unwrap();
    let kept = store.archive.messages(B, None, total + 1_000).unwrap();
    let ids: HashSet<&str> = kept.iter().map(|m| m.remote_id.as_str()).collect();
    assert_eq!(kept.len(), total, "the archive holds each message once");
    assert_eq!(ids.len(), total);
}

#[test]
fn hours_of_idle_do_no_work_beyond_expiring_messages() {
    // One real second is one simulated hour.
    const SPEED: i64 = 3_600;
    const HOUR: i64 = 3_600_000;
    let s = server();
    let base = sup_protocol::now_ms();
    let began = Instant::now();
    let clock: sup_engine::Clock =
        Arc::new(move || base + began.elapsed().as_millis() as i64 * SPEED);
    let read = clock.clone();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start_with(da.path(), "a", &s, |c| {
        c.clock = clock;
        // The 30 s sweep, sped up like the clock.
        c.sweep = Duration::from_millis(8);
    });
    let b = start_with(db.path(), "b", &s, |_| {});
    a.pair(&s, A);
    b.pair(&s, B);
    let now = read();
    let timed = [(1, now + HOUR), (2, now + 2 * HOUR), (3, now + 4 * HOUR)];
    for (i, at) in timed.iter().copied().chain([(4, now + 48 * HOUR)]) {
        s.push(
            A,
            Event::Message(Incoming {
                id: format!("timed{i}"),
                chat: B.into(),
                sender: B.into(),
                text: format!("timed {i}"),
                ts: now,
                expires_at: Some(at),
                ..Default::default()
            }),
        );
    }
    let ids: Vec<i64> = (1..=4)
        .map(|i| a.message(&format!("timed {i}")).id)
        .collect();
    let _ = a.drain(Duration::from_millis(200));
    let reads = s.read_commands();
    let resyncs = s.resyncs();
    let pictures = s.picture_lookups().len();
    let subscriptions = s.subscriptions().len();

    // About five simulated hours with nothing to do.
    let mut removed = vec![];
    let mut other = vec![];
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Ok(u) = a
        .updates
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        match u {
            Update::Removed { id, .. } => removed.push((id, read())),
            u => other.push(u),
        }
    }
    let expected: Vec<i64> = ids[..3].to_vec();
    assert_eq!(
        removed.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        expected,
        "the three that expire go, in order, and the two-day one stays"
    );
    for ((id, at), (_, due)) in removed.iter().zip(timed) {
        assert!(*at >= due, "message {id} went early");
        // Half a real second, for a busy machine. The next message is a
        // simulated hour or more behind.
        assert!(
            *at - due < 30 * 60_000,
            "message {id} went {} simulated minutes late",
            (*at - due) / 60_000
        );
    }
    assert!(
        !other.iter().any(|u| matches!(
            u,
            Update::Status(_) | Update::Message(_) | Update::History { .. }
        )),
        "no reconnects, messages or history during idle: {other:?}"
    );
    assert!(other.len() <= 12, "little else happened: {other:?}");
    assert_eq!(s.read_commands(), reads, "no receipts while idle");
    assert_eq!(s.resyncs(), resyncs, "no history resync while idle");
    assert_eq!(s.picture_lookups().len(), pictures, "no picture lookups");
    assert_eq!(s.subscriptions().len(), subscriptions, "no presence work");

    // Still online after the idle hours.
    a.request(Request::Send {
        chat: B.into(),
        text: "after a quiet afternoon".into(),
        quote: None,
    });
    b.message("after a quiet afternoon");
}

#[test]
fn a_network_outage_backs_off_and_recovers_without_duplicates() {
    let s = server();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = start_with(da.path(), "a", &s, |_| {});
    let b = start_with(db.path(), "b", &s, |_| {});
    a.pair(&s, A);
    b.pair(&s, B);

    s.set_reachable(A, false);
    a.wait("offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    // Both sides keep writing during the outage.
    for i in 0..20 {
        a.request(Request::Send {
            chat: B.into(),
            text: format!("out {i:02}"),
            quote: None,
        });
    }
    for i in 0..50 {
        b.request(Request::Send {
            chat: A.into(),
            text: format!("in {i:02}"),
            quote: None,
        });
    }
    let during = a.drain(Duration::from_millis(1500));
    let attempts = during
        .iter()
        .filter(|u| matches!(u, Update::Status(Status::Connecting)))
        .count();
    // 30 ms doubling to 120 ms, plus up to a quarter: about a dozen tries
    // in 1.5 s. A retry storm would be hundreds; giving up would be one.
    assert!(
        (6..=20).contains(&attempts),
        "{attempts} reconnect attempts in 1.5 s"
    );
    let pending: Vec<String> = during
        .iter()
        .filter_map(|u| match u {
            Update::Message(m) if m.text.starts_with("out ") => {
                assert_eq!(m.delivery, Delivery::Pending);
                Some(m.remote_id.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(pending.len(), 20, "sends wait in the queue");

    s.set_reachable(A, true);
    let got = a.collect("in ", 50, Duration::from_secs(10));
    let expected: Vec<String> = (0..50).map(|i| format!("in {i:02}")).collect();
    assert_eq!(got, expected, "incoming arrive once, in order");
    let sent = b.collect("out ", 20, Duration::from_secs(10));
    let expected: Vec<String> = (0..20).map(|i| format!("out {i:02}")).collect();
    assert_eq!(sent, expected, "the queue goes out once, in order");
    for id in &pending {
        assert_eq!(s.deliveries(id), 1, "{id} delivered once");
    }
}
