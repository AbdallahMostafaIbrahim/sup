//! The background engine. It owns the account store and the connection on
//! its own thread with a Tokio runtime, so disk and network work never runs
//! on the UI thread. The UI sends [`Request`]s through a bounded queue and
//! receives [`Update`]s through a callback.
//!
//! Rules:
//! - Every incoming message is stored once before the UI hears about it.
//! - Sends are stored as pending first, then sent when online. After a
//!   reconnect or restart the same IDs are sent again, and the server
//!   recognizes ones it already has.
//! - Messages that waited more than a day are held until the user confirms.
//! - Receipts only move a message forward.
//! - Deleted, expired and view-once content leaves the archive and index,
//!   and its file leaves the media cache.
//! - Files download on request, at most [`Config::downloads`] at a time.
//!   Prefetch covers only what the UI says is near the viewport. A failed
//!   download is reported once and retried only when the user asks.

use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use sup_core::{Delivery, MediaInfo, MediaKind};
use sup_protocol::{Command, Connector, Event, Incoming, Link, Receipt, new_message_id, now_ms};
use sup_store::{AccountStore, ChatRecord, Inserted, Member, NewMessage, Protector, StoredMessage};
use tokio::sync::mpsc;

/// Give up on a message after this many send attempts.
pub const MAX_ATTEMPTS: u32 = 5;
/// WhatsApp allows edits for 15 minutes after sending.
pub const EDIT_WINDOW_MS: i64 = 15 * 60 * 1000;
/// Delete for everyone is allowed for about two days.
pub const REVOKE_WINDOW_MS: i64 = 60 * 60 * 60 * 1000;
/// Ask before sending anything queued longer than this.
pub const STALE_AFTER_MS: i64 = 24 * 60 * 60 * 1000;

/// Wall-clock time in Unix milliseconds. Tests replace it.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub struct Config {
    pub root: PathBuf,
    pub account: String,
    pub protector: Arc<dyn Protector>,
    /// First reconnect delay. It doubles up to [`Config::max_backoff`].
    pub backoff: Duration,
    pub max_backoff: Duration,
    /// Messages loaded per chat at startup and per older page.
    pub page: usize,
    /// Minimum gap between sends, so a long queue does not burst.
    pub send_gap: Duration,
    /// How often disappearing messages are swept.
    pub sweep: Duration,
    pub clock: Clock,
    /// A session must stay up this long before the backoff resets.
    pub stable_after: Duration,
    /// Stop after this many sessions that drop before `stable_after`
    /// within `short_window`, instead of reconnecting again.
    pub short_limit: usize,
    pub short_window: Duration,
    /// Read receipts wait this long so receipts for one chat go together.
    pub read_delay: Duration,
    /// Refuse outbound actions until [`Request::Unlock`]. Reading and read
    /// receipts still work.
    pub locked: bool,
    /// Disk budget for the media cache.
    pub media_budget: u64,
    /// Downloads that may run at once.
    pub downloads: usize,
    /// Prefetch skips files larger than this.
    pub prefetch_max: u64,
}

