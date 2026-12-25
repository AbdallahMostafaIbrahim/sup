use crate::map::{self, End, Origin};
use diesel::RunQueryDsl;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use sup_protocol::{
    Answer, BusinessProfile, ChatChange, Command, Connector, Contact, Event, GroupInfo, Link,
    Picture, ProfileInfo,
};
use tokio::sync::{Notify, mpsc};
use wacore::iq::groups::GroupParticipatingIq;
use wacore::proto_helpers::{MessageBuilderExt, MessageExt, build_quote_context_with_info};
use wacore::types::events::{
    Event as WaEvent, EventHandler, EventInterest, EventKind, InboundMessage,
};
use whatsapp_rust::bot::Bot;
use whatsapp_rust::download::{ClientDownloadError, DownloadLimits};
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    Client, ConnectAdmission, EditRequest, GroupMetadata, Jid, MessageId, MessageRef, SendOptions,
    SendRequest,
};
use whatsapp_rust_sqlite_storage::{SqliteDatabase, SqliteDatabaseConfig};

/// A group refreshes at most this often after a change notification.
const GROUP_REFRESH: Duration = Duration::from_secs(60);
/// Group refreshes run one at a time with this gap, as WhatsApp Web does.
/// Bursts of metadata queries can draw a rate limit.
const GROUP_GAP: Duration = Duration::from_secs(2);
/// Contacts wait this long to batch into one event.
const CONTACT_BATCH: Duration = Duration::from_millis(300);
const CONTACT_BATCH_MAX: usize = 500;
/// Recent messages kept so a reply can quote them like WhatsApp Web does.
const QUOTE_CACHE: usize = 4000;
/// Polls whose secrets stay in memory, so their votes can be read. The
/// engine keeps every poll's key in the archive and sends the newest
/// ones on each connect.
const POLL_CACHE: usize = 2000;
/// How long a graceful shutdown may take before the task is aborted.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

/// Connects through whatsapp-rust. The library keeps its session in the
/// account's session database, keyed with Sup's session key on every pooled
/// connection before its migrations run.
pub struct WhatsApp {
    session: std::path::PathBuf,
    key_hex: String,
    shared: Arc<Shared>,
}

/// State that outlives one connection, so a reconnect does not repeat the
/// group query or forget quotable messages.
#[derive(Default)]
struct Shared {
    groups_fetched: AtomicBool,
    group_refreshed: Mutex<HashMap<String, Instant>>,
    group_pending: Mutex<HashSet<String>>,
    /// Groups waiting for a refresh, served by one worker in order.
    group_queue: Mutex<std::collections::VecDeque<String>>,
    group_worker: AtomicBool,
    /// LID to phone-number pairs already sent to the engine.
    aliases: Mutex<HashMap<String, String>>,
    quotes: Mutex<Quotes>,
    /// Poll secrets and options by poll ID, from live messages, history
    /// and the engine's archive.
    polls: Mutex<Polls>,
    /// Conversations received by history sync, for its progress row.
    synced_chats: AtomicUsize,
    /// File uploads running or paused. See src/upload.rs.
    uploads: crate::upload::Uploads,
    /// Download handles of files sent from Sup this session, by message
    /// ID, so a caption edit names the file again. Memory only.
    sent_files: Mutex<SentFiles>,
}

/// Files Sup sent, oldest first, at most [`SENT_FILES`].
#[derive(Default)]
struct SentFiles {
    map: HashMap<String, String>,
    order: VecDeque<String>,
}

/// Files whose handles the adapter remembers. Captions can change for
/// 15 minutes, far fewer files than this.
const SENT_FILES: usize = 500;

impl SentFiles {
    fn insert(&mut self, id: String, handle: String) {
        if self.map.insert(id.clone(), handle).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > SENT_FILES {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }

    fn get(&self, id: &str) -> Option<&String> {
        self.map.get(id)
    }
}

#[derive(Default)]
struct Polls {
    map: HashMap<String, map::PollSecret>,
    order: VecDeque<String>,
}

impl Polls {
    fn insert(&mut self, id: String, poll: map::PollSecret) {
        if self.map.insert(id.clone(), poll).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > POLL_CACHE {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
}

impl WhatsApp {
    pub fn new(session: std::path::PathBuf, key: &sup_store::Key) -> Self {
        // Ciphertexts of uploads paused before a restart cannot resume.
        let _ = std::fs::remove_dir_all(crate::upload::dir());
        Self {
            session,
            key_hex: key.hex(),
            shared: Arc::default(),
        }
    }
}

/// Worker threads of the library's runtime.
const LIBRARY_THREADS: usize = 2;

/// The runtime whatsapp-rust and the adapter run on, apart from the
/// engine's. The engine runs on one thread and does its archive work
/// there, and a task on that thread waits whenever the engine works. On a
/// reconnect the library decrypts the offline backlog under permits it
/// expects back within seconds; sharing the engine's thread, each stanza
/// waited behind the engine and the catch-up stalled for minutes. Built
/// once and never dropped.
fn library_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(LIBRARY_THREADS)
            .thread_name("sup-wa")
            .enable_all()
            .build()
            .expect("whatsapp runtime")
    })
}

impl Connector for WhatsApp {
    fn connect(&self, _token: Option<String>) -> Link {
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (ev_tx, ev_rx) = mpsc::channel(256);
        let session = self.session.to_string_lossy().into_owned();
        let key = self.key_hex.clone();
        let task = run(session, key, self.shared.clone(), cmd_rx, ev_tx);
        // Hand over once the engine's task yields. The engine queues poll
        // keys right after this call, before it yields, so they wait in the
        // command queue when the adapter starts.
        tokio::spawn(async move {
            library_runtime().spawn(task);
        });
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    }
}

/// The quoted message, mentions and forward score of one send.
struct Extras {
    quote: Option<String>,
    mentions: Vec<String>,
    forward: u32,
    expiration: u32,
}

/// A recent message as WhatsApp addressed it: its original chat and author
/// (phone number or LID) and a short text copy for quoting. Receipts,
/// reactions and quotes reuse this addressing instead of Sup's normalized
/// JIDs.
struct Quoted {
    chat: String,
    sender: String,
    text: String,
}

#[derive(Default)]
struct Quotes {
    map: HashMap<String, Quoted>,
    order: VecDeque<String>,
}

impl Quotes {
    fn insert(&mut self, id: String, quoted: Quoted) {
        if self.map.insert(id.clone(), quoted).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > QUOTE_CACHE {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
}

/// Gates the library's own reconnect loop. Sup's engine owns reconnects,
/// so the library may dial once, plus once more right after pairing (the
/// server restarts the stream with a 515). Any other dial is refused and
/// the connection ends.
#[derive(Default)]
struct Gate {
    dials: AtomicU32,
    paired: AtomicBool,
    connected: AtomicBool,
    refused: AtomicBool,
    stop: Notify,
}

struct GateRef(Arc<Gate>);

impl ConnectAdmission for GateRef {
    fn delay(&self) -> Duration {
        let gate = &self.0;
        let n = gate.dials.fetch_add(1, Ordering::SeqCst) + 1;
        let allowed = n == 1
            || (n == 2
                && gate.paired.load(Ordering::SeqCst)
                && !gate.connected.load(Ordering::SeqCst));
        if allowed {
            Duration::ZERO
        } else {
            gate.refused.store(true, Ordering::SeqCst);
            gate.stop.notify_one();
            // The adapter shuts the client down, which abandons this wait.
            Duration::from_secs(3600)
        }
    }

    fn recheck(&self) -> Duration {
        if self.0.refused.load(Ordering::SeqCst) {
            Duration::from_secs(3600)
        } else {
            Duration::ZERO
        }
    }
}

/// Runs inline on the library's dispatch path: records pairing state for
/// the gate, then hands the event to the adapter task without blocking.
struct Forwarder {
    tx: mpsc::UnboundedSender<Arc<WaEvent>>,
    gate: Arc<Gate>,
}

const KINDS: &[EventKind] = &[
    EventKind::Connected,
    EventKind::Disconnected,
    EventKind::PairSuccess,
    EventKind::PairError,
    EventKind::LoggedOut,
    EventKind::PairingQrCode,
    EventKind::PairingQrCodesExhausted,
    EventKind::QrScannedWithoutMultidevice,
    EventKind::ClientOutdated,
    EventKind::Messages,
    EventKind::Receipt,
    EventKind::ServerAck,
    EventKind::ContactUpdate,
    EventKind::GroupUpdate,
    EventKind::PictureUpdate,
    EventKind::HistorySync,
    EventKind::StreamReplaced,
    EventKind::TemporaryBan,
    EventKind::ConnectFailure,
    EventKind::StreamError,
    EventKind::PinUpdate,
    EventKind::MuteUpdate,
    EventKind::ArchiveUpdate,
    EventKind::StarUpdate,
    EventKind::MarkChatAsReadUpdate,
    EventKind::DeleteChatUpdate,
    EventKind::ClearChatUpdate,
    EventKind::DeleteMessageForMeUpdate,
    EventKind::Presence,
    EventKind::ChatPresence,
    EventKind::FavoriteStickerUpdate,
    EventKind::RemoveRecentStickerUpdate,
    EventKind::LabelEditUpdate,
    EventKind::LabelAssociationUpdate,
    EventKind::FavoritesUpdate,
    EventKind::QuickReplyUpdate,
    EventKind::ContactRemoved,
    EventKind::IncomingCall,
    EventKind::MissedCall,
    EventKind::CallEndedElsewhere,
    EventKind::SelfPushNameUpdated,
    EventKind::UserAboutUpdate,
    EventKind::StatusPrivacyUpdate,
    EventKind::DisappearingModeChanged,
];

impl EventHandler for Forwarder {
    fn handle_event(&self, event: Arc<WaEvent>) {
        match &*event {
            WaEvent::PairSuccess(_) => self.gate.paired.store(true, Ordering::SeqCst),
            WaEvent::Connected(_) => self.gate.connected.store(true, Ordering::SeqCst),
            _ => {}
        }
        let _ = self.tx.send(event);
    }

    fn interest(&self) -> EventInterest {
        EventInterest::of(KINDS)
    }
}

/// Work finished off the adapter loop.
enum Internal {
    Emit(Vec<Event>),
    Refresh(String),
    /// A media send failed before the server saw it.
    SendFailed {
        id: String,
        reason: String,
    },
}

/// Why the adapter loop stops.
// Built once per connection; boxing the event would only add an allocation.
#[allow(clippy::large_enum_variant)]
enum Stop {
    /// Send this event, then end the link.
    With(Event),
    /// End the link quietly. The engine reconnects.
    Quiet,
}

async fn run(
    session: String,
    key: String,
    shared: Arc<Shared>,
    commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
) {
    let config = SqliteDatabaseConfig::default().with_connection_init(move |conn| {
        diesel::sql_query(format!("PRAGMA key = \"x'{key}'\";")).execute(conn)?;
        diesel::sql_query("SELECT count(*) FROM sqlite_master;").execute(conn)?;
        // The library looks up a contact's sessions with `LIKE 'user%'`.
        // SQLite uses the index for that only when LIKE matches case.
        diesel::sql_query("PRAGMA case_sensitive_like = ON;").execute(conn)?;
        Ok(())
    });
    let Ok(database) = SqliteDatabase::open(&session, config).await else {
        // Closing the event channel reports the connection as dropped.
        return;
    };
    let gate = Arc::new(Gate::default());
    let (wa_tx, wa_rx) = mpsc::unbounded_channel();
    // Identify as a browser on this system, like WhatsApp Web. The library's
    // default ("rust", platform UNKNOWN) would show oddly in the phone's
    // Linked devices list and is fixed at pairing.
    let props = wacore::store::device::DevicePropsOverride::new()
        .with_os(if cfg!(target_os = "macos") {
            "Mac OS"
        } else {
            "Windows"
        })
        .with_platform_type(whatsapp_rust::waproto::whatsapp::device_props::PlatformType::CHROME);
    let built = Bot::builder()
        .with_backend(database.store(1))
        .with_device_props(props)
        // Sup never announces "available" on its own: an always-online
        // companion would show the owner online all day and stop the phone
        // from getting notifications.
        .with_presence_policy(whatsapp_rust::PresencePolicy::Manual)
        .with_event_handler(Forwarder {
            tx: wa_tx,
            gate: gate.clone(),
        })
        .with_connect_admission(GateRef(gate.clone()))
        .build()
        .await;
    let Ok(bot) = built else { return };
    let client = bot.client();
    let handle = bot.spawn();
    let mut adapter = Adapter {
        client,
        shared,
        events,
        pending_acks: HashSet::new(),
        contacts: Vec::new(),
        contacts_due: None,
        connected: false,
        logged_out: false,
        internal: mpsc::unbounded_channel(),
        gate,
        ringing: HashMap::new(),
        account_sync: None,
    };
    // Privacy and blocklist changes from other devices. The library drops
    // them; the stanza still goes to the library after this reads it.
    let tx = adapter.internal.0.clone();
    adapter.account_sync = Some(adapter.client.add_stanza_interceptor(Arc::new(
        move |node: &whatsapp_rust::OwnedNodeRef| {
            if node.tag() == "notification" {
                let events = crate::account::account_sync(node.get());
                if !events.is_empty() {
                    let _ = tx.send(Internal::Emit(events));
                }
            }
            whatsapp_rust::Interception::Pass
        },
    )));
    adapter.drive(handle, commands, wa_rx).await;
}

struct Adapter {
    client: Arc<Client>,
    shared: Arc<Shared>,
    events: mpsc::Sender<Event>,
    /// Message IDs sent and not yet acknowledged by the server.
    pending_acks: HashSet<String>,
    contacts: Vec<Contact>,
    contacts_due: Option<tokio::time::Instant>,
    connected: bool,
    logged_out: bool,
    internal: (
        mpsc::UnboundedSender<Internal>,
        mpsc::UnboundedReceiver<Internal>,
    ),
    gate: Arc<Gate>,
    /// Calls ringing on this device, by call ID, until they end. Sup never
    /// answers; an ended call becomes a call record.
    ringing: HashMap<String, Ringing>,
    /// Keeps the account_sync reader registered for this connection.
    account_sync: Option<whatsapp_rust::InterceptorHandle>,
}

/// A call offer that rang here: who called, whether with video, and the
/// group it came from.
struct Ringing {
    caller: String,
    caller_pn: Option<String>,
    group: Option<String>,
    video: bool,
    ts: i64,
}

/// Calls remembered at most, so offers that never end cannot pile up.
const RINGING_MAX: usize = 64;

impl Adapter {
    async fn drive(
        &mut self,
        mut handle: whatsapp_rust::bot::BotHandle,
        mut commands: mpsc::Receiver<Command>,
        mut library: mpsc::UnboundedReceiver<Arc<WaEvent>>,
    ) {
        let gate = self.gate.clone();
        let stop = 'run: {
            // The engine queues poll keys as it opens the link, before
            // `connect` hands this task to the library's runtime, so they are
            // queued before it starts. Reading them before any library event
            // lets votes in the offline backlog open.
            while let Ok(command) = commands.try_recv() {
                if let Some(stop) = self.command(command).await {
                    break 'run stop;
                }
            }
            loop {
                let due = self.contacts_due;
                tokio::select! {
                    _ = &mut handle => {
                        // The library stopped by itself, after a terminal event
                        // it already dispatched. Deliver what is queued.
                        while let Ok(event) = library.try_recv() {
                            if let Some(stop) = self.library(&event).await {
                                self.flush_contacts().await;
                                self.finish(stop).await;
                                return;
                            }
                        }
                        self.flush_contacts().await;
                        return;
                    }
                    _ = gate.stop.notified() => break Stop::Quiet,
                    Some(event) = library.recv() => {
                        if let Some(stop) = self.library(&event).await {
                            break stop;
                        }
                    }
                    command = commands.recv() => match command {
                        None => break Stop::Quiet,
                        Some(command) => {
                            if let Some(stop) = self.command(command).await {
                                break stop;
                            }
                        }
                    },
                    Some(work) = self.internal.1.recv() => match work {
                        Internal::Emit(list) => {
                            for event in list {
                                match event {
                                    Event::Aliases(pairs) => self.emit_aliases(pairs).await,
                                    event => self.emit(event).await,
                                }
                            }
                        }
                        Internal::Refresh(jid) => self.refresh_group(jid),
                        Internal::SendFailed { id, reason } => {
                            if self.pending_acks.remove(&id) {
                                self.emit(Event::SendFailed { id, reason }).await;
                            }
                        }
                    },
                    _ = sleep_until(due), if due.is_some() => self.flush_contacts().await,
                }
            }
        };
        self.flush_contacts().await;
        // Report the end first, so a ban reaches the engine before the
        // graceful shutdown runs.
        self.finish(stop).await;
        // A shutdown that hangs past the grace period drops the handle,
        // which aborts the library task.
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, handle.shutdown()).await;
    }

