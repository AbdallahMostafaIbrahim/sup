//! Chat lists, favorite chats, quick replies, recent stickers and contact
//! names that sync with the phone. A scripted connection plays the phone's
//! app state; the mock server links two devices of one account. Synthetic
//! data only. These are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::{
    Command, Connector, Contact, Event, Incoming, Link, ListKind as WireKind, StateChange,
    mock::{Fault, MockServer},
};
use sup_store::{ChatList, ListKind, QuickReply, StoredMessage, Unprotected, file_hash};

const TIMEOUT: Duration = Duration::from_secs(30);
const ME: &str = "15550009999@s.whatsapp.net";
const GROUP: &str = "120363000000000001@g.us";
const LID: &str = "100000000000001@lid";
const SAM: &str = "201001234567@s.whatsapp.net";
const MIRA: &str = "15550001111@s.whatsapp.net";
/// Newer than anything Sup's clock stamps.
const LATER: i64 = i64::MAX / 2;

// ---- A scripted phone ----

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

    /// Wait until `n` changes went out and return the last.
    fn state(&self, n: usize) -> (i64, String, StateChange) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let sent = self.states();
            if sent.len() >= n {
                assert_eq!(sent.len(), n, "one change at a time: {sent:?}");
                return sent[n - 1].clone();
            }
            assert!(Instant::now() < deadline, "change {n} never went out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Answer change `n` and return it.
    fn take(&self, n: usize) -> (String, StateChange) {
        let (tag, chat, change) = self.state(n);
        self.play(Event::StateSent { tag, ok: true });
        (chat, change)
    }

    /// Nothing more than `n` changes went out after a pause.
    fn quiet(&self, n: usize) {
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(self.states().len(), n, "{:?}", self.states());
    }
}

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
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
        self.find(TIMEOUT, pick)
            .unwrap_or_else(|| panic!("timed out waiting for {what}"))
    }

    /// The next list update that passes `ready`: lists, favorites,
    /// whether favorites are known, and the list just made.
    fn lists(
        &self,
        what: &str,
        ready: impl Fn(&[ChatList], &[String]) -> bool,
    ) -> (Vec<ChatList>, Vec<String>, bool, Option<String>) {
        self.wait(what, |u| match u {
            Update::Lists {
                lists,
                favorites,
                favorites_known,
                created,
            } if ready(lists, favorites) => Some((
                lists.clone(),
                favorites.clone(),
                *favorites_known,
                created.clone(),
            )),
            _ => None,
        })
    }

    fn replies(&self, what: &str, ready: impl Fn(&[QuickReply], bool) -> bool) -> Vec<QuickReply> {
        self.wait(what, |u| match u {
            Update::QuickReplies { replies, business } if ready(replies, *business) => {
                Some(replies.clone())
            }
            _ => None,
        })
    }

    fn message(&self, id: &str) -> StoredMessage {
        self.wait(id, |u| match u {
            Update::Message(m) if m.remote_id == id => Some(m.clone()),
            _ => None,
        })
    }

    fn renamed(&self, jid: &str, name: &str) {
        self.wait("a rename", |u| match u {
            Update::Renamed(r) => r
                .iter()
                .any(|r| r.jid == jid && r.name == name)
                .then_some(()),
            _ => None,
        });
    }
}

fn scripted(root: &Path, edit: impl FnOnce(&mut Config)) -> (Client, Scripted) {
    let net = Scripted::default();
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "a", Arc::new(Unprotected));
    config.send_gap = Duration::ZERO;
    config.state_gap = Duration::from_millis(10);
    edit(&mut config);
    let engine = Engine::start(config, Arc::new(net.clone()), move |u| {
        let _ = tx.send(u);
    });
    net.play(Event::Connected {
        account: ME.into(),
        name: "Me".into(),
        token: "t".into(),
    });
    (Client { engine, updates }, net)
}

fn incoming(id: &str, chat: &str, sender: &str, ts: i64) -> Incoming {
    Incoming {
        id: id.into(),
        chat: chat.into(),
        sender: sender.into(),
        text: format!("text {id}"),
        ts,
        ..Default::default()
    }
}

fn phone_list(id: &str, name: &str, kind: WireKind, ts: i64) -> Event {
    Event::List {
        id: id.into(),
        name: name.into(),
        color: 4,
        kind,
        predefined: -1,
        list_type: 5,
        order: 0,
        deleted: false,
        ts,
    }
}

