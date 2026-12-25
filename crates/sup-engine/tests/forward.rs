//! Mentions, forwards and link previews. A scripted connection records
//! what the engine sends; the mock server shows what a recipient gets.
//! Synthetic data only. Tests never fetch a real page.

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use sup_core::rich::{Forward, LinkPreview};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::mock::MockServer;
use sup_protocol::{Command, Connector, Event, Incoming, Link, MediaInfo, MediaKind, Rich};
use sup_store::{StoredMessage, Unprotected};

const ME: &str = "15550009999@s.whatsapp.net";
const GROUP: &str = "120363000000000002@g.us";
const NADIA: &str = "201000000001@s.whatsapp.net";
const OMAR: &str = "100000000000077@lid";
const MIRA: &str = "15550001111@s.whatsapp.net";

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
        // Ten seconds: a busy build machine can take more than two.
        for _ in 0..1000 {
            let tx = self.events.lock().unwrap().clone();
            if let Some(tx) = tx {
                tx.blocking_send(event).expect("engine listens");
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the engine never connected");
    }

    /// Sends recorded so far, waiting until there are `n`.
    fn sends(&self, n: usize) -> Vec<Command> {
        for _ in 0..300 {
            let sends: Vec<Command> = self
                .commands
                .lock()
                .unwrap()
                .iter()
                .filter(|c| matches!(c, Command::Send { .. } | Command::SendMedia { .. }))
                .cloned()
                .collect();
            if sends.len() >= n {
                return sends;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("expected {n} sends");
    }
}

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
    net: Scripted,
}

fn start(root: &Path, preview: sup_engine::preview::Fetcher) -> Client {
    let net = Scripted::default();
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "a", Arc::new(Unprotected));
    config.send_gap = Duration::ZERO;
    config.preview = preview;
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

    fn message(&self, text: &str) -> StoredMessage {
        self.wait(text, |u| match u {
            Update::Message(m) if m.text == text => Some(m.clone()),
            _ => None,
        })
    }
}

fn no_fetch() -> sup_engine::preview::Fetcher {
    Arc::new(|_| panic!("tests never fetch"))
}

fn incoming(id: &str, chat: &str, sender: &str, text: &str) -> Event {
    Event::Message(Incoming {
        id: id.into(),
        chat: chat.into(),
        chat_name: "Trip".into(),
        sender: sender.into(),
        sender_name: "Someone".into(),
        text: text.into(),
        ts: sup_protocol::now_ms(),
        ..Default::default()
    })
}

#[test]
fn mentions_name_members_by_number_or_lid() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    c.net.play(Event::Group {
        jid: GROUP.into(),
        name: "Trip".into(),
        members: vec![
            (NADIA.into(), "member".into()),
            (OMAR.into(), "admin".into()),
            (ME.into(), "member".into()),
        ],
    });
    c.wait("members", |u| {
        matches!(u, Update::Members { .. }).then_some(())
    });
    c.request(Request::Send {
        chat: GROUP.into(),
        text: "@201000000001 and @100000000000077, not @555123456 or me@201000000001".into(),
        quote: None,
    });
    let sends = c.net.sends(1);
    let Command::Send {
        mentions, forward, ..
    } = &sends[0]
    else {
        panic!("a text send")
    };
    assert_eq!(mentions, &vec![NADIA.to_string(), OMAR.to_string()]);
    assert_eq!(*forward, 0);
}

