//! The MCP host against a real engine and Sup's in-process mock server.
//! Each test speaks the private protocol the bridge speaks, so nothing
//! here relies on the bridge to enforce a rule. Synthetic data only.

use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{
    Config, Engine, Request, Status, Update,
    ask::Remote,
    meaning::{Ask, Setup},
};
use sup_mcp::{
    App, Host, Info, Level, Prepared, Rates, SendAs, Ui,
    host::{ACTIVITY_MAX, CLIENTS_MAX},
    wire::{self, Answer, Down, Up},
};
use sup_protocol::{Incoming, mock::MockServer};
use tokio::{
    io::{AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf},
    sync::oneshot,
};

const ME: &str = "15550100001@s.whatsapp.net";
const BO: &str = "15550100142@s.whatsapp.net";
const CY: &str = "15550100177@s.whatsapp.net";
const NOOR_A: &str = "15550100181@s.whatsapp.net";
const NOOR_B: &str = "15550100182@s.whatsapp.net";
const TEAM: &str = "team@g.us";

/// Stands in for the window. Drafts and opened chats are kept to check.
#[derive(Default)]
struct Window {
    remote: Mutex<Option<Remote>>,
    asked: Mutex<Vec<Ui>>,
}

struct Shared(Arc<Window>);

impl App for Shared {
    fn remote(&self) -> Option<Remote> {
        self.0.remote.lock().unwrap().clone()
    }
    fn prepare(&self, path: &Path, _: SendAs, _: bool) -> Result<Prepared, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        Ok(Prepared {
            media: MediaInfo {
                kind: MediaKind::Document,
                mime: "text/plain".into(),
                size: bytes.len() as u64,
                file_name: path.file_name().unwrap().to_string_lossy().into(),
                ..Default::default()
            },
            bytes,
            file: None,
        })
    }
    fn save(&self, name: &str, _: &[u8]) -> Result<PathBuf, String> {
        Ok(PathBuf::from(name))
    }
    fn ui(&self, action: Ui, done: oneshot::Sender<Result<Value, String>>) {
        self.0.asked.lock().unwrap().push(action);
        let _ = done.send(Ok(json!({})));
    }
    fn changed(&self) {}
}

struct World {
    server: MockServer,
    host: Arc<Host>,
    window: Arc<Window>,
    engine: Option<Engine>,
    root: tempfile::TempDir,
}

impl Drop for World {
    fn drop(&mut self) {
        self.host.stop();
        self.engine.take();
    }
}

/// A made-up model for search by meaning: food words point one way, all
/// other text another. Nothing downloads.
struct Food;

impl sup_embed::Embedder for Food {
    fn embed(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let one = |t: &&str| {
            let food = ["koshary", "dinner", "مطعم"].iter().any(|w| t.contains(w));
            let mut v = vec![0f32; sup_store::DIMS];
            let half = v.len() / 2;
            let at = if food { 0 } else { 100 };
            v[at..at + 8].fill(1.0);
            v[half + at..half + at + 8].fill(1.0);
            sup_embed::normalize(&mut v);
            v
        };
        Ok(texts.iter().map(one).collect())
    }

    fn dims(&self) -> usize {
        sup_store::DIMS
    }
}

fn food() -> Setup {
    Setup {
        model: sup_embed::model::Model {
            id: "food".into(),
            files: vec![],
            min_score: 0.5,
            margin: 1.0,
        },
        load: Arc::new(|_| Ok(Box::new(Food))),
        ..Default::default()
    }
}

/// Limits that never get in the way of a test about something else.
fn open_rates() -> Rates {
    let mut r = Rates::default();
    r.sends.burst = 100_000;
    r.writes.burst = 100_000;
    r.recipients = 1000;
    r
}

fn incoming(n: i64, chat: &str, name: &str, text: &str) -> Incoming {
    Incoming {
        id: format!("seed-{chat}-{n}"),
        chat: chat.into(),
        chat_name: name.into(),
        sender: chat.into(),
        sender_name: name.into(),
        text: text.into(),
        ts: 1_760_000_000_000 + n * 1000,
        ..Default::default()
    }
}

impl World {
    fn new(level: Level, rates: Rates, history: Vec<Incoming>) -> Self {
        Self::paced(level, rates, history, Duration::ZERO)
    }