fn named<'a>(lists: &'a [ChatList], name: &str) -> Option<&'a ChatList> {
    lists.iter().find(|l| l.name == name)
}

#[test]
fn lists_follow_the_phone_and_changes_here_wait_their_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (a, net) = scripted(dir.path(), |_| {});
    for (id, chat, sender) in [("m1", MIRA, MIRA), ("s1", SAM, SAM), ("g1", GROUP, MIRA)] {
        net.play(Event::Message(incoming(id, chat, sender, 1_000)));
        a.message(id);
    }
    net.play(Event::Aliases(vec![(LID.into(), SAM.into())]));

    // The phone's lists arrive. Its built-in lists and Business labels
    // are told apart from the user's own.
    net.play(phone_list("3", "Work", WireKind::Custom, 1_000));
    net.play(phone_list("4", "Unread", WireKind::Hidden, 1_000));
    net.play(Event::List {
        id: "7".into(),
        name: "New order".into(),
        color: 1,
        kind: WireKind::Business,
        predefined: 2,
        list_type: 4,
        order: 1,
        deleted: false,
        ts: 1_000,
    });
    // The phone names Sam's chat by LID.
    net.play(Event::ListChat {
        id: "3".into(),
        chat: LID.into(),
        on: true,
        ts: 1_000,
    });
    net.play(Event::ListChat {
        id: "3".into(),
        chat: GROUP.into(),
        on: true,
        ts: 1_001,
    });
    let (lists, ..) = a.lists("the phone's lists", |l, _| {
        named(l, "Work").is_some_and(|w| w.chats.len() == 2)
    });
    assert!(
        named(&lists, "Unread").is_none(),
        "built-in lists stay hidden"
    );
    assert_eq!(named(&lists, "New order").unwrap().kind, ListKind::Business);
    let work = named(&lists, "Work").unwrap();
    assert_eq!((work.color, work.kind), (4, ListKind::Custom));
    assert_eq!(work.chats, [SAM, GROUP], "the LID finds Sam's chat");
    net.quiet(0);

    // A list made here gets the next free ID and goes out with its chats,
    // one change at a time.
    a.request(Request::SaveList {
        id: None,
        name: "  عائلة · Family ".into(),
        color: None,
        chats: vec![MIRA.into()],
    });
    let (lists, _, _, created) =
        a.lists("the new list", |l, _| named(l, "عائلة · Family").is_some());
    assert_eq!(created.as_deref(), Some("8"));
    assert_eq!(named(&lists, "عائلة · Family").unwrap().chats, [MIRA]);
    let (tag, chat, change) = net.state(1);
    assert_eq!(chat, "");
    assert_eq!(
        change,
        StateChange::List {
            id: "8".into(),
            name: "عائلة · Family".into(),
            color: 2,
            predefined: -1,
            list_type: 5,
            order: 2,
            deleted: false,
        }
    );
    net.quiet(1);
    // Refused: it goes again before the chat does.
    net.play(Event::StateSent { tag, ok: false });
    let (again, _, retry) = net.state(2);
    assert_eq!((again, retry), (tag, change));
    net.play(Event::StateSent { tag, ok: true });
    assert_eq!(
        net.take(3),
        (
            MIRA.to_string(),
            StateChange::ListChat {
                id: "8".into(),
                on: true
            }
        )
    );

    // Renaming keeps the phone's numbers; taking Sam out names his chat
    // as the phone does.
    a.request(Request::SaveList {
        id: Some("3".into()),
        name: "Office".into(),
        color: None,
        chats: vec![GROUP.into()],
    });
    a.lists("renamed", |l, _| {
        named(l, "Office").is_some_and(|o| o.chats == [GROUP])
    });
    let (_, rename) = net.take(4);
    assert!(
        matches!(&rename, StateChange::List { id, name, color: 4, deleted: false, .. } if id == "3" && name == "Office"),
        "{rename:?}"
    );
    assert_eq!(
        net.take(5),
        (
            LID.to_string(),
            StateChange::ListChat {
                id: "3".into(),
                on: false
            }
        )
    );

    // A queued change survives an older one from the phone, such as an
    // echo, and gives way to a newer one.
    a.request(Request::SaveList {
        id: Some("3".into()),
        name: "Work again".into(),
        color: None,
        chats: vec![GROUP.into()],
    });
    let (held, _, _) = net.state(6);
    net.play(phone_list("3", "Old name", WireKind::Custom, 1));
    net.play(phone_list("8", "Family", WireKind::Custom, LATER));
    let (lists, ..) = a.lists("the phone's rename", |l, _| named(l, "Family").is_some());
    assert!(
        named(&lists, "Work again").is_some(),
        "the older name was skipped"
    );
    // Names must stay unique.
    a.request(Request::SaveList {
        id: None,
        name: "family".into(),
        color: None,
        chats: vec![],
    });
    a.wait("a name clash", |u| match u {
        Update::Error(e) if e == "A list with this name exists" => Some(()),
        _ => None,
    });
    net.play(Event::StateSent {
        tag: held,
        ok: true,
    });

    // Deleting here sends a deletion; a deletion from the phone removes
    // the list.
    a.request(Request::DeleteList("3".into()));
    a.lists("deleted here", |l, _| l.iter().all(|l| l.id != "3"));
    let (_, gone) = net.take(7);
    assert!(
        matches!(&gone, StateChange::List { id, deleted: true, name, .. } if id == "3" && name == "Work again"),
        "{gone:?}"
    );
    net.play(Event::List {
        id: "8".into(),
        name: String::new(),
        color: 0,
        kind: WireKind::Custom,
        predefined: -1,
        list_type: -1,
        order: 0,
        deleted: true,
        ts: LATER,
    });
    let (lists, ..) = a.lists("deleted on the phone", |l, _| l.iter().all(|l| l.id != "8"));
    assert_eq!(lists.len(), 1, "New order stays: {lists:?}");
    net.quiet(7);
}

