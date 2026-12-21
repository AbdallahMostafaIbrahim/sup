//! Structured messages against Sup's in-process mock server: rich content,
//! poll votes, pins, sync progress and cancelled downloads. Synthetic data
//! only. These are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::Duration,
};
use sup_core::rich::{Location, Poll};
use sup_core::{Extra, MediaInfo, MediaKind, Rich, Vote};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::{Event, Incoming, mock::MockServer};
use sup_store::Unprotected;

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

fn start(root: &Path, account: &str, server: &MockServer) -> Client {
    start_with_page(root, account, server, 100)
}

fn start_with_page(root: &Path, account: &str, server: &MockServer, page: usize) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), account, Arc::new(Unprotected));
    config.page = page;
    config.backoff = Duration::from_millis(30);
    config.max_backoff = Duration::from_millis(120);
    config.send_gap = Duration::ZERO;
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

fn incoming(id: &str, rich: Rich) -> Event {
    Event::Message(Incoming {
        id: id.into(),
        chat: A.into(),
        sender: A.into(),
        sender_name: "Ada Mock".into(),
        ts: 1_765_000_000_000,
        extra: Extra {
            rich: Some(rich),
            ..Default::default()
        },
        ..Default::default()
    })
}

#[test]
fn rich_messages_votes_pins_and_sync_progress_reach_the_ui() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let mut b = start(db.path(), "b", &s);
    b.pair(&s, B);

    let place = Rich::Location(Location {
        lat: 30.0459,
        lon: 31.2243,
        name: "Cairo Tower".into(),
        ..Default::default()
    });
    s.push(B, incoming("loc-1", place.clone()));
    let stored = b.wait("the location", |u| match u {
        Update::Message(m) if m.remote_id == "loc-1" => Some(m.clone()),
        _ => None,
    });
    assert_eq!(stored.extra.rich, Some(place.clone()));
    // A repeated delivery is stored once.
    s.push(B, incoming("loc-1", place.clone()));
    assert!(
        !b.drain(Duration::from_millis(200))
            .iter()
            .any(|u| matches!(u, Update::Message(m) if m.remote_id == "loc-1"))
    );

    let poll = Rich::Poll(Poll {
        question: "Lunch?".into(),
        options: vec!["Pizza".into(), "Salad".into()],
        selectable: 1,
    });
    s.push(B, incoming("poll-1", poll));
    b.wait("the poll", |u| {
        matches!(u, Update::Message(m) if m.remote_id == "poll-1").then_some(())
    });
    let vote = |voter: &str, options: &[&str], ts: i64| Event::PollVote {
        chat: A.into(),
        id: "poll-1".into(),
        voter: voter.into(),
        options: options.iter().map(|o| o.to_string()).collect(),
        ts,
    };
    s.push(B, vote(A, &["Pizza"], 10));
    s.push(B, vote(sup_core::ME, &["Salad"], 11));
    s.push(B, vote(A, &["Salad"], 12));
    let votes = b.wait("three votes", |u| match u {
        Update::Changed(m)
            if m.remote_id == "poll-1" && m.votes.len() == 2 && m.votes[0].options == ["Salad"] =>
        {
            Some(m.votes.clone())
        }
        _ => None,
    });
    assert_eq!(
        votes,
        [
            Vote {
                voter: sup_core::ME.into(),
                options: vec!["Salad".into()],
                ..Default::default()
            },
            Vote {
                voter: A.into(),
                options: vec!["Salad".into()],
                ..Default::default()
            },
        ]
    );

    s.push(
        B,
        Event::Pinned {
            chat: A.into(),
            id: "loc-1".into(),
            pinned: true,
            ts: 1_765_000_100_000,
        },
    );
    b.wait("the pin", |u| match u {
        Update::Changed(m) if m.remote_id == "loc-1" && m.pinned_at > 0 => Some(()),
        _ => None,
    });

    s.push(
        B,
        Event::Syncing {
            chats: 7,
            percent: Some(35),
            done: false,
        },
    );
    b.wait("sync progress", |u| match u {
        Update::Syncing {
            chats: 7,
            percent: Some(35),
            done: false,
        } => Some(()),
        _ => None,
    });

    // A restart reads the same content, votes and pin from the archive.
    b.stop();
    let mut b = start(db.path(), "b", &s);
    let page = b.wait("cached history", |u| match u {
        Update::History { chat, messages, .. } if chat == A => Some(messages.clone()),
        _ => None,
    });
    let loc = page.iter().find(|m| m.remote_id == "loc-1").unwrap();
    assert_eq!(loc.extra.rich, Some(place));
    assert!(loc.pinned_at > 0);
    let poll = page.iter().find(|m| m.remote_id == "poll-1").unwrap();
    assert_eq!(poll.votes.len(), 2);
    b.stop();
    let b = start_with_page(db.path(), "b", &s, 1);
    b.wait("pin beyond the first page", |u| match u {
        Update::Changed(m) if m.remote_id == "loc-1" && m.pinned_at > 0 => Some(()),
        _ => None,
    });
}

