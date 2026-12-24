//! Presence, typing and read receipt switches against Sup's in-process mock
//! server: subscription pacing, the off-by-default typing and online
//! states, and receipts that stop when switched off. Synthetic data only.
//! These are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use sup_engine::{Activity, Config, Engine, Request, Status, Update, keys};
use sup_protocol::mock::MockServer;
use sup_store::Unprotected;

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";
const C: &str = "mock-c@s.whatsapp.net";
const D: &str = "mock-d@s.whatsapp.net";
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
    s.register(D, "Di Mock");
    s.group(G, "Mock group", &[A, B, C]);
    s
}

fn start(root: &Path, server: &MockServer, tweak: impl FnOnce(&mut Config)) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "alpha", Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.read_delay = Duration::from_millis(20);
    config.presence_gap = Duration::from_millis(300);
    config.typing_gap = Duration::from_millis(100);
    config.typing_renew = Duration::from_millis(400);
    config.online_gap = Duration::from_millis(200);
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
        self.online();
    }

    fn online(&self) {
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    fn save(&self, key: &str, value: &str) {
        self.request(Request::SaveState {
            key: key.into(),
            value: Some(value.into()),
        });
    }
}

fn settle(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn subscribed(server: &MockServer) -> Vec<String> {
    server
        .subscriptions()
        .into_iter()
        .filter(|(me, _)| me == A)
        .map(|(_, who)| who)
        .collect()
}

#[test]
fn opening_chats_subscribes_once_paced_and_never_in_bulk() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    server.set_presence(B, false, Some(1_700_000_000_000));
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);

    // Opening a one-to-one chat subscribes to that person and shows their
    // last seen time.
    c.request(Request::Watch(Some(B.into())));
    let seen = c.wait("presence", |u| match u {
        Update::Presence {
            jid,
            online,
            last_seen,
        } if jid == B => Some((*online, *last_seen)),
        _ => None,
    });
    assert_eq!(seen, (false, Some(1_700_000_000_000)));
    assert_eq!(subscribed(&server), vec![B]);

    // A group, no chat and the same person again within the refresh time
    // subscribe to nobody.
    c.request(Request::Watch(Some(G.into())));
    c.request(Request::Watch(None));
    c.request(Request::Watch(Some(B.into())));
    settle(400);
    assert_eq!(subscribed(&server), vec![B]);

    // Flipping through chats inside the gap subscribes only to the last.
    let flip = Instant::now();
    c.request(Request::Watch(Some(C.into())));
    c.request(Request::Watch(Some(D.into())));
    settle(50);
    c.request(Request::Watch(Some(C.into())));
    settle(50);
    c.request(Request::Watch(Some(D.into())));
    settle(700);
    let after = subscribed(&server);
    assert!(after.len() <= 3, "never one per chat: {after:?}");
    assert_eq!(after.last().map(String::as_str), Some(D));
    assert!(flip.elapsed() >= Duration::from_millis(100));

    // A presence change reaches the open chat while subscribed.
    server.set_presence(D, true, None);
    c.wait("online", |u| {
        matches!(u, Update::Presence { jid, online: true, .. } if jid == D).then_some(())
    });

    // Reconnecting subscribes again to the chat on screen only.
    let before = subscribed(&server).len();
    c.request(Request::Disconnect);
    c.online();
    settle(400);
    let again = subscribed(&server);
    assert_eq!(again.len(), before + 1, "{again:?}");
    assert_eq!(again.last().map(String::as_str), Some(D));
}

#[test]
fn subscriptions_keep_a_minimum_gap() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |cfg| {
        cfg.presence_gap = Duration::from_millis(600);
    });
    c.pair(&server);
    c.request(Request::Watch(Some(B.into())));
    settle(100);
    c.request(Request::Watch(Some(C.into())));
    settle(200);
    // C waits for the gap after B.
    assert_eq!(subscribed(&server), vec![B]);
    settle(600);
    assert_eq!(subscribed(&server), vec![B, C]);
}

#[test]
fn the_presence_switch_stops_subscriptions_and_hides_typing() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    c.save(keys::PRESENCE, "off");
    c.request(Request::Watch(Some(B.into())));
    server.chat_state_as(B, A, Activity::Typing);
    settle(400);
    assert!(subscribed(&server).is_empty());
    assert!(
        c.find(Duration::from_millis(200), |u| matches!(
            u,
            Update::Typing { .. }
        )
        .then_some(()))
            .is_none()
    );
    // On again: the open chat subscribes and typing shows, named.
    c.save(keys::PRESENCE, "on");
    settle(100);
    assert_eq!(subscribed(&server), vec![B]);
    server.chat_state_as(B, G, Activity::Typing);
    let typing = c.wait("typing", |u| match u {
        Update::Typing {
            chat,
            name,
            activity,
            ..
        } => Some((chat.clone(), name.clone(), *activity)),
        _ => None,
    });
    assert_eq!(
        typing,
        (G.to_string(), "Bo Mock".to_string(), Activity::Typing)
    );
}