    async fn finish(&mut self, stop: Stop) {
        if let Stop::With(event) = stop {
            self.emit(event).await;
        }
        // Returning drops the event sender, which tells the engine the
        // connection is gone.
    }

    async fn emit(&self, event: Event) {
        let _ = self.events.send(event).await;
    }

    /// Handles one library event. Returns how to stop, when it ends the
    /// connection.
    async fn library(&mut self, event: &Arc<WaEvent>) -> Option<Stop> {
        if let Some(end) = map::terminal(event) {
            return Some(match end {
                End::Blocked(reason) => Stop::With(Event::Blocked { reason }),
                End::LoggedOut => {
                    if self.logged_out {
                        Stop::Quiet
                    } else {
                        self.logged_out = true;
                        Stop::With(Event::LoggedOut)
                    }
                }
                End::Dropped => Stop::Quiet,
            });
        }
        match &**event {
            WaEvent::PairingQrCode(qr) => {
                self.emit(Event::Pairing {
                    code: qr.code.clone(),
                })
                .await;
            }
            WaEvent::Connected(_) => {
                self.connected = true;
                // Our own LID and number, so groups that list us by LID
                // resolve to this account.
                let own = (
                    self.client.lid().map(|j| j.to_non_ad_string()),
                    self.client.pn().map(|j| j.to_non_ad_string()),
                );
                if let (Some(lid), Some(pn)) = own {
                    self.emit_aliases(vec![(lid, pn)]).await;
                }
                let account = self
                    .client
                    .pn()
                    .map(|j| j.to_non_ad_string())
                    .unwrap_or_default();
                self.emit(Event::Connected {
                    account,
                    name: self.client.push_name(),
                    // whatsapp-rust resumes from its own store, so the token
                    // is a marker.
                    token: "whatsapp-rust".into(),
                })
                .await;
                self.load_aliases();
                self.fetch_groups_once();
            }
            // Before `Connected`, the only expected drop is the stream
            // restart right after pairing. Every other drop ends the link and
            // the engine reconnects. The gate refuses any redial that slips
            // past this.
            WaEvent::Disconnected(_)
                if self.connected || !self.gate.paired.load(Ordering::SeqCst) =>
            {
                return Some(Stop::Quiet);
            }
            WaEvent::Messages(batch) => {
                let mut aliases = vec![];
                let mut keys = vec![];
                for inbound in batch.iter() {
                    aliases.extend(source_aliases(&inbound.info.source));
                    let (event, key) = self.inbound(inbound);
                    if let Some(event) = event {
                        self.emit(event).await;
                    }
                    keys.extend(key);
                }
                self.emit_aliases(aliases).await;
                // Keys follow the polls they name, so the engine can store
                // them next to the stored poll.
                if !keys.is_empty() {
                    self.emit(Event::PollKeys(keys)).await;
                }
            }
            WaEvent::Receipt(r) => {
                self.emit_aliases(source_aliases(&r.source)).await;
                for event in map::receipt(r, &self.own()) {
                    self.emit(event).await;
                }
            }
            WaEvent::ServerAck(ack) => {
                if self.pending_acks.remove(&ack.id) {
                    let event = match &ack.error {
                        None => Event::Ack { id: ack.id.clone() },
                        Some(code) => Event::SendFailed {
                            id: ack.id.clone(),
                            reason: format!("WhatsApp refused the message ({code})"),
                        },
                    };
                    self.emit(event).await;
                }
            }
            WaEvent::ContactUpdate(update) => {
                let jid = update.jid.to_non_ad_string();
                let pairs = [
                    update.action.pn_jid.as_deref(),
                    update.action.lid_jid.as_deref(),
                ]
                .into_iter()
                .flatten()
                .filter_map(|other| map::alias(&jid, other))
                .collect();
                self.emit_aliases(pairs).await;
                if let Some(contact) = map::contact(&jid, &update.action) {
                    self.queue_contacts(vec![contact]).await;
                }
            }
            WaEvent::GroupUpdate(update) => {
                if let (Some(lid), Some(pn)) = (&update.participant, &update.participant_pn)
                    && let Some(pair) = map::alias(&lid.to_string(), &pn.to_string())
                {
                    self.emit_aliases(vec![pair]).await;
                }
                if let Some(notice) = map::group_notice(update, &self.own()) {
                    self.emit(Event::Message(notice)).await;
                }
                self.refresh_group(update.group_jid.to_non_ad_string());
            }
            WaEvent::PictureUpdate(update) => {
                let own = self.own();
                if own.person(&update.jid.to_string()) == sup_protocol::ME {
                    self.emit(Event::AccountChanged(sup_protocol::AccountChange::Photo))
                        .await;
                }
                if let Some(notice) = map::icon_notice(update, &own) {
                    self.emit(Event::Message(notice)).await;
                }
            }
            WaEvent::SelfPushNameUpdated(update) => {
                if !update.new_name.is_empty() {
                    self.emit(Event::AccountChanged(sup_protocol::AccountChange::Name(
                        update.new_name.clone(),
                    )))
                    .await;
                }
            }
            WaEvent::UserAboutUpdate(update) => {
                if self.own().person(&update.jid.to_string()) == sup_protocol::ME {
                    self.emit(Event::AccountChanged(sup_protocol::AccountChange::About(
                        update.status.clone(),
                    )))
                    .await;
                }
            }
            WaEvent::StatusPrivacyUpdate(update) => {
                let mode = update.action.mode.as_ref().map(|m| m.to_i32());
                self.emit(Event::PrivacyChanged(vec![sup_protocol::Setting::Status(
                    crate::account::status_audience(mode),
                )]))
                .await;
            }
            WaEvent::DisappearingModeChanged(update) => {
                if self.own().person(&update.from.to_string()) == sup_protocol::ME {
                    self.emit(Event::PrivacyChanged(vec![sup_protocol::Setting::Timer(
                        update.duration,
                    )]))
                    .await;
                }
            }
            WaEvent::ArchiveUpdate(u) => {
                let event = map::archived(
                    &u.jid.to_string(),
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::PinUpdate(u) => {
                let event = map::pinned(
                    &u.jid.to_string(),
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::MuteUpdate(u) => {
                let event = map::muted(
                    &u.jid.to_string(),
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::MarkChatAsReadUpdate(u) => {
                let event = map::marked_read(
                    &u.jid.to_string(),
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::ClearChatUpdate(u) => {
                let event = map::cleared(
                    &u.jid.to_string(),
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::DeleteChatUpdate(u) => {
                let event = map::deleted(
                    &u.jid.to_string(),
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::StarUpdate(u) => {
                let event = map::starred(&u.chat_jid.to_string(), &u.message_id, &u.action);
                self.emit_some(event).await;
            }
            WaEvent::DeleteMessageForMeUpdate(u) => {
                let event = map::deleted_for_me(&u.chat_jid.to_string(), &u.message_id);
                self.emit_some(event).await;
            }
            WaEvent::FavoriteStickerUpdate(u) => {
                let event = map::favorite_sticker(
                    &u.filehash,
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::RemoveRecentStickerUpdate(u) => {
                let event = map::recent_removed(
                    &u.filehash,
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::LabelEditUpdate(u) => {
                let event = map::list_edit(
                    &u.label_id,
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::LabelAssociationUpdate(u) => {
                let event = map::list_chat(
                    &u.label_id,
                    &u.chat_jid.to_string(),
                    &u.action,
                    state_ts(u.action_timestamp, u.timestamp),
                );
                self.emit_some(event).await;
            }
            WaEvent::FavoritesUpdate(u) => {
                self.emit(map::favorites(&u.action, u.timestamp.as_millis()))
                    .await;
            }
            WaEvent::QuickReplyUpdate(u) => {
                let event =
                    map::quick_reply(&u.id, &u.action, state_ts(u.action_timestamp, u.timestamp));
                self.emit_some(event).await;
            }
            WaEvent::ContactRemoved(u) => {
                let jid = map::bare(&u.jid.to_string());
                if !map::skipped_chat(&jid) {
                    self.emit(Event::ContactRemoved(jid)).await;
                }
            }
            // Pairing names a business account by its business name or a
            // WhatsApp Business platform (`smba`, `smbi`).
            WaEvent::PairSuccess(p)
                if !p.business_name.is_empty() || p.platform.starts_with("smb") =>
            {
                self.emit(Event::Business).await;
            }
            WaEvent::HistorySync(sync) => self.history(sync.clone()).await,
            // Only people Sup subscribed to send presence: the person in the
            // open one-to-one chat. Chat states come from chats we share.
            WaEvent::Presence(update) => self.emit(map::presence(update)).await,
            WaEvent::ChatPresence(update) => self.emit_some(map::typing(update)).await,
            WaEvent::IncomingCall(call) => self.call_signal(call).await,
            WaEvent::MissedCall(call) => {
                let ringing = self.ringing.remove(&call.call_id);
                let ts = call.timestamp.as_millis();
                let record = match ringing {
                    Some(r) => map::call_record(
                        &call.call_id,
                        &r.caller,
                        r.caller_pn.as_deref(),
                        r.group.as_deref(),
                        r.video,
                        sup_protocol::rich::CallOutcome::Missed,
                        r.ts,
                    ),
                    None => map::call_record(
                        &call.call_id,
                        &call.from.to_non_ad_string(),
                        None,
                        None,
                        false,
                        sup_protocol::rich::CallOutcome::Missed,
                        ts,
                    ),
                };
                if let Some(m) = record {
                    self.emit(Event::Message(m)).await;
                }
            }
            WaEvent::CallEndedElsewhere(call) => {
                use wacore::types::call::ElsewhereOutcome;
                let outcome = match call.outcome {
                    ElsewhereOutcome::Accepted => sup_protocol::rich::CallOutcome::Answered,
                    _ => sup_protocol::rich::CallOutcome::Declined,
                };
                if let Some(r) = self.ringing.remove(&call.call_id)
                    && let Some(m) = map::call_record(
                        &call.call_id,
                        &r.caller,
                        r.caller_pn.as_deref(),
                        r.group.as_deref(),
                        r.video,
                        outcome,
                        r.ts,
                    )
                {
                    self.emit(Event::Message(m)).await;
                }
            }
            _ => {}
        }
        None
    }

    /// Call signaling while Sup runs. Calling is off, so Sup never answers
    /// or declines: an offer is remembered, and its end becomes a call
    /// record. A `<terminate>` names how it ended; the library may also
    /// report the end as a missed call, and the record's ID keeps it once.
    async fn call_signal(&mut self, call: &wacore::types::call::IncomingCall) {
        use wacore::types::call::CallAction;
        match &call.action {
            CallAction::Offer {
                call_id,
                call_creator,
                caller_pn,
                is_video,
                group_jid,
                ..
            } => {
                if self.ringing.len() >= RINGING_MAX {
                    self.ringing.clear();
                }
                let ts = call
                    .timestamp
                    .map(|t| t.as_millis())
                    .unwrap_or_else(sup_protocol::now_ms);
                self.ringing.insert(
                    call_id.clone(),
                    Ringing {
                        caller: call_creator.to_non_ad_string(),
                        caller_pn: caller_pn.as_ref().map(|j| j.to_non_ad_string()),
                        group: group_jid.as_ref().map(|j| j.to_non_ad_string()),
                        video: *is_video,
                        ts,
                    },
                );
            }
            CallAction::Terminate {
                call_id, reason, ..
            } => {
                let Some(r) = self.ringing.remove(call_id) else {
                    return;
                };
                if let Some(m) = map::call_record(
                    call_id,
                    &r.caller,
                    r.caller_pn.as_deref(),
                    r.group.as_deref(),
                    r.video,
                    map::call_outcome(reason.as_deref()),
                    r.ts,
                ) {
                    self.emit(Event::Message(m)).await;
                }
            }
            _ => {}
        }
    }

    /// Maps a live message and remembers it for quoting. A poll also
    /// returns its key for the archive.
    fn inbound(&self, inbound: &InboundMessage) -> (Option<Event>, Option<sup_protocol::PollKey>) {
        let info = &inbound.info;
        let source = &info.source;
        let raw_chat = source.chat.to_non_ad_string();
        if map::skipped_chat(&raw_chat) {
            return (None, None);
        }
        let chat_alt = if source.is_group {
            None
        } else if source.is_from_me {
            source.recipient_alt.as_ref()
        } else {
            source.sender_alt.as_ref()
        };
        let chat = map::prefer_pn(&raw_chat, chat_alt.map(|j| j.to_string()).as_deref());
        let raw_sender = source.sender.to_non_ad_string();
        let sender = map::prefer_pn(
            &raw_sender,
            source.sender_alt.as_ref().map(|j| j.to_string()).as_deref(),
        );
        if let Some(vote) = map::encrypted_vote(&inbound.message) {
            let alt = source.sender_alt.as_ref().map(|j| j.to_non_ad_string());
            let event = self.vote(
                &chat,
                &raw_sender,
                alt.as_deref(),
                &sender,
                source.is_from_me,
                info.timestamp.as_millis(),
                vote,
            );
            return (event, None);
        }
        if let Some(answer) = map::encrypted_answer(&inbound.message) {
            let alt = source.sender_alt.as_ref().map(|j| j.to_non_ad_string());
            let event = self.answer(
                &chat,
                &raw_sender,
                alt.as_deref(),
                &sender,
                source.is_from_me,
                info.timestamp.as_millis(),
                answer,
            );
            return (event, None);
        }
        let key = map::PollSecret::of(&inbound.message, None, &raw_sender).map(|poll| {
            let key = poll.key(&chat, info.id.as_str());
            if let Ok(mut polls) = self.shared.polls.lock() {
                polls.insert(key.id.clone(), poll);
            }
            key
        });
        let origin = Origin {
            id: info.id.as_str().to_owned(),
            chat: chat.clone(),
            // Push names never name a chat: they would replace the
            // address-book name the engine keeps.
            chat_name: String::new(),
            sender,
            sender_name: if source.is_from_me {
                String::new()
            } else {
                info.push_name.to_string()
            },
            from_me: source.is_from_me,
            ts: info.timestamp.as_millis(),
            expiration: inbound.ephemeral_expiration,
        };
        let Some(event) = map::classify(origin, &inbound.message) else {
            return (None, None);
        };
        if let Event::Message(m) = &event
            && let Ok(mut quotes) = self.shared.quotes.lock()
        {
            quotes.insert(
                m.id.clone(),
                Quoted {
                    chat: raw_chat,
                    sender: raw_sender,
                    // View-once content never stays in memory.
                    text: m.text.clone(),
                },
            );
        }
        (Some(event), key)
    }

    /// Our phone-number and LID addresses.
    fn own(&self) -> map::Own {
        let pn = self
            .client
            .pn()
            .map(|j| j.to_non_ad_string())
            .unwrap_or_default();
        let lid = self
            .client
            .lid()
            .map(|j| j.to_non_ad_string())
            .unwrap_or_default();
        map::Own::new(&pn, &lid)
    }

    /// Reads an encrypted poll vote with the poll's secret from memory.
    /// WhatsApp keys a vote by the poll author's and the voter's addresses,
    /// which may be phone numbers or LIDs, so each known pair is tried.
    #[allow(clippy::too_many_arguments)]
    fn vote(
        &self,
        chat: &str,
        raw_sender: &str,
        alt_sender: Option<&str>,
        sender: &str,
        from_me: bool,
        ts: i64,
        vote: map::EncryptedVote,
    ) -> Option<Event> {
        let poll = self
            .shared
            .polls
            .lock()
            .ok()?
            .map
            .get(&vote.poll_id)?
            .clone();
        let counterpart = |jid: &str| -> Option<String> {
            let aliases = self.shared.aliases.lock().ok()?;
            aliases.get(jid).cloned().or_else(|| {
                aliases
                    .iter()
                    .find(|(_, pn)| pn.as_str() == jid)
                    .map(|(lid, _)| lid.clone())
            })
        };
        let creators = self.creators(&poll.creator, &counterpart);
        let mut voters: Vec<String> = vec![map::bare(raw_sender)];
        voters.extend(alt_sender.map(map::bare));
        if let Some(other) = counterpart(&voters[0]) {
            voters.push(other);
        }
        let ciphertext = wacore::poll::PollVoteCiphertext {
            enc_payload: &vote.payload,
            enc_iv: &vote.iv,
        };
        for creator in &creators {
            for voter in &voters {
                if let Ok(hashes) = wacore::poll::decrypt_poll_vote_with_secret(
                    ciphertext,
                    &poll.secret,
                    &vote.poll_id,
                    creator,
                    voter,
                ) {
                    return Some(Event::PollVote {
                        chat: chat.to_owned(),
                        id: vote.poll_id,
                        voter: if from_me {
                            sup_protocol::ME.to_owned()
                        } else {
                            map::prefer_pn(sender, counterpart(sender).as_deref())
                        },
                        options: map::vote_names(&hashes, &poll.options),
                        ts: vote.ts.unwrap_or(ts),
                    });
                }
            }
        }
        None
    }

    /// Opens a live event answer with the event's secret, trying the
    /// author's and the responder's phone-number and LID forms, as for
    /// votes.
    #[allow(clippy::too_many_arguments)]
    fn answer(
        &self,
        chat: &str,
        raw_sender: &str,
        alt_sender: Option<&str>,
        sender: &str,
        from_me: bool,
        ts: i64,
        answer: map::EncryptedAnswer,
    ) -> Option<Event> {
        let event = self
            .shared
            .polls
            .lock()
            .ok()?
            .map
            .get(&answer.event_id)?
            .clone();
        let counterpart = |jid: &str| -> Option<String> {
            let aliases = self.shared.aliases.lock().ok()?;
            aliases.get(jid).cloned().or_else(|| {
                aliases
                    .iter()
                    .find(|(_, pn)| pn.as_str() == jid)
                    .map(|(lid, _)| lid.clone())
            })
        };
        let creators = self.creators(&event.creator, &counterpart);
        let mut responders: Vec<String> = vec![map::bare(raw_sender)];
        responders.extend(alt_sender.map(map::bare));
        if let Some(other) = counterpart(&responders[0]) {
            responders.push(other);
        }
        let (response, at) = map::open_answer(&answer, &event.secret, &creators, &responders)?;
        Some(Event::EventResponse {
            chat: chat.to_owned(),
            id: answer.event_id,
            responder: if from_me {
                sup_protocol::ME.to_owned()
            } else {
                map::prefer_pn(sender, counterpart(sender).as_deref())
            },
            response,
            ts: at.unwrap_or(ts),
        })
    }

    async fn history(&mut self, sync: Box<wacore::types::events::LazyHistorySync>) {
        let me = self.own();
        // Initial bootstrap, full and recent syncs fill the chat list.
        // Push names and on-demand pages do not count toward progress.
        let counts = matches!(sync.sync_type(), 0 | 2 | 3);
        let progress = sync.progress();
        let final_chunk = sync.progress() == Some(100);
        // Inflating and decoding a chunk can take a while; keep it off the
        // async workers.
        let mapped = tokio::task::spawn_blocking(move || {
            let decoded = sync.get()?;
            let history = map::history_with(decoded, &me);
            let wanted: HashMap<&str, &sup_protocol::Incoming> = history
                .messages
                .iter()
                .rev()
                .take(QUOTE_CACHE / 4)
                .map(|m| (m.id.as_str(), m))
                .collect();
            let quotes = history_quotes(decoded, &wanted);
            Some((history, quotes))
        })
        .await;
        let Ok(Some((history, quotes))) = mapped else {
            return;
        };
        if let Ok(mut cache) = self.shared.quotes.lock() {
            for (id, quoted) in quotes {
                cache.insert(id, quoted);
            }
        }
        if let Ok(mut polls) = self.shared.polls.lock() {
            for key in &history.polls {
                polls.insert(key.id.clone(), key.clone().into());
            }
        }
        if counts {
            let chats = self
                .shared
                .synced_chats
                .fetch_add(history.chats, Ordering::SeqCst)
                + history.chats;
            self.emit(Event::Syncing {
                chats,
                percent: progress,
                done: final_chunk,
            })
            .await;
        }
        // Aliases and push names first, so the pages that follow show names.
        self.emit_aliases(history.aliases).await;
        if !history.push_names.is_empty() {
            self.emit(Event::PushNames(history.push_names)).await;
        }
        for page in map::pages(history.messages, final_chunk) {
            self.emit(page).await;
        }
        // Votes, pins and poll keys name messages the pages just stored.
        for event in history.events {
            self.emit(event).await;
        }
        if !history.polls.is_empty() {
            self.emit(Event::PollKeys(history.polls)).await;
        }
        // The phone's unread counts describe the chat list it sent, so
        // on-demand pages leave them alone.
        if counts {
            for (chat, count) in history.unread {
                self.emit(Event::ChatState {
                    chat,
                    change: ChatChange::Unread(count),
                    ts: 0,
                })
                .await;
            }
        }
        for chat in history.complete {
            self.emit(Event::HistoryComplete { chat }).await;
        }
    }

    async fn emit_some(&self, event: Option<Event>) {
        if let Some(event) = event {
            self.emit(event).await;
        }
    }

    /// Sends LID and phone-number pairs the engine has not heard yet.
    async fn emit_aliases(&self, pairs: Vec<(String, String)>) {
        let fresh: Vec<(String, String)> = match self.shared.aliases.lock() {
            Ok(mut known) => pairs
                .into_iter()
                .filter(|(lid, pn)| known.insert(lid.clone(), pn.clone()).as_ref() != Some(pn))
                .collect(),
            Err(_) => return,
        };
        if !fresh.is_empty() {
            self.emit(Event::Aliases(fresh)).await;
        }
    }

    /// Reads the LID and phone-number pairs the library already learned
    /// and stored. A local read: nothing goes to the network.
    fn load_aliases(&self) {
        let backend = self.client.persistence_manager().backend();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let Ok(entries) = backend.get_all_lid_mappings().await else {
                return;
            };
            let pairs: Vec<(String, String)> = entries
                .iter()
                .filter_map(|e| {
                    map::alias(
                        &format!("{}@lid", e.lid),
                        &format!("{}@s.whatsapp.net", e.phone_number),
                    )
                })
                .collect();
            if !pairs.is_empty() {
                let _ = tx.send(Internal::Emit(vec![Event::Aliases(pairs)]));
            }
        });
    }

    async fn queue_contacts(&mut self, contacts: Vec<Contact>) {
        if contacts.is_empty() {
            return;
        }
        self.contacts.extend(contacts);
        if self.contacts.len() >= CONTACT_BATCH_MAX {
            self.flush_contacts().await;
        } else if self.contacts_due.is_none() {
            self.contacts_due = Some(tokio::time::Instant::now() + CONTACT_BATCH);
        }
    }

    async fn flush_contacts(&mut self) {
        self.contacts_due = None;
        if self.contacts.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.contacts);
        self.emit(Event::Contacts(batch)).await;
    }

    /// Queries every joined group once per app session, in one request.
    fn fetch_groups_once(&self) {
        if self.shared.groups_fetched.load(Ordering::SeqCst) {
            return;
        }
        let client = self.client.clone();
        let shared = self.shared.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let Ok(response) = client.execute(GroupParticipatingIq::new()).await else {
                // Not marked as fetched: the next connection tries again.
                return;
            };
            shared.groups_fetched.store(true, Ordering::SeqCst);
            let now = Instant::now();
            let events: Vec<Event> = response
                .groups
                .into_iter()
                .map(GroupMetadata::from)
                .flat_map(|meta| {
                    if let Ok(mut seen) = shared.group_refreshed.lock() {
                        seen.insert(meta.id.to_non_ad_string(), now);
                    }
                    [group_aliases(&meta), group_event(&meta), group_info(&meta)]
                })
                .collect();
            let _ = tx.send(Internal::Emit(events));
        });
    }

    /// Refreshes one group after a change, at most once a minute. A change
    /// inside the window schedules one refresh at its end.
    fn refresh_group(&self, jid: String) {
        let last = self
            .shared
            .group_refreshed
            .lock()
            .ok()
            .and_then(|seen| seen.get(&jid).copied());
        if let Some(last) = last {
            let wait = GROUP_REFRESH.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                let fresh = self
                    .shared
                    .group_pending
                    .lock()
                    .is_ok_and(|mut pending| pending.insert(jid.clone()));
                if fresh {
                    let tx = self.internal.0.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        let _ = tx.send(Internal::Refresh(jid));
                    });
                }
                return;
            }
        }
        if let Ok(mut pending) = self.shared.group_pending.lock() {
            pending.remove(&jid);
        }
        // Changes before the first group list arrives are covered by it.
        if !self.shared.groups_fetched.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut seen) = self.shared.group_refreshed.lock() {
            seen.insert(jid.clone(), Instant::now());
        }
        if let Ok(mut queue) = self.shared.group_queue.lock()
            && !queue.contains(&jid)
        {
            queue.push_back(jid);
        }
        if self.shared.group_worker.swap(true, Ordering::SeqCst) {
            return;
        }
        let client = self.client.clone();
        let shared = self.shared.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            loop {
                let next = shared
                    .group_queue
                    .lock()
                    .ok()
                    .and_then(|mut q| q.pop_front());
                let Some(jid) = next else { break };
                if let Ok(group) = jid.parse::<Jid>()
                    && let Ok(meta) = client.groups().fetch_metadata(&group).await
                {
                    let _ = tx.send(Internal::Emit(vec![
                        group_aliases(&meta),
                        group_event(&meta),
                        group_info(&meta),
                    ]));
                }
                tokio::time::sleep(GROUP_GAP).await;
            }
            shared.group_worker.store(false, Ordering::SeqCst);
        });
    }

    async fn command(&mut self, command: Command) -> Option<Stop> {
        match command {
            Command::Send {
                id,
                to,
                text,
                quote,
                mentions,
                forward,
                preview,
                expiration,
            } => {
                self.pending_acks.insert(id.clone());
                let extras = Extras {
                    quote,
                    mentions,
                    forward,
                    expiration,
                };
                if let Err(reason) = self.send(&id, &to, text, extras, preview.as_ref()).await {
                    self.pending_acks.remove(&id);
                    self.emit(Event::SendFailed { id, reason }).await;
                }
            }
            Command::SendMedia {
                id,
                to,
                media,
                bytes,
                source,
                caption,
                quote,
                mentions,
                forward,
                expiration,
            } => {
                self.pending_acks.insert(id.clone());
                let extras = Extras {
                    quote,
                    mentions,
                    forward,
                    expiration,
                };
                let file = match source {
                    Some(source) => crate::upload::Plain::Source(source),
                    None => crate::upload::Plain::Bytes(bytes),
                };
                if let Err(reason) = self.send_media(id.clone(), &to, media, file, caption, extras)
                {
                    self.pending_acks.remove(&id);
                    self.emit(Event::SendFailed { id, reason }).await;
                }
            }
            Command::Download {
                chat,
                id,
                handle,
                sender,
                mine,
                recover,
                sink,
            } => self.download(
                chat,
                id,
                handle,
                FileOrigin {
                    sender,
                    mine,
                    recover,
                },
                sink,
            ),
            Command::Picture { jid, known, full } => self.picture(jid, known, full),
            Command::Profile { jid } => self.profile(jid),
            Command::InviteLink { group } => self.invite_link(group),
            Command::Block { jid, block } => self.block(jid, block),
            Command::FavoriteSticker {
                hash,
                media,
                favorite,
            } => self.favorite_sticker(hash, media, favorite),
            Command::SyncState { tag, chat, change } => self.sync_state(tag, chat, change),
            Command::Read { chat, ids } => self.read(&chat, ids).await,
            Command::Played { chat, ids } => self.played(&chat, ids).await,
            Command::React {
                chat,
                id,
                author,
                emoji,
            } => {
                let _ = self.react(&chat, &id, &author, &emoji).await;
            }
            Command::Vote {
                id,
                chat,
                options,
                key,
                ..
            } => {
                self.pending_acks.insert(id.clone());
                if let Err(reason) = self.cast_vote(&id, &chat, &key, &options).await {
                    self.pending_acks.remove(&id);
                    self.emit(Event::SendFailed { id, reason }).await;
                }
            }
            Command::SendRich {
                id,
                to,
                rich,
                quote,
                secret,
                forward,
                expiration,
            } => {
                self.pending_acks.insert(id.clone());
                let extras = Extras {
                    quote,
                    mentions: vec![],
                    forward,
                    expiration,
                };
                if let Err(reason) = self.send_rich(&id, &to, &rich, extras, &secret).await {
                    self.pending_acks.remove(&id);
                    self.emit(Event::SendFailed { id, reason }).await;
                }
            }
            Command::Respond {
                id,
                chat,
                response,
                key,
                ..
            } => {
                self.pending_acks.insert(id.clone());
                if let Err(reason) = self.respond(&id, &chat, &key, response).await {
                    self.pending_acks.remove(&id);
                    self.emit(Event::SendFailed { id, reason }).await;
                }
            }
            Command::PollKeys(keys) => {
                if let Ok(mut polls) = self.shared.polls.lock() {
                    // Oldest first, so the newest stay when the cache is full.
                    for key in keys.into_iter().rev() {
                        polls.insert(key.id.clone(), key.into());
                    }
                }
            }
            Command::Edit {
                chat,
                id,
                text,
                media,
                mentions,
                preview,
            } => {
                let _ = self
                    .edit(&chat, &id, text, media, &mentions, preview.as_ref())
                    .await;
            }
            Command::Revoke { chat, id } => {
                let _ = self.revoke(&chat, &id).await;
            }
            Command::PauseUpload { id } => {
                self.shared.uploads.pause(&id);
            }
            Command::ResyncHistory => {
                // The phone decides whether to serve it; pages arrive as
                // ordinary history syncs.
                let client = self.client.clone();
                tokio::spawn(async move {
                    let _ = client.request_full_history_sync(None, None).await;
                });
            }
            Command::FetchOlder {
                chat,
                oldest_id,
                oldest_from_me,
                oldest_ts,
                count,
            } => {
                // The phone answers later with an on-demand history sync.
                if let Ok(jid) = chat.parse::<Jid>() {
                    let client = self.client.clone();
                    tokio::spawn(async move {
                        let _ = client
                            .fetch_message_history(
                                &jid,
                                &oldest_id,
                                oldest_from_me,
                                oldest_ts,
                                count.min(50) as i32,
                            )
                            .await;
                    });
                }
            }
            // The engine paces these and sends them only on the user's
            // switches. They are the stanzas WhatsApp Web sends.
            Command::Subscribe { jid } => {
                if let Ok(target) = jid.parse::<Jid>() {
                    let _ = self.client.presence().subscribe(target).await;
                }
            }
            Command::ChatState { chat, activity } => {
                if let Ok(target) = chat.parse::<Jid>() {
                    let state = map::chat_activity(activity);
                    let _ = self.client.chatstate().send(&target, state).await;
                }
            }
            Command::Presence { online } => {
                let presence = self.client.presence();
                let _ = if online {
                    presence.set_available().await
                } else {
                    presence.set_unavailable().await
                };
            }
            Command::Account => {
                self.account_task(|c| async move { vec![crate::account::fetch_account(&c).await] })
            }
            Command::SetAccount(edit) => self.account_task(move |c| async move {
                vec![crate::account::set_account(&c, edit).await]
            }),
            Command::Privacy => self.account_task(|c| async move {
                let mut events = vec![crate::account::fetch_privacy(&c).await];
                // Who sees status updates, from the phone's synced settings.
                if let Some(action) = c.status().audience() {
                    let mode = action.mode.as_ref().map(|m| m.to_i32());
                    events.push(Event::PrivacyChanged(vec![sup_protocol::Setting::Status(
                        crate::account::status_audience(mode),
                    )]));
                }
                events
            }),
            Command::SetPrivacy(setting) => self.account_task(move |c| async move {
                vec![crate::account::set_privacy(&c, setting).await]
            }),
            Command::Blocklist => self
                .account_task(|c| async move { vec![crate::account::fetch_blocklist(&c).await] }),
            Command::Logout => {
                let _ = self.client.logout().await;
                if !self.logged_out {
                    self.logged_out = true;
                    return Some(Stop::With(Event::LoggedOut));
                }
                return Some(Stop::Quiet);
            }
        }
        None
    }

    async fn send(
        &self,
        id: &str,
        to: &str,
        text: String,
        extras: Extras,
        preview: Option<&sup_protocol::LinkPreview>,
    ) -> Result<(), String> {
        let jid: Jid = to.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        let quote = extras.quote.map(|q| self.quote_context(&jid, q));
        let context = map::send_context(quote, &extras.mentions, extras.forward, extras.expiration);
        let message = map::outgoing_text(text, context, preview);
        let own = self.client.pn().map(|j| j.to_non_ad_string());
        let copy = message.text_content().unwrap_or_default().to_owned();
        let request = SendRequest::new(&jid, message)
            .with_options(SendOptions::default().with_message_id(message_id));
        self.client
            .send(request)
            .await
            .map_err(|e| format!("{e}"))?;
        if let (Some(own), Ok(mut quotes)) = (own, self.shared.quotes.lock()) {
            quotes.insert(
                id.to_owned(),
                Quoted {
                    chat: jid.to_non_ad_string(),
                    sender: own,
                    text: copy,
                },
            );
        }
        Ok(())
    }

    /// Uploads and sends a file on its own task, so the adapter keeps
    /// serving events meanwhile. The server's ack arrives as for text.
    fn send_media(
        &self,
        id: String,
        to: &str,
        media: sup_protocol::MediaInfo,
        file: crate::upload::Plain,
        caption: String,
        extras: Extras,
    ) -> Result<(), String> {
        let jid: Jid = to.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(&id).map_err(|e| format!("{e}"))?;
        let quote = extras.quote.map(|q| self.quote_context(&jid, q));
        let context = map::send_context(quote, &extras.mentions, extras.forward, extras.expiration);
        // A forward of a file still on WhatsApp's servers skips the upload.
        let empty = matches!(&file, crate::upload::Plain::Bytes(b) if b.is_empty());
        let reuse = if empty && !media.handle.is_empty() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or_default();
            Some(map::forwarded(&media.handle, now)?)
        } else {
            None
        };
        let client = self.client.clone();
        let shared = self.shared.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let kind = map::upload_type(media.kind);
            let sent = async {
                let uploaded = match reuse {
                    Some(reuse) => reuse,
                    None => {
                        let up = upload(&client, &shared, &tx, &id, file, kind).await?;
                        map::Uploaded {
                            url: up.url,
                            direct_path: up.direct_path,
                            media_key: up.media_key.to_vec(),
                            file_sha256: up.file_sha256.to_vec(),
                            file_enc_sha256: up.file_enc_sha256.to_vec(),
                            file_length: up.file_length,
                            media_key_timestamp: up.media_key_timestamp,
                            streaming_sidecar: up.streaming_sidecar,
                        }
                    }
                };
                let handle = map::uploaded_handle(media.kind, &uploaded);
                let message = map::outgoing(&media, uploaded, &caption, context);
                let request = SendRequest::new(&jid, message)
                    .with_options(SendOptions::default().with_message_id(message_id));
                client.send(request).await.map_err(|e| format!("{e}"))?;
                if let Ok(mut files) = shared.sent_files.lock() {
                    files.insert(id.clone(), handle);
                }
                Ok::<_, String>(())
            }
            .await;
            match sent {
                Ok(()) => {
                    if let (Some(own), Ok(mut quotes)) = (
                        client.pn().map(|j| j.to_non_ad_string()),
                        shared.quotes.lock(),
                    ) {
                        quotes.insert(
                            id,
                            Quoted {
                                chat: jid.to_non_ad_string(),
                                sender: own,
                                text: caption,
                            },
                        );
                    }
                }
                Err(reason) => {
                    let _ = tx.send(Internal::SendFailed { id, reason });
                }
            }
        });
        Ok(())
    }

    /// Fetches and decrypts a file on its own task. The engine limits how
    /// many run at once. When WhatsApp's copy has expired and the user
    /// asked for the file, the phone is asked to upload it again, one file
    /// at a time, as WhatsApp Web does. With a sink the file streams into
    /// it with progress, and the answer carries no bytes.
    fn download(
        &self,
        chat: String,
        id: String,
        handle: String,
        origin: FileOrigin,
        sink: Option<sup_protocol::Sink>,
    ) {
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let result = match sink {
                Some(sink) => {
                    let report = Reporter {
                        tx: tx.clone(),
                        chat: chat.clone(),
                        id: id.clone(),
                    };
                    fetch_into(&client, &chat, &id, &handle, &origin, &sink, report)
                        .await
                        .map(|()| vec![])
                }
                None => fetch(&client, &chat, &id, &handle, &origin).await,
            };
            let event = match result {
                Ok(bytes) => Event::Downloaded { chat, id, bytes },
                Err((reason, gone)) => Event::DownloadFailed {
                    chat,
                    id,
                    reason,
                    gone,
                },
            };
            let _ = tx.send(Internal::Emit(vec![event]));
        });
    }

    /// Looks up a profile picture on its own task and fetches it from
    /// WhatsApp's picture server. The engine paces lookups.
    fn picture(&self, jid: String, known: Option<String>, full: bool) {
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let picture = lookup_picture(&client, &jid, known.as_deref(), full).await;
            let _ = tx.send(Internal::Emit(vec![Event::Picture { jid, picture, full }]));
        });
    }

