//! The reconnect catch-up after a day offline: about 1,500 offline items
//! replayed into the engine over a large archive. Synthetic data and a
//! scripted connection only; these are mock results, not live ones.
//!
//! The connector runs a stand-in library: each stanza makes a few trips to
//! a blocking pool, as whatsapp-rust's store does, then hands its events to
//! an adapter task that forwards them through the bounded queue. Like
//! sup-wa, it runs the library on a runtime of its own. With
//! `SUP_CATCHUP_SHARED=1` it runs on the engine's thread instead, as sup-wa
//! did before. There a stanza moves on only while the engine is idle, so
//! the library's drain time shows how long the engine holds the thread.

use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::{Duration, Instant},
};
use sup_core::Delivery;
use sup_engine::{Config, Engine, Update};
use sup_protocol::{ChatChange, Command, Connector, Contact, Event, Incoming, Link, Receipt};
use sup_store::{AccountStore, NewMessage, Unprotected};

const ME: &str = "15550009999@s.whatsapp.net";
const CHATS: usize = 600;
const GROUPS: usize = 100;
const MEMBERS: usize = 40;
const SEEDED: usize = 60_000;
const CONTACTS: usize = 3_000;
const ALIASES: usize = 2_000;
/// Trips to the blocking pool per stanza: session, identity and sender
/// key reads, then the commit.
const HOPS: usize = 4;
/// Stanzas in flight at once, like the library's drain permits.
const IN_FLIGHT: usize = 16;

fn pn(i: usize) -> String {
    format!("2010{i:08}@s.whatsapp.net")
}

fn lid(i: usize) -> String {
    format!("9{i:014}@lid")
}

fn group(i: usize) -> String {
    format!("1203630000{i:08}@g.us")
}

fn chat(i: usize) -> String {
    if i < GROUPS { group(i) } else { pn(i) }
}

/// A day of synthetic history: chats, members, contacts, aliases, push
/// names and messages, some of them ours.
fn seed(root: &Path, now: i64) {
    let store = AccountStore::open(root, "a", &Unprotected).unwrap();
    let archive = &store.archive;
    for c in 0..CHATS {
        archive
            .upsert_chat(&chat(c), &format!("Chat {c}"), c < GROUPS)
            .unwrap();
    }
    for g in 0..GROUPS {
        let members: Vec<(String, String)> = (0..MEMBERS)
            .map(|m| (lid(1_000 + g * MEMBERS + m), "member".to_string()))
            .collect();
        archive.set_members(&group(g), &members).unwrap();
    }
    for p in 0..CONTACTS {
        archive
            .upsert_contact(&pn(p), &format!("Contact {p}"))
            .unwrap();
    }
    let aliases: Vec<(String, String)> = (0..ALIASES).map(|i| (lid(1_000 + i), pn(i))).collect();
    archive.add_aliases(&aliases).unwrap();
    let pushes: Vec<(String, String)> = (0..ALIASES)
        .map(|i| (lid(1_000 + i), format!("Push {i}")))
        .collect();
    archive.set_push_names(&pushes).unwrap();
    let texts: Vec<String> = (0..SEEDED)
        .map(|i| format!("seeded message {i} about the meeting tomorrow في المكتب"))
        .collect();
    let ids: Vec<String> = (0..SEEDED).map(|i| format!("seed{i}")).collect();
    let chats: Vec<String> = (0..SEEDED).map(|i| chat(i % CHATS)).collect();
    let senders: Vec<String> = (0..SEEDED)
        .map(|i| {
            let c = i % CHATS;
            if c < GROUPS {
                lid(1_000 + c * MEMBERS + i % MEMBERS)
            } else {
                pn(c)
            }
        })
        .collect();
    let rows: Vec<NewMessage> = (0..SEEDED)
        .map(|i| {
            let mine = i % 5 == 0;
            NewMessage {
                chat: &chats[i],
                remote_id: &ids[i],
                sender: if mine { ME } else { &senders[i] },
                from_me: mine,
                text: &texts[i],
                ts: now - 86_400_000 + i as i64,
                delivery: if mine { Delivery::Sent } else { Delivery::None },
                ..Default::default()
            }
        })
        .collect();
    for chunk in rows.chunks(5_000) {
        archive.insert_many(chunk).unwrap();
    }
}

