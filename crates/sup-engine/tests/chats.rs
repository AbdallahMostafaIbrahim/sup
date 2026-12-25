//! Names, aliases and chat state, driven by a scripted connection that
//! plays protocol events. Synthetic data only.

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use sup_engine::{Config, Engine, Rename, Request, Update};
use sup_protocol::{ChatChange, Command, Connector, Contact, Event, Incoming, Link, StateChange};
use sup_store::{StoredMessage, Unprotected, names::UNKNOWN};

const TIMEOUT: Duration = Duration::from_secs(30);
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
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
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

    /// Chat changes sent so far, as (tag, chat, change).
    fn states(&self) -> Vec<(i64, String, StateChange)> {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .filter_map(|c| match c {
                Command::SyncState { tag, chat, change } => {
                    Some((*tag, chat.clone(), change.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// Wait until `n` chat changes went out and return the last.
    fn state(&self, n: usize) -> (i64, String, StateChange) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let sent = self.states();
            if sent.len() >= n {
                assert_eq!(sent.len(), n, "one change at a time");
                return sent[n - 1].clone();
            }
            assert!(Instant::now() < deadline, "change {n} never went out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
    net: Scripted,
}

fn start(root: &Path) -> Client {
    let net = Scripted::default();
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "a", Arc::new(Unprotected));
    config.read_delay = Duration::from_millis(20);
    config.send_gap = Duration::ZERO;
    config.state_gap = Duration::from_millis(10);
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
    }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.request(r));
    }

    fn wait<T>(&self, what: &str, mut pick: impl FnMut(&Update) -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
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

    fn chats(
        &self,
        what: &str,
        ready: impl Fn(&[sup_store::ChatRecord]) -> bool,
    ) -> Vec<sup_store::ChatRecord> {
        self.wait(what, |u| match u {
            Update::Chats(c) if ready(c) => Some(c.clone()),
            _ => None,
        })
    }

    fn renamed(&self, jid: &str) -> Rename {
        self.wait("rename", |u| match u {
            Update::Renamed(r) => r.iter().find(|r| r.jid == jid).cloned(),
            _ => None,
        })
    }

    fn message(&self, id: &str) -> StoredMessage {
        self.wait(id, |u| match u {
            Update::Message(m) if m.remote_id == id => Some(m.clone()),
            _ => None,
        })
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
    a.net.play(Event::Aliases(vec![(LID.into(), SAM.into())]));
    assert_eq!(
        a.renamed(LID),
        Rename {
            jid: LID.into(),
            name: "+20 100 123 4567".into(),
            weak: true
        }
    );

    a.net.play(Event::Contacts(vec![Contact {
        jid: SAM.into(),
        name: "Sam Mock".into(),
    }]));
    let rename = a.renamed(LID);
    assert_eq!(rename.name, "Sam Mock");
    assert!(!rename.weak);
    let members = a.wait("member list again", |u| match u {
        Update::Members { chat, members } if chat == GROUP => Some(members.clone()),
        _ => None,
    });
    assert_eq!(members[0].name, "Sam Mock");
    a.chats("renamed chat list", |_| true);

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
    a.net.play(Event::PushNames(vec![Contact {
        jid: MIRA.into(),
        name: "ميرا".into(),
    }]));
    assert_eq!(a.renamed(MIRA).name, "~ ميرا");
    let chats = a.chats("push name", |_| true);
    assert_eq!(chats[0].name, "~ ميرا");

    a.net.play(Event::Contacts(vec![Contact {
        jid: MIRA.into(),
        name: "Mira Mock".into(),
    }]));
    assert_eq!(a.renamed(MIRA).name, "Mira Mock");
    a.net.play(Event::Message(incoming(
        "m2",
        MIRA,
        MIRA,
        "Someone else",
        2_000,
    )));
    // The next event marks the end of all updates for m2.
    a.net.play(Event::Starred {
        chat: MIRA.into(),
        id: "m2".into(),
        starred: true,
    });
    let mut stored = None;
    a.wait("star after push name", |u| {
        match u {
            Update::Message(m) if m.remote_id == "m2" => stored = Some(m.sender_name.clone()),
            Update::Renamed(r) => panic!("push name replaced an address book name: {r:?}"),
            Update::Changed(m) if m.remote_id == "m2" && m.starred => return Some(()),
            _ => {}
        }
        None
    });
    assert_eq!(stored.as_deref(), Some("Mira Mock"));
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
    a.message("l1");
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
    a.chats("marked unread", |c| {
        c.iter().any(|c| c.jid == MIRA && c.marked_unread)
    });
    a.net.play(Event::ChatState {
        chat: MIRA.into(),
        change: ChatChange::Read(true),
        ts: 6_000,
    });
    let chats = a.chats("read on phone", |_| true);
    let mira = chats.iter().find(|c| c.jid == MIRA).unwrap();
    assert!(mira.archived && mira.pinned_at == 5_000 && mira.muted_until == -1);
    assert!(!mira.marked_unread && mira.unread == 0, "read on the phone");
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
    let chats = a.chats("archived before first message", |_| true);
    assert!(chats.iter().all(|c| c.jid != SAM), "no empty chat appears");
    a.net
        .play(Event::Message(incoming("s1", SAM, SAM, "", 8_000)));
    a.wait("first archived chat", |u| match u {
        Update::Message(m) if m.chat == SAM => panic!("message arrived before archived chat"),
        Update::Chats(c) if c.iter().any(|c| c.jid == SAM && c.archived) => Some(()),
        _ => None,
    });
    a.message("s1");

    // A state change addressed by LID finds the chat kept by phone number.
    a.net.play(Event::Aliases(vec![(LID.into(), SAM.into())]));
    a.net.play(Event::ChatState {
        chat: LID.into(),
        change: ChatChange::Archive(false),
        ts: 9_000,
    });
    let chats = a.chats("unarchived by LID", |c| {
        c.iter().any(|c| c.jid == SAM && !c.archived)
    });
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
fn local_changes_apply_the_pin_limit_and_mark_read_sends_receipts_for_new_messages_only() {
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
    a.message("new");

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
    let chats = a.chats("three pins", |c| {
        c.iter().filter(|c| c.pinned_at > 0).count() == 3
    });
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
    let chats = a.chats("marked unread", |c| {
        c.iter().any(|c| c.jid == SAM && c.marked_unread)
    });
    assert!(chats.iter().find(|c| c.jid == SAM).unwrap().marked_unread);

    a.request(Request::MarkRead(MIRA.into()));
    a.request(Request::MarkRead(SAM.into()));
    let deadline = Instant::now() + TIMEOUT;
    while a.net.reads().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let reads = a.net.reads();
    assert_eq!(
        reads,
        [Command::Read {
            chat: MIRA.into(),
            ids: vec![("new".into(), MIRA.into())]
        }],
        "only the live message; history never triggers receipts"
    );
    assert!(
        a.net
            .commands
            .lock()
            .unwrap()
            .iter()
            .all(|c| matches!(c, Command::Read { .. } | Command::SyncState { .. })),
        "chat changes go only as app state"
    );

    a.request(Request::ChangeChats {
        chats: vec![SAM.into()],
        change: ChatChange::Delete { until: None },
    });
    a.wait("chat removed", |u| match u {
        Update::ChatRemoved { chat } if chat == SAM => Some(()),
        _ => None,
    });
    let chats = a.chats("deleted chat", |c| c.iter().all(|c| c.jid != SAM));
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

#[test]
fn stats_count_the_archive_for_the_home_page() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    let now = sup_protocol::now_ms();
    a.net.play(Event::History {
        messages: vec![
            incoming("s1", MIRA, MIRA, "Mira", now - 60_000),
            incoming("s2", MIRA, MIRA, "Mira", now - 50_000),
            incoming("s3", GROUP, SAM, "Sam", now - 40_000),
            incoming("old", GROUP, SAM, "Sam", 1_000),
        ],
        last: true,
    });
    a.chats("chats", |c| c.len() == 2);
    a.request(Request::Stats { offset_ms: 0 });
    let report = a.wait("stats", |u| match u {
        Update::Stats(r) => Some(r.clone()),
        _ => None,
    });
    let s = &report.archive;
    assert_eq!(s.total.received, 4);
    assert_eq!(s.total.sent, 0);
    assert_eq!(s.first, Some(1_000));
    assert_eq!(s.week.received, 3);
    assert_eq!(s.top[0].jid, MIRA);
    assert_eq!(s.top[0].messages, 2);
    assert_eq!(
        s.hours.iter().sum::<u64>(),
        3,
        "the hour chart covers 90 days"
    );
    assert_eq!(report.files, 0);
}

/// History sync carries the phone's unread counts and says when a chat
/// has nothing older left on the phone.
#[test]
fn the_phone_sets_unread_counts_and_ends_history() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    a.net.play(Event::History {
        messages: vec![incoming("h1", MIRA, MIRA, "", 1_000)],
        last: true,
    });
    let oldest = a.wait("history page", |u| match u {
        Update::History { chat, messages, .. } if chat == MIRA => messages.first().map(|m| m.id),
        _ => None,
    });
    a.net.play(Event::ChatState {
        chat: MIRA.into(),
        change: ChatChange::Unread(4),
        ts: 0,
    });
    a.chats("phone count", |c| {
        c.iter().any(|c| c.jid == MIRA && c.unread == 4)
    });
    a.net.play(Event::HistoryComplete { chat: MIRA.into() });
    // A lower count never lowers what Sup holds. Its update also shows the
    // end of history was handled, since events arrive in order.
    a.net.play(Event::ChatState {
        chat: MIRA.into(),
        change: ChatChange::Unread(2),
        ts: 0,
    });
    let chats = a.chats("lower count", |_| true);
    assert_eq!(chats.iter().find(|c| c.jid == MIRA).unwrap().unread, 4);
    a.request(Request::LoadOlder {
        chat: MIRA.into(),
        before: oldest,
    });
    let mut asked = false;
    let empty = a.wait("start of chat", |u| match u {
        Update::AskedPhone { .. } => {
            asked = true;
            None
        }
        Update::History {
            chat,
            messages,
            older: true,
        } if chat == MIRA => Some(messages.is_empty()),
        _ => None,
    });
    assert!(empty && !asked, "the chat starts here");
    assert!(
        !a.net
            .commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| matches!(c, Command::FetchOlder { .. })),
        "the phone is not asked again"
    );
}

/// WhatsApp sends an HD photo twice. The HD copy upgrades the standard
/// one in place; without it, the HD copy is an ordinary message.
#[test]
fn an_hd_copy_upgrades_its_standard_photo() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    let photo = |id: &str, width: u32, handle: &str| {
        let mut m = incoming(id, MIRA, MIRA, "", 1_000);
        m.text = "unemployed".into();
        m.media = Some(sup_core::MediaInfo {
            kind: sup_core::MediaKind::Photo,
            width,
            handle: handle.into(),
            ..Default::default()
        });
        m
    };
    a.net.play(Event::Message(photo("std", 1280, "small")));
    a.message("std");
    a.net.play(Event::HdCopy {
        of: "std".into(),
        message: photo("hd", 3664, "large"),
    });
    let upgraded = a.wait("upgrade", |u| match u {
        Update::Changed(m) if m.remote_id == "std" => Some(m.clone()),
        _ => None,
    });
    assert_eq!(upgraded.media.as_ref().map(|m| m.width), Some(3664));
    // An HD copy of a message Sup never saw stands on its own.
    a.net.play(Event::HdCopy {
        of: "missing".into(),
        message: photo("lone", 3664, "large"),
    });
    a.message("lone");
}

#[test]
fn startup_sends_previews_and_loads_other_pages_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let chats = [MIRA, SAM, GROUP, "15550002222@s.whatsapp.net"];
    {
        let a = start(dir.path());
        let mut messages = vec![];
        for (c, chat) in chats.iter().enumerate() {
            for n in 0..3 {
                let ts = 1_000 + (c * 10 + n) as i64;
                messages.push(incoming(&format!("m{c}-{n}"), chat, chat, "", ts));
            }
        }
        a.net.play(Event::History {
            messages,
            last: true,
        });
        a.chats("every chat", |c| c.len() == chats.len());
        a.request(Request::SaveState {
            key: "selected".into(),
            value: Some(SAM.into()),
        });
        a.engine.shutdown();
    }
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(dir.path().to_path_buf(), "a", Arc::new(Unprotected));
    config.startup_pages = 2;
    let engine = Engine::start(config, Arc::new(Scripted::default()), move |u| {
        let _ = tx.send(u);
    });
    let mut seen = vec![];
    loop {
        let u = updates.recv_timeout(TIMEOUT).expect("startup updates");
        let done = matches!(u, Update::Chats(_));
        seen.push(u);
        if done {
            break;
        }
    }
    // The open chat's page comes first, then one newest message for each
    // other chat, then the list.
    let page = seen.iter().position(|u| {
        matches!(u, Update::History { chat, messages, .. } if chat == SAM && messages.len() == 3)
    });
    let previews = seen.iter().position(|u| matches!(u, Update::Previews(_)));
    assert!(page.unwrap() < previews.unwrap(), "{seen:?}");
    let Some(Update::Previews(list)) = previews.map(|i| &seen[i]) else {
        unreachable!()
    };
    let mut got: Vec<&str> = list.iter().map(|m| m.chat.as_str()).collect();
    got.sort_unstable();
    let mut want: Vec<&str> = chats.iter().copied().filter(|c| *c != SAM).collect();
    want.sort_unstable();
    assert_eq!(got, want);
    assert!(list.iter().all(|m| m.remote_id.ends_with("-2")), "newest");
    // The top of the list loads next: the newest chat leads it.
    let top = chats[3];
    let next = updates.recv_timeout(TIMEOUT).unwrap();
    assert!(
        matches!(&next, Update::History { chat, messages, .. } if chat == top && messages.len() == 3),
        "{next:?}"
    );
    // The others wait until asked.
    assert!(engine.request(Request::LoadPage(MIRA.into())));
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match updates.recv_timeout(left).expect("the asked page") {
            Update::History {
                chat,
                messages,
                older,
            } if chat == MIRA => {
                assert!(!older);
                assert_eq!(messages.len(), 3);
                break;
            }
            Update::History { chat, .. } => panic!("unasked page for {chat}"),
            _ => {}
        }
    }
    engine.shutdown();
}