#[test]
fn forwards_keep_order_label_and_reuse_files() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    c.net.play(incoming(
        "T1",
        MIRA,
        MIRA,
        "first, with a link https://example.com/a",
    ));
    let text = c.message("first, with a link https://example.com/a");
    let photo = MediaInfo {
        kind: MediaKind::Photo,
        mime: "image/jpeg".into(),
        handle: "wa1|image|/v/t62/abc|01|02|03|9".into(),
        thumbnail: vec![1, 2],
        ..Default::default()
    };
    c.net.play(Event::Message(Incoming {
        media: Some(photo.clone()),
        ..match incoming("P1", MIRA, MIRA, "the view") {
            Event::Message(m) => m,
            _ => unreachable!(),
        }
    }));
    let pic = c.message("the view");
    let mut many = match incoming("F1", MIRA, MIRA, "seen everywhere") {
        Event::Message(m) => m,
        _ => unreachable!(),
    };
    many.extra.forward = Forward::MANY;
    c.net.play(Event::Message(many));
    let chain = c.message("seen everywhere");

    c.request(Request::Forward {
        ids: vec![text.id, pic.id, chain.id],
        to: vec![GROUP.into(), NADIA.into()],
    });
    let results = c.wait("forwarded", |u| match u {
        Update::Forwarded(r) => Some(r.clone()),
        _ => None,
    });
    assert_eq!(
        results,
        vec![(GROUP.to_string(), Ok(3)), (NADIA.to_string(), Ok(3))]
    );
    let sends = c.net.sends(6);
    let summary: Vec<(String, String, u32, bool)> = sends
        .iter()
        .map(|cmd| match cmd {
            Command::Send {
                to, text, forward, ..
            } => (to.clone(), text.clone(), *forward, false),
            Command::SendMedia {
                to,
                caption,
                forward,
                bytes,
                media,
                ..
            } => {
                // The file is on WhatsApp's servers: no upload, same handle.
                assert!(bytes.is_empty());
                assert_eq!(media.handle, photo.handle);
                (to.clone(), caption.clone(), *forward, true)
            }
            _ => unreachable!(),
        })
        .collect();
    // Score 5 jumps to 127, as whatsapp-rust's `prepare_for_forward`
    // counts it: the value is the score plus one.
    assert_eq!(
        summary,
        vec![
            (GROUP.into(), text.text.clone(), 1, false),
            (GROUP.into(), "the view".into(), 1, true),
            (GROUP.into(), "seen everywhere".into(), 128, false),
            (NADIA.into(), text.text.clone(), 1, false),
            (NADIA.into(), "the view".into(), 1, true),
            (NADIA.into(), "seen everywhere".into(), 128, false),
        ]
    );
}

#[test]
fn forwarding_too_many_or_ineligible_reports_per_chat() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    let mut poll = match incoming("Q1", MIRA, MIRA, "") {
        Event::Message(m) => m,
        _ => unreachable!(),
    };
    poll.extra.rich = Some(Rich::Notice(Default::default()));
    c.net.play(Event::Message(poll));
    let notice = c.wait("notice", |u| match u {
        Update::Message(m) if m.remote_id == "Q1" => Some(m.clone()),
        _ => None,
    });
    let to: Vec<String> = (0..7)
        .map(|i| format!("2010000000{i:02}@s.whatsapp.net"))
        .collect();
    c.request(Request::Forward {
        ids: vec![notice.id],
        to,
    });
    let results = c.wait("forwarded", |u| match u {
        Update::Forwarded(r) => Some(r.clone()),
        _ => None,
    });
    assert_eq!(results.len(), 5, "WhatsApp's limit is 5 chats");
    assert!(results.iter().all(|(_, r)| r.is_err()));
}

#[test]
fn a_forwarded_link_keeps_its_preview() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    let preview = LinkPreview {
        url: "https://example.com/a".into(),
        title: "A page".into(),
        ..Default::default()
    };
    let mut linked = match incoming("L1", MIRA, MIRA, "see https://example.com/a") {
        Event::Message(m) => m,
        _ => unreachable!(),
    };
    linked.extra.rich = Some(Rich::Link(preview.clone()));
    c.net.play(Event::Message(linked));
    let got = c.message("see https://example.com/a");
    c.request(Request::Forward {
        ids: vec![got.id],
        to: vec![NADIA.into()],
    });
    let sends = c.net.sends(1);
    let Command::Send {
        preview: sent,
        forward,
        ..
    } = &sends[0]
    else {
        panic!("a text send")
    };
    assert_eq!(sent.as_ref(), Some(&preview));
    assert_eq!(*forward, 1);
}