/// What one offline stanza turns into, as the adapter emits it.
fn backlog(now: i64) -> Vec<Vec<Event>> {
    let mut out = vec![];
    let mut fresh_alias = HashSet::new();
    for i in 0..1_000usize {
        let c = (i * 7) % 300;
        let (sender, name, mut events) = if c < GROUPS {
            // Members past the seeded aliases are new to the archive.
            let m = 1_000 + c * MEMBERS + i % MEMBERS + if i % 4 == 0 { 50_000 } else { 0 };
            let sender = lid(m);
            let mut events = vec![];
            if fresh_alias.insert(m) {
                events.push(Event::Aliases(vec![(sender.clone(), pn(m))]));
            }
            (sender, format!("Push {m} today"), events)
        } else {
            (pn(c), format!("Chat {c}"), vec![])
        };
        events.insert(
            0,
            Event::Message(Incoming {
                id: format!("off{i}"),
                chat: chat(c),
                chat_name: name.clone(),
                sender,
                sender_name: name,
                text: format!("offline message {i} ok see you soon 👍"),
                ts: now - 3_600_000 + i as i64 * 1_000,
                ..Default::default()
            }),
        );
        out.push(events);
    }
    for i in 0..400usize {
        // Receipts for our own seeded messages (every fifth) in direct
        // chats. CHATS is a multiple of 5, so chat c holds ours when c is.
        let c = GROUPS + 5 * (i % 100);
        let n = c + (i / 100) * CHATS;
        out.push(vec![Event::Receipt {
            chat: chat(c),
            id: format!("seed{n}"),
            from: chat(c),
            status: if i % 2 == 0 {
                Receipt::Delivered
            } else {
                Receipt::Read
            },
            ts: now,
        }]);
    }
    for p in 0..20usize {
        // On-demand history pages of 50 messages.
        let c = GROUPS + p * 3;
        let messages = (0..50)
            .map(|k| Incoming {
                id: format!("page{p}-{k}"),
                chat: chat(c),
                chat_name: format!("Chat {c}"),
                sender: pn(c),
                sender_name: format!("Chat {c}"),
                text: format!("older message {k}"),
                ts: now - 2 * 86_400_000 + k * 1_000,
                ..Default::default()
            })
            .collect();
        out.push(vec![Event::History {
            messages,
            last: false,
        }]);
    }
    for i in 0..40usize {
        out.push(vec![Event::ChatState {
            chat: chat(200 + i),
            change: ChatChange::Unread(3),
            ts: 0,
        }]);
    }
    for i in 0..40usize {
        out.push(vec![Event::Contacts(vec![Contact {
            jid: pn(CONTACTS + i),
            name: format!("New contact {i}"),
        }])]);
    }
    // Mix the kinds, as the server interleaves them.
    let mut mixed = vec![];
    let (mut msgs, mut rest): (Vec<_>, Vec<_>) = out
        .into_iter()
        .partition(|e| matches!(e[0], Event::Message(_)));
    msgs.reverse();
    rest.reverse();
    while !msgs.is_empty() || !rest.is_empty() {
        for _ in 0..2 {
            mixed.extend(msgs.pop());
        }
        mixed.extend(rest.pop());
    }
    mixed
}

#[derive(Clone, Default)]
struct Timings {
    connected: Option<Instant>,
    library_done: Option<Instant>,
    stanzas: usize,
}

/// Opens one connection that replays the backlog as described at the top.
struct Replay {
    stanzas: Mutex<Option<Vec<Vec<Event>>>>,
    timings: Arc<Mutex<Timings>>,
}

/// The stand-in library's own runtime, as in sup-wa.
fn library_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    })
}

fn shared_runtime() -> bool {
    std::env::var_os("SUP_CATCHUP_SHARED").is_some_and(|v| v == "1")
}

