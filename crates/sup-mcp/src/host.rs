//! The side inside the running Sup: the named pipe, the connected clients,
//! and the checks every call passes. Nothing here trusts the bridge.
//!
//! While the server is off there is no thread, runtime or pipe, only this
//! struct. Turning it off stops the runtime, which closes every pipe. On
//! macOS the pipe is a Unix domain socket.

use crate::{
    Fail, Outcome,
    catalog::{self, Args, Cost, Level},
    hear::{self, Speech, Transcript},
    limits::{Limits, Rates},
    look::{Look, Looked},
    read, render, schema,
    wire::{self, Answer, Broken, Down, Up},
    write,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use sup_core::{Delivery, MediaInfo, query::SearchFilter};
use sup_engine::{
    Request, Status, Update,
    ask::{Refused, Remote, View},
    meaning::Coverage,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, BufReader},
    sync::{Semaphore, broadcast, mpsc, oneshot, watch},
};

/// Programs that may be connected at once.
pub const CLIENTS_MAX: usize = 8;
/// Calls one program may have running at once.
pub const CALLS_MAX: usize = 32;
/// Jobs in the engine's queue at once, so the UI's requests always fit.
const ASKS_MAX: usize = 8;
/// A program must say hello within this time.
const HELLO: Duration = Duration::from_secs(5);
/// Entries the activity list keeps.
pub const ACTIVITY_MAX: usize = 200;
/// New messages remembered for wait_for_messages.
const RING: usize = 1000;

/// How to send a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendAs {
    /// By type, as when the user attaches it.
    Auto,
    Document,
    Sticker,
    /// A square JPEG for this account's photo.
    Avatar,
}

/// A file ready to send.
pub struct Prepared {
    pub media: MediaInfo,
    pub bytes: Vec<u8>,
    /// Set for a large file, which the engine streams. `bytes` is empty.
    pub file: Option<PathBuf>,
}

/// Something only the window can do.
#[derive(Clone, Debug, PartialEq)]
pub enum Ui {
    /// Bring the window forward and show a chat, perhaps at a message.
    Open {
        chat: Option<String>,
        message: Option<i64>,
    },
    Draft {
        chat: String,
        text: String,
    },
    /// Change the chat folders. Answers with every folder.
    Folder(FolderChange),
    /// The app settings of [`catalog::APP_SETTINGS`], as an object.
    Settings,
    Set {
        key: String,
        value: String,
    },
}

/// A change to the chat folders, which the window keeps.
#[derive(Clone, Debug, PartialEq)]
pub enum FolderChange {
    Create {
        name: String,
        chats: Vec<String>,
    },
    Rename {
        id: u32,
        name: String,
    },
    Chats {
        id: u32,
        chats: Vec<String>,
        /// Add them, or take them out.
        on: bool,
    },
    /// To this place among the tabs after "All".
    Move {
        id: u32,
        to: usize,
    },
    Delete(u32),
}

/// What the host needs from the app.
pub trait App: Send + Sync + 'static {
    /// The running engine. `None` before it starts.
    fn remote(&self) -> Option<Remote>;
    /// Read and convert a file. Runs on a blocking thread.
    fn prepare(&self, path: &Path, how: SendAs, hd: bool) -> Result<Prepared, String>;
    /// Draw a message's file. Blocking.
    fn look(&self, media: &MediaInfo, bytes: &[u8], look: &Look) -> Result<Looked, String>;
    /// An audio file as 16 kHz mono WAV. Blocking.
    fn wav(&self, bytes: &[u8]) -> Result<Vec<u8>, String>;
    /// Whether [`App::transcribe`] can work now.
    fn speech(&self) -> Speech;
    /// What a voice note, an audio file or a video says. `language` is one
    /// of [`crate::LANGUAGES`]. Setting `stop` ends it early. Blocking.
    fn transcribe(
        &self,
        bytes: &[u8],
        language: Option<&str>,
        stop: Arc<AtomicBool>,
    ) -> Result<Transcript, String>;
    /// Write a file to the save folder without replacing one. Blocking.
    fn save(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String>;
    /// Do `action` on the UI thread and answer through `done`.
    fn ui(&self, action: Ui, done: oneshot::Sender<Result<Value, String>>);
    /// Clients or activity changed. Called often, from any thread.
    fn changed(&self);
}