    /// Looks up a person's about text, username and business details on
    /// its own task. The engine runs this only for a profile the user
    /// opened, and paces it.
    fn profile(&self, jid: String) {
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let profile = lookup_profile(&client, &jid).await;
            let _ = tx.send(Internal::Emit(vec![Event::Profile { jid, profile }]));
        });
    }

    /// Reads a group's invite link without resetting it.
    fn invite_link(&self, group: String) {
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let link = match group.parse::<Jid>() {
                Err(_) => Answer::Failed,
                Ok(target) => match client.groups().get_invite_link(target, false).await {
                    Ok(link) if !link.is_empty() => Answer::Found(link),
                    Ok(_) => Answer::Failed,
                    Err(whatsapp_rust::GroupError::Iq(e)) => iq_answer(&e),
                    Err(_) => Answer::Failed,
                },
            };
            let _ = tx.send(Internal::Emit(vec![Event::InviteLink { group, link }]));
        });
    }

    /// Adds a sticker to the favorites on every device, or removes it, on
    /// the user's explicit request. The engine paces these.
    fn favorite_sticker(&self, hash: String, media: sup_protocol::MediaInfo, favorite: bool) {
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let ok = match map::sticker_action(&hash, &media, favorite, sup_protocol::now_ms()) {
                Ok((filehash, value)) => client
                    .send_app_state_action(
                        &whatsapp_rust::schemas::FAVORITE_STICKER,
                        &[filehash.as_str()],
                        &value,
                    )
                    .await
                    .is_ok(),
                Err(_) => false,
            };
            let _ = tx.send(Internal::Emit(vec![Event::StickerFavoriteSent {
                hash,
                ok,
            }]));
        });
    }

    /// Applies a chat change made in Sup on every linked device, through
    /// whatsapp-rust's app state actions. The engine paces these and names
    /// the chat the way the phone does. No message range goes with
    /// archive, mark read, clear or delete: whatsapp-rust calls that safe
    /// for a client without the whole message history.
    fn sync_state(&self, tag: i64, chat: String, change: sup_protocol::StateChange) {
        use sup_protocol::StateChange as S;
        // A message's author as WhatsApp addressed it, when still cached.
        let author = match &change {
            S::Star { id, sender, .. } | S::DeleteForMe { id, sender, .. } => {
                Some(self.addressing(id, &chat, sender).1)
            }
            _ => None,
        };
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let ok = apply_state(&client, &chat, author.as_deref(), change)
                .await
                .is_ok();
            let _ = tx.send(Internal::Emit(vec![Event::StateSent { tag, ok }]));
        });
    }

    /// Blocks or unblocks a person, on the user's explicit request.
    /// Runs one account request off the adapter loop and sends its events.
    fn account_task<F, Fut>(&self, work: F)
    where
        F: FnOnce(Arc<Client>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Vec<Event>> + Send + 'static,
    {
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let events = work(client).await;
            let _ = tx.send(Internal::Emit(events));
        });
    }

    fn block(&self, jid: String, block: bool) {
        let client = self.client.clone();
        let tx = self.internal.0.clone();
        tokio::spawn(async move {
            let ok = match jid.parse::<Jid>() {
                Err(_) => false,
                Ok(target) if block => client.blocking().block(&target).await.is_ok(),
                Ok(target) => client.blocking().unblock(&target).await.is_ok(),
            };
            let _ = tx.send(Internal::Emit(vec![Event::BlockChanged {
                jid,
                blocked: block,
                ok,
            }]));
        });
    }

    /// The context WhatsApp Web attaches to a reply. With the quoted message
    /// cached, it carries the author and a text copy of the content. Without
    /// it, only the quoted ID: the recipient's app then shows the quote only
    /// if it finds that message itself.
    fn quote_context(&self, target: &Jid, quoted: String) -> wa::ContextInfo {
        let cached = self.shared.quotes.lock().ok().and_then(|quotes| {
            let q = quotes.map.get(&quoted)?;
            let chat = q.chat.parse::<Jid>().ok()?;
            let sender = q.sender.parse::<Jid>().ok()?;
            Some(build_quote_context_with_info(
                quoted.clone(),
                &sender,
                &chat,
                target,
                &wa::Message::text(q.text.clone()),
            ))
        });
        cached.unwrap_or_else(|| {
            let mut context = wa::ContextInfo::default();
            context.stanza_id = Some(quoted);
            context
        })
    }

    /// The chat and author as WhatsApp addressed message `id`, when it is
    /// still cached. Otherwise Sup's own JIDs.
    fn addressing(&self, id: &str, chat: &str, sender: &str) -> (String, String) {
        self.shared
            .quotes
            .lock()
            .ok()
            .and_then(|quotes| {
                let q = quotes.map.get(id)?;
                Some((q.chat.clone(), q.sender.clone()))
            })
            .unwrap_or_else(|| (chat.to_owned(), sender.to_owned()))
    }

    /// Sends read receipts the way WhatsApp Web does: one receipt per chat
    /// and author, listing that author's messages.
    async fn read(&self, chat: &str, ids: Vec<(String, String)>) {
        let group = sup_protocol::is_group(chat);
        let mut batches: HashMap<(String, Option<String>), Vec<String>> = HashMap::new();
        for (id, sender) in ids {
            let (raw_chat, raw_sender) = self.addressing(&id, chat, &sender);
            let author = group.then_some(raw_sender);
            batches.entry((raw_chat, author)).or_default().push(id);
        }
        for ((raw_chat, author), ids) in batches {
            let Ok(raw_chat) = raw_chat.parse::<Jid>() else {
                continue;
            };
            let author = match author.map(|a| a.parse::<Jid>()) {
                Some(Ok(author)) => Some(author),
                Some(Err(_)) => continue,
                None => None,
            };
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            let _ = self
                .client
                .mark_as_read(&raw_chat, author.as_ref(), &ids)
                .await;
        }
    }

    /// Sends played receipts for voice notes the user played, as WhatsApp
    /// Web does: one receipt per chat and author. The library sends
    /// `played-self` in a direct chat when the account's read receipts are
    /// off, so the author is not told.
    async fn played(&self, chat: &str, ids: Vec<(String, String)>) {
        let group = sup_protocol::is_group(chat);
        let mut batches: HashMap<(String, Option<String>), Vec<String>> = HashMap::new();
        for (id, sender) in ids {
            let (raw_chat, raw_sender) = self.addressing(&id, chat, &sender);
            let author = group.then_some(raw_sender);
            batches.entry((raw_chat, author)).or_default().push(id);
        }
        for ((raw_chat, author), ids) in batches {
            let Ok(raw_chat) = raw_chat.parse::<Jid>() else {
                continue;
            };
            let author = match author.map(|a| a.parse::<Jid>()) {
                Some(Ok(author)) => Some(author),
                Some(Err(_)) => continue,
                None => None,
            };
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            let _ = self
                .client
                .mark_as_played(&raw_chat, author.as_ref(), &ids)
                .await;
        }
    }

    /// Whether `author` is this account, by phone number or LID.
    fn is_own(&self, author: &str) -> bool {
        if author.is_empty() {
            return true;
        }
        let author = map::user(author);
        let pn = self.client.pn();
        let lid = self.client.lid();
        [pn, lid]
            .iter()
            .flatten()
            .any(|j| j.user.as_str() == author)
    }

    async fn react(&self, chat: &str, id: &str, author: &str, emoji: &str) -> Result<(), String> {
        let from_me = self.is_own(author);
        let (chat, author) = self.addressing(id, chat, author);
        let chat: Jid = chat.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        // Our own group messages leave the author out, so the library picks
        // the identity the group uses (phone number or LID).
        let sender: Option<Jid> = if from_me {
            None
        } else {
            Some(author.parse().map_err(|e| format!("{e}"))?)
        };
        let target = MessageRef::new(&chat, message_id, sender.as_ref(), from_me)
            .map_err(|e| format!("{e}"))?;
        self.client
            .send_reaction(&target, emoji)
            .await
            .map(drop)
            .map_err(|e| format!("{e}"))
    }

    /// Sends our vote with Sup's message ID, so the server's ack names it
    /// as for text. The poll's key comes from the engine's archive; the
    /// message mirrors whatsapp-rust's `Polls::vote`. See
    /// [`map::vote_message`].
    async fn cast_vote(
        &self,
        id: &str,
        chat: &str,
        key: &sup_protocol::PollKey,
        options: &[String],
    ) -> Result<(), String> {
        let jid: Jid = chat.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or_default();
        let key = self.resolved(key, chat).await;
        let message = map::vote_message(&key, chat, &self.own(), options, ts)?;
        let request = SendRequest::new(&jid, message)
            .with_options(SendOptions::default().with_message_id(message_id));
        self.client
            .send(request)
            .await
            .map(drop)
            .map_err(|e| format!("{e}"))
    }

    /// The address we send from in `chat`, which WhatsApp mixes into the
    /// keys of our polls' votes and our events' answers: our LID in a
    /// LID-addressed group, our phone number otherwise, as whatsapp-rust's
    /// creation send reports it. The group's routing comes from the
    /// library's cache, which the send just filled.
    async fn own_creator(&self, chat: &str) -> Result<String, String> {
        let own = self.own();
        if own.pn.is_empty() {
            return Err("Not logged in".into());
        }
        if !sup_protocol::is_group(chat) || own.lid.is_empty() {
            return Ok(own.pn);
        }
        let jid: Jid = chat.parse().map_err(|e| format!("{e}"))?;
        let lid = self
            .client
            .groups()
            .routing_info(&jid)
            .await
            .is_ok_and(|r| r.addressing_mode == wacore::types::message::AddressingMode::Lid);
        Ok(if lid { own.lid } else { own.pn })
    }

    /// A key whose author is `me` names the address we sent it from.
    async fn resolved(&self, key: &sup_protocol::PollKey, chat: &str) -> sup_protocol::PollKey {
        if key.creator != sup_protocol::ME {
            return key.clone();
        }
        let creator = self.own_creator(chat).await.unwrap_or_default();
        sup_protocol::PollKey {
            creator,
            ..key.clone()
        }
    }

    /// The author forms to try when opening a vote or an answer: the one
    /// stored, its alias, and for our own polls and events our other
    /// address too.
    fn creators(&self, creator: &str, counterpart: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
        let mut out = vec![creator.to_owned()];
        out.extend(counterpart(creator));
        let own = self.own();
        if own.person(creator) == sup_protocol::ME {
            for mine in [own.pn, own.lid] {
                if !mine.is_empty() && !out.contains(&mine) {
                    out.push(mine);
                }
            }
        }
        out
    }

    /// Sends a poll, an event, contacts or a place with Sup's message ID.
    /// A poll or an event then names the address we sent from, so votes
    /// and answers on it open here and after a restart.
    async fn send_rich(
        &self,
        id: &str,
        to: &str,
        rich: &sup_protocol::Rich,
        extras: Extras,
        secret: &[u8],
    ) -> Result<(), String> {
        let jid: Jid = to.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        let quote = extras.quote.map(|q| self.quote_context(&jid, q));
        let context = map::send_context(quote, &[], extras.forward, extras.expiration);
        let message = map::outgoing_rich(rich, secret, context)?;
        let request = SendRequest::new(&jid, message)
            .with_options(SendOptions::default().with_message_id(message_id));
        self.client
            .send(request)
            .await
            .map_err(|e| format!("{e}"))?;
        if secret.is_empty() {
            return Ok(());
        }
        let creator = self.own_creator(to).await?;
        let key = sup_protocol::PollKey {
            chat: map::bare(to),
            id: id.to_owned(),
            creator,
            secret: secret.to_vec(),
            options: match rich {
                sup_protocol::Rich::Poll(p) => p.options.clone(),
                _ => vec![],
            },
        };
        if let Ok(mut polls) = self.shared.polls.lock() {
            polls.insert(key.id.clone(), key.clone().into());
        }
        self.emit(Event::PollKeys(vec![key])).await;
        Ok(())
    }

    /// Sends our answer to an event with Sup's message ID. See
    /// [`map::response_message`].
    async fn respond(
        &self,
        id: &str,
        chat: &str,
        key: &sup_protocol::PollKey,
        response: sup_protocol::Rsvp,
    ) -> Result<(), String> {
        let jid: Jid = chat.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        let key = self.resolved(key, chat).await;
        let message =
            map::response_message(&key, chat, &self.own(), response, sup_protocol::now_ms())?;
        let request = SendRequest::new(&jid, message)
            .with_options(SendOptions::default().with_message_id(message_id));
        self.client
            .send(request)
            .await
            .map(drop)
            .map_err(|e| format!("{e}"))
    }

    /// Sends the new content whole, as its kind. See [`map::edited`]. A
    /// file sent from Sup this session is named by the upload the adapter
    /// remembers; one from another device by its stored handle.
    async fn edit(
        &self,
        chat: &str,
        id: &str,
        text: String,
        media: Option<sup_protocol::MediaInfo>,
        mentions: &[String],
        preview: Option<&sup_protocol::LinkPreview>,
    ) -> Result<(), String> {
        let target_chat: Jid = chat.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        let target =
            MessageRef::new(&target_chat, message_id, None, true).map_err(|e| format!("{e}"))?;
        let file = media.as_ref().and_then(|m| {
            let remembered = self
                .shared
                .sent_files
                .lock()
                .ok()
                .and_then(|f| f.get(id).cloned());
            let handle = remembered.unwrap_or_else(|| m.handle.clone());
            map::forwarded(&handle, 0).ok()
        });
        let content = map::edited(text, media.as_ref(), file, mentions, preview);
        self.client
            .edit_message(EditRequest::new(target, content))
            .await
            .map(drop)
            .map_err(|e| format!("{e}"))
    }

    async fn revoke(&self, chat: &str, id: &str) -> Result<(), String> {
        let chat: Jid = chat.parse().map_err(|e| format!("{e}"))?;
        let message_id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        let target = MessageRef::new(&chat, message_id, None, true).map_err(|e| format!("{e}"))?;
        self.client
            .revoke_message(&target)
            .await
            .map(drop)
            .map_err(|e| format!("{e}"))
    }
}