#[test]
fn favorites_contacts_and_quick_replies_wait_while_sending_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let (a, net) = scripted(dir.path(), |c| c.locked = true);
    // At start Sup has no favorites from the phone.
    let (_, favorites, known, _) = a.lists("no favorites yet", |_, _| true);
    assert!(favorites.is_empty() && !known);
    for (id, chat) in [("m1", MIRA), ("s1", SAM)] {
        net.play(Event::Message(incoming(id, chat, chat, 1_000)));
        a.message(id);
    }
    net.play(Event::Aliases(vec![(LID.into(), SAM.into())]));

    // The phone's favorites replace the list, by LID too.
    net.play(Event::Favorites {
        chats: vec![LID.into(), MIRA.into()],
        ts: 1_000,
    });
    let (_, favorites, known, _) = a.lists("the phone's favorites", |_, f| f.len() == 2);
    assert_eq!(favorites, [SAM, MIRA]);
    assert!(known);

    // Changes made here wait while sending is locked.
    a.request(Request::Favorite {
        chats: vec![MIRA.into()],
        on: false,
    });
    a.lists("Mira out", |_, f| f == [SAM]);
    a.request(Request::SaveContact {
        jid: LID.into(),
        first: "Sam".into(),
        last: "Haddad".into(),
    });
    a.renamed(SAM, "Sam Haddad");
    a.request(Request::SaveQuickReply {
        id: None,
        shortcut: "/hours".into(),
        message: "نفتح من ٩ إلى ٥. Open 9 to 5.".into(),
        keywords: vec!["open".into(), " ".into()],
    });
    let replies = a.replies("a quick reply", |r, business| !business && r.len() == 1);
    assert_eq!(replies[0].shortcut, "hours");
    assert_eq!(replies[0].keywords, ["open"]);
    assert!(!replies[0].synced);
    net.quiet(0);

    // Unlocked: favorites by the phone's address, then the contact by
    // phone number. Quick replies wait for a business account.
    a.request(Request::Unlock);
    assert_eq!(
        net.take(1),
        (String::new(), StateChange::Favorites(vec![LID.into()]))
    );
    assert_eq!(
        net.take(2),
        (
            SAM.to_string(),
            StateChange::Contact {
                full_name: "Sam Haddad".into(),
                first_name: "Sam".into()
            }
        )
    );
    net.quiet(2);

    // Once the account is known as business, the quick reply goes, and
    // the next ones follow it.
    net.play(Event::Business);
    a.replies("business", |_, business| business);
    let (_, change) = net.take(3);
    assert_eq!(
        change,
        StateChange::QuickReply(sup_protocol::QuickReply {
            id: replies[0].id.clone(),
            shortcut: "hours".into(),
            message: "نفتح من ٩ إلى ٥. Open 9 to 5.".into(),
            keywords: vec!["open".into()],
            count: 0,
            deleted: false,
        })
    );
    a.replies("synced", |r, _| r.iter().all(|q| q.synced));
    a.request(Request::SaveQuickReply {
        id: None,
        shortcut: "HOURS".into(),
        message: "Taken".into(),
        keywords: vec![],
    });
    a.wait("a taken shortcut", |u| match u {
        Update::Error(e) if e == "The shortcut /HOURS is taken" => Some(()),
        _ => None,
    });
    a.request(Request::DeleteQuickReply(replies[0].id.clone()));
    a.replies("deleted", |r, _| r.is_empty());
    let (_, change) = net.take(4);
    assert!(matches!(change, StateChange::QuickReply(q) if q.deleted));

    // The phone's quick replies and contact removals apply.
    net.play(Event::QuickReply {
        reply: sup_protocol::QuickReply {
            id: "41".into(),
            shortcut: "/شكرا".into(),
            message: "شكراً لك".into(),
            keywords: vec![],
            count: 3,
            deleted: false,
        },
        ts: LATER,
    });
    let replies = a.replies("the phone's reply", |r, _| r.len() == 1);
    assert_eq!(
        (replies[0].shortcut.as_str(), replies[0].synced),
        ("شكرا", true)
    );
    net.play(Event::ContactRemoved(SAM.into()));
    a.wait("Sam's contact name gone", |u| match u {
        Update::Renamed(r) => r
            .iter()
            .any(|r| r.jid == SAM && r.name != "Sam Haddad")
            .then_some(()),
        _ => None,
    });
    // A contact name from the phone applies as before.
    net.play(Event::Contacts(vec![Contact {
        jid: MIRA.into(),
        name: "Mira Saleh".into(),
    }]));
    a.renamed(MIRA, "Mira Saleh");
    net.quiet(4);
}