#[derive(Clone, Debug)]
pub struct Info {
    pub version: String,
    /// `mock` or `live`.
    pub mode: String,
    /// Where programs connect. See [`wire::pipe_name`].
    pub pipe: String,
    /// Sup's data folder. No tool reads files in it.
    pub data: PathBuf,
    pub rates: Rates,
}

/// A connected program, as Settings shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Client {
    pub name: String,
    pub version: String,
    /// Unix milliseconds.
    pub since: i64,
    pub calls: u32,
}

/// One call in the activity list. It names no chat and holds no text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix milliseconds.
    pub at: i64,
    pub client: String,
    pub tool: String,
    /// `ok`, or why it failed.
    pub result: String,
}

/// A light copy of an engine update for waiting calls.
#[derive(Clone, Debug)]
pub(crate) enum Signal {
    Message,
    Changed {
        id: i64,
        delivery: Delivery,
    },
    Downloaded(i64),
    DownloadFailed(i64, String),
    Invite(String, Option<String>),
    Meaning(Arc<Found>),
    /// An error the app showed. It may answer a call that is waiting.
    Error(String),
}

/// A message that arrived while the server was on.
#[derive(Clone, Debug)]
pub(crate) struct Arrived {
    pub seq: u64,
    pub chat: String,
    pub id: i64,
    pub from_me: bool,
}

/// What a search by meaning found: message IDs with scores, best first.
/// The filter and limit tell whose search it was.
#[derive(Debug)]
pub(crate) struct Found {
    pub filter: SearchFilter,
    pub limit: usize,
    pub hits: Vec<(i64, f32)>,
    pub coverage: Coverage,
}

struct Gate {
    level: Level,
    locked: bool,
}

pub(crate) struct Shared {
    pub app: Arc<dyn App>,
    pub info: Info,
    gate: Mutex<Gate>,
    level: watch::Sender<Level>,
    limits: Mutex<Limits>,
    asks: Semaphore,
    pub signals: broadcast::Sender<Signal>,
    /// Chats that changed, for resource updates.
    chats: broadcast::Sender<String>,
    ring: Mutex<(u64, VecDeque<Arrived>)>,
    clients: Mutex<BTreeMap<u64, Client>>,
    next_client: AtomicU64,
    log: Mutex<VecDeque<Entry>>,
    on: AtomicBool,
    problem: Mutex<Option<String>>,
    /// Recordings being transcribed. See [`hear`].
    pub jobs: hear::Jobs,
    pub turns: Semaphore,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// Whether a call that needs `need` may go on right now.
    pub fn check(&self, need: Level) -> Outcome<()> {
        let gate = lock(&self.gate);
        if !self.on.load(Ordering::Acquire) {
            return Err(Fail::new("off", "The MCP server was turned off in Sup."));
        }
        if gate.locked {
            return Err(Fail::new(
                "locked",
                "Sup is locked. Ask the user to unlock Sup, then try again.",
            ));
        }
        if gate.level < need {
            return Err(Fail::new(
                "not_allowed",
                format!(
                    "This needs the access level \"{}\". Sup is set to \"{}\". The user can change it in Sup under Settings, Assistants.",
                    need.label(),
                    gate.level.label()
                ),
            ));
        }
        Ok(())
    }

    fn record(&self, client: &str, tool: &str, result: &str) {
        let mut log = lock(&self.log);
        if log.len() == ACTIVITY_MAX {
            log.pop_back();
        }
        log.push_front(Entry {
            at: sup_protocol::now_ms(),
            client: client.into(),
            tool: tool.into(),
            result: result.into(),
        });
        drop(log);
        self.app.changed();
    }