/// Send one chat change as an app state action. Errors carry no address.
/// Applies a list, favorite, quick reply, recent sticker or contact change
/// made in Sup on every linked device. `None` for chat changes.
async fn apply_account(
    client: &Client,
    chat: &str,
    change: &sup_protocol::StateChange,
) -> Option<Result<(), String>> {
    use sup_protocol::StateChange as S;
    let now = sup_protocol::now_ms();
    let err = |e: whatsapp_rust::AppStateError| format!("{e}");
    let jid = || {
        chat.parse::<Jid>()
            .map_err(|_| "bad chat address".to_owned())
    };
    Some(match change {
        S::List {
            id,
            name,
            color,
            predefined,
            list_type,
            order,
            deleted,
        } => {
            let labels = client.labels();
            if *deleted {
                labels.delete_label(id).await.map_err(err)
            } else {
                let label = map::chat_label(id, name, *color, *predefined, *list_type, *order);
                labels.write_label(&label).await.map_err(err)
            }
        }
        S::ListChat { id, on } => match jid() {
            Ok(jid) if *on => client.labels().add_chat_label(id, &jid).await.map_err(err),
            Ok(jid) => client
                .labels()
                .remove_chat_label(id, &jid)
                .await
                .map_err(err),
            Err(e) => Err(e),
        },
        S::Favorites(chats) => client
            .send_app_state_action(
                &whatsapp_rust::schemas::FAVORITES,
                &[],
                &map::favorites_value(chats, now),
            )
            .await
            .map_err(err),
        S::QuickReply(q) if q.deleted => client
            .quick_replies()
            .delete_quick_reply(&q.id)
            .await
            .map_err(err),
        S::QuickReply(q) => client
            .quick_replies()
            .set_quick_reply(&q.id, &q.shortcut, &q.message, q.keywords.clone(), q.count)
            .await
            .map_err(err),
        S::RemoveRecentSticker { hash, last_sent } => {
            match map::unrecent_value(hash, *last_sent, now) {
                Ok((filehash, value)) => client
                    .send_app_state_action(
                        &whatsapp_rust::schemas::REMOVE_RECENT_STICKER,
                        &[filehash.as_str()],
                        &value,
                    )
                    .await
                    .map_err(err),
                Err(e) => Err(e),
            }
        }
        // WhatsApp Web keeps a contact saved on the web in the phone's
        // address book too.
        S::Contact {
            full_name,
            first_name,
        } => match jid() {
            Ok(jid) => client
                .chat_actions()
                .save_contact(
                    &jid,
                    Some(full_name.clone()),
                    (!first_name.is_empty()).then(|| first_name.clone()),
                    true,
                )
                .await
                .map_err(err),
            Err(e) => Err(e),
        },
        _ => return None,
    })
}

