//! Names, aliases and chat state, driven by a scripted connection that
//! plays protocol events. Synthetic data only.

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use sup_engine::{Config, Engine, Rename, Request, Update};
use sup_protocol::{ChatChange, Command, Connector, Contact, Event, Incoming, Link};
use sup_store::{StoredMessage, Unprotected, names::UNKNOWN};

const ME: &str = "15550009999@s.whatsapp.net";
const GROUP: &str = "120363000000000001@g.us";
const LID: &str = "100000000000001@lid";
const SAM: &str = "201001234567@s.whatsapp.net";
const MIRA: &str = "15550001111@s.whatsapp.net";

/// Plays events the test sends and records the commands the engine sends.
#[derive(Clone, Default)]
struct Scripted {
    events: Arc<Mutex<Option<tokio::sync::mpsc::Sender<Event>>>>,
    commands: Arc<Mutex<Vec<Command>>>,
}

impl Connector for Scripted {
    fn connect(&self, _token: Option<String>) -> Link {
        let (ev_tx, ev_rx) = tokio::sync::mpsc::channel(256);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel(64);
        *self.events.lock().unwrap() = Some(ev_tx);
        let log = self.commands.clone();
        tokio::spawn(async move {
            while let Some(c) = cmd_rx.recv().await {
                log.lock().unwrap().push(c);
            }
        });
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    }
}

impl Scripted {
    fn play(&self, event: Event) {
        for _ in 0..200 {
            let tx = self.events.lock().unwrap().clone();
            if let Some(tx) = tx {
                tx.blocking_send(event).expect("engine listens");
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the engine never connected");
    }

    fn reads(&self) -> Vec<Command> {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .filter(|c| matches!(c, Command::Read { .. }))
            .cloned()
            .collect()
    }

    fn sent_anything_but_reads(&self) -> bool {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| !matches!(c, Command::Read { .. }))
    }
}

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
    net: Scripted,
    /// The latest chat list seen by `wait` or `drain`.
    last_chats: std::cell::RefCell<Option<Vec<sup_store::ChatRecord>>>,
}

fn start(root: &Path) -> Client {
    let net = Scripted::default();
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "a", Arc::new(Unprotected));
    config.read_delay = Duration::from_millis(20);
    config.send_gap = Duration::ZERO;
    let engine = Engine::start(config, Arc::new(net.clone()), move |u| {
        let _ = tx.send(u);
    });
    net.play(Event::Connected {
        account: ME.into(),
        name: "Me".into(),
        token: "t".into(),
    });
    Client {
        engine,
        updates,
        net,
        last_chats: Default::default(),
    }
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
                    self.see(&u);
                    if let Some(t) = pick(&u) {
                        return t;
                    }
                }
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    fn drain(&self, quiet: Duration) -> Vec<Update> {
        let mut out = vec![];
        while let Ok(u) = self.updates.recv_timeout(quiet) {
            self.see(&u);
            out.push(u);
        }
        out
    }

    fn see(&self, u: &Update) {
        if let Update::Chats(c) = u {
            *self.last_chats.borrow_mut() = Some(c.clone());
        }
    }

    /// The chat list once updates settle.
    fn chats(&self) -> Vec<sup_store::ChatRecord> {
        self.drain(Duration::from_millis(150));
        self.last_chats.borrow().clone().expect("a chat list")
    }
}

fn incoming(id: &str, chat: &str, sender: &str, push: &str, ts: i64) -> Incoming {
    Incoming {
        id: id.into(),
        chat: chat.into(),
        sender: sender.into(),
        sender_name: push.into(),
        text: format!("text {id}"),
        ts,
        ..Default::default()
    }
}