    /// Messages after `cursor`, whether some were forgotten, and the
    /// newest cursor.
    pub fn since(&self, cursor: u64) -> (Vec<Arrived>, bool, u64) {
        let ring = lock(&self.ring);
        // A cursor from before a restart is ahead of this ring.
        let stale = cursor > ring.0;
        let first = ring.1.front().map_or(ring.0 + 1, |a| a.seq);
        let list = ring
            .1
            .iter()
            .filter(|a| stale || a.seq > cursor)
            .cloned()
            .collect();
        (list, stale || cursor + 1 < first, ring.0)
    }

    pub fn cursor(&self) -> u64 {
        lock(&self.ring).0
    }
}

/// One running call.
#[derive(Clone)]
pub(crate) struct Ctx {
    pub shared: Arc<Shared>,
    need: Level,
}

impl Ctx {
    /// The access level right now.
    pub fn level(&self) -> &'static str {
        lock(&self.shared.gate).level.as_str()
    }

    fn remote(&self) -> Outcome<Remote> {
        self.shared.app.remote().ok_or_else(starting)
    }

    /// Read on the engine's thread.
    pub async fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&View) -> Outcome<T> + Send + 'static,
    ) -> Outcome<T> {
        let _slot = self.shared.asks.acquire().await;
        self.shared.check(self.need)?;
        self.remote()?.read(f).await.map_err(refused)?
    }

    /// Run a request. The level and lock are checked again first, since
    /// preparing it may have taken a while. An error update fails the call.
    pub async fn run(&self, request: Request) -> Outcome<Vec<Update>> {
        let heard = self.run_all(request).await?;
        for u in &heard {
            if let Update::Error(e) = u {
                return Err(Fail::new("refused", e.clone()));
            }
        }
        Ok(heard)
    }

    /// Like [`Ctx::run`], with errors among the updates.
    pub async fn run_all(&self, request: Request) -> Outcome<Vec<Update>> {
        let _slot = self.shared.asks.acquire().await;
        self.shared.check(self.need)?;
        self.remote()?.run(request).await.map_err(refused)
    }

    pub async fn account(&self) -> Outcome<sup_engine::account::Card> {
        let _slot = self.shared.asks.acquire().await;
        self.shared.check(self.need)?;
        self.remote()?.account().await.map_err(refused)
    }

    pub async fn ui(&self, action: Ui) -> Outcome<Value> {
        self.shared.check(self.need)?;
        let (tx, rx) = oneshot::channel();
        self.shared.app.ui(action, tx);
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(Fail::new("refused", e)),
            _ => Err(Fail::new(
                "busy",
                "The Sup window did not answer. Try again.",
            )),
        }
    }

    /// Run blocking work off this thread.
    pub async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn App) -> Result<T, String> + Send + 'static,
    ) -> Outcome<T> {
        let app = self.shared.app.clone();
        tokio::task::spawn_blocking(move || f(app.as_ref()))
            .await
            .map_err(|_| Fail::new("file", "Sup could not read this file."))?
            .map_err(|e| Fail::new("file", e))
    }

    /// Spend `messages` to each of `chats` from the send limit.
    pub fn spend(&self, chats: &[String], messages: usize) -> Outcome<()> {
        lock(&self.shared.limits).send(chats, messages, Instant::now())
    }
}

fn starting() -> Fail {
    Fail::new("starting", "Sup is still starting. Try again in a moment.")
}

fn refused(r: Refused) -> Fail {
    match r {
        Refused::Busy => Fail::new("busy", "Sup is busy. Try again in a moment."),
        Refused::Stopped => starting(),
    }
}

/// What a finished tool returns.
pub(crate) struct Done {
    pub json: Value,
    pub parts: Vec<wire::Part>,
}

impl From<Value> for Done {
    fn from(json: Value) -> Self {
        Self {
            json,
            parts: vec![],
        }
    }
}

/// Logs a call when it ends, also when the client cancels it or leaves.
struct Logged<'a> {
    shared: &'a Shared,
    client: &'a str,
    tool: &'static str,
    result: String,
}