async fn apply_state(
    client: &Client,
    chat: &str,
    author: Option<&str>,
    change: sup_protocol::StateChange,
) -> Result<(), String> {
    use sup_protocol::StateChange as S;
    if let Some(done) = apply_account(client, chat, &change).await {
        return done;
    }
    let jid: Jid = chat.parse().map_err(|_| "bad chat address".to_owned())?;
    let actions = client.chat_actions();
    let message = |id: &str, from_me: bool| -> Result<(MessageId, Option<Jid>), String> {
        let id = MessageId::new(id).map_err(|e| format!("{e}"))?;
        // Only a group names the author of someone else's message.
        let sender = match author {
            Some(a) if sup_protocol::is_group(chat) && !from_me => {
                Some(a.parse::<Jid>().map_err(|_| "bad author".to_owned())?)
            }
            _ => None,
        };
        Ok((id, sender))
    };
    let done = match change {
        S::List { .. }
        | S::ListChat { .. }
        | S::Favorites(_)
        | S::QuickReply(_)
        | S::RemoveRecentSticker { .. }
        | S::Contact { .. } => unreachable!("account changes go through apply_account"),
        S::Archive(true) => actions.archive_chat(&jid, None).await,
        S::Archive(false) => actions.unarchive_chat(&jid, None).await,
        S::Pin(true) => actions.pin_chat(&jid).await,
        S::Pin(false) => actions.unpin_chat(&jid).await,
        S::Mute(0) => actions.unmute_chat(&jid).await,
        S::Mute(until) if until < 0 => actions.mute_chat(&jid).await,
        // A mute that already ended has nothing left to say.
        S::Mute(until) if until <= sup_protocol::now_ms() => return Ok(()),
        S::Mute(until) => actions.mute_chat_until(&jid, until).await,
        S::Read(read) => actions.mark_chat_as_read(&jid, read, None).await,
        S::Clear => {
            actions
                .clear_chat_with_options(&jid, whatsapp_rust::ClearChatOptions::default(), None)
                .await
        }
        S::Delete => actions.delete_chat(&jid, false, None).await,
        S::Star {
            id,
            from_me,
            starred,
            ..
        } => {
            let (id, sender) = message(&id, from_me)?;
            let target =
                MessageRef::new(&jid, id, sender.as_ref(), from_me).map_err(|e| format!("{e}"))?;
            if starred {
                actions.star_message(&target).await
            } else {
                actions.unstar_message(&target).await
            }
        }
        S::DeleteForMe {
            id, from_me, ts, ..
        } => {
            let (id, sender) = message(&id, from_me)?;
            let target =
                MessageRef::new(&jid, id, sender.as_ref(), from_me).map_err(|e| format!("{e}"))?;
            // WhatsApp keeps message times in seconds.
            actions
                .delete_message_for_me(&target, false, Some(ts / 1000))
                .await
        }
    };
    done.map_err(|e| format!("{e}"))
}