    fn paced(level: Level, rates: Rates, history: Vec<Incoming>, gap: Duration) -> Self {
        let server = MockServer::new();
        server.register(ME, "Ada Mock");
        server.register(BO, "Bo Mock");
        server.register(CY, "Cy Mock");
        server.register(NOOR_A, "Noor Mock");
        server.register(NOOR_B, "Noor Mock");
        server.group(TEAM, "Team فريق", &[ME, BO, CY]);
        let count = history.len();
        server.seed_history(ME, history, 1000);
        server.set_auto_pair(Some(ME));
        let root = tempfile::tempdir().unwrap();
        let window = Arc::new(Window::default());
        let host = Arc::new(Host::new(
            Arc::new(Shared(window.clone())),
            Info {
                version: "test".into(),
                mode: "mock".into(),
                pipe: wire::pipe_name("test", root.path()),
                data: root.path().into(),
                rates,
            },
        ));
        host.set_level(level);
        host.set_locked(false);
        host.on_without_pipe();
        let mut config = Config::new(
            root.path().to_path_buf(),
            "alpha",
            Arc::new(sup_store::Unprotected),
        );
        config.backoff = Duration::from_millis(30);
        config.send_gap = gap;
        config.meaning = food();
        let (tx, online) = std::sync::mpsc::channel();
        let heard: Arc<OnceLock<Arc<Host>>> = Arc::default();
        let _ = heard.set(host.clone());
        let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
            if let Some(h) = heard.get() {
                h.observe(&u);
            }
            if matches!(u, Update::Status(Status::Online { .. })) {
                let _ = tx.send(());
            }
        });
        *window.remote.lock().unwrap() = engine.remote();
        online.recv_timeout(Duration::from_secs(20)).unwrap();
        let w = Self {
            server,
            host,
            window,
            engine: Some(engine),
            root,
        };
        if count > 0 {
            rt().block_on(async {
                let mut c = w.client().await;
                wait(Duration::from_secs(120), async || {
                    c.ok("get_status", json!({})).await["messages"] == count
                })
                .await;
            });
        }
        w
    }

    async fn client(&self) -> Client {
        self.named("Test").await
    }

    async fn named(&self, name: &str) -> Client {
        let (near, far) = tokio::io::duplex(1 << 20);
        let host = self.host.clone();
        tokio::spawn(async move { host.serve(far).await });
        let (from, to) = tokio::io::split(near);
        let mut c = Client {
            from: BufReader::new(from),
            to,
            next: 0,
            tools: vec![],
        };
        c.send(&Up::Hello {
            version: wire::VERSION,
            client: name.into(),
            client_version: "1".into(),
        })
        .await;
        if let Some(Down::Welcome { tools, .. }) = c.read().await {
            c.tools = tools.into_iter().map(|t| t.name).collect();
        }
        c
    }

    /// Bo writes, and the test learns the message's archive ID.
    async fn bo_says(&self, c: &mut Client, text: &str) -> i64 {
        self.server.send_as(BO, ME, text, None);
        self.find(c, BO, text).await
    }

    async fn find(&self, c: &mut Client, chat: &str, text: &str) -> i64 {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let out = c.call("read_messages", json!({"chat": chat})).await;
            let found = out.json["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m["untrusted_text"] == text)
                .and_then(|m| m["id"].as_i64());
            if let Some(id) = found {
                return id;
            }
            assert!(Instant::now() < end, "{text} never arrived");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

struct Client {
    from: BufReader<ReadHalf<DuplexStream>>,
    to: WriteHalf<DuplexStream>,
    next: u64,
    tools: Vec<String>,
}

impl Client {
    async fn send(&mut self, up: &Up) {
        wire::write(&mut self.to, up).await.unwrap();
    }

    async fn read(&mut self) -> Option<Down> {
        wire::read(&mut self.from, wire::OUT_MAX).await.ok()
    }

    async fn start(&mut self, name: &str, arguments: Value) -> u64 {
        self.next += 1;
        let id = self.next;
        self.send(&Up::Call {
            id,
            name: name.into(),
            arguments: arguments.as_object().cloned().unwrap(),
        })
        .await;
        id
    }

    /// `None` when Sup closed the connection.
    async fn answer(&mut self, want: u64) -> Option<Answer> {
        loop {
            if let Down::Result { id, answer } = self.read().await?
                && id == want
            {
                return Some(answer);
            }
        }
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Answer {
        let id = self.start(name, arguments).await;
        self.answer(id).await.expect("an answer")
    }

    async fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let a = self.call(name, arguments).await;
        assert!(!a.error, "{name}: {}", a.json);
        a.json
    }

    async fn code(&mut self, name: &str, arguments: Value) -> String {
        let a = self.call(name, arguments).await;
        assert!(a.error, "{name} worked: {}", a.json);
        a.json["error"]["code"].as_str().unwrap().into()
    }
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

async fn wait(limit: Duration, mut done: impl AsyncFnMut() -> bool) {
    let end = Instant::now() + limit;
    while !done().await {
        assert!(Instant::now() < end, "timed out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn the_level_is_enforced_by_the_host_not_the_tool_list() {
    let w = World::new(
        Level::Read,
        open_rates(),
        vec![incoming(1, BO, "Bo Mock", "hi")],
    );
    rt().block_on(async {
        let mut c = w.client().await;
        assert!(c.tools.contains(&"read_messages".into()));
        assert!(!c.tools.contains(&"send_message".into()));
        // The client asks for tools it was never shown.
        for (tool, args) in [
            ("send_message", json!({"chat": BO, "text": "no"})),
            ("set_draft", json!({"chat": BO, "text": "no"})),
            ("set_blocked", json!({"person": BO, "blocked": true})),
        ] {
            assert_eq!(c.code(tool, args).await, "not_allowed", "{tool}");
        }
        w.host.set_level(Level::Write);
        let Some(Down::Tools { tools }) = c.read().await else {
            panic!("the new tool list")
        };
        assert!(tools.iter().any(|t| t.name == "send_message"));
        assert!(!tools.iter().any(|t| t.name == "set_blocked"));
        c.ok("send_message", json!({"chat": BO, "text": "yes"}))
            .await;
        assert_eq!(
            c.code("set_blocked", json!({"person": BO, "blocked": true}))
                .await,
            "not_allowed"
        );
        assert!(!w.server.is_blocked(BO));

        w.host.set_level(Level::Full);
        c.ok("set_blocked", json!({"person": BO, "blocked": true}))
            .await;
        assert!(w.server.is_blocked(BO));
        c.ok("set_blocked", json!({"person": BO, "blocked": false}))
            .await;
        assert!(!w.server.is_blocked(BO));
        let asked = w.window.asked.lock().unwrap();
        assert!(asked.iter().all(|u| matches!(u, Ui::Settings)));
    });
}

#[test]
fn a_locked_sup_refuses_reads_and_writes_and_hides_running_reads() {
    let w = World::new(
        Level::Full,
        open_rates(),
        vec![incoming(1, BO, "Bo Mock", "hi")],
    );
    rt().block_on(async {
        let mut c = w.client().await;
        let waiting = c
            .start("wait_for_messages", json!({"timeout_seconds": 60}))
            .await;
        // Let it start before the lock.
        c.ok("get_status", json!({})).await;
        w.host.set_locked(true);
        for (tool, args) in [
            ("get_status", json!({})),
            ("read_messages", json!({"chat": BO})),
            ("send_message", json!({"chat": BO, "text": "no"})),
            (
                "set_app_setting",
                json!({"setting": "privacy", "value": "off"}),
            ),
        ] {
            assert_eq!(c.code(tool, args).await, "locked", "{tool}");
        }
        w.server.send_as(BO, ME, "secret", None);
        let a = c.answer(waiting).await.unwrap();
        assert_eq!(a.json["error"]["code"], "locked");
        assert!(!a.json.to_string().contains("secret"));
        w.host.set_locked(false);
        c.ok("get_status", json!({})).await;
    });
}

/// Open the real endpoint, as the bridge does.
#[cfg(windows)]
fn reach(pipe: &str) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(pipe)
}

#[cfg(target_os = "macos")]
fn reach(pipe: &str) -> std::io::Result<tokio::net::UnixStream> {
    let stream = sup_platform::mac::socket::connect(Path::new(pipe))?;
    stream.set_nonblocking(true)?;
    tokio::net::UnixStream::from_std(stream)
}

#[test]
fn turning_it_off_disconnects_running_clients_at_once() {
    let w = World::new(Level::Full, open_rates(), vec![]);
    // The real pipe, as the bridge uses it.
    w.host.stop();
    assert!(!w.host.on());
    w.host.start();
    #[cfg(any(windows, target_os = "macos"))]
    rt().block_on(async {
        let pipe = wire::pipe_name("test", w.root.path());
        let mut open = None;
        wait(Duration::from_secs(5), async || {
            open = reach(&pipe).ok();
            open.is_some()
        })
        .await;
        let (from, mut to) = tokio::io::split(open.unwrap());
        let mut from = BufReader::new(from);
        let hello = Up::Hello {
            version: wire::VERSION,
            client: "Pipe".into(),
            client_version: String::new(),
        };
        wire::write(&mut to, &hello).await.unwrap();
        let first: Down = wire::read(&mut from, wire::OUT_MAX).await.unwrap();
        assert!(matches!(first, Down::Welcome { .. }));
        assert_eq!(w.host.clients()[0].name, "Pipe");
        let call = Up::Call {
            id: 1,
            name: "wait_for_messages".into(),
            arguments: json!({"timeout_seconds": 60}).as_object().cloned().unwrap(),
        };
        wire::write(&mut to, &call).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let at = Instant::now();
        w.host.stop();
        let end = wire::read::<Down>(&mut from, wire::OUT_MAX).await;
        assert!(matches!(end, Err(wire::Broken::Closed)));
        eprintln!("MEASURED off to disconnected: {:?}", at.elapsed());
        assert!(at.elapsed() < Duration::from_secs(1));
        assert!(w.host.clients().is_empty());
        // Nothing listens any more.
        assert_eq!(
            reach(&pipe).map(|_| ()).unwrap_err().raw_os_error(),
            Some(2)
        );
        // The call that was cut off is in the log.
        assert_eq!(w.host.activity()[0].result, "cancelled");
    });
}

/// The socket's own rules are tested in sup-platform. This is the host's
/// side: what Settings shows, and turning the server on and off.
#[cfg(target_os = "macos")]
#[test]
fn one_host_serves_a_socket_and_it_comes_and_goes_with_the_switch() {
    use std::os::unix::fs::MetadataExt;
    let root = tempfile::tempdir().unwrap();
    let host = |pipe: String| {
        let host = Host::new(
            Arc::new(Shared(Arc::default())),
            Info {
                version: "test".into(),
                mode: "mock".into(),
                pipe,
                data: root.path().into(),
                rates: open_rates(),
            },
        );
        host.set_locked(false);
        host
    };
    let pipe = wire::pipe_name("test", root.path());
    let socket = Path::new(&pipe);
    let (first, second) = (host(pipe.clone()), host(pipe.clone()));
    assert!(!socket.exists(), "nothing is there while off");
    rt().block_on(async {
        let soon = Duration::from_secs(5);
        first.start();
        wait(soon, async || reach(&pipe).is_ok()).await;
        let made = socket.symlink_metadata().unwrap().ino();
        assert_eq!(socket.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            socket.parent().unwrap().metadata().unwrap().mode() & 0o777,
            0o700
        );

        // A second Sup says why and leaves the first alone.
        second.start();
        wait(soon, async || second.problem().is_some()).await;
        assert!(second.problem().unwrap().contains("another Sup"));
        second.stop();
        assert_eq!(second.problem(), None);
        assert_eq!(socket.symlink_metadata().unwrap().ino(), made);
        assert!(reach(&pipe).is_ok() && first.problem().is_none());

        // Off removes it before `stop` returns. On again works at once.
        for _ in 0..50 {
            first.stop();
            assert!(!socket.exists());
            first.start();
        }
        wait(soon, async || reach(&pipe).is_ok()).await;
        assert_eq!(first.problem(), None);
        drop(first);
        assert!(!socket.exists());

        // An unusable address is reported, not a panic.
        let long = host(format!("/tmp/{}/a.sock", "x".repeat(120)));
        long.start();
        wait(soon, async || long.problem().is_some()).await;
        assert!(long.problem().unwrap().contains("too long"));
    });
}

#[test]
fn names_never_guess_a_recipient() {
    let w = World::new(
        Level::Write,
        open_rates(),
        vec![
            incoming(1, NOOR_A, "Noor Mock", "one"),
            incoming(2, NOOR_B, "Noor Mock", "two"),
            incoming(3, BO, "Bo Mock", "three"),
        ],
    );
    rt().block_on(async {
        let mut c = w.client().await;
        let a = c
            .call("send_message", json!({"chat": "Noor Mock", "text": "x"}))
            .await;
        assert!(a.error);
        let code = a.json["error"]["code"].as_str().unwrap();
        assert_eq!(code, "ambiguous_recipient", "{}", a.json);
        let ids = a.json["error"]["candidates"].to_string();
        assert!(ids.contains(NOOR_A) && ids.contains(NOOR_B), "{ids}");
        for bad in ["Nobody", "Noor", "999999999", "x@s.whatsapp.net", " "] {
            let code = c
                .code("send_message", json!({"chat": bad, "text": "x"}))
                .await;
            assert!(
                ["unknown_recipient", "ambiguous_recipient"].contains(&code.as_str()),
                "{bad}: {code}"
            );
        }
        let out = c
            .ok("send_message", json!({"chat": NOOR_B, "text": "you"}))
            .await;
        assert_eq!(
            (&out["status"], &out["chat"]["id"]),
            (&json!("sent"), &json!(NOOR_B))
        );
        // A status post reaches everyone, so it is no recipient.
        let code = c
            .code(
                "send_message",
                json!({"chat": "status@broadcast", "text": "x"}),
            )
            .await;
        assert!(["unknown_recipient", "not_allowed"].contains(&code.as_str()));
    });
}

#[test]
fn searching_by_meaning_follows_its_switch_and_finds_other_words() {
    let w = World::new(Level::Read, open_rates(), vec![]);
    rt().block_on(async {
        let mut c = w.client().await;
        let koshary = w.bo_says(&mut c, "koshary at eight?").await;
        w.bo_says(&mut c, "the car is fixed").await;
        let gone = w.bo_says(&mut c, "dinner is cancelled").await;
        let ask = json!({"text": "مطعم", "mode": "meaning"});
        let off = c.call("search_messages", ask.clone()).await;
        assert_eq!(off.json["error"]["code"], "meaning_off");

        assert!(
            w.engine
                .as_ref()
                .unwrap()
                .request(Request::Meaning(Ask::On))
        );
        let end = Instant::now() + Duration::from_secs(20);
        let out = loop {
            let out = c.call("search_messages", ask.clone()).await;
            if out.json["coverage"] == "full" {
                break out.json;
            }
            assert!(Instant::now() < end, "{}", out.json);
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let mut ids: Vec<_> = out["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_i64().unwrap())
            .collect();
        ids.sort();
        assert_eq!(ids, [koshary, gone]);
        assert!(out["messages"][0]["score"].as_f64().unwrap() > 0.9);
        assert!(out["notice"].is_string());

        // Filters still hold, and nothing counts as read.
        let mine = json!({"text": "مطعم", "mode": "meaning", "from": "me"});
        assert_eq!(c.ok("search_messages", mine).await["messages"], json!([]));
        let one = json!({"text": "مطعم", "mode": "meaning", "limit": 1, "chat": BO});
        let one = c.ok("search_messages", one).await;
        assert_eq!(one["messages"].as_array().unwrap().len(), 1);
        assert_eq!(w.server.read_commands(), 0);

        w.host.set_locked(true);
        let locked = c.call("search_messages", ask).await;
        assert_eq!(locked.json["error"]["code"], "locked");
    });
}

#[test]
fn reading_sends_no_receipts_and_keeps_chats_unread() {
    let w = World::new(Level::Full, open_rates(), vec![]);
    rt().block_on(async {
        let mut c = w.client().await;
        let id = w.bo_says(&mut c, "hello").await;
        c.ok("list_chats", json!({"filter": "unread"})).await;
        c.ok("get_chat", json!({"chat": BO})).await;
        c.ok("get_message", json!({"message_id": id, "context": 5}))
            .await;
        c.ok("search_messages", json!({"text": "hello"})).await;
        c.ok("list_media", json!({"chat": BO})).await;
        c.ok(
            "wait_for_messages",
            json!({"cursor": 0, "timeout_seconds": 0}),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(w.server.read_commands(), 0);
        assert!(w.server.played_receipts().is_empty());
        let chat = c.ok("get_chat", json!({"chat": BO})).await;
        assert_eq!(chat["unread"], 1);
        // Marking it read on purpose is a write.
        c.ok(
            "update_chats",
            json!({"chats": [BO], "action": "mark_read"}),
        )
        .await;
        let chat = c.ok("get_chat", json!({"chat": BO})).await;
        assert_eq!(chat["unread"], 0);
    });
}

#[test]
fn deleted_and_view_once_content_never_leaves() {
    let mut once = incoming(1, BO, "Bo Mock", "see me once");
    once.view_once = true;
    let w = World::new(Level::Full, open_rates(), vec![once]);
    rt().block_on(async {
        let mut c = w.client().await;
        let gone = w.server.send_as(BO, ME, "regretted words", None);
        let id = w.find(&mut c, BO, "regretted words").await;
        w.server.revoke_message(BO, ME, &gone);
        wait(Duration::from_secs(5), async || {
            c.ok("get_message", json!({"message_id": id})).await["deleted"] == true
        })
        .await;
        let page = c.ok("read_messages", json!({"chat": BO})).await;
        let list = page["messages"].as_array().unwrap();
        let hidden = list.iter().find(|m| m["view_once"] == true).unwrap();
        let hidden = hidden["id"].as_i64().unwrap();
        let mut all = page.to_string();
        for (tool, args) in [
            ("list_chats", json!({})),
            ("get_message", json!({"message_id": id, "context": 20})),
            ("get_message", json!({"message_id": hidden})),
            ("search_messages", json!({"text": "regretted"})),
            ("search_messages", json!({"text": "once"})),
            (
                "wait_for_messages",
                json!({"cursor": 0, "timeout_seconds": 0}),
            ),
        ] {
            all += &c.ok(tool, args).await.to_string();
        }
        assert!(!all.contains("regretted words"), "{all}");
        assert!(!all.contains("see me once"), "{all}");
        for id in [id, hidden] {
            for (tool, args) in [
                ("get_media", json!({"message_id": id})),
                ("save_media", json!({"message_id": id})),
                ("forward_messages", json!({"message_ids": [id], "to": [CY]})),
            ] {
                assert_eq!(c.code(tool, args).await, "not_available", "{tool}");
            }
        }
    });
}

#[test]
fn pages_cover_a_large_history_once_and_stay_small() {
    const N: i64 = 20_000;
    let history = (0..N)
        .map(|n| incoming(n, BO, "Bo Mock", &format!("message {n} رسالة رقم {n}")))
        .collect();
    let w = World::new(Level::Read, open_rates(), history);
    rt().block_on(async {
        let mut c = w.client().await;
        let (mut seen, mut before) = (vec![], None::<i64>);
        let at = Instant::now();
        loop {
            let mut args = json!({"chat": BO, "limit": 200});
            if let Some(b) = before {
                args["before_id"] = b.into();
            }
            let page = c.ok("read_messages", args).await;
            let ids: Vec<i64> = page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_i64().unwrap())
                .collect();
            seen.extend(ids.into_iter().rev());
            match page["next_before_id"].as_i64() {
                Some(b) => before = Some(b),
                None => break,
            }
        }
        eprintln!("MEASURED {N} messages in pages of 200: {:?}", at.elapsed());
        assert_eq!(seen.len(), N as usize);
        let mut unique = seen.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), N as usize);

        let at = Instant::now();
        let found = c
            .ok("search_messages", json!({"text": "رسالة 19999"}))
            .await;
        eprintln!("MEASURED search over {N}: {:?}", at.elapsed());
        assert_eq!(found["messages"].as_array().unwrap().len(), 1);

        // Many calls at once, from several programs.
        let at = Instant::now();
        let mut jobs = tokio::task::JoinSet::new();
        for i in 0..6 {
            let mut c = w.named(&format!("Program {i}")).await;
            jobs.spawn(async move {
                let mut ids = vec![];
                for _ in 0..25 {
                    ids.push(c.start("read_messages", json!({"chat": BO})).await);
                }
                let (mut done, mut times) = (0, vec![]);
                let at = Instant::now();
                while done < ids.len() {
                    if let Some(Down::Result { answer, .. }) = c.read().await {
                        assert!(!answer.error, "{}", answer.json);
                        times.push(at.elapsed());
                        done += 1;
                    }
                }
                times
            });
        }
        let mut times: Vec<Duration> = jobs.join_all().await.concat();
        times.sort();
        eprintln!(
            "MEASURED 150 reads from 6 programs: {:?}, median {:?}, slowest {:?}",
            at.elapsed(),
            times[times.len() / 2],
            times.last().unwrap()
        );
    });
}

#[test]
fn malformed_input_is_answered_or_cut_off() {
    let w = World::new(
        Level::Full,
        open_rates(),
        vec![incoming(1, BO, "Bo Mock", "hi")],
    );
    rt().block_on(async {
        let mut c = w.client().await;
        for (tool, args) in [
            ("read_messages", json!({})),
            ("read_messages", json!({"chat": 5})),
            ("read_messages", json!({"chat": BO, "limit": 0})),
            ("read_messages", json!({"chat": BO, "limit": 1e9})),
            ("read_messages", json!({"chat": BO, "extra": true})),
            (
                "read_messages",
                json!({"chat": BO, "before_id": 1, "after_id": 1}),
            ),
            ("search_messages", json!({})),
            ("search_messages", json!({"text": "a", "after": "soon"})),
            ("search_messages", json!({"text": "a", "mode": "semantic"})),
            ("search_messages", json!({"mode": "meaning", "from": "Bo"})),
            (
                "search_messages",
                json!({"text": "a", "mode": "meaning", "before_id": 9}),
            ),
            ("send_message", json!({"chat": BO, "text": "   "})),
            (
                "send_message",
                json!({"chat": BO, "text": "x".repeat(65_537)}),
            ),
            (
                "send_poll",
                json!({"chat": BO, "question": "Q", "options": ["one"]}),
            ),
            (
                "set_app_setting",
                json!({"setting": "passcode", "value": "off"}),
            ),
            (
                "set_app_setting",
                json!({"setting": "mcp-level", "value": "full"}),
            ),
        ] {
            assert_eq!(
                c.code(tool, args.clone()).await,
                "invalid_arguments",
                "{tool} {args}"
            );
        }
        assert_eq!(c.code("logout", json!({})).await, "unknown_tool");
        assert_eq!(
            c.code("get_message", json!({"message_id": i64::MAX})).await,
            "not_found"
        );
        // Quotes and wildcards are words to find, not syntax.
        for odd in ["\"", "* OR 1=1 --", "NEAR(", "%_%", "\u{202e}\u{0}"] {
            let _ = c.call("search_messages", json!({"text": odd})).await;
        }
        c.ok("get_status", json!({})).await;

        for junk in [&b"not json\n"[..], b"{\"type\":\"nope\"}\n", b"\xff\xfe\n"] {
            let mut c = w.client().await;
            c.to.write_all(junk).await.unwrap();
            assert!(c.read().await.is_none(), "closed");
        }
        let mut c = w.client().await;
        let long = vec![b'a'; wire::IN_MAX as usize + 10];
        let _ = c.to.write_all(&long).await;
        assert!(c.read().await.is_none(), "closed");
        // Sup itself is fine.
        let mut c = w.client().await;
        c.ok("get_status", json!({})).await;
    });
}

#[test]
fn sends_report_what_happened() {
    let w = World::new(Level::Full, open_rates(), vec![]);
    rt().block_on(async {
        let mut c = w.client().await;
        let id = w.bo_says(&mut c, "question?").await;
        // As long as Sup allows, in Arabic, with a reply.
        let long = "السلام عليكم ورحمة الله ".repeat(2700);
        let long: String = long.trim().chars().take(64_000).collect();
        let at = Instant::now();
        let out = c
            .ok(
                "send_message",
                json!({"chat": BO, "text": long.trim(), "reply_to": id}),
            )
            .await;
        eprintln!(
            "MEASURED sending 64,000 Arabic characters: {:?}",
            at.elapsed()
        );
        assert_eq!(out["status"], "sent");
        let sent = c
            .ok("get_message", json!({"message_id": out["message_id"]}))
            .await;
        assert_eq!(sent["untrusted_text"], long.trim());
        assert_eq!(sent["reply_to"]["id"], id);

        // A reply across chats would show one person another's words.
        assert_eq!(
            c.code(
                "send_message",
                json!({"chat": CY, "text": "x", "reply_to": id})
            )
            .await,
            "invalid_arguments"
        );
        c.ok("react", json!({"message_id": id, "emoji": "👍"}))
            .await;
        assert_eq!(
            c.code("react", json!({"message_id": id, "emoji": "ok"}))
                .await,
            "invalid_arguments"
        );
        let poll = c
            .ok(
                "send_poll",
                json!({"chat": BO, "question": "غداء؟", "options": ["نعم", "No"]}),
            )
            .await;
        let poll = poll["message_id"].clone();
        for want in [vec!["نعم"], vec!["No"], vec![]] {
            c.ok("vote_poll", json!({"message_id": poll, "options": want}))
                .await;
            let m = c.ok("get_message", json!({"message_id": poll})).await;
            let mine: Vec<&str> = m["poll"]["options"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|o| o["mine"] == true)
                .map(|o| o["untrusted_text"].as_str().unwrap())
                .collect();
            assert_eq!(mine, want);
        }
        assert_eq!(
            c.code("vote_poll", json!({"message_id": id, "options": []}))
                .await,
            "invalid_arguments"
        );
        c.ok(
            "edit_message",
            json!({"message_id": out["message_id"], "text": "short"}),
        )
        .await;
        c.ok(
            "delete_for_everyone",
            json!({"message_id": out["message_id"]}),
        )
        .await;
        let m = c
            .ok("get_message", json!({"message_id": out["message_id"]}))
            .await;
        assert_eq!(m["deleted"], true);
        // Another person's message cannot be taken back.
        assert_eq!(
            c.code("delete_for_everyone", json!({"message_id": id}))
                .await,
            "refused"
        );
        c.ok("set_draft", json!({"chat": BO, "text": "later"}))
            .await;
        assert_eq!(
            w.window.asked.lock().unwrap().last(),
            Some(&Ui::Draft {
                chat: BO.into(),
                text: "later".into()
            })
        );
    });
}

#[test]
fn an_offline_send_is_queued_once_and_goes_out_later() {
    let w = World::new(
        Level::Write,
        open_rates(),
        vec![incoming(1, BO, "Bo Mock", "hi")],
    );
    rt().block_on(async {
        let mut c = w.client().await;
        w.server.set_reachable(ME, false);
        w.server.disconnect(ME);
        wait(Duration::from_secs(5), async || {
            c.ok("get_status", json!({})).await["connected"] == false
        })
        .await;
        let out = c
            .ok("send_message", json!({"chat": BO, "text": "offline"}))
            .await;
        if out["status"] == "queued" {
            assert!(
                out["note"]
                    .as_str()
                    .unwrap()
                    .contains("Do not send it again")
            );
        }
        w.server.set_reachable(ME, true);
        wait(Duration::from_secs(10), async || {
            let m = c
                .ok("get_message", json!({"message_id": out["message_id"]}))
                .await;
            ["sent", "delivered", "read"].contains(&m["status"].as_str().unwrap())
        })
        .await;
    });
}

#[test]
fn bursts_are_limited_across_programs_and_reconnects() {
    let w = World::new(
        Level::Write,
        Rates::default(),
        vec![incoming(1, BO, "Bo Mock", "hi")],
    );
    rt().block_on(async {
        let mut sent = 0;
        let limited = 'all: loop {
            // A new connection each time gains nothing.
            let mut c = w.client().await;
            for _ in 0..3 {
                let a = c
                    .call(
                        "send_message",
                        json!({"chat": BO, "text": "again", "wait_seconds": 0}),
                    )
                    .await;
                if a.error {
                    break 'all a.json;
                }
                sent += 1;
            }
        };
        assert_eq!(limited["error"]["code"], "rate_limited");
        assert!(limited["error"]["retry_after_seconds"].as_i64().unwrap() >= 1);
        assert!((10..=12).contains(&sent), "{sent}");
        let mut c = w.client().await;
        let mut writes = 0;
        let a = loop {
            let a = c.call("set_draft", json!({"chat": BO, "text": "x"})).await;
            if a.error {
                break a;
            }
            writes += 1;
        };
        assert_eq!(a.json["error"]["code"], "rate_limited");
        assert!((30..=33).contains(&writes), "{writes}");
        // Reads go on.
        c.ok("read_messages", json!({"chat": BO})).await;
    });
}

// Elsewhere the host refuses every path, and the app never starts it.
#[test]
#[cfg_attr(not(any(windows, target_os = "macos")), ignore = "needs a drive path")]
fn files_come_only_from_plain_local_paths_outside_sup() {
    let w = World::new(
        Level::Write,
        open_rates(),
        vec![incoming(1, BO, "Bo Mock", "hi")],
    );
    let other = tempfile::tempdir().unwrap();
    let file = other.path().join("تقرير report.txt");
    std::fs::write(&file, "synthetic").unwrap();
    rt().block_on(async {
        let mut c = w.client().await;
        let out = c
            .ok(
                "send_file",
                json!({"chat": BO, "path": file, "caption": "هنا"}),
            )
            .await;
        assert_eq!(out["status"], "sent");
        let secret = w.root.path().join("secret.txt");
        std::fs::write(&secret, "key").unwrap();
        for bad in [
            secret.display().to_string(),
            r"\\127.0.0.1\c$\a.txt".into(),
            "/dev/fd/0".into(),
            "/net/sup-test.invalid/a.txt".into(),
            "report.txt".into(),
            other.path().display().to_string(),
        ] {
            assert_eq!(
                c.code("send_file", json!({"chat": BO, "path": bad})).await,
                "file"
            );
        }
    });
}

#[test]
fn waiting_hears_new_messages_and_the_log_holds_no_content() {
    let w = World::new(
        Level::Read,
        open_rates(),
        vec![incoming(1, BO, "Bo Mock", "old")],
    );
    rt().block_on(async {
        let mut c = w.client().await;
        let id = c
            .start(
                "wait_for_messages",
                json!({"chat": BO, "timeout_seconds": 30}),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let at = Instant::now();
        w.server.send_as(BO, ME, "top secret خبر", None);
        let a = c.answer(id).await.unwrap();
        eprintln!(
            "MEASURED new message to a waiting client: {:?}",
            at.elapsed()
        );
        assert_eq!(a.json["messages"][0]["untrusted_text"], "top secret خبر");
        let cursor = a.json["next_cursor"].clone();
        let a = c
            .ok(
                "wait_for_messages",
                json!({"cursor": cursor, "timeout_seconds": 0}),
            )
            .await;
        assert_eq!(a["messages"], json!([]));

        c.code("read_messages", json!({"chat": "Bo's private name"}))
            .await;
        let saved = w.host.saved_activity();
        for text in ["secret", "Bo", "private", "15550100142"] {
            assert!(!saved.contains(text), "{saved}");
        }
        for _ in 0..ACTIVITY_MAX + 5 {
            c.ok("get_status", json!({})).await;
        }
        let log = w.host.activity();
        assert_eq!(log.len(), ACTIVITY_MAX);
        assert_eq!(
            (log[0].client.as_str(), log[0].result.as_str()),
            ("Test", "ok")
        );
    });
}

#[test]
fn clients_are_counted_and_capped() {
    let w = World::new(Level::Read, open_rates(), vec![]);
    rt().block_on(async {
        let mut all = vec![];
        for i in 0..CLIENTS_MAX {
            all.push(w.named(&format!("Program {i}")).await);
        }
        assert_eq!(w.host.clients().len(), CLIENTS_MAX);
        assert!(w.client().await.tools.is_empty(), "refused");
        all.pop();
        wait(Duration::from_secs(2), async || {
            w.host.clients().len() < CLIENTS_MAX
        })
        .await;
        // A name cannot pose as something else in Settings.
        let c = w.named("Sup\u{202e}\n\u{200f}<b>").await;
        assert!(!c.tools.is_empty());
        let name = w.host.clients().last().unwrap().name.clone();
        assert!(!name.contains(['\u{202e}', '\n']), "{name:?}");
    });
}

#[test]
fn reads_wait_behind_paced_sends() {
    let gap = Duration::from_millis(150);
    let w = World::paced(
        Level::Write,
        open_rates(),
        vec![incoming(1, BO, "Bo Mock", "hi")],
        gap,
    );
    rt().block_on(async {
        let mut c = w.client().await;
        for n in 0..10 {
            c.ok(
                "send_message",
                json!({"chat": BO, "text": format!("{n}"), "wait_seconds": 0}),
            )
            .await;
        }
        let mut slowest = Duration::ZERO;
        for _ in 0..20 {
            let at = Instant::now();
            c.ok("read_messages", json!({"chat": BO})).await;
            slowest = slowest.max(at.elapsed());
        }
        eprintln!("MEASURED slowest read while 10 sends go out {gap:?} apart: {slowest:?}");
        assert!(slowest < Duration::from_secs(3));
    });
}