impl Config {
    pub fn new(root: PathBuf, account: &str, protector: Arc<dyn Protector>) -> Self {
        Self {
            root,
            account: account.into(),
            protector,
            backoff: Duration::from_secs(3),
            max_backoff: Duration::from_secs(30),
            page: 200,
            send_gap: Duration::from_millis(150),
            sweep: Duration::from_secs(30),
            clock: Arc::new(now_ms),
            stable_after: Duration::from_secs(60),
            short_limit: 5,
            short_window: Duration::from_secs(600),
            read_delay: Duration::from_millis(800),
            locked: false,
            media_budget: sup_store::media::DEFAULT_BUDGET,
            downloads: 2,
            prefetch_max: 4 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Allow sends, reactions, edits and deletes for everyone.
    Unlock,
    OpenChat {
        jid: String,
        name: String,
        group: bool,
    },
    Send {
        chat: String,
        text: String,
        quote: Option<String>,
    },
    /// Send a file. `media` describes it and `caption` goes with it. The
    /// file stays in the cache, kept, so a retry after a restart still has it.
    SendMedia {
        chat: String,
        media: MediaInfo,
        bytes: Vec<u8>,
        caption: String,
        quote: Option<String>,
    },
    /// Get a message's file: from the cache, or from the network. `keep`
    /// protects it from eviction, as for a file the user saves or opens.
    Download {
        id: i64,
        keep: bool,
    },
    /// Messages near the viewport, closest first. Their small photos,
    /// stickers and voice notes download in the background. Cached files are
    /// sent from the cache. A new list replaces the previous one.
    Prefetch(Vec<i64>),
    Retry(i64),
    /// Withdraw a queued message that never reached the network.
    Cancel(i64),
    /// Change a queued message that never reached the network.
    EditPending {
        id: i64,
        text: String,
    },
    /// Send or discard messages held for being older than a day.
    ConfirmStale {
        ids: Vec<i64>,
        send: bool,
    },
    MarkRead(String),
    LoadOlder {
        chat: String,
        before: i64,
    },
    /// React to a stored message. An empty emoji removes our reaction.
    React {
        id: i64,
        emoji: String,
    },
    /// Edit one of our sent messages within [`EDIT_WINDOW_MS`].
    Edit {
        id: i64,
        text: String,
    },
    /// Delete a message for this device, or for everyone when it is ours
    /// and within [`REVOKE_WINDOW_MS`].
    Delete {
        id: i64,
        everyone: bool,
    },
    /// Search the archive. `chat` limits it to one conversation.
    Search {
        query: String,
        chat: Option<String>,
        limit: usize,
    },
    /// Save or clear a UI value, such as a draft or reading position.
    SaveState {
        key: String,
        value: Option<String>,
    },
    /// Drop the connection, as a network failure would. It reconnects.
    Disconnect,
    Connect,
    Logout,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Connecting,
    Pairing(String),
    Online {
        account: String,
        name: String,
    },
    Offline,
    LoggedOut,
    /// The server refused the session. Sup waits for the user.
    Blocked(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Chats(Vec<ChatRecord>),
    /// Messages for a chat. `older` pages go above what is loaded. Others
    /// merge in time order, since history can arrive out of order.
    History {
        chat: String,
        messages: Vec<StoredMessage>,
        older: bool,
    },
    /// A message stored for the first time.
    Message(StoredMessage),
    /// A stored message changed: delivery, text or deletion.
    Changed(StoredMessage),
    /// A message left the archive.
    Removed {
        chat: String,
        id: i64,
    },
    Members {
        chat: String,
        members: Vec<Member>,
    },
    /// Saved UI values, sent once at startup.
    State(Vec<(String, String)>),
    /// Search results, newest first, for the query that produced them.
    Results {
        query: String,
        chat: Option<String>,
        messages: Vec<StoredMessage>,
    },
    /// Queued messages older than a day wait for [`Request::ConfirmStale`].
    Stale(Vec<StoredMessage>),
    /// The file of message `id`, from the cache or the network.
    Downloaded {
        chat: String,
        id: i64,
        bytes: Vec<u8>,
    },
    /// The file of message `id` could not be fetched. `gone` means the
    /// server no longer has it.
    DownloadFailed {
        chat: String,
        id: i64,
        reason: String,
        gone: bool,
    },
    Status(Status),
    Error(String),
}

pub struct Engine {
    tx: mpsc::Sender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(
        config: Config,
        connector: Arc<dyn Connector>,
        publish: impl Fn(Update) + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel(256);
        let thread = std::thread::Builder::new()
            .name("sup-engine".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("engine runtime");
                runtime.block_on(async move {
                    match AccountStore::open(
                        &config.root,
                        &config.account,
                        config.protector.as_ref(),
                    ) {
                        Ok(store) => {
                            store.media.set_budget(config.media_budget);
                            Worker::new(config, store, connector, publish).run(rx).await
                        }
                        Err(e) => {
                            publish(Update::Error(e.to_string()));
                            publish(Update::Status(Status::Offline));
                        }
                    }
                });
            })
            .expect("engine thread");
        Self {
            tx,
            thread: Some(thread),
        }
    }

    /// Queue a request. Returns false when the queue is full or the engine
    /// stopped.
    pub fn request(&self, request: Request) -> bool {
        self.tx.try_send(request).is_ok()
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = self.tx.try_send(Request::Shutdown);
            let _ = thread.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker<P> {
    config: Config,
    store: AccountStore,
    connector: Arc<dyn Connector>,
    publish: P,
    link: Option<Link>,
    online: bool,
    backoff: Duration,
    reconnect_at: Option<Instant>,
    /// Pending messages held for confirmation, never sent automatically.
    held: HashSet<i64>,
    last_send: Option<Instant>,
    connected_at: Option<Instant>,
    short_sessions: std::collections::VecDeque<Instant>,
    pending_reads: std::collections::BTreeSet<String>,
    read_due: Option<Instant>,
    locked: bool,
    /// Downloads waiting for a free slot, explicit ones first.
    queued: VecDeque<Job>,
    /// Downloads the connection is working on.
    active: Vec<Job>,
    /// Messages whose download failed. Prefetch skips them.
    failed: HashSet<i64>,
}

/// One file to download.
#[derive(Clone, Debug)]
struct Job {
    id: i64,
    chat: String,
    remote_id: String,
    handle: String,
    keep: bool,
    /// The user asked for it, as opposed to prefetch.
    explicit: bool,
}

async fn next_event(link: &mut Option<Link>) -> Option<Event> {
    match link {
        Some(l) => l.events.recv().await,
        None => std::future::pending().await,
    }
}

async fn wait_until(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t.into()).await,
        None => std::future::pending().await,
    }
}

impl<P: Fn(Update)> Worker<P> {
    fn new(config: Config, store: AccountStore, connector: Arc<dyn Connector>, publish: P) -> Self {
        let locked = config.locked;

        let backoff = config.backoff;
        Self {
            config,
            store,
            connector,
            publish,
            link: None,
            online: false,
            backoff,
            reconnect_at: Some(Instant::now()),
            held: HashSet::new(),
            last_send: None,
            connected_at: None,
            short_sessions: Default::default(),
            pending_reads: Default::default(),
            read_due: None,
            locked,
            queued: VecDeque::new(),
            active: vec![],
            failed: HashSet::new(),
        }
    }

    fn now(&self) -> i64 {
        (self.config.clock)()
    }

    fn report<T>(&self, result: sup_store::Result<T>) -> Option<T> {
        result
            .map_err(|e| (self.publish)(Update::Error(e.to_string())))
            .ok()
    }

    /// Drop a message's file from the cache and from the download queue.
    fn forget_media(&mut self, chat: &str, remote_id: &str) {
        self.report(self.store.media.remove(chat, remote_id));
        self.queued
            .retain(|j| j.chat != chat || j.remote_id != remote_id);
    }

    /// Start queued downloads while slots are free.
    async fn pump(&mut self) {
        while self.online && self.active.len() < self.config.downloads.max(1) {
            let Some(job) = self.queued.pop_front() else {
                break;
            };
            let command = Command::Download {
                chat: job.chat.clone(),
                id: job.remote_id.clone(),
                handle: job.handle.clone(),
            };
            self.active.push(job);
            let Some(link) = &self.link else { return };
            if link.commands.send(command).await.is_err() {
                self.dropped();
                return;
            }
        }
    }

    fn take_active(&mut self, chat: &str, remote_id: &str) -> Option<Job> {
        let i = self
            .active
            .iter()
            .position(|j| j.chat == chat && j.remote_id == remote_id)?;
        Some(self.active.remove(i))
    }

    /// Ask for a message's file. Returns false when nothing was queued.
    async fn download(&mut self, id: i64, keep: bool, explicit: bool) -> bool {
        let Some(Some(m)) = self.report(self.store.archive.get(id)) else {
            return false;
        };
        let Some(info) = m.media.as_ref().filter(|_| !m.deleted) else {
            return false;
        };
        if let Some(job) = self
            .active
            .iter_mut()
            .chain(self.queued.iter_mut())
            .find(|j| j.id == id)
        {
            job.keep |= keep;
            job.explicit |= explicit;
            return true;
        }
        // Prefetch covers what a row draws: photos and stickers come from the
        // cache, voice notes only download. Videos and documents wait for a tap.
        let visual = matches!(info.kind, MediaKind::Photo | MediaKind::Sticker);
        if !explicit && !visual && info.kind != MediaKind::Voice {
            return false;
        }
        if !explicit
            && !visual
            && self
                .report(self.store.media.contains(&m.chat, &m.remote_id))
                .unwrap_or(false)
        {
            return true;
        }
        if let Some(Some(bytes)) = (explicit || visual)
            .then(|| self.report(self.store.media.get(&m.chat, &m.remote_id, self.now())))
            .flatten()
        {
            if keep {
                self.report(self.store.media.keep(&m.chat, &m.remote_id));
            }
            (self.publish)(Update::Downloaded {
                chat: m.chat,
                id,
                bytes,
            });
            return true;
        }
        if !explicit {
            let small = matches!(
                info.kind,
                MediaKind::Photo | MediaKind::Sticker | MediaKind::Voice
            ) && info.size <= self.config.prefetch_max;
            if !small || self.failed.contains(&id) || !self.online || info.handle.is_empty() {
                return false;
            }
        } else if info.handle.is_empty() {
            (self.publish)(Update::DownloadFailed {
                chat: m.chat,
                id,
                reason: "This file is no longer on this PC".into(),
                gone: true,
            });
            return false;
        } else if !self.online {
            (self.publish)(Update::DownloadFailed {
                chat: m.chat,
                id,
                reason: "Downloads need a connection. Try again when online".into(),
                gone: false,
            });
            return false;
        }
        self.failed.remove(&id);
        let job = Job {
            id,
            chat: m.chat,
            remote_id: m.remote_id,
            handle: info.handle.clone(),
            keep,
            explicit,
        };
        if explicit {
            self.queued.push_front(job);
        } else {
            self.queued.push_back(job);
        }
        self.pump().await;
        true
    }

    fn publish_chats(&self) {
        if let Some(chats) = self.report(self.store.archive.chats()) {
            (self.publish)(Update::Chats(chats));
        }
    }

    /// Cached chats and saved UI state go out before any network work.
    fn publish_cache(&self) {
        let archive = &self.store.archive;
        if let Some(states) = self.report(archive.states()) {
            (self.publish)(Update::State(states));
        }
        let Some(chats) = self.report(archive.chats()) else {
            return;
        };
        for chat in &chats {
            if let Some(messages) = self.report(archive.messages(&chat.jid, None, self.config.page))
            {
                (self.publish)(Update::History {
                    chat: chat.jid.clone(),
                    messages,
                    older: false,
                });
            }
            if chat.is_group
                && let Some(members) = self.report(archive.members(&chat.jid))
                && !members.is_empty()
            {
                (self.publish)(Update::Members {
                    chat: chat.jid.clone(),
                    members,
                });
            }
        }
        (self.publish)(Update::Chats(chats));
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Request>) {
        self.sweep();
        self.publish_cache();
        let mut sweep = tokio::time::interval(self.config.sweep);
        sweep.tick().await;
        loop {
            if self.link.is_none() && self.reconnect_at.is_some_and(|t| t <= Instant::now()) {
                self.reconnect_at = None;
                let token = self
                    .store
                    .session
                    .get("token")
                    .ok()
                    .flatten()
                    .and_then(|t| String::from_utf8(t).ok());
                (self.publish)(Update::Status(Status::Connecting));
                self.link = Some(self.connector.connect(token));
            }
            tokio::select! {
                request = rx.recv() => match request {
                    None | Some(Request::Shutdown) => break,
                    Some(r) => self.request(r).await,
                },
                event = next_event(&mut self.link) => match event {
                    Some(e) => self.event(e).await,
                    None => self.dropped(),
                },
                _ = wait_until(self.reconnect_at), if self.link.is_none() => {}
                _ = wait_until(self.read_due), if self.read_due.is_some() => self.send_reads().await,
                _ = sweep.tick() => self.sweep(),
            }
        }
    }

    fn dropped(&mut self) {
        self.link = None;
        self.online = false;
        // Downloads in flight start again after the next connect.
        for job in self.active.drain(..).rev() {
            self.queued.push_front(job);
        }
        let now = Instant::now();
        // Only a session that stayed up resets the backoff. One that dies
        // right after login counts as short; repeated short sessions would
        // mean a login every few seconds, so Sup stops instead.
        match self.connected_at.take() {
            Some(t) if t.elapsed() >= self.config.stable_after => {
                self.backoff = self.config.backoff
            }
            Some(_) => {
                self.short_sessions.push_back(now);
                while self
                    .short_sessions
                    .front()
                    .is_some_and(|t| now.duration_since(*t) > self.config.short_window)
                {
                    self.short_sessions.pop_front();
                }
                if self.short_sessions.len() >= self.config.short_limit {
                    self.short_sessions.clear();
                    self.reconnect_at = None;
                    (self.publish)(Update::Status(Status::Blocked(
                        "the connection kept dropping right after login".into(),
                    )));
                    return;
                }
            }
            None => {}
        }
        (self.publish)(Update::Status(Status::Offline));
        // Up to a quarter more, so many clients never retry in step.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let jitter = self.backoff.mul_f64((nanos % 1000) as f64 / 4000.0);
        self.reconnect_at = Some(now + self.backoff + jitter);
        self.backoff = (self.backoff * 2).min(self.config.max_backoff);
    }

    /// Send read receipts collected for each chat.
    async fn send_reads(&mut self) {
        self.read_due = None;
        let chats = std::mem::take(&mut self.pending_reads);
        for chat in chats {
            let Some(unseen) = self.report(self.store.archive.mark_read(&chat)) else {
                continue;
            };
            if let (true, Some(link)) = (self.online && !unseen.is_empty(), &self.link) {
                let ids = unseen
                    .into_iter()
                    .map(|m| (m.remote_id, m.sender))
                    .collect();
                let _ = link.commands.send(Command::Read { chat, ids }).await;
            }
        }
    }

    fn refuse_locked(&self) -> bool {
        if self.locked {
            (self.publish)(Update::Error("Sending is off for this test".into()));
        }
        self.locked
    }

    /// Remove disappearing messages whose time has come, with their files.
    fn sweep(&mut self) {
        let Some(gone) = self.report(self.store.archive.expire(self.now())) else {
            return;
        };
        for m in gone {
            self.forget_media(&m.chat, &m.remote_id);
            (self.publish)(Update::Removed {
                chat: m.chat,
                id: m.id,
            });
        }
    }

    async fn send(&mut self, m: &StoredMessage) {
        if !self.online || self.link.is_none() {
            return;
        }
        // Pace sends so a long queue does not burst.
        if let Some(last) = self.last_send {
            let wait = self.config.send_gap.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        let attempts = self
            .report(self.store.archive.count_attempt(m.id))
            .unwrap_or(0);
        if attempts > MAX_ATTEMPTS {
            self.advance(&m.remote_id, Delivery::Failed);
            return;
        }
        let command = match &m.media {
            Some(media) => {
                let bytes = self
                    .report(self.store.media.get(&m.chat, &m.remote_id, self.now()))
                    .flatten();
                let Some(bytes) = bytes else {
                    self.advance(&m.remote_id, Delivery::Failed);
                    (self.publish)(Update::Error(
                        "The file for this message is missing, so it cannot be sent".into(),
                    ));
                    return;
                };
                Command::SendMedia {
                    id: m.remote_id.clone(),
                    to: m.chat.clone(),
                    media: media.clone(),
                    bytes,
                    caption: m.text.clone(),
                    quote: m.quote.clone(),
                }
            }
            None => Command::Send {
                id: m.remote_id.clone(),
                to: m.chat.clone(),
                text: m.text.clone(),
                quote: m.quote.clone(),
            },
        };
        self.last_send = Some(Instant::now());
        let Some(link) = &self.link else { return };
        if link.commands.send(command).await.is_err() {
            self.dropped();
        }
    }

    /// Send queued messages. Anything older than a day waits for the user.
    async fn flush(&mut self) {
        // Queued messages wait while sending is locked.
        if self.locked {
            return;
        }
        let Some(pending) = self.report(self.store.archive.pending()) else {
            return;
        };
        let now = self.now();
        let (stale, fresh): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|m| now - m.ts > STALE_AFTER_MS);
        let newly_held: Vec<_> = stale
            .into_iter()
            .filter(|m| self.held.insert(m.id))
            .collect();
        if !newly_held.is_empty() {
            (self.publish)(Update::Stale(newly_held));
        }
        let ready: Vec<_> = fresh
            .into_iter()
            .filter(|m| !self.held.contains(&m.id))
            .collect();
        for m in &ready {
            self.send(m).await;
        }
    }

    /// Store a history page in one transaction, then send the UI only the
    /// newest page of each chat it touched. A first sync can bring tens of
    /// thousands of messages; older ones load when the user scrolls.
    fn history(&self, messages: Vec<Incoming>) {
        use std::collections::{BTreeMap, HashMap};
        let archive = &self.store.archive;
        let mut names: HashMap<String, String> = HashMap::new();
        let mut chats: BTreeMap<String, String> = BTreeMap::new();
        for m in &messages {
            let group = sup_protocol::is_group(&m.chat);
            let name = if group {
                String::new()
            } else {
                m.chat_name.clone()
            };
            let entry = chats.entry(m.chat.clone()).or_default();
            if entry.is_empty() {
                *entry = name;
            }
            if !names.contains_key(&m.sender) {
                let known = self
                    .report(archive.contact_name(&m.sender))
                    .flatten()
                    .filter(|n| !n.is_empty());
                names.insert(
                    m.sender.clone(),
                    known.unwrap_or_else(|| m.sender_name.clone()),
                );
            }
        }
        for (jid, name) in &chats {
            let group = sup_protocol::is_group(jid);
            let name = if name.is_empty() && !group {
                self.report(archive.contact_name(jid))
                    .flatten()
                    .unwrap_or_default()
            } else {
                name.clone()
            };
            self.report(archive.upsert_chat(jid, &name, group));
        }
        let rows: Vec<NewMessage> = messages
            .iter()
            .map(|m| NewMessage {
                chat: &m.chat,
                remote_id: &m.id,
                sender: &m.sender,
                sender_name: names.get(&m.sender).map(String::as_str).unwrap_or(""),
                from_me: m.from_me,
                text: &m.text,
                ts: m.ts,
                delivery: Delivery::None,
                quote: m.quote.as_deref(),
                expires_at: m.expires_at,
                view_once: m.view_once,
                media: m.media.as_ref(),
            })
            .collect();
        if self.report(archive.insert_many(&rows)).unwrap_or(0) == 0 {
            return;
        }
        for jid in chats.keys() {
            if let Some(page) = self.report(archive.messages(jid, None, self.config.page)) {
                (self.publish)(Update::History {
                    chat: jid.clone(),
                    messages: page,
                    older: false,
                });
            }
        }
        self.publish_chats();
    }

    fn store_incoming(&self, m: &Incoming) -> Option<StoredMessage> {
        let archive = &self.store.archive;
        let group = sup_protocol::is_group(&m.chat);
        let chat_name = if group {
            String::new()
        } else if m.chat_name.is_empty() {
            self.report(archive.contact_name(&m.chat))
                .flatten()
                .unwrap_or_default()
        } else {
            m.chat_name.clone()
        };
        self.report(archive.upsert_chat(&m.chat, &chat_name, group));
        let known = self
            .report(archive.contact_name(&m.sender))
            .flatten()
            .filter(|n| !n.is_empty());
        let sender_name = known.unwrap_or_else(|| m.sender_name.clone());
        let stored = self.report(archive.insert(&NewMessage {
            chat: &m.chat,
            remote_id: &m.id,
            sender: &m.sender,
            sender_name: &sender_name,
            from_me: m.from_me,
            text: &m.text,
            ts: m.ts,
            delivery: Delivery::None,
            quote: m.quote.as_deref(),
            expires_at: m.expires_at,
            view_once: m.view_once,
            media: m.media.as_ref(),
        }));
        match stored {
            Some(Inserted::New(stored)) => Some(stored),
            _ => None,
        }
    }

    async fn event(&mut self, event: Event) {
        match event {
            Event::Pairing { code } => (self.publish)(Update::Status(Status::Pairing(code))),
            Event::Connected {
                account,
                name,
                token,
            } => {
                self.report(self.store.session.set("token", token.as_bytes()));
                self.report(self.store.session.set("account", account.as_bytes()));
                self.online = true;
                self.connected_at = Some(Instant::now());
                (self.publish)(Update::Status(Status::Online { account, name }));
                self.flush().await;
                self.pump().await;
            }
            Event::Blocked { reason } => {
                // Never retry on our own: repeated reconnects after a ban or
                // a replaced session look like abuse.
                self.link = None;
                self.online = false;
                self.reconnect_at = None;
                (self.publish)(Update::Status(Status::Blocked(reason)));
            }
            Event::LoggedOut => {
                self.report(self.store.session.remove("token"));
                self.link = None;
                self.online = false;
                self.reconnect_at = None;
                (self.publish)(Update::Status(Status::LoggedOut));
            }
            Event::Message(m) => {
                if let Some(stored) = self.store_incoming(&m) {
                    (self.publish)(Update::Message(stored));
                }
            }
            Event::History { messages, .. } => self.history(messages),
            Event::Contacts(contacts) => {
                for c in &contacts {
                    self.report(self.store.archive.upsert_contact(&c.jid, &c.name));
                    if let Some(chats) = self.report(self.store.archive.chats())
                        && chats.iter().any(|chat| chat.jid == c.jid)
                    {
                        self.report(self.store.archive.upsert_chat(&c.jid, &c.name, false));
                    }
                }
                self.publish_chats();
            }
            Event::Group { jid, name, members } => {
                self.report(self.store.archive.upsert_chat(&jid, &name, true));
                self.report(self.store.archive.set_members(&jid, &members));
                if let Some(members) = self.report(self.store.archive.members(&jid)) {
                    (self.publish)(Update::Members { chat: jid, members });
                }
                self.publish_chats();
            }
            Event::Revoked { chat, id } => {
                if let Some(Some(m)) = self.report(self.store.archive.revoke(&chat, &id)) {
                    self.forget_media(&chat, &id);
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::Downloaded { chat, id, bytes } => {
                let job = self.take_active(&chat, &id);
                let message = self.report(self.store.archive.find(&chat, &id)).flatten();
                // The message may have been deleted while its file was on the way.
                if let Some(m) = message.filter(|m| !m.deleted && m.media.is_some()) {
                    let keep = job.as_ref().is_some_and(|j| j.keep);
                    let now = self.now();
                    self.report(self.store.media.put(&chat, &id, &bytes, keep, now));
                    self.failed.remove(&m.id);
                    (self.publish)(Update::Downloaded {
                        chat,
                        id: m.id,
                        bytes,
                    });
                }
                self.pump().await;
            }
            Event::DownloadFailed {
                chat,
                id,
                reason,
                gone,
            } => {
                self.take_active(&chat, &id);
                if let Some(Some(m)) = self.report(self.store.archive.find(&chat, &id)) {
                    self.failed.insert(m.id);
                    (self.publish)(Update::DownloadFailed {
                        chat,
                        id: m.id,
                        reason,
                        gone,
                    });
                }
                self.pump().await;
            }
            Event::Reaction {
                chat,
                id,
                sender,
                sender_name,
                emoji,
            } => {
                let name = self
                    .report(self.store.archive.contact_name(&sender))
                    .flatten()
                    .unwrap_or(sender_name);
                let ts = self.now();
                if let Some(Some(m)) = self.report(
                    self.store
                        .archive
                        .set_reaction(&chat, &id, &sender, &name, &emoji, ts),
                ) {
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::Edited { chat, id, text } => {
                if let Some(Some(m)) = self.report(self.store.archive.edit(&chat, &id, &text)) {
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::Ack { id } => self.advance(&id, Delivery::Sent),
            Event::Receipt { id, status } => self.advance(
                &id,
                match status {
                    Receipt::Delivered => Delivery::Delivered,
                    Receipt::Read => Delivery::Read,
                },
            ),
            Event::SendFailed { id, .. } => self.advance(&id, Delivery::Failed),
        }
    }

    async fn command(&mut self, command: Command) {
        let Some(link) = &self.link else { return };
        if link.commands.send(command).await.is_err() {
            self.dropped();
        }
    }

    fn advance(&self, id: &str, to: Delivery) {
        if let Some(Some(changed)) = self.report(self.store.archive.set_delivery(id, to)) {
            (self.publish)(Update::Changed(changed));
        }
    }

    async fn request(&mut self, request: Request) {
        match request {
            Request::OpenChat { jid, name, group } => {
                self.report(self.store.archive.upsert_chat(&jid, &name, group));
                self.publish_chats();
            }
            Request::Send { .. }
            | Request::SendMedia { .. }
            | Request::React { .. }
            | Request::Edit { .. }
            | Request::Delete { everyone: true, .. }
                if self.refuse_locked() => {}
            Request::Send { chat, text, quote } => {
                let group = sup_protocol::is_group(&chat);
                self.report(self.store.archive.upsert_chat(&chat, "", group));
                let id = new_message_id();
                let stored = self.report(self.store.archive.insert(&NewMessage {
                    chat: &chat,
                    remote_id: &id,
                    sender_name: sup_core::YOU,
                    from_me: true,
                    text: &text,
                    ts: self.now(),
                    delivery: Delivery::Pending,
                    quote: quote.as_deref(),
                    ..Default::default()
                }));
                if let Some(Inserted::New(m)) = stored {
                    (self.publish)(Update::Message(m.clone()));
                    self.send(&m).await;
                }
            }
            Request::SendMedia {
                chat,
                mut media,
                bytes,
                caption,
                quote,
            } => {
                let group = sup_protocol::is_group(&chat);
                self.report(self.store.archive.upsert_chat(&chat, "", group));
                let id = new_message_id();
                media.handle.clear();
                media.size = bytes.len() as u64;
                let now = self.now();
                // The file goes in first, so a crash never leaves a queued
                // message without its file.
                if self
                    .report(self.store.media.put(&chat, &id, &bytes, true, now))
                    .is_none()
                {
                    return;
                }
                let stored = self.report(self.store.archive.insert(&NewMessage {
                    chat: &chat,
                    remote_id: &id,
                    sender_name: sup_core::YOU,
                    from_me: true,
                    text: &caption,
                    ts: now,
                    delivery: Delivery::Pending,
                    quote: quote.as_deref(),
                    media: Some(&media),
                    ..Default::default()
                }));
                if let Some(Inserted::New(m)) = stored {
                    (self.publish)(Update::Message(m.clone()));
                    self.send(&m).await;
                }
            }
            Request::Download { id, keep } => {
                self.download(id, keep, true).await;
            }
            Request::Prefetch(ids) => {
                // Stale prefetches give way to what is near the viewport now.
                self.queued.retain(|j| j.explicit);
                for id in ids {
                    self.download(id, false, false).await;
                }
            }
            Request::Retry(id) => {
                if let Some(Some(m)) = self.report(self.store.archive.retry(id)) {
                    (self.publish)(Update::Changed(m.clone()));
                    self.send(&m).await;
                }
            }
            Request::Cancel(id) => match self.report(self.store.archive.cancel(id)) {
                Some(Some(m)) => {
                    self.held.remove(&id);
                    self.forget_media(&m.chat, &m.remote_id);
                    (self.publish)(Update::Removed { chat: m.chat, id });
                }
                Some(None) => (self.publish)(Update::Error(
                    "This message already went to WhatsApp, so it cannot be withdrawn".into(),
                )),
                None => {}
            },
            Request::EditPending { id, text } => {
                match self.report(self.store.archive.edit_pending(id, &text)) {
                    Some(Some(m)) => (self.publish)(Update::Changed(m)),
                    Some(None) => (self.publish)(Update::Error(
                        "This message already went to WhatsApp, so it cannot change here".into(),
                    )),
                    None => {}
                }
            }
            Request::ConfirmStale { ids, send } => {
                for id in ids {
                    if !self.held.remove(&id) {
                        continue;
                    }
                    if send {
                        if let Some(Some(m)) = self.report(self.store.archive.get(id)) {
                            self.send(&m).await;
                        }
                    } else if let Some(Some(m)) = self.report(self.store.archive.cancel(id)) {
                        self.forget_media(&m.chat, &m.remote_id);
                        (self.publish)(Update::Removed { chat: m.chat, id });
                    }
                }
            }
            Request::MarkRead(chat) => {
                // Collect receipts briefly so a burst of messages gets one
                // receipt per chat, as WhatsApp Web sends them.
                self.pending_reads.insert(chat);
                if self.read_due.is_none() {
                    self.read_due = Some(Instant::now() + self.config.read_delay);
                }
            }
            Request::Unlock => {
                self.locked = false;
                self.flush().await;
            }
            Request::LoadOlder { chat, before } => {
                if let Some(messages) = self.report(self.store.archive.messages(
                    &chat,
                    Some(before),
                    self.config.page,
                )) {
                    (self.publish)(Update::History {
                        chat,
                        messages,
                        older: true,
                    });
                }
            }
            Request::React { id, emoji } => {
                let Some(Some(m)) = self.report(self.store.archive.get(id)) else {
                    return;
                };
                if !self.online {
                    return (self.publish)(Update::Error(
                        "Reactions need a connection. Try again when online".into(),
                    ));
                }
                let author = if m.from_me {
                    self.report(self.store.session.get("account"))
                        .flatten()
                        .and_then(|a| String::from_utf8(a).ok())
                        .unwrap_or_default()
                } else {
                    m.sender.clone()
                };
                let ts = self.now();
                if let Some(Some(changed)) = self.report(self.store.archive.set_reaction(
                    &m.chat,
                    &m.remote_id,
                    sup_store::ME,
                    sup_core::YOU,
                    &emoji,
                    ts,
                )) {
                    (self.publish)(Update::Changed(changed));
                }
                self.command(Command::React {
                    chat: m.chat,
                    id: m.remote_id,
                    author,
                    emoji,
                })
                .await;
            }
            Request::Edit { id, text } => {
                let Some(Some(m)) = self.report(self.store.archive.get(id)) else {
                    return;
                };
                let refusal = if !m.from_me || m.deleted {
                    Some("Only your own messages can change")
                } else if self.now() - m.ts > EDIT_WINDOW_MS {
                    Some("Messages can change for 15 minutes after sending")
                } else if !self.online {
                    Some("Edits need a connection. Try again when online")
                } else {
                    None
                };
                if let Some(reason) = refusal {
                    return (self.publish)(Update::Error(reason.into()));
                }
                if let Some(Some(changed)) =
                    self.report(self.store.archive.edit(&m.chat, &m.remote_id, &text))
                {
                    (self.publish)(Update::Changed(changed));
                }
                self.command(Command::Edit {
                    chat: m.chat,
                    id: m.remote_id,
                    text,
                })
                .await;
            }
            Request::Delete { id, everyone } => {
                let Some(Some(m)) = self.report(self.store.archive.get(id)) else {
                    return;
                };
                if !everyone {
                    if self
                        .report(self.store.archive.delete_local(id))
                        .flatten()
                        .is_some()
                    {
                        self.held.remove(&id);
                        self.forget_media(&m.chat, &m.remote_id);
                        (self.publish)(Update::Removed { chat: m.chat, id });
                    }
                    return;
                }
                let refusal = if !m.from_me {
                    Some("Only your own messages can be deleted for everyone")
                } else if self.now() - m.ts > REVOKE_WINDOW_MS {
                    Some("This message is too old to delete for everyone")
                } else if !self.online {
                    Some("Deleting for everyone needs a connection. Try again when online")
                } else {
                    None
                };
                if let Some(reason) = refusal {
                    return (self.publish)(Update::Error(reason.into()));
                }
                if let Some(Some(changed)) =
                    self.report(self.store.archive.revoke(&m.chat, &m.remote_id))
                {
                    self.forget_media(&m.chat, &m.remote_id);
                    (self.publish)(Update::Changed(changed));
                }
                self.command(Command::Revoke {
                    chat: m.chat,
                    id: m.remote_id,
                })
                .await;
            }
            Request::Search { query, chat, limit } => {
                if let Some(messages) =
                    self.report(self.store.archive.search_in(&query, chat.as_deref(), limit))
                {
                    (self.publish)(Update::Results {
                        query,
                        chat,
                        messages,
                    });
                }
            }
            Request::SaveState { key, value } => {
                self.report(self.store.archive.set_state(&key, value.as_deref()));
            }
            Request::Disconnect => {
                if self.link.is_some() {
                    self.dropped();
                }
            }
            Request::Connect => {
                if self.link.is_none() {
                    self.reconnect_at = Some(Instant::now());
                }
            }
            Request::Logout => {
                if let Some(link) = &self.link {
                    let _ = link.commands.send(Command::Logout).await;
                }
            }
            Request::Shutdown => {}
        }
    }
}