/// Records how WhatsApp addressed the given history messages. One pass
/// over the chunk.
fn history_quotes(
    sync: &wa::HistorySync,
    wanted: &HashMap<&str, &sup_protocol::Incoming>,
) -> Vec<(String, Quoted)> {
    let mut out = Vec::with_capacity(wanted.len());
    for conversation in &sync.conversations {
        let chat = map::bare(&conversation.id);
        for item in &conversation.messages {
            let Some(info) = item.message.as_option() else {
                continue;
            };
            let Some(key) = info.key.as_option() else {
                continue;
            };
            let Some(m) = key.id.as_deref().and_then(|id| wanted.get(id)) else {
                continue;
            };
            let sender = if m.from_me {
                m.sender.clone()
            } else {
                info.participant
                    .as_deref()
                    .or(key.participant.as_deref())
                    .map_or_else(|| chat.clone(), map::bare)
            };
            out.push((
                m.id.clone(),
                Quoted {
                    chat: chat.clone(),
                    sender,
                    text: m.text.clone(),
                },
            ));
        }
    }
    out
}

/// The largest picture Sup accepts. Previews are a few kilobytes.
const PICTURE_MAX: usize = 512 * 1024;
/// The largest full-size picture Sup accepts.
const FULL_PICTURE_MAX: usize = 4 * 1024 * 1024;

