//! Profile picture checks against Sup's in-process mock server: the cache,
//! once-a-day lookups, pacing and rate limits. Synthetic data only. These
//! are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::mock::{Fault, MockServer};
use sup_store::Unprotected;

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
    s.seed_picture(B, "pic-b1", vec![1, 2, 3]);
    s.seed_picture(G, "pic-g1", vec![9, 9]);
    s
}

fn start(root: &Path, server: &MockServer, tweak: impl FnOnce(&mut Config)) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "alpha", Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.picture_gap = Duration::from_millis(10);
    tweak(&mut config);
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client { engine, updates }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.request(r));
    }

    /// Updates until `pick` matches, or `None` after `within`.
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
        self.find(Duration::from_secs(30), pick)
            .unwrap_or_else(|| panic!("timed out waiting for {what}"))
    }

    fn pair(&self, server: &MockServer) {
        let code = self.wait("pairing code", |u| match u {
            Update::Status(Status::Pairing(c)) => Some(c.clone()),
            _ => None,
        });
        assert!(server.scan(&code, A));
        self.online();
    }

    fn online(&self) {
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    fn picture(&self, jid: &str) -> Vec<u8> {
        self.wait("a picture", |u| match u {
            Update::Pictures(list) => list.iter().find(|(j, _)| j == jid).map(|(_, b)| b.clone()),
            _ => None,
        })
    }
}

fn wait_for_lookups(server: &MockServer, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while server.picture_lookups().len() < count {
        assert!(
            Instant::now() < deadline,
            "expected {count} lookups, got {:?}",
            server.picture_lookups()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

// A fresh address after the ones under test marks the end of this batch.
// The engine starts each lookup only after processing the previous answer.
fn check_batch(c: &Client, server: &MockServer, jids: &[&str], marker: &str) {
    server.seed_picture(marker, marker, vec![42]);
    c.request(Request::Pictures(
        jids.iter()
            .copied()
            .chain([marker])
            .map(str::to_owned)
            .collect(),
    ));
    let pictures = c.wait("batch marker", |u| match u {
        Update::Pictures(list) => Some(list.clone()),
        _ => None,
    });
    assert_eq!(pictures, [(marker.to_owned(), vec![42])]);
}

#[test]
fn pictures_are_looked_up_once_and_cached_for_a_day() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    {
        let c = start(root.path(), &server, |_| {});
        c.pair(&server);
        c.request(Request::Pictures(vec![B.into(), G.into(), C.into()]));
        assert_eq!(c.picture(B), vec![1, 2, 3]);
        assert_eq!(c.picture(G), vec![9, 9]);
        // C has no picture. Wait for its lookup before queuing another batch.
        wait_for_lookups(&server, 3);
        assert_eq!(server.picture_lookups(), vec![B, G, C]);
        check_batch(&c, &server, &[B, C], "first@s.whatsapp.net");
        assert_eq!(
            server.picture_lookups(),
            vec![B, G, C, "first@s.whatsapp.net"]
        );
    }
    // After a restart the cache answers before any connection, and a
    // picture checked today is not looked up again.
    let c = start(root.path(), &server, |_| {});
    assert_eq!(c.picture(B), vec![1, 2, 3]);
    c.online();
    check_batch(&c, &server, &[B, G, C], "second@s.whatsapp.net");
    assert_eq!(
        server.picture_lookups(),
        vec![B, G, C, "first@s.whatsapp.net", "second@s.whatsapp.net"]
    );
}

#[test]
fn a_day_old_picture_is_checked_and_a_new_one_replaces_it() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    {
        let c = start(root.path(), &server, |_| {});
        c.pair(&server);
        c.request(Request::Pictures(vec![B.into()]));
        c.picture(B);
    }
    // Every picture counts as old now. B is unchanged: no new bytes.
    {
        let c = start(root.path(), &server, |cfg| cfg.picture_refresh = 0);
        c.picture(B);
        c.online();
        check_batch(&c, &server, &[B], G);
        assert_eq!(server.picture_lookups(), vec![B, B, G]);
    }
    // B changes the picture.
    server.seed_picture(B, "pic-b2", vec![4, 5]);
    {
        let c = start(root.path(), &server, |cfg| cfg.picture_refresh = 0);
        c.online();
        c.request(Request::Pictures(vec![B.into()]));
        assert_eq!(c.picture(B), vec![4, 5]);
    }
}

#[test]
fn lookups_are_paced_and_pause_on_a_rate_limit() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |cfg| {
        cfg.picture_gap = Duration::from_millis(400)
    });
    c.pair(&server);
    let start = Instant::now();
    c.request(Request::Pictures(vec![B.into(), G.into()]));
    c.picture(B);
    assert_eq!(c.picture(G), vec![9, 9]);
    assert!(start.elapsed() >= Duration::from_millis(400));

    // A rate limit stops lookups for minutes, not milliseconds.
    server.inject(Fault::SlowNextPicture);
    c.request(Request::Pictures(vec![
        C.into(),
        "mock-d@s.whatsapp.net".into(),
    ]));
    wait_for_lookups(&server, 3);
    // Observe two ordinary gaps after the rate limit. A new request
    // during either gap means the engine ignored the backoff.
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline && server.picture_lookups().len() == 3 {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(server.picture_lookups(), vec![B, G, C]);
}

#[test]
fn lookups_wait_for_a_connection() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    {
        let c = start(root.path(), &server, |_| {});
        c.pair(&server);
    }
    server.set_reachable(A, false);
    let c = start(root.path(), &server, |_| {});
    c.request(Request::Pictures(vec![B.into()]));
    c.wait("offline", |u| {
        matches!(u, Update::Status(Status::Offline)).then_some(())
    });
    assert!(server.picture_lookups().is_empty());
    server.set_reachable(A, true);
    assert_eq!(c.picture(B), vec![1, 2, 3]);
}