#[test]
fn pins_wait_for_their_history_chunk_and_respect_unpin() {
    let server = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &server);
    b.pair(&server, B);
    for (id, pinned) in [("one", true), ("two", true), ("two", false)] {
        server.push(
            B,
            Event::Pinned {
                chat: A.into(),
                id: id.into(),
                pinned,
                ts: 42,
            },
        );
    }
    let messages = ["one", "two"]
        .into_iter()
        .map(|id| Incoming {
            id: id.into(),
            chat: A.into(),
            sender: A.into(),
            text: id.into(),
            ts: 20,
            ..Default::default()
        })
        .collect();
    server.push(
        B,
        Event::History {
            messages,
            last: true,
        },
    );
    b.wait("the deferred pin", |u| match u {
        Update::Changed(m) if m.remote_id == "one" && m.pinned_at == 42 => Some(()),
        _ => None,
    });
    assert!(
        !b.drain(Duration::from_millis(100)).iter().any(|u| {
            matches!(u, Update::Changed(m) if m.remote_id == "two" && m.pinned_at > 0)
        })
    );
}

#[test]
fn a_cancelled_download_is_dropped_when_it_arrives() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    let bytes: Vec<u8> = (0..500).map(|i| (i % 251) as u8).collect();
    s.send_as(
        A,
        B,
        "",
        Some((
            MediaInfo {
                kind: MediaKind::Video,
                mime: "video/mp4".into(),
                size: 500,
                ..Default::default()
            },
            bytes,
        )),
    );
    let id = b.wait("a video", |u| match u {
        Update::Message(m) if m.media.is_some() => Some(m.id),
        _ => None,
    });
    s.hold_downloads(true);
    b.request(Request::Download { id, keep: false });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while s.parked_downloads() < 1 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    b.request(Request::CancelDownload(id));
    b.wait("the cancel", |u| match u {
        Update::DownloadCancelled { id: got, .. } if *got == id => Some(()),
        _ => None,
    });
    s.hold_downloads(false);
    assert!(
        !b.drain(Duration::from_millis(300))
            .iter()
            .any(|u| matches!(u, Update::Downloaded { id: got, .. } if *got == id)),
        "the file that arrives after a cancel is dropped"
    );
    // A new tap downloads it again.
    b.request(Request::Download { id, keep: false });
    let got = b.wait("the file", |u| match u {
        Update::Downloaded { id: got, bytes, .. } if *got == id => Some(bytes.len()),
        _ => None,
    });
    assert_eq!(got, 500);
    assert_eq!(s.downloads(), 2);
}