/// A failed IQ as a lookup answer: a rate limit asks for a pause.
fn iq_answer<T>(e: &whatsapp_rust::IqError) -> Answer<T> {
    match e {
        whatsapp_rust::IqError::ServerError {
            code: 429, backoff, ..
        } => Answer::Slow {
            wait: backoff.map(|s| Duration::from_secs(s.into())),
        },
        _ => Answer::Failed,
    }
}

/// The usync user query whatsapp-rust offers (about, username, verified
/// name), then the business profile IQ for a business account.
async fn lookup_profile(client: &Client, jid: &str) -> Answer<ProfileInfo> {
    let Ok(target) = jid.parse::<Jid>() else {
        return Answer::Failed;
    };
    let users = match client
        .contacts()
        .get_user_info(std::slice::from_ref(&target))
        .await
    {
        Ok(users) => users,
        Err(whatsapp_rust::ContactError::Iq(e)) => return iq_answer(&e),
        Err(_) => return Answer::Failed,
    };
    let Some(user) = users.get(&target).or_else(|| users.values().next()) else {
        return Answer::Found(ProfileInfo::default());
    };
    let mut profile = ProfileInfo {
        about: user.status.clone().filter(|s| !s.trim().is_empty()),
        // whatsapp-rust drops the time the about text was set.
        about_at: None,
        username: user.username.as_ref().map(|u| u.to_string()),
        verified_name: user.verified_name.as_ref().and_then(|v| v.name.clone()),
        business: None,
    };
    if user.is_business {
        profile.business = match client.get_business_profile(&target).await {
            Ok(Some(b)) => Some(map_business(&b)),
            Err(e @ whatsapp_rust::IqError::ServerError { code: 429, .. }) => {
                return iq_answer(&e);
            }
            // Still a business, without details to show.
            _ => Some(BusinessProfile::default()),
        };
    }
    Answer::Found(profile)
}

fn map_business(b: &whatsapp_rust::BusinessProfile) -> BusinessProfile {
    BusinessProfile {
        description: b.description.trim().to_owned(),
        category: b
            .categories
            .iter()
            .map(|c| c.name.trim())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        websites: b
            .website
            .iter()
            .map(|w| w.trim().to_owned())
            .filter(|w| !w.is_empty())
            .collect(),
        email: b.email.clone().unwrap_or_default().trim().to_owned(),
        address: b.address.clone().unwrap_or_default().trim().to_owned(),
        hours: b
            .business_hours
            .business_config
            .iter()
            .flatten()
            .map(business_day)
            .collect(),
    }
}

/// One day of opening hours, such as `Mon  09:00–17:00`.
fn business_day(c: &whatsapp_rust::BusinessHoursConfig) -> String {
    use whatsapp_rust::{BusinessHourMode as Mode, DayOfWeek as Day};
    let day = match &c.day_of_week {
        Day::Sunday => "Sun",
        Day::Monday => "Mon",
        Day::Tuesday => "Tue",
        Day::Wednesday => "Wed",
        Day::Thursday => "Thu",
        Day::Friday => "Fri",
        Day::Saturday => "Sat",
        Day::Other(other) => other.as_str(),
    };
    // Minutes past local midnight.
    let time = |m: u32| format!("{:02}:{:02}", (m / 60) % 24, m % 60);
    let hours = match (&c.mode, c.open_time, c.close_time) {
        (Mode::Open24H, ..) => "Open 24 hours".to_owned(),
        (Mode::AppointmentOnly, ..) => "By appointment".to_owned(),
        (_, Some(open), Some(close)) => format!("{}–{}", time(open), time(close)),
        _ => "Open".to_owned(),
    };
    format!("{day}  {hours}")
}

async fn lookup_picture(client: &Client, jid: &str, known: Option<&str>, full: bool) -> Picture {
    use whatsapp_rust::{
        IqError, ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget,
        ProfilePictureType,
    };
    let Ok(target) = jid.parse::<Jid>() else {
        return Picture::Absent;
    };
    let route = if jid.ends_with("@g.us") {
        ProfilePictureTarget::Group(&target)
    } else {
        ProfilePictureTarget::Contact(&target)
    };
    let size = if full {
        ProfilePictureType::Full
    } else {
        ProfilePictureType::Preview
    };
    let max = if full { FULL_PICTURE_MAX } else { PICTURE_MAX };
    let request = ProfilePictureRequest::new(route, size).existing_id(known);
    match client.pictures().lookup(request).await {
        Ok(ProfilePictureLookup::Found(found)) => {
            match fetch_picture(client, &found.url, max).await {
                Some(bytes) => Picture::Found {
                    id: found.id,
                    bytes,
                },
                None => Picture::Failed,
            }
        }
        Ok(ProfilePictureLookup::Unchanged) => Picture::Unchanged,
        Ok(_) => Picture::Absent,
        Err(whatsapp_rust::ContactError::Iq(IqError::ServerError {
            code: 429, backoff, ..
        })) => Picture::Slow {
            wait: backoff.map(|s| Duration::from_secs(s.into())),
        },
        Err(_) => Picture::Failed,
    }
}

/// Fetch picture bytes from WhatsApp's own picture hosts over HTTPS only.
async fn fetch_picture(client: &Client, url: &str, max: usize) -> Option<Vec<u8>> {
    if !picture_url_allowed(url) {
        return None;
    }
    let request = whatsapp_rust::http::HttpRequest::get(url);
    let response = client.http_client().execute(request).await.ok()?;
    (response.status_code == 200 && !response.body.is_empty() && response.body.len() <= max)
        .then_some(response.body)
}

fn picture_url_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    host == "whatsapp.net" || host.ends_with(".whatsapp.net") || host.ends_with(".fbcdn.net")
}

/// A group's description, creator and creation time.
fn group_info(meta: &GroupMetadata) -> Event {
    Event::GroupInfo {
        jid: meta.id.to_non_ad_string(),
        info: GroupInfo {
            description: meta.description.clone().unwrap_or_default(),
            creator: meta
                .creator_pn
                .as_ref()
                .or(meta.creator.as_ref())
                .map(|j| j.to_non_ad_string())
                .unwrap_or_default(),
            created: meta.creation_time.map_or(0, |t| t as i64 * 1000),
        },
    }
}

/// Maps group metadata. A member keyed by LID uses its phone number when
/// the server sent one.
fn group_event(meta: &GroupMetadata) -> Event {
    Event::Group {
        jid: meta.id.to_non_ad_string(),
        name: meta.subject.clone().unwrap_or_default(),
        members: meta
            .participants
            .iter()
            .map(|p| {
                let jid = p.phone_number.as_ref().unwrap_or(&p.jid);
                (
                    jid.to_non_ad_string(),
                    map::role(p.participant_type.is_admin()).to_owned(),
                )
            })
            .collect(),
    }
}

/// LID and phone-number pairs from a group's participants.
fn group_aliases(meta: &GroupMetadata) -> Event {
    let pairs = meta
        .participants
        .iter()
        .flat_map(|p| {
            let jid = p.jid.to_string();
            [p.phone_number.as_ref(), p.lid.as_ref()]
                .into_iter()
                .flatten()
                .filter_map(move |other| map::alias(&jid, &other.to_string()))
        })
        .collect();
    Event::Aliases(pairs)
}

/// LID and phone-number pairs a message's addressing carries.
fn source_aliases(source: &wacore::types::message::MessageSource) -> Vec<(String, String)> {
    let mut out = vec![];
    if let Some(alt) = &source.sender_alt
        && let Some(pair) = map::alias(&source.sender.to_string(), &alt.to_string())
    {
        out.push(pair);
    }
    if !source.is_group
        && let Some(alt) = &source.recipient_alt
        && let Some(pair) = map::alias(&source.chat.to_string(), &alt.to_string())
    {
        out.push(pair);
    }
    out
}