// ---- Two devices of one account on the mock server ----

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "mock-b@s.whatsapp.net";

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s
}

fn on_mock(root: &Path, name: &str, server: &MockServer, account: &str) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), name, Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.send_gap = Duration::ZERO;
    config.state_gap = Duration::from_millis(10);
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    let c = Client { engine, updates };
    let code = c.wait("pairing code", |u| match u {
        Update::Status(Status::Pairing(code)) => Some(code.clone()),
        _ => None,
    });
    assert!(server.scan(&code, account));
    c.wait("online", |u| {
        matches!(u, Update::Status(Status::Online { .. })).then_some(())
    });
    c
}

fn send_text(client: &Client, to: &str, text: &str) {
    client.request(Request::Send {
        chat: to.into(),
        text: text.into(),
        quote: None,
    });
}

#[test]
fn a_second_device_hears_of_lists_favorites_and_contact_names() {
    let s = server();
    let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let here = on_mock(dirs[0].path(), "here", &s, A);
    let phone = on_mock(dirs[1].path(), "phone", &s, A);
    let bo = on_mock(dirs[2].path(), "bo", &s, B);
    send_text(&bo, A, "مرحبا Ada");
    for c in [&here, &phone] {
        c.wait("Bo's message", |u| match u {
            Update::Message(m) if m.chat == B => Some(()),
            _ => None,
        });
    }

    here.request(Request::SaveList {
        id: None,
        name: "Clients".into(),
        color: Some(6),
        chats: vec![B.into()],
    });
    let (_, _, _, created) = here.lists("the new list", |l, _| named(l, "Clients").is_some());
    let id = created.expect("a new list");
    let (lists, ..) = phone.lists("the list on the other device", |l, _| {
        named(l, "Clients").is_some_and(|c| c.chats == [B])
    });
    assert_eq!(named(&lists, "Clients").unwrap().color, 6);

    here.request(Request::Favorite {
        chats: vec![B.into()],
        on: true,
    });
    phone.lists("Bo a favorite there", |_, f| f == [B]);

    here.request(Request::SaveContact {
        jid: B.into(),
        first: "Bo".into(),
        last: "Example".into(),
    });
    here.renamed(B, "Bo Example");
    phone.renamed(B, "Bo Example");

    // A refused change tries again and still arrives.
    s.inject(Fault::FailNextAppState);
    here.request(Request::DeleteList(id.clone()));
    phone.lists("the list gone there", |l, _| l.iter().all(|l| l.id != id));
    let kinds: Vec<_> = s
        .state_changes()
        .into_iter()
        .filter(|(account, ..)| account == A)
        .map(|(_, chat, change)| (chat, change))
        .collect();
    assert_eq!(
        kinds.len(),
        5,
        "list, chat, favorites, contact, deletion: {kinds:?}"
    );
    assert_eq!(
        kinds[3],
        (
            B.to_string(),
            StateChange::Contact {
                full_name: "Bo Example".into(),
                first_name: "Bo".into()
            }
        )
    );
}