fn renames(updates: &[Update]) -> Vec<Rename> {
    updates
        .iter()
        .filter_map(|u| match u {
            Update::Renamed(r) => Some(r.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn aliases_and_contacts_rename_lid_senders_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    a.net.play(Event::History {
        messages: vec![incoming("g1", GROUP, LID, "", 1_000)],
        last: true,
    });
    a.net.play(Event::Group {
        jid: GROUP.into(),
        name: "Synthetic group".into(),
        members: vec![(LID.into(), "member".into())],
    });
    let page = a.wait("history", |u| match u {
        Update::History { chat, messages, .. } if chat == GROUP => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(page[0].sender_name, UNKNOWN, "never the raw address");
    a.drain(Duration::from_millis(150));

    a.net.play(Event::Aliases(vec![(LID.into(), SAM.into())]));
    let updates = a.drain(Duration::from_millis(200));
    let r = renames(&updates);
    assert!(
        r.contains(&Rename {
            jid: LID.into(),
            name: "+20 100 123 4567".into(),
            weak: true
        }),
        "{r:?}"
    );

    a.net.play(Event::Contacts(vec![Contact {
        jid: SAM.into(),
        name: "Sam Mock".into(),
    }]));
    let updates = a.drain(Duration::from_millis(200));
    let r = renames(&updates);
    assert!(
        r.iter()
            .any(|r| r.jid == LID && r.name == "Sam Mock" && !r.weak)
    );
    let members = updates.iter().find_map(|u| match u {
        Update::Members { chat, members } if chat == GROUP => Some(members.clone()),
        _ => None,
    });
    assert_eq!(members.expect("member list again")[0].name, "Sam Mock");
    assert!(updates.iter().any(|u| matches!(u, Update::Chats(_))));

    // Rows were not rewritten: a restart resolves the same names.
    drop(a);
    let a = start(dir.path());
    let page = a.wait("cached history", |u| match u {
        Update::History { chat, messages, .. } if chat == GROUP => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(page[0].sender_name, "Sam Mock");
    assert_eq!(page[0].sender, LID);
}

#[test]
fn push_names_fill_in_but_never_replace_address_book_names() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    a.net.play(Event::History {
        messages: vec![incoming("m1", MIRA, MIRA, "", 1_000)],
        last: true,
    });
    a.drain(Duration::from_millis(150));
    a.net.play(Event::PushNames(vec![Contact {
        jid: MIRA.into(),
        name: "ميرا".into(),
    }]));
    let r = renames(&a.drain(Duration::from_millis(200)));
    assert_eq!(r[0].name, "~ ميرا");
    let chats = a.chats();
    assert_eq!(chats[0].name, "~ ميرا");

    a.net.play(Event::Contacts(vec![Contact {
        jid: MIRA.into(),
        name: "Mira Mock".into(),
    }]));
    a.drain(Duration::from_millis(200));
    a.net.play(Event::Message(incoming(
        "m2",
        MIRA,
        MIRA,
        "Someone else",
        2_000,
    )));
    let updates = a.drain(Duration::from_millis(200));
    let stored = updates.iter().find_map(|u| match u {
        Update::Message(m) => Some(m.clone()),
        _ => None,
    });
    assert_eq!(stored.expect("stored").sender_name, "Mira Mock");
    assert!(
        renames(&updates).is_empty(),
        "a push name never replaces an address book name"
    );
}

#[test]
fn synced_chat_state_applies_without_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    a.net.play(Event::History {
        messages: vec![incoming("h1", MIRA, MIRA, "", 1_000)],
        last: true,
    });
    a.net
        .play(Event::Message(incoming("l1", MIRA, MIRA, "", 2_000)));
    a.drain(Duration::from_millis(150));

    for change in [
        ChatChange::Archive(true),
        ChatChange::Pin(true),
        ChatChange::Mute(-1),
        ChatChange::Read(false),
    ] {
        a.net.play(Event::ChatState {
            chat: MIRA.into(),
            change,
            ts: 5_000,
        });
    }
    a.drain(Duration::from_millis(150));
    a.net.play(Event::ChatState {
        chat: MIRA.into(),
        change: ChatChange::Read(true),
        ts: 6_000,
    });
    let chats = a.chats();
    let mira = chats.iter().find(|c| c.jid == MIRA).unwrap();
    assert!(mira.archived && mira.pinned_at == 5_000 && mira.muted_until == -1);
    assert!(!mira.marked_unread && mira.unread == 0, "read on the phone");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        a.net.reads().is_empty(),
        "the phone read it; Sup sends no receipts"
    );

    // State for a chat with no messages yet waits out of sight.
    a.net.play(Event::ChatState {
        chat: SAM.into(),
        change: ChatChange::Archive(true),
        ts: 7_000,
    });
    let chats = a.chats();
    assert!(chats.iter().all(|c| c.jid != SAM), "no empty chat appears");
    a.net
        .play(Event::Message(incoming("s1", SAM, SAM, "", 8_000)));
    let updates = a.drain(Duration::from_millis(150));
    let list_first = updates.iter().position(
        |u| matches!(u, Update::Chats(c) if c.iter().any(|c| c.jid == SAM && c.archived)),
    );
    let message = updates
        .iter()
        .position(|u| matches!(u, Update::Message(m) if m.chat == SAM));
    assert!(
        list_first.is_some() && list_first < message,
        "the chat list, with the chat archived, comes before its first message"
    );

    // A state change addressed by LID finds the chat kept by phone number.
    a.net.play(Event::Aliases(vec![(LID.into(), SAM.into())]));
    a.net.play(Event::ChatState {
        chat: LID.into(),
        change: ChatChange::Archive(false),
        ts: 9_000,
    });
    let chats = a.chats();
    let sam = chats.iter().find(|c| c.jid == SAM).unwrap();
    assert!(!sam.archived);
    assert!(chats.iter().all(|c| c.jid != LID));

    a.net.play(Event::Starred {
        chat: MIRA.into(),
        id: "h1".into(),
        starred: true,
    });
    let starred = a.wait("star", |u| match u {
        Update::Changed(m) if m.remote_id == "h1" => Some(m.starred),
        _ => None,
    });
    assert!(starred);
    a.request(Request::Starred { limit: 10 });
    let list = a.wait("starred list", |u| match u {
        Update::Starred(l) => Some(l.clone()),
        _ => None,
    });
    assert_eq!(list.len(), 1);

    a.net.play(Event::DeletedForMe {
        chat: MIRA.into(),
        id: "l1".into(),
    });
    a.wait("removed", |u| match u {
        Update::Removed { chat, .. } if chat == MIRA => Some(()),
        _ => None,
    });
    a.net.play(Event::ChatState {
        chat: MIRA.into(),
        change: ChatChange::Delete { until: None },
        ts: 10_000,
    });
    a.wait("chat removed", |u| match u {
        Update::ChatRemoved { chat } if chat == MIRA => Some(()),
        _ => None,
    });
    assert!(!a.net.sent_anything_but_reads());
}

#[test]
fn local_changes_stay_local_and_mark_read_sends_receipts_for_new_messages_only() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    let jids = [
        MIRA,
        SAM,
        "15550002222@s.whatsapp.net",
        "15550003333@s.whatsapp.net",
    ];
    for (i, jid) in jids.iter().enumerate() {
        a.net.play(Event::History {
            messages: vec![incoming(&format!("h{i}"), jid, jid, "", 1_000 + i as i64)],
            last: true,
        });
    }
    a.net
        .play(Event::Message(incoming("new", MIRA, MIRA, "", 5_000)));
    a.drain(Duration::from_millis(150));

    a.request(Request::ChangeChats {
        chats: vec![MIRA.into(), SAM.into()],
        change: ChatChange::Archive(true),
    });
    a.request(Request::ChangeChats {
        chats: vec![MIRA.into()],
        change: ChatChange::Mute(-1),
    });
    a.request(Request::ChangeChats {
        chats: jids[..3].iter().map(|j| j.to_string()).collect(),
        change: ChatChange::Pin(true),
    });
    let chats = a.chats();
    let chats = {
        let mut last = chats;
        for u in a.drain(Duration::from_millis(150)) {
            if let Update::Chats(c) = u {
                last = c;
            }
        }
        last
    };
    let mira = chats.iter().find(|c| c.jid == MIRA).unwrap();
    assert!(mira.archived && mira.muted_until == -1 && mira.pinned_at > 0);
    assert_eq!(chats.iter().filter(|c| c.pinned_at > 0).count(), 3);
    assert!(chats[..3].iter().all(|c| c.pinned_at > 0), "pinned first");

    a.request(Request::ChangeChats {
        chats: vec![jids[3].into()],
        change: ChatChange::Pin(true),
    });
    let error = a.wait("pin limit", |u| match u {
        Update::Error(e) => Some(e.clone()),
        _ => None,
    });
    assert_eq!(error, "You can pin up to 3 chats");

    a.request(Request::ChangeChats {
        chats: vec![SAM.into()],
        change: ChatChange::Read(false),
    });
    let chats = a.chats();
    assert!(chats.iter().find(|c| c.jid == SAM).unwrap().marked_unread);

    a.request(Request::MarkRead(MIRA.into()));
    a.request(Request::MarkRead(SAM.into()));
    std::thread::sleep(Duration::from_millis(200));
    let reads = a.net.reads();
    assert_eq!(
        reads,
        [Command::Read {
            chat: MIRA.into(),
            ids: vec![("new".into(), MIRA.into())]
        }],
        "only the live message; history never triggers receipts"
    );
    assert!(!a.net.sent_anything_but_reads(), "chat changes stay local");

    a.request(Request::ChangeChats {
        chats: vec![SAM.into()],
        change: ChatChange::Delete { until: None },
    });
    a.wait("chat removed", |u| match u {
        Update::ChatRemoved { chat } if chat == SAM => Some(()),
        _ => None,
    });
    let chats = a.chats();
    assert!(chats.iter().all(|c| c.jid != SAM));
}

#[test]
fn a_jump_loads_everything_between_the_target_and_the_loaded_page() {
    let dir = tempfile::tempdir().unwrap();
    let net = Scripted::default();
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(dir.path().to_path_buf(), "a", Arc::new(Unprotected));
    config.page = 5;
    let engine = Engine::start(config, Arc::new(net.clone()), move |u| {
        let _ = tx.send(u);
    });
    let a = Client {
        engine,
        updates,
        net,
        last_chats: Default::default(),
    };
    a.net.play(Event::Connected {
        account: ME.into(),
        name: "Me".into(),
        token: "t".into(),
    });
    let messages: Vec<Incoming> = (0..50)
        .map(|i| incoming(&format!("m{i:02}"), MIRA, MIRA, "", 1_000 + i))
        .collect();
    a.net.play(Event::History {
        messages,
        last: true,
    });
    let page: Vec<StoredMessage> = a.wait("newest page", |u| match u {
        Update::History { chat, messages, .. } if chat == MIRA => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(page.len(), 5);
    a.net.play(Event::Starred {
        chat: MIRA.into(),
        id: "m10".into(),
        starred: true,
    });
    let target = a.wait("star", |u| match u {
        Update::Changed(m) if m.starred => Some(m.id),
        _ => None,
    });
    a.request(Request::LoadRange {
        chat: MIRA.into(),
        from: target,
        before: Some(page[0].id),
    });
    let (range, older) = a.wait("range", |u| match u {
        Update::History {
            chat,
            messages,
            older,
        } if chat == MIRA => Some((messages.clone(), *older)),
        _ => None,
    });
    assert!(older, "it joins the top of the loaded page");
    let ids: Vec<&str> = range.iter().map(|m| m.remote_id.as_str()).collect();
    assert_eq!(ids.first(), Some(&"m00"), "a margin above the target");
    assert_eq!(ids.last(), Some(&"m44"), "up to the loaded page");
    assert_eq!(ids.len(), 45);
}