impl Drop for Logged<'_> {
    fn drop(&mut self) {
        self.shared.record(self.client, self.tool, &self.result);
    }
}

pub(crate) async fn call(
    shared: &Arc<Shared>,
    client: &str,
    name: &str,
    arguments: serde_json::Map<String, Value>,
) -> Answer {
    let tool = catalog::find(name);
    let mut log = Logged {
        shared,
        client,
        tool: tool.map_or("unknown tool", |t| t.info.name.as_str()),
        result: "cancelled".into(),
    };
    let run = async {
        let tool = tool.ok_or_else(|| Fail::new("unknown_tool", "Sup has no tool like that."))?;
        shared.check(tool.level)?;
        let arguments = Value::Object(arguments);
        schema::check(&tool.info.input_schema, &arguments)
            .map_err(|e| Fail::new("invalid_arguments", e))?;
        let Value::Object(map) = arguments else {
            unreachable!("an object")
        };
        if tool.cost == Cost::Write {
            lock(&shared.limits).write(Instant::now())?;
        }
        let ctx = Ctx {
            shared: shared.clone(),
            need: tool.level,
        };
        let args = Args(map);
        let done = if tool.level == Level::Read {
            read::run(&ctx, name, &args).await
        } else {
            write::run(&ctx, name, &args).await
        };
        // Sup may have locked while the call ran. Then nothing it read
        // leaves, but a change that happened is still reported.
        match (shared.check(tool.level), done) {
            (Ok(()), done) => done,
            (Err(_), Ok(_)) if tool.level > Level::Read => Ok(json!({
                "done": true,
                "note": "Sup locked or its access level changed while this ran, so the details are left out.",
            })
            .into()),
            (Err(e), _) => Err(e),
        }
    };
    match run.await {
        Ok(done) => {
            log.result = done.json["status"].as_str().unwrap_or("ok").to_owned();
            Answer {
                json: done.json,
                parts: done.parts,
                error: false,
            }
        }
        Err(e) => {
            log.result = e.code.into();
            let mut error = json!({"code": e.code, "message": e.message});
            if let (Value::Object(extra), Some(map)) = (e.extra, error.as_object_mut()) {
                map.extend(extra);
            }
            Answer {
                json: json!({ "error": error }),
                parts: vec![],
                error: true,
            }
        }
    }
}

/// The MCP server of a running Sup. See the module notes.
pub struct Host {
    shared: Arc<Shared>,
    running: Mutex<Option<(watch::Sender<bool>, JoinHandle<()>)>>,
}

impl Host {
    pub fn new(app: Arc<dyn App>, info: Info) -> Self {
        Self {
            shared: Arc::new(Shared {
                limits: Mutex::new(Limits::new(info.rates)),
                app,
                info,
                // Locked until the app says otherwise.
                gate: Mutex::new(Gate {
                    level: Level::Read,
                    locked: true,
                }),
                level: watch::Sender::new(Level::Read),
                asks: Semaphore::new(ASKS_MAX),
                signals: broadcast::Sender::new(1024),
                chats: broadcast::Sender::new(256),
                ring: Mutex::new((0, VecDeque::new())),
                clients: Mutex::default(),
                next_client: AtomicU64::new(1),
                log: Mutex::default(),
                on: AtomicBool::new(false),
                problem: Mutex::default(),
                jobs: Mutex::default(),
                turns: Semaphore::new(hear::TURNS),
            }),
            running: Mutex::new(None),
        }
    }

    pub fn on(&self) -> bool {
        self.shared.on.load(Ordering::Acquire)
    }

    /// Why programs cannot connect although the server is on.
    pub fn problem(&self) -> Option<String> {
        lock(&self.shared.problem).clone()
    }