/// A WebP container the mock passes through. It does not decode images.
/// Sizes differ by seed, as different stickers' sizes do.
fn sticker_file(seed: u8) -> Vec<u8> {
    let image = vec![seed; 4 + 2 * usize::from(seed)];
    let mut body = b"WEBPVP8L".to_vec();
    body.extend_from_slice(&(image.len() as u32).to_le_bytes());
    body.extend_from_slice(&image);
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

fn send_sticker(client: &Client, to: &str, bytes: &[u8]) {
    client.request(Request::SendMedia {
        chat: to.into(),
        media: MediaInfo {
            kind: MediaKind::Sticker,
            mime: "image/webp".into(),
            size: bytes.len() as u64,
            width: 512,
            height: 512,
            ..Default::default()
        },
        bytes: bytes.to_vec(),
        caption: String::new(),
        quote: None,
    });
}

impl Client {
    /// The next sticker message arrives and its file downloads.
    fn receive_sticker(&self) -> StoredMessage {
        let m = self.wait("a sticker", |u| match u {
            Update::Message(m)
                if m.media
                    .as_ref()
                    .is_some_and(|i| i.kind == MediaKind::Sticker) =>
            {
                Some(m.clone())
            }
            _ => None,
        });
        self.request(Request::Download {
            id: m.id,
            keep: false,
        });
        self.wait("the sticker file", |u| match u {
            Update::Downloaded { id, .. } if *id == m.id => Some(()),
            _ => None,
        });
        m
    }

    /// The recent stickers, asked for now.
    fn recent(&self) -> Vec<i64> {
        self.request(Request::Stickers {
            recent: 32,
            legacy: vec![],
        });
        self.wait("stickers", |u| match u {
            Update::Stickers { recent, .. } => Some(recent.iter().map(|m| m.id).collect()),
            _ => None,
        })
    }
}

#[test]
fn a_sticker_removed_from_recent_leaves_every_device_until_it_comes_again() {
    let s = server();
    let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let here = on_mock(dirs[0].path(), "here", &s, A);
    let phone = on_mock(dirs[1].path(), "phone", &s, A);
    let bo = on_mock(dirs[2].path(), "bo", &s, B);
    let (file, other) = (sticker_file(1), sticker_file(2));
    send_sticker(&bo, A, &file);
    let first = here.receive_sticker();
    assert_eq!(phone.receive_sticker().remote_id, first.remote_id);
    send_sticker(&bo, A, &other);
    let second = here.receive_sticker();
    phone.receive_sticker();
    assert_eq!(here.recent(), [second.id, first.id]);

    here.request(Request::RemoveRecentSticker(file_hash(&file)));
    // The picker is open: its list comes again without the sticker.
    here.wait("recent without it", |u| match u {
        Update::Stickers { recent, .. } => (recent.len() == 1).then_some(()),
        _ => None,
    });
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let ids = phone.recent();
        if ids.len() == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the other device kept it: {ids:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let sent = s.state_changes();
    assert!(
        sent.iter().any(|(_, chat, c)| chat.is_empty()
            && matches!(c, StateChange::RemoveRecentSticker { hash, last_sent } if *hash == file_hash(&file) && *last_sent > 0)),
        "{sent:?}"
    );

    // Sent again, it is recent again.
    std::thread::sleep(Duration::from_millis(5));
    send_sticker(&bo, A, &file);
    let again = here.receive_sticker();
    assert_eq!(here.recent(), [again.id, second.id]);
    // A malformed hash does nothing.
    here.request(Request::RemoveRecentSticker("not-a-hash".into()));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        s.state_changes()
            .iter()
            .filter(|(_, _, c)| matches!(c, StateChange::RemoveRecentSticker { .. }))
            .count(),
        1
    );
}