/// When an app state change happened, in Unix milliseconds.
fn state_ts(action: Option<wacore::time::Timestamp>, fallback: wacore::time::Timestamp) -> i64 {
    action.unwrap_or(fallback).as_millis()
}

async fn sleep_until(due: Option<tokio::time::Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(gate: &GateRef) -> bool {
        gate.delay().is_zero()
    }

    #[test]
    fn a_resumed_session_dials_once() {
        let gate = GateRef(Arc::default());
        assert!(allowed(&gate));
        gate.0.connected.store(true, Ordering::SeqCst);
        assert!(
            !allowed(&gate),
            "a reconnect after a drop is the engine's call"
        );
        assert!(gate.0.refused.load(Ordering::SeqCst));
        assert!(!gate.recheck().is_zero());
    }

    #[test]
    fn pairing_allows_the_stream_restart_only() {
        let gate = GateRef(Arc::default());
        assert!(allowed(&gate));
        gate.0.paired.store(true, Ordering::SeqCst);
        assert!(allowed(&gate), "the 515 restart after pairing");
        gate.0.connected.store(true, Ordering::SeqCst);
        assert!(!allowed(&gate));
    }

    #[test]
    fn a_failed_first_dial_is_not_retried() {
        let gate = GateRef(Arc::default());
        assert!(allowed(&gate));
        assert!(!allowed(&gate));
    }

    #[test]
    fn pictures_come_only_from_whatsapp_hosts_over_https() {
        assert!(picture_url_allowed(
            "https://pps.whatsapp.net/v/t61/abc.jpg?oh=1"
        ));
        assert!(picture_url_allowed("https://scontent.xx.fbcdn.net/p.jpg"));
        assert!(!picture_url_allowed("http://pps.whatsapp.net/p.jpg"));
        assert!(!picture_url_allowed("https://evil.example/whatsapp.net"));
        assert!(!picture_url_allowed(
            "https://whatsapp.net.evil.example/p.jpg"
        ));
        assert!(!picture_url_allowed("https://evilwhatsapp.net/p.jpg"));
    }

    #[test]
    fn business_details_map_to_lines() {
        use whatsapp_rust::{BusinessHourMode, BusinessHoursConfig, DayOfWeek};
        let mut b = whatsapp_rust::BusinessProfile::default();
        b.description = " Fresh bread daily. خبز طازج ".into();
        b.website = vec!["https://example.com".into(), " ".into()];
        b.email = Some("hello@example.com".into());
        b.business_hours.business_config = Some(vec![
            BusinessHoursConfig::with_hours(
                DayOfWeek::Monday,
                BusinessHourMode::SpecificHours,
                9 * 60,
                17 * 60 + 30,
            ),
            BusinessHoursConfig::new(DayOfWeek::Friday, BusinessHourMode::Open24H),
            BusinessHoursConfig::new(DayOfWeek::Saturday, BusinessHourMode::AppointmentOnly),
        ]);
        let mapped = map_business(&b);
        assert_eq!(mapped.description, "Fresh bread daily. خبز طازج");
        assert_eq!(mapped.websites, vec!["https://example.com".to_owned()]);
        assert_eq!(mapped.email, "hello@example.com");
        assert_eq!(
            mapped.hours,
            vec![
                "Mon  09:00–17:30".to_owned(),
                "Fri  Open 24 hours".to_owned(),
                "Sat  By appointment".to_owned(),
            ]
        );
    }

    #[test]
    fn the_quote_cache_stays_bounded() {
        let mut quotes = Quotes::default();
        for i in 0..QUOTE_CACHE + 10 {
            quotes.insert(
                i.to_string(),
                Quoted {
                    chat: "15550001111@s.whatsapp.net".into(),
                    sender: "15550001111@s.whatsapp.net".into(),
                    text: "hi".into(),
                },
            );
        }
        assert_eq!(quotes.map.len(), QUOTE_CACHE);
        assert_eq!(quotes.order.len(), QUOTE_CACHE);
        assert!(!quotes.map.contains_key("0"));
        assert!(quotes.map.contains_key(&(QUOTE_CACHE + 9).to_string()));
    }
}

/// Who wrote a message whose file is fetched, and whether a click asked
/// for it.
struct FileOrigin {
    sender: String,
    mine: bool,
    recover: bool,
}

/// Encrypt and upload a file with progress, or go on with the upload of
/// the same message that was paused. See src/upload.rs.
async fn upload(
    client: &Arc<Client>,
    shared: &Arc<Shared>,
    tx: &mpsc::UnboundedSender<Internal>,
    id: &str,
    file: crate::upload::Plain,
    kind: whatsapp_rust::download::MediaType,
) -> Result<whatsapp_rust::upload::UploadResponse, String> {
    use crate::upload::{Counted, PAUSED, prepare};
    let stop = shared.uploads.start(id);
    let prepared = match shared.uploads.kept(id) {
        Some(p) => p,
        None => {
            let name = id.to_string();
            let p = tokio::task::spawn_blocking(move || prepare(&name, file, kind))
                .await
                .map_err(|e| format!("The file could not be prepared: {e}"))??;
            let p = Arc::new(p);
            shared.uploads.keep(id, p.clone());
            p
        }
    };
    let total = prepared.len();
    let sent = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let ticker = {
        let (sent, tx, id) = (sent.clone(), tx.clone(), id.to_string());
        tokio::spawn(async move {
            let mut last = u64::MAX;
            loop {
                let now = sent.load(Ordering::Relaxed).min(total);
                if now != last {
                    last = now;
                    let event = Event::UploadProgress {
                        id: id.clone(),
                        sent: now,
                        total,
                    };
                    if tx.send(Internal::Emit(vec![event])).is_err() {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
    };
    let source = Counted {
        prepared: prepared.clone(),
        sent,
        stop: stop.clone(),
    };
    let result = client.upload_stream(source, prepared.info(), kind).await;
    ticker.abort();
    shared.uploads.stopped(id);
    match result {
        Ok(up) => {
            shared.uploads.finish(id);
            let _ = tx.send(Internal::Emit(vec![Event::UploadProgress {
                id: id.to_string(),
                sent: total,
                total,
            }]));
            Ok(up)
        }
        // The ciphertext stays for the resume.
        Err(_) if stop.load(Ordering::Relaxed) => Err(PAUSED.into()),
        Err(e) => {
            shared.uploads.finish(id);
            Err(format!("The upload failed: {e}"))
        }
    }
}

/// Re-upload requests run one at a time, so a batch of old files never
/// floods the phone.
static REUPLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// Fetches a file, asking the phone for an expired one when `recover` is
/// set. The error says why and whether the file is gone for good.
async fn fetch(
    client: &Arc<Client>,
    chat: &str,
    id: &str,
    handle: &str,
    origin: &FileOrigin,
) -> Result<Vec<u8>, (String, bool)> {
    let file = map::file_ref(handle).map_err(|reason| (reason, true))?;
    if file.direct() {
        let params = file.params().map_err(|reason| (reason, true))?;
        match client.download(&params, DownloadLimits::default()).await {
            Ok(bytes) => return Ok(bytes),
            Err(ClientDownloadError::ReferenceRejected(_)) => {}
            Err(_) => return Err(("The download failed. Try again".into(), false)),
        }
    }
    if !origin.recover {
        return Err((sup_protocol::MEDIA_EXPIRED.into(), false));
    }
    let path = reupload(client, chat, id, &file, origin).await?;
    let params = file.reupload(path).map_err(|reason| (reason, true))?;
    client
        .download(&params, DownloadLimits::default())
        .await
        .map_err(|_| ("The download failed. Try again".to_string(), false))
}

/// Sends a streamed download's progress to the engine.
#[derive(Clone)]
struct Reporter {
    tx: mpsc::UnboundedSender<Internal>,
    chat: String,
    id: String,
}

impl Reporter {
    fn report(&self) -> crate::stream::Report {
        let this = self.clone();
        Box::new(move |received, total| {
            let _ = this.tx.send(Internal::Emit(vec![Event::DownloadProgress {
                chat: this.chat.clone(),
                id: this.id.clone(),
                received,
                total,
            }]));
        })
    }
}

/// [`fetch`], streaming into `sink`. Each attempt opens a fresh writer, so
/// a failed one takes what it wrote with it. The file is stored only once
/// whatsapp-rust checked its MAC and SHA-256.
async fn fetch_into(
    client: &Arc<Client>,
    chat: &str,
    id: &str,
    handle: &str,
    origin: &FileOrigin,
    sink: &sup_protocol::Sink,
    report: Reporter,
) -> Result<(), (String, bool)> {
    let file = map::file_ref(handle).map_err(|reason| (reason, true))?;
    let total = file.len;
    let failure = crate::stream::Failure::default();
    let open = || -> Result<crate::stream::Stream, (String, bool)> {
        let writer = sink.open().map_err(|e| (e.to_string(), false))?;
        Ok(crate::stream::Stream::new(
            writer,
            total,
            report.report(),
            failure.clone(),
        ))
    };
    // A failure the sink caused, such as a full disk or a cancel, says so;
    // the rest is the network's.
    let failed = |_: ClientDownloadError| {
        let own = failure.lock().unwrap_or_else(|e| e.into_inner()).take();
        (
            own.unwrap_or_else(|| "The download failed. Try again".into()),
            false,
        )
    };
    let store = |stream: crate::stream::Stream| async move {
        tokio::task::spawn_blocking(move || stream.finish())
            .await
            .map_err(|e| (format!("The file could not be stored: {e}"), false))?
            .map_err(|reason| (reason, false))
    };
    if file.direct() {
        let params = file.params().map_err(|reason| (reason, true))?;
        match client
            .download_to_writer(&params, open()?, DownloadLimits::default())
            .await
        {
            Ok(stream) => return store(stream).await,
            Err(ClientDownloadError::ReferenceRejected(_)) => {}
            Err(e) => return Err(failed(e)),
        }
    }
    if !origin.recover {
        return Err((sup_protocol::MEDIA_EXPIRED.into(), false));
    }
    let path = reupload(client, chat, id, &file, origin).await?;
    let params = file.reupload(path).map_err(|reason| (reason, true))?;
    match client
        .download_to_writer(&params, open()?, DownloadLimits::default())
        .await
    {
        Ok(stream) => store(stream).await,
        Err(e) => Err(failed(e)),
    }
}

/// Asks the phone to upload a file again and returns its new server path.
async fn reupload(
    client: &Arc<Client>,
    chat: &str,
    id: &str,
    file: &map::FileRef,
    origin: &FileOrigin,
) -> Result<String, (String, bool)> {
    use whatsapp_rust::{MediaRetryResult, MediaReuploadRequest};
    let damaged = || ("This file reference is damaged".to_string(), true);
    let key = file.media_key().ok_or_else(damaged)?;
    let chat: Jid = chat.parse().map_err(|_| damaged())?;
    let sender: Option<Jid> = if origin.sender.is_empty() {
        None
    } else {
        Some(origin.sender.parse().map_err(|_| damaged())?)
    };
    let message = MessageId::new(id).map_err(|_| damaged())?;
    let target =
        MessageRef::new(&chat, message, sender.as_ref(), origin.mine).map_err(|_| damaged())?;
    let _turn = REUPLOADS
        .acquire()
        .await
        .map_err(|_| ("Sup is closing".to_string(), false))?;
    let asked = client
        .media_reupload()
        .request(&MediaReuploadRequest {
            target,
            media_key: &key,
        })
        .await;
    match asked {
        Ok(MediaRetryResult::Success { direct_path, .. }) => Ok(direct_path),
        Ok(MediaRetryResult::NotFound) => Err(("Your phone no longer has this file".into(), true)),
        Ok(_) => Err((
            "Your phone could not send this file. Try again".into(),
            false,
        )),
        Err(_) => Err((
            "Your phone did not answer. Keep it online and try again".into(),
            false,
        )),
    }
}