impl Connector for Replay {
    fn connect(&self, _token: Option<String>) -> Link {
        let handle = if shared_runtime() {
            tokio::runtime::Handle::current()
        } else {
            library_runtime().handle().clone()
        };
        let (ev_tx, ev_rx) = tokio::sync::mpsc::channel(256);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel::<Command>(64);
        tokio::spawn(async move { while cmd_rx.recv().await.is_some() {} });
        let stanzas = self.stanzas.lock().unwrap().take().unwrap_or_default();
        let timings = self.timings.clone();
        // The library's event handler hands events over without waiting.
        let (lib_tx, mut lib_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<Event>>();
        let adapter = ev_tx.clone();
        handle.spawn(async move {
            while let Some(events) = lib_rx.recv().await {
                for e in events {
                    if adapter.send(e).await.is_err() {
                        return;
                    }
                }
            }
        });
        let library = handle.clone();
        handle.spawn(async move {
            let _ = ev_tx
                .send(Event::Connected {
                    account: ME.into(),
                    name: "Me".into(),
                    token: "t".into(),
                })
                .await;
            timings.lock().unwrap().connected = Some(Instant::now());
            let permits = Arc::new(tokio::sync::Semaphore::new(IN_FLIGHT));
            let mut tasks = vec![];
            for events in stanzas {
                let permit = permits.clone().acquire_owned().await.unwrap();
                let lib_tx = lib_tx.clone();
                let timings = timings.clone();
                tasks.push(library.spawn(async move {
                    for _ in 0..HOPS {
                        let _ = tokio::task::spawn_blocking(|| std::hint::black_box(0)).await;
                    }
                    let _ = lib_tx.send(events);
                    timings.lock().unwrap().stanzas += 1;
                    drop(permit);
                }));
            }
            for t in tasks {
                let _ = t.await;
            }
            timings.lock().unwrap().library_done = Some(Instant::now());
            let _ = lib_tx.send(vec![Event::Message(Incoming {
                id: "marker".into(),
                chat: pn(CHATS - 1),
                sender: pn(CHATS - 1),
                text: "caught up".into(),
                ts: sup_protocol::now_ms(),
                ..Default::default()
            })]);
        });
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    }
}

#[test]
fn a_day_of_offline_items_drains_without_starving_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let now = sup_protocol::now_ms();
    let seeding = Instant::now();
    seed(dir.path(), now);
    eprintln!("Seeded in {:.1} s", seeding.elapsed().as_secs_f64());
    let stanzas = backlog(now);
    let count = stanzas.len();
    let events: usize = stanzas.iter().map(Vec::len).sum();
    let timings = Arc::new(Mutex::new(Timings::default()));
    let replay = Replay {
        stanzas: Mutex::new(Some(stanzas)),
        timings: timings.clone(),
    };
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(dir.path().to_path_buf(), "a", Arc::new(Unprotected));
    config.send_gap = Duration::ZERO;
    let engine = Engine::start(config, Arc::new(replay), move |u| {
        let _ = tx.send(u);
    });
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut published = 0usize;
    let mut chat_lists = 0usize;
    let engine_done = loop {
        match updates.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Update::Message(m)) if m.remote_id == "marker" => break Instant::now(),
            Ok(Update::Chats(_)) => chat_lists += 1,
            Ok(_) => published += 1,
            Err(_) => panic!("the backlog never drained"),
        }
    };
    drop(engine);
    let t = timings.lock().unwrap().clone();
    let start = t.connected.expect("connected");
    let library = t.library_done.expect("library finished") - start;
    let total = engine_done - start;
    eprintln!(
        "Mock result: {count} stanzas, {events} events. Library drained in {:.2} s; \
         engine caught up in {:.2} s; {chat_lists} chat lists and {published} other updates published",
        library.as_secs_f64(),
        total.as_secs_f64(),
    );
    assert_eq!(t.stanzas, count);

    let store = AccountStore::open(dir.path(), "a", &Unprotected).unwrap();
    for i in [0, 499, 999] {
        let c = (i * 7) % 300;
        let found = store.archive.find(&chat(c), &format!("off{i}")).unwrap();
        assert!(found.is_some(), "offline message {i} is stored");
    }
    let read = store
        .archive
        .by_remote(&format!("seed{}", GROUPS + 5))
        .unwrap();
    assert_eq!(
        read.map(|m| m.delivery),
        Some(Delivery::Read),
        "receipts apply"
    );
    let page = store.archive.messages(&chat(GROUPS), None, 1_000).unwrap();
    assert!(
        page.iter().any(|m| m.remote_id == "page0-0"),
        "history pages apply"
    );

    if !shared_runtime() {
        // The library never waits for the engine, and the engine finishes
        // well inside whatsapp-rust's 60 s offline sync timeout.
        assert!(
            library < Duration::from_secs(10),
            "library took {library:?}"
        );
        assert!(total < Duration::from_secs(60), "engine took {total:?}");
    }
}
