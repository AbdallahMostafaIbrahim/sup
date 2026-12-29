//! The MCP host against a real engine and Sup's in-process mock server.
//! Each test speaks the private protocol the bridge speaks, so nothing
//! here relies on the bridge to enforce a rule. Synthetic data only.

use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{
    Config, Engine, Request, Status, Update,
    ask::Remote,
    meaning::{Ask, Setup},
};
use sup_mcp::{
    App, FolderChange, Host, Info, Level, Look, Looked, Picture, Prepared, Rates, SendAs, Speech,
    Transcript, Ui,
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
    /// Missing until a test installs it.
    speech: Mutex<Option<Speech>>,
    /// The language hint of every recording heard.
    heard: Mutex<Vec<Option<String>>>,
    /// Recordings wait for this to clear.
    slow: AtomicBool,
    /// Recordings that were told to stop.
    stopped: AtomicBool,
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
    fn look(&self, media: &MediaInfo, _: &[u8], look: &Look) -> Result<Looked, String> {
        assert_eq!(media.kind, MediaKind::Document);
        Ok(Looked {
            pictures: (0..look.frames)
                .map(|i| Picture {
                    jpeg: vec![0xff, 0xd8],
                    width: 4,
                    height: 2,
                    at: Some(i as f64),
                    page: None,
                })
                .collect(),
            seconds: Some(9.96),
            pages: None,
        })
    }
    fn wav(&self, _: &[u8]) -> Result<Vec<u8>, String> {
        Ok(b"RIFF".to_vec())
    }
    fn speech(&self) -> Speech {
        let speech = self.0.speech.lock().unwrap().clone();
        speech.unwrap_or(Speech::Missing)
    }
    fn transcribe(
        &self,
        bytes: &[u8],
        language: Option<&str>,
        stop: Arc<AtomicBool>,
    ) -> Result<Transcript, String> {
        self.0.heard.lock().unwrap().push(language.map(Into::into));
        while self.0.slow.load(Ordering::Relaxed) {
            if stop.load(Ordering::Relaxed) {
                self.0.stopped.store(true, Ordering::Relaxed);
                return Err("stopped".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let pieces = match bytes {
            b"broken" => return Err("no sound here".into()),
            b"silence" => vec![],
            b"long" => vec![(0.0, "صباح الخير".into()), (35.0, "see you".into())],
            _ => vec![(0.0, format!("heard in {}", language.unwrap_or("auto")))],
        };
        Ok(Transcript {
            pieces,
            model: "test".into(),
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

fn texts(list: &Value) -> Vec<&str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["untrusted_text"].as_str())
        .collect()
}

#[test]
fn a_long_wait_ends_the_moment_a_wanted_message_arrives() {
    let history = vec![
        incoming(1, BO, "Bo Mock", "old"),
        incoming(2, CY, "Cy Mock", "old"),
    ];
    let w = World::new(Level::Write, open_rates(), history);
    rt().block_on(async {
        let mut c = w.client().await;
        // Only what concerns the owner, for up to an hour.
        let ask = json!({"kind": "mentions", "timeout_seconds": 3600});
        let id = c.start("wait_for_messages", ask).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        w.server.send_as(BO, TEAM, "just chatting", None);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let at = Instant::now();
        w.server.send_as(BO, TEAM, "@15550100001 are you in?", None);
        let a = c.answer(id).await.unwrap();
        assert!(at.elapsed() < Duration::from_secs(5));
        assert_eq!(texts(&a.json["messages"]), ["@15550100001 are you in?"]);
        assert_eq!(a.json["messages"][0]["for_me"], true);

        // A muted chat stays quiet, and other chats still count.
        c.ok("update_chats", json!({"chats": [BO], "action": "mute"}))
            .await;
        let ask = json!({"skip_muted": true, "kind": "direct", "timeout_seconds": 60});
        let id = c.start("wait_for_messages", ask).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        w.server.send_as(BO, ME, "muted", None);
        w.server.send_as(CY, TEAM, "in a group", None);
        w.server.send_as(CY, ME, "direct", None);
        let a = c.answer(id).await.unwrap();
        assert_eq!(texts(&a.json["messages"]), ["direct"]);

        // A burst comes back as one answer.
        let ask = json!({"chats": [CY], "settle_seconds": 1, "timeout_seconds": 60, "brief": true});
        let id = c.start("wait_for_messages", ask).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        for text in ["one", "two", "three"] {
            w.server.send_as(CY, ME, text, None);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let a = c.answer(id).await.unwrap();
        let lines = a.json["chats"][0]["untrusted_lines"].as_array().unwrap();
        assert_eq!(lines.len(), 3, "{}", a.json);
        assert!(lines[2].as_str().unwrap().ends_with("three"));
    });
}

#[test]
fn catching_up_takes_one_call_and_marking_read_clears_it() {
    let w = World::new(Level::Write, open_rates(), vec![]);
    rt().block_on(async {
        let mut c = w.client().await;
        for n in 0..12 {
            w.server.send_as(BO, ME, &format!("line {n}"), None);
        }
        w.bo_says(&mut c, "last line").await;
        w.server.send_as(CY, TEAM, "group talk", None);
        w.server.send_as(CY, TEAM, "@15550100001 look", None);
        w.find(&mut c, TEAM, "@15550100001 look").await;

        let all = c.ok("list_unread", json!({"per_chat": 5})).await;
        assert_eq!(all["unread_messages"], 15, "{all}");
        let chats = all["chats"].as_array().unwrap();
        assert_eq!(chats.len(), 2);
        let bo = chats.iter().find(|c| c["id"] == BO).unwrap();
        assert_eq!(bo["unread"], 13);
        assert_eq!(bo["not_shown"], 8);
        assert_eq!(texts(&bo["messages"])[4], "last line");
        let one = c.ok("list_unread", json!({"limit": 1})).await;
        assert_eq!(one["next_offset"], 1);

        let mine = c
            .ok("list_unread", json!({"kind": "mentions", "brief": true}))
            .await;
        let team = mine["chats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == TEAM)
            .unwrap();
        assert_eq!(team["untrusted_lines"].as_array().unwrap().len(), 1);

        // None of that marked anything as read. This does.
        assert_eq!(w.server.read_commands(), 0);
        let out = c.ok("mark_read", json!({"chats": [BO, TEAM]})).await;
        assert_eq!(out["done"], true, "{out}");
        assert!(w.server.read_commands() > 0);
        let left = c.ok("list_unread", json!({})).await;
        assert_eq!(left["chats"], json!([]));
        // A program that waits from here misses nothing.
        assert!(left["next_cursor"].as_u64().unwrap() >= 15);
    });
}

#[test]
fn a_chat_reads_forward_from_a_date() {
    let history = (1..=9)
        .map(|n| incoming(n, BO, "Bo Mock", &format!("m{n}")))
        .collect();
    let w = World::new(Level::Read, open_rates(), history);
    rt().block_on(async {
        let mut c = w.client().await;
        // `incoming` places message n at n seconds past this moment.
        let from = "2025-10-09T08:53:24Z";
        let page = c
            .ok(
                "read_messages",
                json!({"chat": BO, "since": from, "limit": 3}),
            )
            .await;
        assert_eq!(texts(&page["messages"]), ["m4", "m5", "m6"]);
        let next = page["next_after_id"].clone();
        let page = c
            .ok(
                "read_messages",
                json!({"chat": BO, "after_id": next, "brief": true}),
            )
            .await;
        let lines = page["untrusted_lines"].as_array().unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].as_str().unwrap().ends_with("Bo Mock: m7"));
        let late = json!({"chat": BO, "since": "2030-01-01"});
        assert_eq!(c.ok("read_messages", late).await["messages"], json!([]));
        let both = json!({"chat": BO, "since": from, "after_id": next});
        assert_eq!(c.code("read_messages", both).await, "invalid_arguments");
    });
}

#[test]
fn folders_go_through_the_window_and_filter_chats() {
    let history = vec![
        incoming(1, BO, "Bo Mock", "hi"),
        incoming(2, CY, "Cy Mock", "hi"),
    ];
    let w = World::new(Level::Write, open_rates(), history);
    rt().block_on(async {
        let mut c = w.client().await;
        c.ok(
            "manage_folder",
            json!({"action": "create", "name": "Work", "chats": [BO]}),
        )
        .await;
        c.ok(
            "manage_folder",
            json!({"action": "add_chats", "folder_id": 1, "chats": [CY]}),
        )
        .await;
        let mut asked = w.window.asked.lock().unwrap().clone();
        asked.retain(|u| matches!(u, Ui::Folder(_)));
        assert_eq!(
            asked,
            [
                Ui::Folder(FolderChange::Create {
                    name: "Work".into(),
                    chats: vec![BO.into()],
                }),
                Ui::Folder(FolderChange::Chats {
                    id: 1,
                    chats: vec![CY.into()],
                    on: true,
                }),
            ]
        );
        for bad in [
            json!({"action": "create"}),
            json!({"action": "rename", "name": "x"}),
            json!({"action": "add_chats", "folder_id": 1}),
        ] {
            assert_eq!(c.code("manage_folder", bad).await, "invalid_arguments");
        }

        // As the window saves them.
        let remote = w.window.remote.lock().unwrap().clone().unwrap();
        let saved = json!([{"id": 3, "name": "Work", "chats": [BO]}]).to_string();
        remote
            .run(Request::SaveState {
                key: "folders.list".into(),
                value: Some(saved),
            })
            .await
            .unwrap();
        let list = c.ok("list_saved", json!({"kind": "folders"})).await;
        assert_eq!(list["folders"][0]["folder_id"], 3);
        let inside = c.ok("list_chats", json!({"folder_id": 3})).await;
        assert_eq!(inside["total"], 1);
        assert_eq!(inside["chats"][0]["id"], BO);
        let chat = c.ok("get_chat", json!({"chat": BO})).await;
        assert_eq!(chat["folders"][0]["name"], "Work");
        let none = json!({"folder_id": 9});
        assert_eq!(c.code("list_chats", none).await, "not_found");
    });
}

#[test]
fn files_come_as_pictures_with_their_times() {
    let w = World::new(Level::Write, open_rates(), vec![]);
    rt().block_on(async {
        let mut c = w.client().await;
        let send = |kind, mime: &str, name: &str| {
            let media = MediaInfo {
                kind,
                mime: mime.into(),
                file_name: name.into(),
                size: 5,
                ..Default::default()
            };
            w.server
                .send_as(BO, ME, name, Some((media, b"bytes".to_vec())));
        };
        send(MediaKind::Document, "application/pdf", "plan.pdf");
        let id = w.find(&mut c, BO, "plan.pdf").await;
        let a = c
            .call("view_media", json!({"message_id": id, "frames": 2}))
            .await;
        assert!(!a.error, "{}", a.json);
        assert_eq!(a.parts.len(), 2);
        assert_eq!(a.json["seconds"], 10.0);
        assert_eq!(a.json["pictures"][1]["seconds"], 1.0);
        // An unknown part is refused before anything is read.
        let bad = json!({"message_id": id, "crop": {"x": 0.5}});
        assert_eq!(c.code("view_media", bad).await, "invalid_arguments");

        send(MediaKind::Voice, "audio/ogg; codecs=opus", "note");
        let id = w.find(&mut c, BO, "note").await;
        let a = c.call("view_media", json!({"message_id": id})).await;
        assert!(matches!(a.parts[..], [wire::Part::Audio { .. }]));
        let out = c
            .ok("save_media", json!({"message_id": id, "as": "wav"}))
            .await;
        assert!(out["path"].as_str().unwrap().ends_with(".wav"), "{out}");
    });
}

#[test]
fn voice_messages_become_text() {
    let w = World::new(Level::Read, open_rates(), vec![]);
    rt().block_on(async {
        let mut c = w.client().await;
        let mut ids = vec![];
        for (name, bytes) in [("one", "hi"), ("two", "long"), ("three", "silence")] {
            let media = MediaInfo {
                kind: MediaKind::Voice,
                mime: "audio/ogg; codecs=opus".into(),
                duration: 40,
                size: bytes.len() as u64,
                ..Default::default()
            };
            w.server
                .send_as(BO, ME, name, Some((media, bytes.as_bytes().to_vec())));
            ids.push(w.find(&mut c, BO, name).await);
        }
        w.server.send_as(BO, ME, "text", None);
        let text = w.find(&mut c, BO, "text").await;

        // Without the model the call says what the user can do.
        let ask = json!({"message_ids": ids});
        assert_eq!(c.code("transcribe", ask.clone()).await, "no_speech_model");
        assert_eq!(
            c.ok("get_status", json!({})).await["speech_to_text"],
            "not installed"
        );
        let a = c.call("view_media", json!({"message_id": ids[0]})).await;
        assert!(matches!(a.parts[..], [wire::Part::Audio { .. }]));
        assert!(a.json["note"].as_str().unwrap().contains("Settings"));
        *w.window.speech.lock().unwrap() = Some(Speech::Downloading(40));
        assert_eq!(c.code("transcribe", ask.clone()).await, "not_ready");
        *w.window.speech.lock().unwrap() = Some(Speech::Ready);
        assert_eq!(
            c.ok("get_status", json!({})).await["speech_to_text"],
            "ready"
        );

        // Work goes on after a call that did not wait for it.
        w.window.slow.store(true, Ordering::Relaxed);
        let mut quick = ask.clone();
        quick["timeout_seconds"] = 0.into();
        let out = c.ok("transcribe", quick).await;
        assert_eq!(out["working"], json!(ids));
        w.window.slow.store(false, Ordering::Relaxed);
        let mut all = ids.clone();
        all.push(text);
        let out = c.ok("transcribe", json!({"message_ids": all})).await;
        let said = |i: usize| out["messages"][i]["media"]["untrusted_transcript"].clone();
        assert_eq!(said(0), "heard in auto");
        assert_eq!(said(1), "[0:00] صباح الخير\n[0:35] see you");
        assert_eq!(out["messages"][2]["media"]["no_speech"], true);
        assert_eq!(out["failed"][0]["code"], "no_sound");
        assert_eq!(w.window.heard.lock().unwrap().len(), 3, "each heard once");

        // Every tool that shows the message has the words now.
        let out = c
            .ok("read_messages", json!({"chat": BO, "brief": true}))
            .await;
        let lines = out["untrusted_lines"].to_string();
        assert!(
            lines.contains("[voice 0:40] (transcript) heard in auto"),
            "{lines}"
        );
        let a = c.call("view_media", json!({"message_id": ids[0]})).await;
        assert_eq!(a.json["untrusted_transcript"], "heard in auto");
        assert_eq!(w.window.heard.lock().unwrap().len(), 3, "kept");

        // A chat in Arabic hints at the language. A named one wins.
        for n in 0..3 {
            w.server.send_as(BO, ME, &format!("تمام يا باشا {n}"), None);
        }
        w.find(&mut c, BO, "تمام يا باشا 2").await;
        for (language, want) in [("auto", "heard in ar"), ("fr", "heard in fr")] {
            let ask = json!({"message_ids": [ids[0]], "again": true, "language": language});
            let out = c.ok("transcribe", ask).await;
            assert_eq!(out["messages"][0]["media"]["untrusted_transcript"], want);
        }

        // A chat without words follows the others.
        let media = MediaInfo {
            kind: MediaKind::Voice,
            mime: "audio/ogg".into(),
            size: 2,
            ..Default::default()
        };
        w.server.send_as(CY, ME, "", Some((media, b"hi".to_vec())));
        let mut other = 0;
        wait(Duration::from_secs(5), async || {
            let out = c.call("read_messages", json!({"chat": CY})).await;
            other = out.json["messages"][0]["id"].as_i64().unwrap_or(0);
            other > 0
        })
        .await;
        let out = c.ok("transcribe", json!({"message_ids": [other]})).await;
        let said = &out["messages"][0]["media"]["untrusted_transcript"];
        assert_eq!(said, "heard in ar");

        // Turning the server off ends the work.
        w.window.slow.store(true, Ordering::Relaxed);
        let ask = json!({"message_ids": [ids[0]], "again": true, "timeout_seconds": 0});
        c.ok("transcribe", ask).await;
        wait(Duration::from_secs(5), async || {
            w.window.heard.lock().unwrap().len() == 7
        })
        .await;
    });
    // The runtime that ran the work is gone.
    let end = Instant::now() + Duration::from_secs(5);
    while !w.window.stopped.load(Ordering::Relaxed) {
        assert!(Instant::now() < end, "still running");
        std::thread::sleep(Duration::from_millis(10));
    }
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