#[test]
fn typing_is_off_by_default_and_paced_when_on() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    // Long enough that a slow machine finishes the burst below well inside
    // it.
    let renew = Duration::from_secs(2);
    let c = start(root.path(), &server, |cfg| cfg.typing_renew = renew);
    c.pair(&server);
    let mine = |server: &MockServer| -> Vec<(String, Activity)> {
        server
            .chat_states()
            .into_iter()
            .filter(|(me, ..)| me == A)
            .map(|(_, chat, a)| (chat, a))
            .collect()
    };

    // Off by default: nothing leaves.
    for _ in 0..3 {
        c.request(Request::Typing {
            chat: B.into(),
            activity: Activity::Typing,
        });
    }
    c.request(Request::Typing {
        chat: B.into(),
        activity: Activity::Idle,
    });
    settle(300);
    assert!(mine(&server).is_empty());

    // On: one "typing", repeated only after the renewal time, then one
    // "paused".
    c.save(keys::SEND_TYPING, "on");
    for _ in 0..5 {
        c.request(Request::Typing {
            chat: B.into(),
            activity: Activity::Typing,
        });
        settle(20);
    }
    settle(150);
    assert_eq!(mine(&server), vec![(B.into(), Activity::Typing)]);
    std::thread::sleep(renew);
    c.request(Request::Typing {
        chat: B.into(),
        activity: Activity::Typing,
    });
    settle(150);
    assert_eq!(mine(&server).len(), 2, "renewed after the renewal time");
    c.request(Request::Typing {
        chat: B.into(),
        activity: Activity::Idle,
    });
    c.request(Request::Typing {
        chat: B.into(),
        activity: Activity::Idle,
    });
    settle(250);
    assert_eq!(mine(&server).last(), Some(&(B.to_string(), Activity::Idle)));
    assert_eq!(mine(&server).len(), 3, "one paused");

    // The other side sees it.
    let other = start(&root.path().join("b"), &server, |_| {});
    let code = other.wait("code", |u| match u {
        Update::Status(Status::Pairing(c)) => Some(c.clone()),
        _ => None,
    });
    assert!(server.scan(&code, B));
    other.online();
    c.request(Request::Typing {
        chat: B.into(),
        activity: Activity::Typing,
    });
    other.wait("typing from A", |u| {
        matches!(u, Update::Typing { chat, activity: Activity::Typing, .. } if chat == A)
            .then_some(())
    });

    // A message ends typing without a "paused".
    let count = mine(&server).len();
    c.request(Request::Send {
        chat: B.into(),
        text: "hi".into(),
        quote: None,
    });
    settle(150);
    c.request(Request::Typing {
        chat: B.into(),
        activity: Activity::Idle,
    });
    settle(200);
    assert_eq!(mine(&server).len(), count);

    // Turning the switch off clears a "typing" the other side still shows.
    c.request(Request::Typing {
        chat: B.into(),
        activity: Activity::Typing,
    });
    settle(150);
    c.save(keys::SEND_TYPING, "off");
    settle(200);
    assert_eq!(mine(&server).last(), Some(&(B.to_string(), Activity::Idle)));
}

#[test]
fn sup_appears_online_only_when_allowed_and_focused() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    let mine = |server: &MockServer| -> Vec<bool> {
        server
            .presence_sets()
            .into_iter()
            .filter(|(me, _)| me == A)
            .map(|(_, on)| on)
            .collect()
    };
    // Off by default, focused or not.
    c.request(Request::Focus(true));
    c.request(Request::Focus(false));
    settle(200);
    assert!(mine(&server).is_empty());

    c.save(keys::APPEAR_ONLINE, "on");
    c.request(Request::Focus(true));
    settle(100);
    assert_eq!(mine(&server), vec![true]);
    // Quick focus changes wait for the gap; only the last state goes out.
    c.request(Request::Focus(false));
    c.request(Request::Focus(true));
    c.request(Request::Focus(false));
    settle(400);
    assert_eq!(mine(&server), vec![true, false]);
    // Turning the switch off while online says offline once.
    c.request(Request::Focus(true));
    settle(300);
    c.save(keys::APPEAR_ONLINE, "off");
    settle(300);
    assert_eq!(mine(&server), vec![true, false, true, false]);
}

#[test]
fn receipts_stop_when_switched_off_and_the_switch_survives_a_restart() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    {
        let c = start(root.path(), &server, |_| {});
        c.pair(&server);
        server.send_as(B, A, "one", None);
        c.wait("message", |u| matches!(u, Update::Message(_)).then_some(()));
        c.request(Request::MarkRead(B.into()));
        settle(200);
        assert_eq!(server.read_commands(), 1);
        c.save(keys::READ_RECEIPTS, "off");
        server.send_as(B, A, "two", None);
        c.wait("message", |u| matches!(u, Update::Message(_)).then_some(()));
        c.request(Request::MarkRead(B.into()));
        settle(200);
        assert_eq!(server.read_commands(), 1, "no receipt with the switch off");
    }
    // The saved switch applies before any request after a restart.
    let c = start(root.path(), &server, |_| {});
    c.online();
    server.send_as(B, A, "three", None);
    c.wait("message", |u| matches!(u, Update::Message(_)).then_some(()));
    c.request(Request::MarkRead(B.into()));
    settle(200);
    assert_eq!(server.read_commands(), 1);
    // The chat still counts as read here.
    c.request(Request::ChangeChats {
        chats: vec![],
        change: sup_protocol::ChatChange::Pin(false),
    });
    let unread = c.wait("chats", |u| match u {
        Update::Chats(list) => list.iter().find(|r| r.jid == B).map(|r| r.unread),
        _ => None,
    });
    assert_eq!(unread, 0);
}