#[test]
fn changes_made_here_reach_the_phone_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let a = start(dir.path());
    for (id, jid) in [("m1", MIRA), ("s1", SAM)] {
        a.net
            .play(Event::Message(incoming(id, jid, jid, "", 1_000)));
    }
    let m1 = a.message("m1");
    a.message("s1");
    // Sup knows Sam's LID, and the phone has not named the chat yet, so
    // the change names it by LID.
    a.net.play(Event::Aliases(vec![(LID.into(), SAM.into())]));
    // Requests and events arrive in either order. A later event shows that
    // the alias is in.
    a.net
        .play(Event::Message(incoming("m2", MIRA, MIRA, "", 1_001)));
    a.message("m2");
    a.request(Request::ChangeChats {
        chats: vec![SAM.into()],
        change: ChatChange::Pin(true),
    });
    let (pin, chat, change) = a.net.state(1);
    assert_eq!((chat.as_str(), change), (LID, StateChange::Pin(true)));
    // A second change waits for the first.
    a.request(Request::ChangeChats {
        chats: vec![MIRA.into()],
        change: ChatChange::Archive(true),
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(a.net.states().len(), 1);
    // Refused: the pin goes again.
    a.net.play(Event::StateSent {
        tag: pin,
        ok: false,
    });
    let (again, _, change) = a.net.state(2);
    assert_eq!((again, change), (pin, StateChange::Pin(true)));
    a.net.play(Event::StateSent { tag: pin, ok: true });
    let (archive, chat, change) = a.net.state(3);
    assert_eq!((chat.as_str(), change), (MIRA, StateChange::Archive(true)));
    a.net.play(Event::StateSent {
        tag: archive,
        ok: true,
    });

    // A star names the message and its author.
    a.request(Request::Star {
        id: m1.id,
        starred: true,
    });
    let (star, chat, change) = a.net.state(4);
    assert_eq!(chat, MIRA);
    assert_eq!(
        change,
        StateChange::Star {
            id: "m1".into(),
            sender: MIRA.into(),
            from_me: false,
            starred: true,
        }
    );
    a.net.play(Event::StateSent {
        tag: star,
        ok: true,
    });

    // While a mute waits for an answer, an older change from the phone,
    // such as the echo of an earlier one, does not undo it.
    a.request(Request::ChangeChats {
        chats: vec![MIRA.into()],
        change: ChatChange::Mute(-1),
    });
    let (mute, _, change) = a.net.state(5);
    assert_eq!(change, StateChange::Mute(-1));
    a.chats("muted here", |c| {
        c.iter()
            .any(|c| c.jid == MIRA && c.archived && c.muted_until == -1)
    });
    a.net.play(Event::ChatState {
        chat: MIRA.into(),
        change: ChatChange::Mute(0),
        ts: 1,
    });
    // A newer change from the phone wins.
    a.net.play(Event::ChatState {
        chat: MIRA.into(),
        change: ChatChange::Archive(false),
        ts: i64::MAX / 2,
    });
    let chats = a.chats("unarchived on the phone", |c| {
        c.iter().any(|c| c.jid == MIRA && !c.archived)
    });
    assert_eq!(
        chats.iter().find(|c| c.jid == MIRA).unwrap().muted_until,
        -1,
        "the older unmute was skipped"
    );
    a.net.play(Event::StateSent {
        tag: mute,
        ok: true,
    });

    // Once the phone names Sam's chat by number, Sup does too.
    a.net.play(Event::ChatState {
        chat: SAM.into(),
        change: ChatChange::Archive(false),
        ts: i64::MAX / 2,
    });
    a.chats("phone change applied", |_| true);
    a.request(Request::ChangeChats {
        chats: vec![SAM.into()],
        change: ChatChange::Pin(false),
    });
    let (_, chat, change) = a.net.state(6);
    assert_eq!((chat.as_str(), change), (SAM, StateChange::Pin(false)));
}