    pub fn start(&self) {
        let mut running = lock(&self.running);
        if running.is_some() {
            return;
        }
        let (stop, stopped) = watch::channel(false);
        let shared = self.shared.clone();
        shared.on.store(true, Ordering::Release);
        let thread = std::thread::Builder::new()
            .name("sup-mcp".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    *lock(&shared.problem) = Some("Sup could not start the server".into());
                    return;
                };
                rt.block_on(async {
                    let mut stopped = stopped;
                    tokio::select! {
                        _ = stopped.changed() => {}
                        _ = listen(&shared) => {}
                    }
                });
                // Drops every connection. A file still being read finishes
                // on its own thread and goes nowhere.
                rt.shutdown_background();
            });
        match thread {
            Ok(t) => *running = Some((stop, t)),
            Err(_) => self.shared.on.store(false, Ordering::Release),
        }
    }

    /// Disconnect every client and close the pipe. Returns once it is gone.
    pub fn stop(&self) {
        self.shared.on.store(false, Ordering::Release);
        if let Some((stop, thread)) = lock(&self.running).take() {
            let _ = stop.send(true);
            let _ = thread.join();
        }
        lock(&self.shared.clients).clear();
        lock(&self.shared.ring).1.clear();
        lock(&self.shared.jobs).clear();
        *lock(&self.shared.problem) = None;
        self.shared.app.changed();
    }

    pub fn set_level(&self, level: Level) {
        lock(&self.shared.gate).level = level;
        self.shared
            .level
            .send_if_modified(|l| std::mem::replace(l, level) != level);
    }

    pub fn set_locked(&self, locked: bool) {
        lock(&self.shared.gate).locked = locked;
    }

    pub fn clients(&self) -> Vec<Client> {
        lock(&self.shared.clients).values().cloned().collect()
    }

    /// The activity list, newest first.
    pub fn activity(&self) -> Vec<Entry> {
        lock(&self.shared.log).iter().cloned().collect()
    }

    /// The activity list as saved text. See [`Host::restore`].
    pub fn saved_activity(&self) -> String {
        serde_json::to_string(&*lock(&self.shared.log)).unwrap_or_default()
    }

    /// Put back entries from an earlier run, below this run's.
    pub fn restore(&self, saved: &str) {
        let old: Vec<Entry> = serde_json::from_str(saved).unwrap_or_default();
        let mut log = lock(&self.shared.log);
        log.extend(old);
        log.truncate(ACTIVITY_MAX);
    }

    pub fn clear_activity(&self) {
        lock(&self.shared.log).clear();
        self.shared.app.changed();
    }

    /// Hear an engine update. Costs one atomic load while off.
    pub fn observe(&self, update: &Update) {
        if !self.on() {
            return;
        }
        let s = &self.shared;
        let signal = match update {
            Update::Message(m) => {
                let mut ring = lock(&s.ring);
                ring.0 += 1;
                let seq = ring.0;
                if ring.1.len() == RING {
                    ring.1.pop_front();
                }
                ring.1.push_back(Arrived {
                    seq,
                    chat: m.chat.clone(),
                    id: m.id,
                    from_me: m.from_me,
                });
                drop(ring);
                let _ = s.chats.send(m.chat.clone());
                Signal::Message
            }
            Update::Changed(m) => {
                let _ = s.chats.send(m.chat.clone());
                Signal::Changed {
                    id: m.id,
                    delivery: m.delivery,
                }
            }
            Update::Removed { chat, .. } => {
                let _ = s.chats.send(chat.clone());
                return;
            }
            Update::Downloaded { id, .. } => Signal::Downloaded(*id),
            Update::DownloadFailed { id, reason, .. } => {
                Signal::DownloadFailed(*id, reason.clone())
            }
            Update::DownloadCancelled { id, .. } => {
                Signal::DownloadFailed(*id, "The download was cancelled in Sup".into())
            }
            Update::InviteLink { chat, link } => Signal::Invite(chat.clone(), link.clone()),
            Update::MeaningResults {
                filter,
                limit,
                hits,
                coverage,
            } => Signal::Meaning(Arc::new(Found {
                filter: filter.clone(),
                limit: *limit,
                hits: hits.iter().map(|h| (h.message.id, h.score)).collect(),
                coverage: *coverage,
            })),
            Update::Error(e) => Signal::Error(e.clone()),
            Update::Status(Status::Offline | Status::LoggedOut | Status::Blocked(_)) => {
                Signal::Error("Sup lost its connection to WhatsApp".into())
            }
            _ => return,
        };
        let _ = s.signals.send(signal);
    }

    /// Serve one connection. The pipe uses this, and tests with an
    /// in-memory stream.
    pub async fn serve(&self, stream: impl AsyncRead + AsyncWrite + Send + 'static) {
        serve(self.shared.clone(), stream).await;
    }

    /// Mark the server on without a pipe, for tests that call
    /// [`Host::serve`].
    #[doc(hidden)]
    pub fn on_without_pipe(&self) {
        self.shared.on.store(true, Ordering::Release);
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
async fn listen(shared: &Arc<Shared>) {
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    // The first instance claims the name, so another program that took it
    // makes this fail instead of sharing it. Every instance gets the same
    // descriptor: this Windows user only, and never over the network.
    let create = |first: bool| -> std::io::Result<NamedPipeServer> {
        let mut owner = sup_platform::ipc::OwnerOnly::new()?;
        // SAFETY: the attributes live until the call returns.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(&shared.info.pipe, owner.as_ptr())
        }
    };
    loop {
        let failed: std::io::Result<()> = async {
            let mut server = create(true)?;
            *lock(&shared.problem) = None;
            loop {
                server.connect().await?;
                let next = create(false)?;
                let stream = std::mem::replace(&mut server, next);
                tokio::spawn(serve(shared.clone(), stream));
            }
        }
        .await;
        if let Err(e) = failed {
            *lock(&shared.problem) = Some(format!("Programs cannot connect: {e}"));
            shared.app.changed();
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(target_os = "macos")]
async fn listen(shared: &Arc<Shared>) {
    use std::io::ErrorKind;
    use sup_platform::mac::socket;
    loop {
        let failed: std::io::Result<()> = async {
            // The claim removes the socket when this ends or is dropped.
            let (server, _claim) = socket::claim(Path::new(&shared.info.pipe))?;
            server.set_nonblocking(true)?;
            let server = tokio::net::UnixListener::from_std(server)?;
            if lock(&shared.problem).take().is_some() {
                shared.app.changed();
            }
            loop {
                let stream = match server.accept().await {
                    Ok((stream, _)) => stream,
                    Err(e) if e.kind() == ErrorKind::ConnectionAborted => continue,
                    Err(e) => return Err(e),
                };
                // Nothing is read from another user's program.
                if socket::same_user(&stream).unwrap_or(false) {
                    tokio::spawn(serve(shared.clone(), stream));
                }
            }
        }
        .await;
        if let Err(e) = failed {
            *lock(&shared.problem) = Some(format!("Programs cannot connect: {e}"));
            shared.app.changed();
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn listen(shared: &Arc<Shared>) {
    *lock(&shared.problem) = Some("This needs Windows or macOS".into());
    std::future::pending::<()>().await;
}

/// Takes a client off the list when its connection ends.
struct Connected<'a>(&'a Shared, u64);

impl Drop for Connected<'_> {
    fn drop(&mut self) {
        lock(&self.0.clients).remove(&self.1);
        self.0.app.changed();
    }
}

async fn serve(shared: Arc<Shared>, stream: impl AsyncRead + AsyncWrite + Send + 'static) {
    let (from, mut to) = tokio::io::split(stream);
    let mut from = BufReader::new(from);
    let refuse = |reason: &str| Down::Refused {
        reason: reason.into(),
    };
    let hello = tokio::time::timeout(HELLO, wire::read::<Up>(&mut from, wire::IN_MAX)).await;
    let (name, version) = match hello {
        Ok(Ok(Up::Hello {
            version,
            client,
            client_version,
        })) if version == wire::VERSION => (client, client_version),
        Ok(Ok(Up::Hello { .. })) => {
            let _ = wire::write(
                &mut to,
                &refuse("Sup was updated. Restart the assistant, then try again."),
            )
            .await;
            return;
        }
        _ => return,
    };
    let short = |s: &str, or: &str| match render::cut(&render::name(s), 60).0 {
        s if s.is_empty() => or.to_owned(),
        s => s,
    };
    let client = short(&name, "Unknown program");
    let id = shared.next_client.fetch_add(1, Ordering::Relaxed);
    let full;
    {
        let mut clients = lock(&shared.clients);
        full = clients.len() >= CLIENTS_MAX;
        if !full {
            clients.insert(
                id,
                Client {
                    name: client.clone(),
                    version: short(&version, ""),
                    since: sup_protocol::now_ms(),
                    calls: 0,
                },
            );
        }
    }
    if full {
        let _ = wire::write(&mut to, &refuse("Too many programs are connected to Sup.")).await;
        return;
    }
    let _connected = Connected(&shared, id);
    shared.app.changed();

    let mut level = shared.level.subscribe();
    let mut chats = shared.chats.subscribe();
    let now = lock(&shared.gate).level;
    let welcome = Down::Welcome {
        version: wire::VERSION,
        app: shared.info.version.clone(),
        tools: catalog::allowed(now),
    };
    if wire::write(&mut to, &welcome).await.is_err() {
        return;
    }
    let (out, mut queue) = mpsc::channel::<Down>(64);

    let writer = async {
        while let Some(message) = queue.recv().await {
            if wire::write(&mut to, &message).await.is_err() {
                break;
            }
        }
    };
    let news = async {
        loop {
            let message = tokio::select! {
                Ok(()) = level.changed() => Down::Tools {
                    tools: catalog::allowed(*level.borrow_and_update()),
                },
                chat = chats.recv() => match chat {
                    // Nothing about chats leaves while locked.
                    Ok(chat) if !lock(&shared.gate).locked => Down::Changed { chat },
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => continue,
                },
            };
            if out.send(message).await.is_err() {
                break;
            }
        }
    };
    let reader = async {
        let mut tasks = tokio::task::JoinSet::new();
        let running: Arc<Mutex<HashMap<u64, tokio::task::AbortHandle>>> = Arc::default();
        loop {
            let message = wire::read::<Up>(&mut from, wire::IN_MAX).await;
            while tasks.try_join_next().is_some() {}
            match message {
                Ok(Up::Call {
                    id: call_id,
                    name,
                    arguments,
                }) => {
                    if let Some(c) = lock(&shared.clients).get_mut(&id) {
                        c.calls = c.calls.saturating_add(1);
                    }
                    let mut handles = lock(&running);
                    let full = handles.len() >= CALLS_MAX || handles.contains_key(&call_id);
                    let (shared, client, out, mine) =
                        (shared.clone(), client.clone(), out.clone(), running.clone());
                    let handle = tasks.spawn(async move {
                        let answer = if full {
                            Answer {
                                json: json!({"error": {"code": "busy",
                                    "message": "Too many calls are running. Wait for some to finish."}}),
                                parts: vec![],
                                error: true,
                            }
                        } else {
                            let a = call(&shared, &client, &name, arguments).await;
                            lock(&mine).remove(&call_id);
                            a
                        };
                        let _ = out
                            .send(Down::Result {
                                id: call_id,
                                answer,
                            })
                            .await;
                    });
                    if !full {
                        handles.insert(call_id, handle);
                    }
                }
                Ok(Up::Cancel { id }) => {
                    if let Some(h) = lock(&running).remove(&id) {
                        h.abort();
                    }
                }
                Ok(Up::Hello { .. }) => {}
                // The bridge never sends a broken line, so this is not it.
                Err(Broken::Closed | Broken::TooLong | Broken::Malformed(_)) => break,
            }
        }
    };
    tokio::select! {
        _ = writer => {}
        _ = news => {}
        _ = reader => {}
    }
}