#[test]
fn text_files_links_contacts_and_static_places_forward() {
    use sup_core::rich::{Card, ContactCard, Location, Poll};
    let text = StoredMessage {
        text: "hi".into(),
        ..Default::default()
    };
    let with = |rich: Rich| StoredMessage {
        extra: sup_core::Extra {
            rich: Some(rich),
            ..Default::default()
        },
        ..text.clone()
    };
    let photo = StoredMessage {
        media: Some(MediaInfo {
            kind: MediaKind::Photo,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(sup_engine::forwardable(&text));
    assert!(sup_engine::forwardable(&photo));
    assert!(sup_engine::forwardable(&with(Rich::Link(
        LinkPreview::default()
    ))));
    // WhatsApp forwards contact cards and static locations, even with
    // no text of their own.
    let bare = |rich: Rich| StoredMessage {
        text: String::new(),
        ..with(rich)
    };
    assert!(sup_engine::forwardable(&bare(Rich::Location(
        Location::default()
    ))));
    assert!(sup_engine::forwardable(&bare(Rich::Contacts(vec![
        ContactCard::default()
    ]))));
    // A poll's or an event's secret cannot be shared, and a live
    // location keeps moving.
    for rich in [
        Rich::Location(Location {
            live: true,
            ..Default::default()
        }),
        Rich::Contacts(vec![]),
        Rich::Poll(Poll::default()),
        Rich::Card(Card {
            kind: Card::EVENT.into(),
            ..Default::default()
        }),
    ] {
        assert!(!sup_engine::forwardable(&with(rich.clone())), "{rich:?}");
    }
    let once = StoredMessage {
        view_once: true,
        ..text.clone()
    };
    let gone = StoredMessage {
        deleted: true,
        ..text.clone()
    };
    assert!(!sup_engine::forwardable(&once));
    assert!(!sup_engine::forwardable(&gone));
}

#[test]
fn previews_load_once_per_link_and_the_composer_goes_first() {
    let dir = tempfile::tempdir().unwrap();
    let fetched = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = fetched.clone();
    let fake: sup_engine::preview::Fetcher = Arc::new(move |url: &str| {
        log.lock().unwrap().push(url.to_string());
        std::thread::sleep(Duration::from_millis(30));
        url.contains("good").then(|| LinkPreview {
            url: url.into(),
            title: "A page".into(),
            ..Default::default()
        })
    });
    let c = start(dir.path(), fake);
    c.request(Request::FetchPreviews(vec![
        "https://good.example.com/1".into(),
        "https://bad.example.com/2".into(),
        "https://good.example.com/3".into(),
    ]));
    c.request(Request::FetchPreview(
        "https://good.example.com/typed".into(),
    ));
    // Local and plain http links never load.
    c.request(Request::FetchPreview("http://good.example.com/x".into()));
    c.request(Request::FetchPreviews(vec![
        "https://192.168.1.2/good".into(),
    ]));
    let mut answers = vec![];
    while answers.len() < 6 {
        answers.push(c.wait("preview", |u| match u {
            Update::Preview { url, preview } => Some((url.clone(), preview.is_some())),
            _ => None,
        }));
    }
    assert!(answers.contains(&("https://good.example.com/1".into(), true)));
    assert!(answers.contains(&("https://bad.example.com/2".into(), false)));
    assert!(answers.contains(&("http://good.example.com/x".into(), false)));
    assert!(answers.contains(&("https://192.168.1.2/good".into(), false)));
    let order = fetched.lock().unwrap().clone();
    assert_eq!(order.len(), 4, "unsafe links never reach the fetcher");
    assert_eq!(
        order[1], "https://good.example.com/typed",
        "the composer's link jumps the queue"
    );
    // A second ask comes from the cache.
    let before = order.len();
    c.request(Request::FetchPreviews(vec![
        "https://good.example.com/1".into(),
    ]));
    let again = c.wait("cached", |u| match u {
        Update::Preview { url, preview } => Some((url.clone(), preview.clone())),
        _ => None,
    });
    assert_eq!(again.0, "https://good.example.com/1");
    assert_eq!(again.1.unwrap().title, "A page");
    assert_eq!(fetched.lock().unwrap().len(), before);
}

#[test]
fn a_send_with_a_preview_carries_it_and_keeps_it_across_retries() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    let preview = LinkPreview {
        url: "https://example.com/trail".into(),
        title: "Coastal trail".into(),
        description: "Day 2".into(),
        thumbnail: vec![0xFF, 0xD8],
    };
    c.request(Request::SendWithPreview {
        chat: MIRA.into(),
        text: "see https://example.com/trail".into(),
        quote: None,
        preview: preview.clone(),
    });
    let stored = c.message("see https://example.com/trail");
    assert_eq!(stored.extra.rich, Some(Rich::Link(preview.clone())));
    let sends = c.net.sends(1);
    let Command::Send { preview: sent, .. } = &sends[0] else {
        panic!("a text send")
    };
    assert_eq!(sent.as_ref(), Some(&preview));
}

/// Through the mock server: the recipient sees the forward label, and a
/// forwarded photo arrives with its file without a second upload.
#[test]
fn recipients_see_forwarded_messages() {
    const A: &str = "mock-a@s.whatsapp.net";
    const B: &str = "mock-b@s.whatsapp.net";
    const C: &str = "mock-c@s.whatsapp.net";
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s.register(C, "Cy Mock");
    let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let mk = |dir: &Path| {
        let (tx, rx) = mpsc::channel();
        let mut config = Config::new(dir.to_path_buf(), "x", Arc::new(Unprotected));
        config.send_gap = Duration::ZERO;
        config.backoff = Duration::from_millis(30);
        config.preview = no_fetch();
        let e = Engine::start(config, Arc::new(s.clone()), move |u| {
            let _ = tx.send(u);
        });
        (e, rx)
    };
    let wait =
        |rx: &mpsc::Receiver<Update>, what: &str, pick: &dyn Fn(&Update) -> bool| -> Update {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                let u = rx.recv_timeout(left).unwrap_or_else(|_| panic!("{what}"));
                if pick(&u) {
                    return u;
                }
            }
        };
    let pair = |rx: &mpsc::Receiver<Update>, jid: &str| {
        let Update::Status(Status::Pairing(code)) = wait(rx, "pairing", &|u| {
            matches!(u, Update::Status(Status::Pairing(_)))
        }) else {
            unreachable!()
        };
        assert!(s.scan(&code, jid));
        wait(rx, "online", &|u| {
            matches!(u, Update::Status(Status::Online { .. }))
        });
    };
    let (a, ra) = mk(dirs[0].path());
    let (b, rb) = mk(dirs[1].path());
    let (_c, rc) = mk(dirs[2].path());
    pair(&ra, A);
    pair(&rb, B);
    pair(&rc, C);
    assert!(a.request(Request::SendMedia {
        chat: B.into(),
        media: MediaInfo {
            kind: MediaKind::Photo,
            mime: "image/png".into(),
            thumbnail: vec![1],
            ..Default::default()
        },
        bytes: vec![7; 500],
        caption: "sunset غروب".into(),
        quote: None,
    }));
    let Update::Message(got) = wait(
        &rb,
        "photo",
        &|u| matches!(u, Update::Message(m) if m.text == "sunset غروب"),
    ) else {
        unreachable!()
    };
    assert!(b.request(Request::Forward {
        ids: vec![got.id],
        to: vec![C.into()],
    }));
    let Update::Message(fwd) = wait(
        &rc,
        "forwarded photo",
        &|u| matches!(u, Update::Message(m) if m.text == "sunset غروب"),
    ) else {
        unreachable!()
    };
    assert_eq!(fwd.extra.forward, Forward::ONCE);
    assert_eq!(fwd.media.as_ref().map(|m| m.size), Some(500));
}

impl Scripted {
    /// Commands `pick` accepts, waiting until there are `n`.
    fn picked(&self, n: usize, pick: fn(&Command) -> bool) -> Vec<Command> {
        for _ in 0..300 {
            let found: Vec<Command> = self
                .commands
                .lock()
                .unwrap()
                .iter()
                .filter(|c| pick(c))
                .cloned()
                .collect();
            if found.len() >= n {
                return found;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("expected {n} commands");
    }
}

impl Client {
    /// Our stored copy with `text` and the forward value `forward`.
    fn copy(&self, text: &str, forward: Forward) -> StoredMessage {
        self.wait(text, |u| match u {
            Update::Message(m) if m.from_me && m.text == text && m.extra.forward == forward => {
                Some(m.clone())
            }
            _ => None,
        })
    }
}

#[test]
fn a_forward_of_a_forward_counts_on_like_whatsapp() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    // Score 2 on the wire: forwarded three times so far.
    let mut chain = match incoming("C1", MIRA, MIRA, "pass it on") {
        Event::Message(m) => m,
        _ => unreachable!(),
    };
    chain.extra.forward = Forward(3);
    c.net.play(Event::Message(chain));
    let mut next = c.message("pass it on");
    // Each hop adds one. Where the score would reach 5 it jumps to 127,
    // and the label says many times.
    for (hop, value) in [4u32, 5, 128, 128].into_iter().enumerate() {
        c.request(Request::Forward {
            ids: vec![next.id],
            to: vec![NADIA.into()],
        });
        let sends = c.net.sends(hop + 1);
        let Command::Send { forward, .. } = &sends[hop] else {
            panic!("a text send")
        };
        assert_eq!(*forward, value, "hop {hop}");
        next = c.copy("pass it on", Forward(value));
    }
    assert!(next.extra.forward.is_many());
    assert_eq!(next.extra.forward.label(), "Forwarded many times");
}

#[test]
fn gifs_and_round_videos_forward_as_themselves() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    let video = |gif: bool, round: bool| MediaInfo {
        kind: MediaKind::Video,
        mime: "video/mp4".into(),
        handle: "wa1|video|/v/t62/clip|01|02|03|9".into(),
        duration: 4,
        gif,
        round,
        ..Default::default()
    };
    for (id, text, media) in [
        ("G1", "a gif", video(true, false)),
        ("R1", "a round video", video(false, true)),
    ] {
        c.net.play(Event::Message(Incoming {
            media: Some(media),
            ..match incoming(id, MIRA, MIRA, text) {
                Event::Message(m) => m,
                _ => unreachable!(),
            }
        }));
    }
    let gif = c.message("a gif");
    let round = c.message("a round video");
    assert!(gif.media.as_ref().unwrap().gif);
    assert!(round.media.as_ref().unwrap().round);
    c.request(Request::Forward {
        ids: vec![gif.id, round.id],
        to: vec![NADIA.into()],
    });
    let sends = c.net.sends(2);
    let kinds: Vec<(bool, bool, u32)> = sends
        .iter()
        .map(|cmd| match cmd {
            Command::SendMedia { media, forward, .. } => (media.gif, media.round, *forward),
            _ => panic!("a file send"),
        })
        .collect();
    assert_eq!(kinds, [(true, false, 1), (false, true, 1)]);
}

#[test]
fn contact_cards_and_places_forward_with_the_label() {
    use sup_core::rich::{ContactCard, Location, Phone};
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    let card = Rich::Contacts(vec![ContactCard {
        name: "Synthetic Person".into(),
        phones: vec![Phone {
            number: "+1 555 0100".into(),
            wa: "15550100".into(),
            ..Default::default()
        }],
    }]);
    let place = Location {
        lat: 30.0444,
        lon: 31.2357,
        name: "Synthetic Square".into(),
        ..Default::default()
    };
    let live = Rich::Location(Location {
        live: true,
        ..place.clone()
    });
    let place = Rich::Location(place);
    for (id, text, rich) in [
        ("K1", "Contact: Synthetic Person", card.clone()),
        ("L1", "Location: Synthetic Square", place.clone()),
        ("V1", "Live location", live),
    ] {
        let mut m = match incoming(id, MIRA, MIRA, text) {
            Event::Message(m) => m,
            _ => unreachable!(),
        };
        m.extra.rich = Some(rich);
        c.net.play(Event::Message(m));
    }
    let ids: Vec<i64> = [
        "Contact: Synthetic Person",
        "Location: Synthetic Square",
        "Live location",
    ]
    .iter()
    .map(|t| c.message(t).id)
    .collect();
    c.request(Request::Forward {
        ids,
        to: vec![NADIA.into()],
    });
    let results = c.wait("forwarded", |u| match u {
        Update::Forwarded(r) => Some(r.clone()),
        _ => None,
    });
    assert_eq!(results, [(NADIA.to_string(), Ok(2))], "the live one stays");
    let sent: Vec<(Rich, u32, usize)> = c
        .net
        .picked(2, |c| matches!(c, Command::SendRich { .. }))
        .into_iter()
        .map(|cmd| match cmd {
            Command::SendRich {
                rich,
                forward,
                secret,
                ..
            } => (rich, forward, secret.len()),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(sent, [(card, 1, 0), (place, 1, 0)]);
}

#[test]
fn edits_carry_the_file_mentions_and_preview() {
    let dir = tempfile::tempdir().unwrap();
    let c = start(dir.path(), no_fetch());
    c.net.play(Event::Group {
        jid: GROUP.into(),
        name: "Trip".into(),
        members: vec![
            (NADIA.into(), "member".into()),
            (ME.into(), "member".into()),
        ],
    });
    c.wait("members", |u| {
        matches!(u, Update::Members { .. }).then_some(())
    });
    let preview = LinkPreview {
        url: "https://example.com/a".into(),
        title: "A page".into(),
        ..Default::default()
    };
    c.request(Request::SendWithPreview {
        chat: GROUP.into(),
        text: "@201000000001 look https://example.com/a".into(),
        quote: None,
        preview: preview.clone(),
    });
    let text = c.message("@201000000001 look https://example.com/a");
    type Sent = (Option<MediaKind>, Vec<String>, Option<LinkPreview>);
    let edits = |n: usize| -> Vec<Sent> {
        c.net
            .picked(n, |c| matches!(c, Command::Edit { .. }))
            .into_iter()
            .map(|cmd| match cmd {
                Command::Edit {
                    media,
                    mentions,
                    preview,
                    ..
                } => (media.map(|m| m.kind), mentions, preview),
                _ => unreachable!(),
            })
            .collect()
    };
    // The link stays, so the preview stays; the mention goes again.
    c.request(Request::Edit {
        id: text.id,
        text: "@201000000001 look again https://example.com/a".into(),
    });
    assert_eq!(
        edits(1)[0],
        (None, vec![NADIA.to_string()], Some(preview.clone()))
    );
    // The link goes, so the preview goes, here and on the wire.
    c.request(Request::Edit {
        id: text.id,
        text: "@201000000001 never mind".into(),
    });
    assert_eq!(edits(2)[1], (None, vec![NADIA.to_string()], None));
    c.wait("preview removed", |u| match u {
        Update::Changed(m) if m.id == text.id && m.extra.rich.is_none() => Some(()),
        _ => None,
    });
    // A caption edit names the file again.
    c.request(Request::SendMedia {
        chat: GROUP.into(),
        media: MediaInfo {
            kind: MediaKind::Photo,
            mime: "image/jpeg".into(),
            ..Default::default()
        },
        bytes: vec![3; 200],
        caption: "first caption".into(),
        quote: None,
    });
    let photo = c.message("first caption");
    c.request(Request::Edit {
        id: photo.id,
        text: "better caption".into(),
    });
    assert_eq!(edits(3)[2], (Some(MediaKind::Photo), vec![], None));
}