/// Wait until the server accepted `n` votes.
fn wait_votes(s: &MockServer, n: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while s.votes().len() < n {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {n} votes"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Our vote in a poll: what the poll shows for `me`, if anything.
fn my_vote(m: &sup_store::StoredMessage) -> Option<Vec<String>> {
    m.votes
        .iter()
        .find(|v| v.voter == sup_core::ME)
        .map(|v| v.options.clone())
}

#[test]
fn votes_apply_at_once_send_with_the_stored_key_and_revert_on_failure() {
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let mut b = start(db.path(), "b", &s);
    b.pair(&s, B);

    let poll = Rich::Poll(Poll {
        question: "Lunch?".into(),
        options: vec!["Pizza".into(), "كشري".into()],
        selectable: 1,
    });
    s.push(B, incoming("poll-v", poll));
    let id = b.wait("the poll", |u| match u {
        Update::Message(m) if m.remote_id == "poll-v" => Some(m.id),
        _ => None,
    });
    let vote = |option: &str| Request::Vote {
        id,
        option: option.into(),
    };

    // Without the poll's key, Sup cannot vote.
    b.request(vote("Pizza"));
    b.wait("no key", |u| {
        matches!(u, Update::Error(e) if e.contains("no key")).then_some(())
    });

    // The key follows the poll, as the adapter sends it. A vote from Ada
    // after it shows the key is stored.
    s.push(
        B,
        Event::PollKeys(vec![sup_core::PollKey {
            chat: A.into(),
            id: "poll-v".into(),
            creator: A.into(),
            secret: vec![0x5a; 32],
            options: vec![],
        }]),
    );
    s.push(
        B,
        Event::PollVote {
            chat: A.into(),
            id: "poll-v".into(),
            voter: A.into(),
            options: vec!["Pizza".into()],
            ts: 10,
        },
    );
    b.wait("Ada's vote", |u| match u {
        Update::Changed(m) if m.remote_id == "poll-v" && !m.votes.is_empty() => Some(()),
        _ => None,
    });

    // A tap applies at once and the vote reaches the server.
    b.request(vote("كشري"));
    b.wait("our vote", |u| match u {
        Update::Changed(m) if my_vote(m).as_deref() == Some(&["كشري".to_string()][..]) => {
            Some(())
        }
        _ => None,
    });
    wait_votes(&s, 1);
    assert_eq!(
        s.votes(),
        [sup_protocol::mock::CastVote {
            voter: B.into(),
            chat: A.into(),
            poll: "poll-v".into(),
            author: A.into(),
            options: vec!["كشري".into()],
        }]
    );

    // A single-choice poll swaps the choice.
    b.request(vote("Pizza"));
    b.wait("the swap", |u| match u {
        Update::Changed(m) if my_vote(m).as_deref() == Some(&["Pizza".to_string()][..]) => Some(()),
        _ => None,
    });
    // Tapping our choice again withdraws it.
    b.request(vote("Pizza"));
    b.wait("the withdrawal", |u| match u {
        Update::Changed(m) if m.remote_id == "poll-v" && my_vote(m).is_none() => Some(()),
        _ => None,
    });

    // A refused vote goes back to the earlier choice and says so. The
    // fault waits until the withdrawal reached the server.
    wait_votes(&s, 3);
    s.inject(sup_protocol::mock::Fault::FailNextSend);
    b.request(vote("Pizza"));
    let mut seen = vec![];
    b.wait("the revert", |u| {
        match u {
            Update::Changed(m) if m.remote_id == "poll-v" => seen.push(my_vote(m)),
            Update::Error(e) if e.contains("vote didn't send") => return Some(()),
            _ => {}
        }
        None
    });
    assert_eq!(seen, [Some(vec!["Pizza".to_string()]), None]);
    let sent: Vec<Vec<String>> = s.votes().into_iter().map(|v| v.options).collect();
    assert_eq!(
        sent,
        [vec!["كشري".to_string()], vec!["Pizza".to_string()], vec![]],
        "the refused vote never counted"
    );

    // After a restart the key comes from the archive: the new connection
    // gets it first, and voting still works.
    b.stop();
    let b = start(db.path(), "b", &s);
    b.online();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !s.primed_polls().contains(&"poll-v".to_string()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the new connection never got the poll key"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    b.request(vote("كشري"));
    wait_votes(&s, 4);
    assert_eq!(s.votes().last().unwrap().options, ["كشري"]);
}

const G: &str = "hikers@g.us";

/// Wait until `pick` holds for the server, polling.
fn until(what: &str, mut pick: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !pick() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn created_polls_events_contacts_and_locations_round_trip() {
    use sup_core::create;
    use sup_core::rich::{Rsvp, rsvp_tally};
    let s = server();
    s.group(G, "Hikers", &[A, B]);
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start(da.path(), "a", &s);
    a.pair(&s, A);
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);

    // Ada creates a poll in the group. It shows at once, keyed, and Bo
    // gets it with its key.
    let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let poll = create::poll("Which trail? أي طريق؟", &names(&["Lake", "Ridge"]), false).unwrap();
    a.request(Request::SendRich {
        chat: G.into(),
        rich: Rich::Poll(poll.clone()),
        quote: None,
    });
    let (mine, poll_id) = a.wait("our poll", |u| match u {
        Update::Message(m) if m.from_me && m.extra.rich == Some(Rich::Poll(poll.clone())) => {
            Some((m.id, m.remote_id.clone()))
        }
        _ => None,
    });
    let theirs = b.wait("the poll at Bo's", |u| match u {
        Update::Message(m) if m.remote_id == poll_id => Some(m.id),
        _ => None,
    });
    until("the poll on the server", || s.created().len() == 1);
    assert_eq!(s.created()[0].secret, 32, "a poll goes with its secret");

    // Ada votes in her own poll; Bo votes after his key arrived.
    a.request(Request::Vote {
        id: mine,
        option: "Lake".into(),
    });
    wait_votes(&s, 1);
    assert_eq!(s.votes()[0].author, sup_core::ME);
    b.drain(Duration::from_millis(200));
    b.request(Request::Vote {
        id: theirs,
        option: "Ridge".into(),
    });
    a.wait("Bo's vote", |u| match u {
        Update::Changed(m)
            if m.remote_id == poll_id
                && m.votes
                    .iter()
                    .any(|v| v.voter == B && v.options == ["Ridge"]) =>
        {
            Some(())
        }
        _ => None,
    });

    // An event: Bo answers "Going", Ada sees the count.
    let now = sup_protocol::now_ms();
    let event = create::event("Iftar", "Bring dates", now + 3_600_000, 0, "بيتنا", now).unwrap();
    a.request(Request::SendRich {
        chat: G.into(),
        rich: Rich::Card(event.clone()),
        quote: None,
    });
    let (event_id, event_mine) = a.wait("our event", |u| match u {
        Update::Message(m) if m.extra.rich == Some(Rich::Card(event.clone())) => {
            Some((m.remote_id.clone(), m.id))
        }
        _ => None,
    });
    let event_theirs = b.wait("the event at Bo's", |u| match u {
        Update::Message(m) if m.remote_id == event_id => Some(m.id),
        _ => None,
    });
    b.drain(Duration::from_millis(200));
    b.request(Request::Respond {
        id: event_theirs,
        response: Rsvp::Going,
    });
    a.wait("Bo's answer", |u| match u {
        Update::Changed(m) if m.remote_id == event_id && rsvp_tally(&m.votes).0 == [1, 0, 0] => {
            Some(())
        }
        _ => None,
    });
    assert_eq!(s.responses()[0].author, A);

    // Ada's answer applies at once; a refused one goes back with a note.
    a.request(Request::Respond {
        id: event_mine,
        response: Rsvp::Maybe,
    });
    a.wait("our answer", |u| match u {
        Update::Changed(m)
            if m.remote_id == event_id && rsvp_tally(&m.votes).1 == Some(Rsvp::Maybe) =>
        {
            Some(())
        }
        _ => None,
    });
    until("our answer on the server", || s.responses().len() == 2);
    s.inject(sup_protocol::mock::Fault::FailNextSend);
    a.request(Request::Respond {
        id: event_mine,
        response: Rsvp::NotGoing,
    });
    let mut seen = vec![];
    a.wait("the revert", |u| {
        match u {
            Update::Changed(m) if m.remote_id == event_id => seen.push(rsvp_tally(&m.votes).1),
            Update::Error(e) if e.contains("answer didn't send") => return Some(()),
            _ => {}
        }
        None
    });
    assert_eq!(seen, [Some(Rsvp::NotGoing), Some(Rsvp::Maybe)]);

    // Events go to direct chats too, as WhatsApp now allows.
    a.request(Request::SendRich {
        chat: B.into(),
        rich: Rich::Card(event.clone()),
        quote: None,
    });
    b.wait("the direct event", |u| match u {
        Update::Message(m)
            if !m.chat.ends_with("@g.us")
                && matches!(&m.extra.rich, Some(Rich::Card(c)) if c.is_event()) =>
        {
            Some(())
        }
        _ => None,
    });

    // A contact and a place go to Bo directly, without a secret.
    let card = create::contact("Mona منى", "201001234567@s.whatsapp.net").unwrap();
    let contacts = Rich::Contacts(vec![card]);
    a.request(Request::SendRich {
        chat: B.into(),
        rich: contacts.clone(),
        quote: None,
    });
    b.wait("the contact", |u| match u {
        Update::Message(m) if m.extra.rich == Some(contacts.clone()) => Some(()),
        _ => None,
    });
    let place = Rich::Location(create::location(30.0459, 31.2243, "Cairo Tower", "").unwrap());
    a.request(Request::SendRich {
        chat: B.into(),
        rich: place.clone(),
        quote: None,
    });
    b.wait("the place", |u| match u {
        Update::Message(m) if m.extra.rich == Some(place.clone()) => Some(()),
        _ => None,
    });
    let secrets: Vec<usize> = s.created().iter().map(|c| c.secret).collect();
    assert_eq!(secrets, [32, 32, 32, 0, 0]);

    // After a restart Ada's own poll still takes her vote.
    a.stop();
    let a = start(da.path(), "a", &s);
    a.online();
    until("the primed poll", || s.primed_polls().contains(&poll_id));
    a.request(Request::Vote {
        id: mine,
        option: "Ridge".into(),
    });
    until("the vote after a restart", || {
        s.votes()
            .iter()
            .any(|v| v.voter == A && v.options == ["Ridge"])
    });
}

#[test]
fn address_book_and_missed_calls_reach_the_ui() {
    use sup_core::rich::{Call, CallOutcome};
    let s = server();
    let db = tempfile::tempdir().unwrap();
    let b = start(db.path(), "b", &s);
    b.pair(&s, B);
    s.push(
        B,
        Event::Contacts(vec![sup_protocol::Contact {
            jid: "201000000001@s.whatsapp.net".into(),
            name: "Mona منى".into(),
        }]),
    );
    b.drain(Duration::from_millis(200));
    b.request(Request::AddressBook);
    let book = b.wait("the address book", |u| match u {
        Update::AddressBook(list) => Some(list.clone()),
        _ => None,
    });
    assert!(book.contains(&("201000000001@s.whatsapp.net".into(), "Mona منى".into())));

    let id = s.missed_call(B, A, true);
    let m = b.wait("the missed call", |u| match u {
        Update::Message(m) if m.remote_id == id => Some(m.clone()),
        _ => None,
    });
    assert_eq!(
        m.extra.rich,
        Some(Rich::Call(Call {
            video: true,
            outcome: CallOutcome::Missed,
            ..Default::default()
        }))
    );
    assert!(!m.from_me);
}
