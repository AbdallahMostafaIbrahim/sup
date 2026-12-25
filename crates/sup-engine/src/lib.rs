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
//!   Prefetch covers only what the UI says is near the viewport, newest
//!   report first. A failed download is reported once and retried only
//!   when the user asks. Auto-download rules decide which kinds prefetch,
//!   per chat and per connection cost. See [`storage`].
//! - Downloads stream into the encrypted media cache through a
//!   [`sup_protocol::Sink`], so a large file never sits in memory on its
//!   way in. The adapter reports progress, which reaches the UI as
//!   [`Update::DownloadProgress`]. A cancel stops the stream.
//! - A download that gets no bytes for [`Config::slow_after`] is reported
//!   slow; one that gets none for [`Config::download_timeout`] fails and
//!   frees its slot. A file that arrives later is still stored.
//! - A cache write that would fill the disk fails the download with a
//!   clear reason instead of writing.
//! - Profile pictures come from the cache first. Lookups run one at a time,
//!   [`Config::picture_gap`] apart, at most once a day per address and only
//!   for addresses the UI shows. A rate limit pauses them.
//! - Profile lookups (about, business details, the full-size picture and a
//!   group's invite link) run only when the user opens a profile. They come
//!   from the cache when it is under a day old, run one at a time
//!   [`Config::lookup_gap`] apart, and pause with pictures after a rate
//!   limit. See [`profiles`].
//! - Presence subscriptions, our own typing and our own online state follow
//!   the user and the saved switches, paced. Read receipts obey their
//!   switch. See [`presence`].
//! - Favorite sticker changes go to the phone only when the user makes
//!   them, one at a time and paced. See [`stickers`].
//! - This account's profile, privacy settings and blocklist are read only
//!   when the user opens their section in Settings, cached for
//!   [`Config::account_refresh`], and changed only on request, one at a
//!   time. See [`account`].
//! - Search by meaning is off until the user turns it on. It runs on its
//!   own thread. See [`meaning`].

pub mod account;
pub mod ask;
pub mod meaning;
mod polls;
mod presence;
pub mod preview;
mod profiles;
mod receipts;
pub use presence::keys;
pub mod storage;
pub use profiles::ProfileCard;
mod state;
mod stickers;
mod sync;
pub use stickers::{MAX_FAVORITES, MAX_MINE, StickerFile, StickerPack};
pub use sup_protocol::Activity;
pub use sync::{LIST_COLORS, LIST_NAME_MAX, SHORTCUT_MAX, clean_shortcut};

use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use sup_core::{Delivery, MediaInfo, MediaKind, query::SearchFilter};
use sup_protocol::{ChatChange, Command, Connector, Event, Incoming, Link, new_message_id, now_ms};
use sup_store::{
    AccountStore, ChatRecord, Inserted, MAX_PINNED, Member, NewMessage, Protector, StoredMessage,
    names::Names,
};
use tokio::sync::mpsc;

/// Prefetches that wait for a download slot. Older ones beyond this drop.
const PREFETCH_QUEUE: usize = 24;
/// A cached video or PDF up to this size goes to the UI once so it can
/// make a still. Larger files wait for the user to open them.
pub const STILL_SOURCE_MAX: u64 = 100 << 20;

/// Whether the UI makes a still from this file: videos, and PDFs that
/// came without a first-page thumbnail.
pub fn wants_still(info: &MediaInfo) -> bool {
    match info.kind {
        MediaKind::Video => true,
        MediaKind::Document => info.thumbnail.is_empty() && is_pdf(info),
        _ => false,
    }
}

/// Whether a document is a PDF, by type or by name.
pub fn is_pdf(info: &MediaInfo) -> bool {
    info.mime.eq_ignore_ascii_case("application/pdf")
        || info.file_name.to_ascii_lowercase().ends_with(".pdf")
}
/// Messages asked of the phone per older-history request, as WhatsApp Web asks.
const OLDER_COUNT: u32 = 50;
/// The shortest gap between older-history requests for one chat.
const OLDER_GAP: Duration = Duration::from_secs(15);

/// The session key that records the phone finished sending a chat's
/// history.
fn history_end_key(chat: &str) -> String {
    format!("history-end:{chat}")
}

/// Picture lookups that wait their turn. Older ones beyond this drop.
const PICTURE_QUEUE: usize = 48;
/// The shortest pause after the server asks for fewer picture lookups.
const PICTURE_PAUSE: Duration = Duration::from_secs(5 * 60);

/// Give up on a message after this many send attempts.
pub const MAX_ATTEMPTS: u32 = 5;
/// The largest file Sup sends: WhatsApp's limit for documents, 2 GB.
pub const MAX_SEND_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Cached files larger than this upload from a stream instead of memory.
pub const STREAM_SEND_BYTES: u64 = 16 << 20;
/// A large file finished streaming into the cache: its message and why
/// it failed, if it did.
type Copied = (i64, Result<(), String>);

/// The UI state key that lists paused uploads by archive ID.
pub const PAUSED_KEY: &str = "sends.paused";
/// WhatsApp allows edits for 15 minutes after sending.
pub const EDIT_WINDOW_MS: i64 = 15 * 60 * 1000;
/// Delete for everyone is allowed for about two days.
pub const REVOKE_WINDOW_MS: i64 = 60 * 60 * 60 * 1000;
/// Ask before sending anything queued longer than this.
pub const STALE_AFTER_MS: i64 = 24 * 60 * 60 * 1000;
/// WhatsApp forwards to at most this many chats at once.
pub const MAX_FORWARD: usize = 5;
/// A finished preview fetch: the URL and what it found.
type PreviewDone = (String, Option<sup_core::rich::LinkPreview>);
/// Received links waiting for a preview, at most.
const PREVIEW_QUEUE: usize = 32;
/// Previews kept per session before the cache starts over.
const PREVIEW_CACHE: usize = 500;

/// Wall-clock time in Unix milliseconds. Tests replace it.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Whether the connection is metered. Tests replace it.
pub type Metered = Arc<dyn Fn() -> bool + Send + Sync>;

/// Free bytes on the volume of a path. Tests replace it.
pub type SpaceProbe = Arc<dyn Fn(&std::path::Path) -> Option<u64> + Send + Sync>;

/// How long a metered check stays fresh.
const METERED_FRESH: Duration = Duration::from_secs(30);

pub struct Config {
    pub root: PathBuf,
    pub account: String,
    pub protector: Arc<dyn Protector>,
    /// First reconnect delay. It doubles up to [`Config::max_backoff`].
    pub backoff: Duration,
    pub max_backoff: Duration,
    /// Messages per page: a chat's newest page and each older one.
    pub page: usize,
    /// Chats whose newest page loads at startup: the open chat, then the
    /// top of the list. The others send only their newest message, as an
    /// [`Update::Previews`], until the UI asks with [`Request::LoadPage`].
    pub startup_pages: usize,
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
    /// Prefetch skips photos, stickers and audio larger than this.
    pub prefetch_max: u64,
    /// Prefetch skips videos and documents larger than this.
    pub prefetch_max_large: u64,
    /// Whether Windows marks the connection as metered. "Wi-Fi only"
    /// rules wait while it does.
    pub metered: Metered,
    /// A download running this long is reported slow.
    pub slow_after: Duration,
    /// A download running this long fails, so others can start.
    pub download_timeout: Duration,
    /// Measures free disk space for the cache. Tests simulate a full disk.
    pub space_probe: Option<SpaceProbe>,
    /// Minimum gap between profile picture lookups.
    pub picture_gap: Duration,
    /// A cached picture is looked up again after this long, in milliseconds.
    pub picture_refresh: i64,
    /// Minimum gap between profile lookups.
    pub lookup_gap: Duration,
    /// A cached profile or full-size picture is looked up again after this
    /// long, in milliseconds.
    pub profile_refresh: i64,
    /// Minimum gap between presence subscriptions.
    pub presence_gap: Duration,
    /// The same person is subscribed again after this long on one
    /// connection.
    pub presence_refresh: Duration,
    /// Minimum gap between our chat states.
    pub typing_gap: Duration,
    /// "Typing" repeats after this long while the user keeps typing.
    pub typing_renew: Duration,
    /// Minimum gap between our own online and offline announcements.
    pub online_gap: Duration,
    /// Minimum gap between favorite sticker changes sent to WhatsApp.
    pub sticker_gap: Duration,
    /// Minimum gap between chat changes sent to WhatsApp.
    pub state_gap: Duration,
    /// Minimum gap between account, privacy and blocklist requests.
    pub account_gap: Duration,
    /// How long this session trusts the last account, privacy and
    /// blocklist answers before opening a section reads them again.
    pub account_refresh: Duration,
    /// Builds link previews when the user turns them on. Tests replace it.
    pub preview: preview::Fetcher,
    /// An archive upgrade reports progress once it has run this long.
    pub upgrade_quiet: Duration,
    /// What search by meaning runs on. See [`meaning`].
    pub meaning: meaning::Setup,
}

impl Config {
    pub fn new(root: PathBuf, account: &str, protector: Arc<dyn Protector>) -> Self {
        Self {
            root,
            account: account.into(),
            protector,
            backoff: Duration::from_secs(3),
            max_backoff: Duration::from_secs(30),
            page: PAGE,
            startup_pages: 24,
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
            prefetch_max_large: 16 * 1024 * 1024,
            metered: Arc::new(|| false),
            slow_after: Duration::from_secs(15),
            download_timeout: Duration::from_secs(120),
            space_probe: None,
            picture_gap: Duration::from_millis(500),
            picture_refresh: 24 * 60 * 60 * 1000,
            lookup_gap: Duration::from_secs(1),
            profile_refresh: 24 * 60 * 60 * 1000,
            presence_gap: Duration::from_secs(2),
            presence_refresh: Duration::from_secs(10 * 60),
            typing_gap: Duration::from_secs(1),
            typing_renew: Duration::from_secs(10),
            online_gap: Duration::from_secs(5),
            sticker_gap: Duration::from_secs(2),
            state_gap: Duration::from_secs(1),
            account_gap: Duration::from_secs(1),
            account_refresh: Duration::from_secs(5 * 60),
            preview: Arc::new(preview::fetch),
            upgrade_quiet: UPGRADE_QUIET,
            meaning: meaning::Setup::default(),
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
    /// Send text with a link preview the user saw in the composer.
    SendWithPreview {
        chat: String,
        text: String,
        quote: Option<String>,
        preview: sup_core::rich::LinkPreview,
    },
    /// Forward messages, in order, to up to [`MAX_FORWARD`] chats. Each
    /// copy is queued and paced like any send. Answers with
    /// [`Update::Forwarded`].
    Forward {
        ids: Vec<i64>,
        to: Vec<String>,
    },
    /// Build a link preview for a URL in the composer. Runs only when the
    /// user turned previews on, ahead of received links. Answers with
    /// [`Update::Preview`].
    FetchPreview(String),
    /// Build previews for links in received messages that came without
    /// one. Runs only when the user turned that on. Each URL loads once
    /// per session; answers come as [`Update::Preview`].
    FetchPreviews(Vec<String>),
    /// Send a file. `media` describes it and `caption` goes with it. The
    /// file stays in the cache, kept, so a retry after a restart still has it.
    SendMedia {
        chat: String,
        media: MediaInfo,
        bytes: Vec<u8>,
        caption: String,
        quote: Option<String>,
    },
    /// Send a file too large to hold in memory, read from `path`. It
    /// streams into the cache first, kept, then uploads from there. The
    /// message shows at once and waits as pending meanwhile.
    SendFile {
        chat: String,
        media: MediaInfo,
        path: std::path::PathBuf,
        caption: String,
        quote: Option<String>,
    },
    /// Stop uploading a pending file. It waits, also across restarts,
    /// until [`Request::ResumeSend`]. Answers with [`Update::SendPaused`].
    PauseSend(i64),
    /// Go on with a paused upload. WhatsApp's server keeps the part of a
    /// large file it got, so the upload continues from there.
    ResumeSend(i64),
    /// Get a message's file: from the cache, or from the network. `keep`
    /// protects it from eviction, as for a file the user saves or opens.
    Download {
        id: i64,
        keep: bool,
    },
    /// Stop waiting for a file the user asked for. A file already on its
    /// way is dropped when it arrives. Answers with
    /// [`Update::DownloadCancelled`].
    CancelDownload(i64),
    /// People and groups on screen, closest first. Missing or day-old
    /// pictures queue for a lookup; cached ones went out at startup. A new
    /// list goes ahead of the earlier ones.
    Pictures(Vec<String>),
    /// The user opened a person's profile. The card goes out at once from
    /// the archive; a lookup follows when the cache is missing or a day old.
    OpenProfile(String),
    /// The user opened a person's or group's full-size picture.
    FullPicture(String),
    /// An admin asked for a group's invite link.
    InviteLink(String),
    /// Block or unblock a person, on the user's explicit request.
    Block {
        jid: String,
        block: bool,
    },
    /// Messages near the viewport, closest first. Their small photos,
    /// stickers and voice notes download in the background. Cached files are
    /// sent from the cache. A new list goes ahead of the earlier ones.
    Prefetch(Vec<i64>),
    /// Keep a still the UI made for message `id`: a video frame or a
    /// document's first page, as a JPEG. It returns with
    /// [`Update::Still`] when the message is prefetched again.
    SaveStill {
        id: i64,
        jpeg: Vec<u8>,
    },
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
    /// The user played incoming voice note `id`. The first play marks it
    /// played and sends WhatsApp a played receipt with the next batch of
    /// read receipts. History and our own notes never send one. The UI asks
    /// only while the window is focused and unlocked.
    Played(i64),
    /// The message info panel shows our message `id`, or closed. Its
    /// recipients arrive as [`Update::MessageInfo`], again with each
    /// receipt.
    MessageInfo(Option<i64>),
    /// Sup went to the tray: hand the archive's cached pages back.
    ReleaseMemory,
    /// The newest page of a chat that came only as a preview at startup,
    /// with its pins. Arrives as a `History` update.
    LoadPage(String),
    LoadOlder {
        chat: String,
        before: i64,
    },
    /// React to a stored message. An empty emoji removes our reaction.
    React {
        id: i64,
        emoji: String,
    },
    /// Tap `option` in poll `id`. A single-choice poll swaps our choice;
    /// others add or drop the option. Tapping our choice withdraws it.
    /// See [`sup_core::rich::toggle_vote`].
    Vote {
        id: i64,
        option: String,
    },
    /// Send a poll, an event, shared contacts or a static location the
    /// user created. See [`sup_core::create`]. A poll or an event gets a
    /// fresh secret, stored with it before the send, so we can vote in it
    /// or answer it and read the answers of others. The message queues
    /// and retries like text.
    SendRich {
        chat: String,
        rich: sup_core::Rich,
        quote: Option<String>,
    },
    /// Answer event `id`. The answer applies at once and goes out with the
    /// event's key; a refusal puts the earlier answer back.
    Respond {
        id: i64,
        response: sup_core::Rsvp,
    },
    /// List the address book for the contact picker. Answers with
    /// [`Update::AddressBook`].
    AddressBook,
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
    /// Search the archive with filters, newest first. `before` continues
    /// after the last result of the previous page.
    Search {
        filter: SearchFilter,
        before: Option<i64>,
        limit: usize,
    },
    /// Find messages that mean the filter's text, best first, inside its
    /// chat, sender, kind and dates. Always answers with one
    /// [`Update::MeaningResults`]. See [`meaning`].
    SearchMeaning {
        filter: SearchFilter,
        limit: usize,
    },
    /// Turn search by meaning on or off, or ask for its state.
    Meaning(meaning::Ask),
    /// Save or clear a UI value, such as a draft or reading position.
    SaveState {
        key: String,
        value: Option<String>,
    },
    /// Change chats on this device: archive, pin, mute, mark read or
    /// unread, clear or delete. Marking read goes through the same path as
    /// [`Request::MarkRead`], so receipts cover only new messages. Nothing
    /// else reaches WhatsApp.
    ChangeChats {
        chats: Vec<String>,
        change: ChatChange,
    },
    /// Star or unstar a stored message on this device.
    Star {
        id: i64,
        starred: bool,
    },
    /// List starred messages across chats, newest first.
    Starred {
        limit: usize,
    },
    /// The sticker picker: recent stickers across chats, the packs they
    /// name and the library. `legacy` names favorites saved before the
    /// library, by chat and message ID; they join it once. The answers are
    /// [`Update::Stickers`] and [`Update::StickerLibrary`].
    Stickers {
        recent: usize,
        legacy: Vec<(String, String)>,
    },
    /// Add imported or new stickers to My stickers. The answer is
    /// [`Update::StickerLibrary`].
    AddStickers(Vec<StickerFile>),
    /// Take a sticker out of My stickers, by file hash.
    RemoveSticker(String),
    /// Favorite or unfavorite a library sticker by file hash. The change
    /// syncs with the phone when the sticker has a download handle.
    FavoriteSticker {
        hash: String,
        favorite: bool,
    },
    /// Favorite a sticker file. From a message, `message` names it by
    /// archive ID and the engine adds its download handle, which never
    /// leaves the engine.
    FavoriteStickerFile {
        file: StickerFile,
        message: Option<i64>,
    },
    /// Fetch the sound a sticker message carries, by archive ID. Answers
    /// with [`Update::StickerSound`].
    StickerSound(i64),
    /// Take a sticker out of the recent list, by file hash, here and on
    /// the phone.
    RemoveRecentSticker(String),
    /// Create a chat list (`id` None) or rename or recolour list `id`, and
    /// set its chats. Syncs with the phone. The answer is [`Update::Lists`].
    SaveList {
        id: Option<String>,
        name: String,
        /// WhatsApp's palette index, 0 to 19. None keeps it, or picks the
        /// next one for a new list.
        color: Option<i32>,
        chats: Vec<String>,
    },
    DeleteList(String),
    /// Put chats in list `id`, or take them out.
    ListChats {
        id: String,
        chats: Vec<String>,
        on: bool,
    },
    /// Add chats to the favorites or take them out. Syncs with the phone.
    Favorite {
        chats: Vec<String>,
        on: bool,
    },
    /// Create a quick reply (`id` None) or change one. The answer is
    /// [`Update::QuickReplies`].
    SaveQuickReply {
        id: Option<String>,
        shortcut: String,
        message: String,
        keywords: Vec<String>,
    },
    DeleteQuickReply(String),
    /// Save or rename a contact, here and in the phone's address book.
    SaveContact {
        jid: String,
        first: String,
        last: String,
    },
    /// Load a chat from message `from` up to `before`, the oldest message
    /// the UI holds, so a jump far back keeps the history continuous. A
    /// search result or a starred message opens in place this way. Without
    /// `before` it runs to the newest message. Arrives as one older page
    /// when `before` is set.
    LoadRange {
        chat: String,
        from: i64,
        before: Option<i64>,
    },
    /// A chat's photos, videos and documents for the details panel, newest
    /// first, loaded or not. Arrives as [`Update::SharedMedia`].
    SharedMedia(String),
    /// The chat on screen, when the user opens one; `None` when none is.
    /// A one-to-one chat subscribes to that person's presence when
    /// [`keys::PRESENCE`] is on.
    Watch(Option<String>),
    /// What the user is doing in the composer of `chat`. Goes out only when
    /// [`keys::SEND_TYPING`] is on.
    Typing {
        chat: String,
        activity: Activity,
    },
    /// The window gained or lost focus. With [`keys::APPEAR_ONLINE`] on,
    /// Sup appears online while it has focus.
    Focus(bool),
    /// Report what Sup keeps on disk: [`Update::Storage`].
    StorageReport,
    /// Statistics for the home page: [`Update::Stats`]. `offset_ms` is the
    /// local time zone's distance ahead of UTC, so days start at local
    /// midnight.
    Stats {
        offset_ms: i64,
    },
    /// Remove a chat's cached files of these kinds ("photo", "video",
    /// "audio", "document", "sticker"; empty means all) that are at least
    /// `min_size` bytes. Files of messages waiting to send stay.
    DeleteMedia {
        chat: String,
        kinds: Vec<String>,
        min_size: u64,
    },
    /// Remove every cached file except kept ones: saved, opened and sent.
    ClearCache,
    /// Store identical cached files once.
    Dedupe,
    /// Move the media cache into this folder. Progress arrives as
    /// [`Update::CacheMove`].
    MoveCache(PathBuf),
    /// Drop the connection, as a network failure would. It reconnects.
    Disconnect,
    Connect,
    /// Ask the phone to send the full history again. Once per session.
    ResyncHistory,
    /// The Account and Privacy sections in Settings: open, close and
    /// change. See [`account`].
    Account(account::Ask),
    /// A job from the MCP host. See [`ask`].
    Ask(ask::Ask),
    /// Unlink this PC from WhatsApp. Needs a connection.
    Logout,
    /// Delete this account's archive, media cache, session and keys, then
    /// stop. Only after the user chose it, and only while no session is
    /// linked. Answers with each chat's [`Update::ChatRemoved`], then
    /// [`Update::Erased`].
    EraseLocal,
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

/// The home page's numbers. See [`sup_store::Stats`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatsReport {
    pub archive: sup_store::Stats,
    /// Files in the media cache and the bytes they take on disk.
    pub files: u64,
    pub file_bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    /// The archive could not read the requested page. Allow another attempt.
    OlderFailed {
        chat: String,
    },
    /// The answer to [`Request::Forward`]: per chat, the copies queued or
    /// why none were.
    Forwarded(Vec<(String, Result<usize, String>)>),
    /// The answer to [`Request::FetchPreview`]. None when the page had
    /// nothing to show or could not load.
    Preview {
        url: String,
        preview: Option<sup_core::rich::LinkPreview>,
    },
    Chats(Vec<ChatRecord>),
    /// The newest message of each chat whose page did not load at
    /// startup, for the chat list. Ask for the page with
    /// [`Request::LoadPage`].
    Previews(Vec<StoredMessage>),
    /// Messages for a chat. `older` pages go above what is loaded. Others
    /// merge in time order, since history can arrive out of order.
    History {
        chat: String,
        messages: Vec<StoredMessage>,
        older: bool,
    },
    /// A message stored for the first time.
    Message(StoredMessage),
    /// The answer to [`Request::SharedMedia`].
    SharedMedia {
        chat: String,
        messages: Vec<StoredMessage>,
    },
    /// A stored message changed: delivery, text or deletion.
    Changed(StoredMessage),
    /// Who got, read and played our message `id`, for the message info
    /// panel. See [`Request::MessageInfo`].
    MessageInfo {
        id: i64,
        receipts: Vec<sup_store::StoredReceipt>,
    },
    /// A message left the archive. `remote_id` lets quotes of it follow
    /// when the message itself is not loaded.
    Removed {
        chat: String,
        id: i64,
        remote_id: String,
    },
    Members {
        chat: String,
        members: Vec<Member>,
    },
    /// Saved UI values, sent once at startup.
    State(Vec<(String, String)>),
    /// Search results, newest first, for the filter and page that produced
    /// them.
    Results {
        filter: SearchFilter,
        before: Option<i64>,
        messages: Vec<StoredMessage>,
    },
    /// The answer to [`Request::SearchMeaning`], best first. Weak matches
    /// are left out, so it can be empty.
    MeaningResults {
        filter: SearchFilter,
        limit: usize,
        hits: Vec<meaning::Hit>,
        coverage: meaning::Coverage,
    },
    /// The state of search by meaning, for [`Request::Meaning`] and as it
    /// changes.
    Meaning(meaning::Status),
    /// Queued messages older than a day wait for [`Request::ConfirmStale`].
    Stale(Vec<StoredMessage>),
    /// People whose display name changed. Loaded messages, quotes and
    /// reactions from these senders take the new name.
    Renamed(Vec<Rename>),
    /// Starred messages, newest first, for [`Request::Starred`].
    Starred(Vec<StoredMessage>),
    /// The address book, for [`Request::AddressBook`]: each person's
    /// phone-number address and name, sorted by name.
    AddressBook(Vec<(String, String)>),
    /// Stickers for the picker, for [`Request::Stickers`]: recent ones,
    /// the packs their files name, and the file hash of each cached one
    /// by archive ID.
    Stickers {
        recent: Vec<StoredMessage>,
        packs: Vec<StickerPack>,
        hashes: Vec<(i64, String)>,
    },
    /// Favorites and My stickers, after any change to them.
    StickerLibrary(Vec<sup_store::LibrarySticker>),
    /// Chat lists and favorite chats, as they sync with the phone, after
    /// any change. `favorites_known` is false until favorites came from
    /// the phone or from Sup once. `created` names the list the user just
    /// made.
    Lists {
        lists: Vec<sup_store::ChatList>,
        favorites: Vec<String>,
        favorites_known: bool,
        created: Option<String>,
    },
    /// Quick replies, after any change. `business` is true once Sup knows
    /// the account is a WhatsApp Business account, so they sync.
    QuickReplies {
        replies: Vec<sup_store::QuickReply>,
        business: bool,
    },
    /// A chat's messages left the archive. Remaining ones follow in a
    /// `History` update.
    Cleared {
        chat: String,
    },
    /// A chat left the archive.
    ChatRemoved {
        chat: String,
    },
    /// A still kept for message `id`. See [`Request::SaveStill`].
    Still {
        id: i64,
        jpeg: Vec<u8>,
    },
    /// Bytes of message `id`'s file uploaded so far, of `total`.
    UploadProgress {
        id: i64,
        sent: u64,
        total: u64,
    },
    /// Message `id`'s upload paused or went on. Paused uploads also come
    /// once at startup.
    SendPaused {
        id: i64,
        paused: bool,
    },
    /// Bytes of message `id`'s file received so far, of `total` (0 when
    /// unknown). At most four times a second per download, and only for
    /// downloads that run longer than a quarter of a second.
    DownloadProgress {
        chat: String,
        id: i64,
        received: u64,
        total: u64,
    },
    /// The file of message `id`, from the cache or the network.
    Downloaded {
        chat: String,
        id: i64,
        bytes: Vec<u8>,
    },
    /// The sound of sticker message `id`, or why it could not be fetched.
    StickerSound {
        id: i64,
        sound: Result<Vec<u8>, String>,
    },
    /// The file of message `id` could not be fetched. `gone` means the
    /// server no longer has it.
    DownloadFailed {
        chat: String,
        id: i64,
        reason: String,
        gone: bool,
    },
    /// The archive had nothing older, so the phone was asked. Older messages
    /// arrive as an `older` History page if it has them.
    AskedPhone {
        chat: String,
    },
    /// Profile pictures by address. Empty bytes mean the picture is gone.
    Pictures(Vec<(String, Vec<u8>)>),
    /// A profile the user opened, for [`Request::OpenProfile`]. It comes
    /// again when a lookup or a block changes it.
    Profile(ProfileCard),
    /// A full-size picture, for [`Request::FullPicture`]. Empty bytes mean
    /// there is none; show the small one.
    FullPicture {
        jid: String,
        bytes: Vec<u8>,
    },
    /// Group details, at startup and when WhatsApp sends them.
    /// `creator_name` names the creator.
    GroupInfo {
        chat: String,
        info: sup_core::GroupInfo,
        creator_name: String,
    },
    /// A group's invite link, for [`Request::InviteLink`]. `None` when
    /// WhatsApp did not give one.
    InviteLink {
        chat: String,
        link: Option<String>,
    },
    /// A download stopped at the user's request.
    DownloadCancelled {
        chat: String,
        id: i64,
    },
    /// A download the user asked for is taking long.
    DownloadSlow {
        chat: String,
        id: i64,
    },
    /// Statistics from the local archive, for [`Request::Stats`].
    Stats(Box<StatsReport>),
    /// What Sup keeps on disk, for [`Request::StorageReport`] and after
    /// each cleanup.
    Storage(storage::Report),
    /// Files a cleanup removed, by message. Their rows go back to waiting
    /// for a tap.
    MediaRemoved(Vec<i64>),
    /// A cleanup finished: files removed or merged and bytes freed.
    Cleaned {
        files: u64,
        bytes: u64,
    },
    /// A media cache move made progress, finished or failed.
    CacheMove(storage::MoveState),
    /// An older archive is being converted before chats can load.
    /// `percent` is how far the search index rebuild got, when the
    /// running step measures it; `done` ends it. Sent only when the
    /// conversion takes longer than [`Config::upgrade_quiet`].
    Upgrading {
        percent: Option<u32>,
        done: bool,
    },
    /// The first history sync after linking. `chats` counts the
    /// conversations received so far; `done` ends it.
    Syncing {
        chats: usize,
        percent: Option<u32>,
        done: bool,
    },
    /// A person in an open one-to-one chat came online or went offline.
    /// `last_seen` is in Unix milliseconds, when they share it.
    Presence {
        jid: String,
        online: bool,
        last_seen: Option<i64>,
    },
    /// `sender`, named `name`, is typing, recording or stopped in `chat`.
    Typing {
        chat: String,
        sender: String,
        name: String,
        activity: Activity,
    },
    Status(Status),
    Error(String),
    /// The account's databases did not open. The engine stopped without
    /// connecting or changing any file. `advice` says what the user can
    /// do; `folder` is the account folder.
    StoreFailed {
        reason: String,
        advice: String,
        folder: PathBuf,
    },
    /// The account's local data was deleted, as the user asked after
    /// unlinking. The engine stopped.
    Erased,
    /// This account's name, about, privacy settings and blocked people, as
    /// the Account and Privacy sections show them.
    Account(account::Card),
}

/// A sender's new display name.
#[derive(Clone, Debug, PartialEq)]
pub struct Rename {
    pub jid: String,
    pub name: String,
    /// The name is only a phone number or placeholder. Apply it where the
    /// sender has no name yet, so a name carried by a message stays.
    pub weak: bool,
}

/// Messages loaded around a jump target, and the most a jump may load.
const JUMP_MARGIN: usize = 20;
const JUMP_CAP: usize = 3000;
/// The most photos, videos and documents the details panel lists.
const SHARED_CAP: usize = 1500;

/// An archive upgrade shorter than this shows nothing, so a quick one
/// does not flash a banner.
pub const UPGRADE_QUIET: Duration = Duration::from_millis(400);

/// Open the account's databases. An upgrade of an older archive runs on a
/// helper thread while this one passes its progress on, at most one
/// update per whole percent, once it has run for [`Config::upgrade_quiet`].
fn open_store(config: &Config, publish: &impl Fn(Update)) -> sup_store::Result<AccountStore> {
    let (tx, rx) = std::sync::mpsc::channel::<sup_store::Upgrade>();
    let (root, account, protector) = (
        config.root.clone(),
        config.account.clone(),
        config.protector.clone(),
    );
    let opening = std::thread::Builder::new()
        .name("sup-open".into())
        .spawn(move || {
            AccountStore::open_with(&root, &account, protector.as_ref(), &mut |u| {
                let _ = tx.send(u);
            })
        })
        .expect("open thread");
    let started = Instant::now();
    let mut latest: Option<sup_store::Upgrade> = None;
    let mut shown: Option<Option<u32>> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(u) => latest = Some(u),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            // The open finished and dropped its sender.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Some(u) = latest
            && started.elapsed() >= config.upgrade_quiet
            && shown != Some(u.percent)
        {
            shown = Some(u.percent);
            publish(Update::Upgrading {
                percent: u.percent,
                done: false,
            });
        }
    }
    if shown.is_some() {
        publish(Update::Upgrading {
            percent: Some(100),
            done: true,
        });
    }
    opening
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Messages per page, unless [`Config::page`] says otherwise.
pub const PAGE: usize = 200;

pub struct Engine {
    tx: Option<mpsc::Sender<Request>>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(
        config: Config,
        connector: Arc<dyn Connector>,
        publish: impl Fn(Update) + Send + 'static,
    ) -> Self {
        // Boxed, so the engine compiles once. With a type per caller, every
        // test and every closure would compile all of it again.
        Self::spawn(config, connector, Box::new(ask::tap(publish)))
    }

    fn spawn(
        config: Config,
        connector: Arc<dyn Connector>,
        publish: Box<dyn Fn(Update) + Send>,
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
                    match open_store(&config, &publish) {
                        Ok(store) => {
                            store.media.set_budget(config.media_budget);
                            if let Some(probe) = config.space_probe.clone() {
                                store.media.set_space_probe(move |p| probe(p));
                            }
                            Worker::new(config, store, connector, publish).run(rx).await
                        }
                        // Nothing connects and nothing in the folder
                        // changes. The user decides what to do.
                        Err(e) => publish(Update::StoreFailed {
                            reason: e.to_string(),
                            advice: e.advice().into(),
                            folder: config.root.join("accounts").join(&config.account),
                        }),
                    }
                });
            })
            .expect("engine thread");
        Self {
            tx: Some(tx),
            thread: Some(thread),
        }
    }

    /// Queue a request. Returns false when the queue is full or the engine
    /// stopped.
    pub fn request(&self, request: Request) -> bool {
        self.tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(request).is_ok())
    }

    /// A handle for the MCP host. `None` once the engine stopped.
    pub fn remote(&self) -> Option<ask::Remote> {
        self.tx.as_ref().map(ask::Remote::new)
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            // Closing the sole sender drains pending saves even when the
            // queue has no room for a shutdown request.
            drop(self.tx.take());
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
    /// Files still streaming into the cache before their first send.
    preparing: HashSet<i64>,
    /// Uploads the user paused. Saved under [`PAUSED_KEY`].
    paused: HashSet<i64>,
    /// Files sent and not yet acknowledged: remote ID to archive ID, for
    /// progress.
    uploading: std::collections::HashMap<String, i64>,
    /// Large files that finished streaming into the cache, or failed.
    copies: (
        mpsc::UnboundedSender<Copied>,
        mpsc::UnboundedReceiver<Copied>,
    ),
    last_send: Option<Instant>,
    connected_at: Option<Instant>,
    short_sessions: std::collections::VecDeque<Instant>,
    pending_reads: std::collections::BTreeSet<String>,
    read_due: Option<Instant>,
    /// Played receipts waiting for the next batch: chat, message ID and
    /// author.
    pending_played: Vec<(String, String, String)>,
    /// The message the info panel shows, so its receipts update live.
    info_open: Option<i64>,
    locked: bool,
    /// Downloads waiting for a free slot, explicit ones first.
    queued: VecDeque<Job>,
    /// Downloads the connection is working on.
    active: Vec<Job>,
    /// Messages whose download failed. Prefetch skips them.
    failed: HashSet<i64>,
    /// Addresses waiting for a picture lookup, next first.
    pictures: VecDeque<String>,
    /// The address whose lookup the connection is working on.
    picture_busy: Option<String>,
    /// The next lookup waits until then.
    picture_due: Option<Instant>,
    /// Addresses already served or queued this session.
    picture_seen: HashSet<String>,
    /// Profile lookups waiting their turn, next first.
    lookups: VecDeque<profiles::Lookup>,
    /// The lookup the connection is working on.
    lookup_busy: Option<profiles::Lookup>,
    /// The next lookup waits until then.
    lookup_due: Option<Instant>,
    /// Lookups already answered or queued this session.
    lookup_seen: HashSet<profiles::Lookup>,
    /// The profile on screen, so a lookup's answer updates it.
    profile_open: Option<String>,
    /// Invite links WhatsApp gave this session.
    invites: std::collections::HashMap<String, String>,
    /// Downloads the user cancelled while they were on the way, by chat
    /// and remote ID.
    cancelled: HashSet<(String, String)>,
    /// Chats whose older history was asked of the phone, with the oldest
    /// stored message the UI had and when the request went out.
    older_asks: std::collections::HashMap<String, (i64, Instant)>,
    /// A pin can refer to a message in a later history chunk.
    pending_pins: std::collections::HashMap<String, std::collections::HashMap<String, i64>>,
    /// The full history was asked of the phone this session.
    resynced: bool,
    /// Presence, typing and receipt switches and their pacing.
    presence: presence::Presence,
    /// Link previews: one fetch at a time. The composer's link waits at
    /// the front; received links queue behind it. Answers are kept per
    /// URL for the session.
    preview_busy: bool,
    preview_queue: VecDeque<String>,
    preview_cache: std::collections::HashMap<String, Option<sup_core::rich::LinkPreview>>,
    preview_done: (
        mpsc::UnboundedSender<PreviewDone>,
        mpsc::UnboundedReceiver<PreviewDone>,
    ),
    /// Auto-download rules and the budget, from saved state.
    rules: storage::Rules,
    /// The last metered check and when it ran.
    metered_at: Option<(Instant, bool)>,
    /// When the next slow or timeout check is due.
    transfer_due: Option<Instant>,
    /// A cache move in progress.
    mover: Option<Mover>,
    /// Our votes on their way, so a failure can take them back.
    votes: polls::Votes,
    /// Favorite sticker sync pacing and downloads.
    stickers: stickers::Sync,
    state: state::Sync,
    /// Account, privacy and blocklist requests and their pacing.
    account: account::Sync,
    meaning: meaning::Control,
}

/// Whether WhatsApp knows message `m`: not a send still waiting or refused.
fn synced(m: &StoredMessage) -> bool {
    !m.remote_id.is_empty()
        && !(m.from_me && matches!(m.delivery, Delivery::Pending | Delivery::Failed))
}

/// A media cache copy running on a blocking thread.
struct Mover {
    target: PathBuf,
    folder: PathBuf,
    writes: u64,
    attempts: u32,
    rx: mpsc::UnboundedReceiver<MoveMsg>,
}

enum MoveMsg {
    Progress(u64, u64),
    Done(Result<(), String>),
}

async fn next_move(mover: &mut Option<Mover>) -> Option<MoveMsg> {
    match mover {
        Some(m) => m.rx.recv().await,
        None => std::future::pending().await,
    }
}

/// One file to download.
#[derive(Clone, Debug)]
struct Job {
    id: i64,
    chat: String,
    remote_id: String,
    handle: String,
    /// The author in a group, for a re-upload request.
    sender: String,
    mine: bool,
    keep: bool,
    /// The user asked for it, as opposed to prefetch.
    explicit: bool,
    /// When the connection started on it.
    started: Option<Instant>,
    /// When its last bytes arrived. Slow and timed-out downloads count
    /// from here, so a large file that keeps moving never times out.
    moved: Option<Instant>,
    /// Reported slow already.
    slow: bool,
    /// The declared size and kind, for the cache writer.
    size: u64,
    kind: &'static str,
    /// The file streams into the cache; the adapter answers with empty
    /// bytes.
    streamed: bool,
    /// Set when the user cancels: the cache writer refuses more bytes, so
    /// the transfer stops.
    stop: Arc<std::sync::atomic::AtomicBool>,
}

/// Why a file could not go into the cache, in words for the user.
fn stored_reason(e: &sup_store::StoreError) -> String {
    match e {
        sup_store::StoreError::DiskFull { .. } => {
            "Not enough disk space to keep this file. Free some space or lower the cache budget in Settings".into()
        }
        sup_store::StoreError::Incomplete => "The file did not store whole. Try again".into(),
        e => e.to_string(),
    }
}

/// A download's way into the encrypted media cache. See
/// [`sup_store::CacheWriter`].
struct CacheSink {
    writer: sup_store::CacheWriter,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl std::io::Write for CacheSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(std::io::Error::other("The download was cancelled"));
        }
        self.writer.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl sup_protocol::SinkWriter for CacheSink {
    fn restart(&mut self) -> std::io::Result<()> {
        self.writer.restart().map_err(std::io::Error::other)
    }

    fn finish(self: Box<Self>) -> Result<(), String> {
        self.writer
            .finish()
            .map(|_| ())
            .map_err(|e| stored_reason(&e))
    }
}

/// Free space where a moved cache would go. The store's probe covers only
/// its own volume, so this asks the cache through a temporary path.
fn sup_platform_free(folder: &std::path::Path) -> Option<u64> {
    sup_store::media::free_space_at(folder)
}

async fn next_event(link: &mut Option<Link>) -> Option<Event> {
    match link {
        Some(l) => l.events.recv().await,
        None => std::future::pending().await,
    }
}

/// Move `due` to `at` unless it is already later.
fn later(due: &mut Option<Instant>, at: Instant) {
    if due.is_none_or(|d| d < at) {
        *due = Some(at);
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
        let states = store.archive.states().unwrap_or_default();
        let rules = storage::Rules::load(&states);
        let paused: HashSet<i64> = states
            .iter()
            .find(|(k, _)| k == PAUSED_KEY)
            .map(|(_, v)| v.split(',').filter_map(|id| id.parse().ok()).collect())
            .unwrap_or_default();
        // Our own address never counts as a recipient of our messages.
        if let Some(account) = store
            .session
            .get("account")
            .ok()
            .flatten()
            .and_then(|a| String::from_utf8(a).ok())
        {
            store.archive.set_account(&account);
        }
        if let Some(budget) = rules.budget {
            store.media.set_budget(budget);
        }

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
            preparing: HashSet::new(),
            paused,
            uploading: Default::default(),
            copies: mpsc::unbounded_channel(),
            last_send: None,
            connected_at: None,
            short_sessions: Default::default(),
            pending_reads: Default::default(),
            read_due: None,
            pending_played: vec![],
            info_open: None,
            locked,
            queued: VecDeque::new(),
            active: vec![],
            failed: HashSet::new(),
            pictures: VecDeque::new(),
            picture_busy: None,
            picture_due: None,
            picture_seen: HashSet::new(),
            lookups: VecDeque::new(),
            lookup_busy: None,
            lookup_due: None,
            lookup_seen: HashSet::new(),
            profile_open: None,
            invites: Default::default(),
            cancelled: HashSet::new(),
            older_asks: Default::default(),
            pending_pins: Default::default(),
            resynced: false,
            presence: Default::default(),
            preview_busy: false,
            preview_queue: VecDeque::new(),
            preview_cache: Default::default(),
            preview_done: mpsc::unbounded_channel(),
            rules,
            metered_at: None,
            transfer_due: None,
            mover: None,
            votes: Default::default(),
            stickers: Default::default(),
            state: Default::default(),
            account: Default::default(),
            meaning: Default::default(),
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
        while self.online
            && self.mover.is_none()
            && self.active.len() < self.config.downloads.max(1)
        {
            let Some(mut job) = self.queued.pop_front() else {
                break;
            };
            job.started = Some(Instant::now());
            job.moved = None;
            job.slow = false;
            job.streamed = true;
            let command = Command::Download {
                chat: job.chat.clone(),
                id: job.remote_id.clone(),
                handle: job.handle.clone(),
                sender: job.sender.clone(),
                mine: job.mine,
                // Only a click asks the phone to upload an expired file.
                recover: job.explicit,
                sink: Some(self.sink(&job)),
            };
            self.active.push(job);
            self.plan_transfers();
            let Some(link) = &self.link else { return };
            if link.commands.send(command).await.is_err() {
                self.dropped();
                return;
            }
        }
    }

    /// Where a download streams: the encrypted media cache, under a
    /// temporary name until the whole file passed its checks.
    fn sink(&self, job: &Job) -> sup_protocol::Sink {
        let cache = self.store.media.clone();
        let clock = self.config.clock.clone();
        let (chat, id) = (job.chat.clone(), job.remote_id.clone());
        let (size, keep, kind, stop) = (job.size, job.keep, job.kind, job.stop.clone());
        sup_protocol::Sink::new(move || {
            let writer = cache
                .writer(&chat, &id, size, keep, clock(), kind)
                .map_err(|e| std::io::Error::other(stored_reason(&e)))?;
            Ok(Box::new(CacheSink {
                writer,
                stop: stop.clone(),
            }))
        })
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
        // GIFs play in their bubbles, so they draw from the cache too.
        let visual = matches!(info.kind, MediaKind::Photo | MediaKind::Sticker) || info.gif;
        // A kept still stands in for a video or document. The rules below
        // decide whether the file itself downloads.
        let still = !explicit && self.send_still(&m, info);
        if !explicit {
            // A cached photo, sticker or GIF is drawn from the cache whatever
            // the rules say. Other cached files wait for a tap.
            if visual {
                if let Some(Some(bytes)) =
                    self.report(self.store.media.get(&m.chat, &m.remote_id, self.now()))
                {
                    (self.publish)(Update::Downloaded {
                        chat: m.chat,
                        id,
                        bytes,
                    });
                    return true;
                }
            } else if self
                .report(self.store.media.contains(&m.chat, &m.remote_id))
                .unwrap_or(false)
            {
                // A cached video or PDF without a still goes to the UI once,
                // so it can make one. Later starts use the kept still.
                if !still
                    && wants_still(info)
                    && info.size <= STILL_SOURCE_MAX
                    && let Some(Some(bytes)) =
                        self.report(self.store.media.get(&m.chat, &m.remote_id, self.now()))
                {
                    (self.publish)(Update::Downloaded {
                        chat: m.chat,
                        id,
                        bytes,
                    });
                }
                return true;
            }
            if !self.auto_allowed(info.kind, &m.chat) {
                return false;
            }
            let cap = match info.kind {
                MediaKind::Video | MediaKind::Document => self.config.prefetch_max_large,
                _ => self.config.prefetch_max,
            };
            // Offline prefetches wait in the queue for the next connect.
            if info.size > cap || self.failed.contains(&id) || info.handle.is_empty() {
                return false;
            }
        } else {
            if let Some(Some(bytes)) =
                self.report(self.store.media.get(&m.chat, &m.remote_id, self.now()))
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
            if info.handle.is_empty() {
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
        }
        self.failed.remove(&id);
        let job = Job {
            id,
            chat: m.chat,
            remote_id: m.remote_id,
            handle: info.handle.clone(),
            sender: m.sender,
            mine: m.from_me,
            keep,
            explicit,
            started: None,
            moved: None,
            slow: false,
            size: info.size,
            kind: storage::kind_name(info.kind),
            streamed: false,
            stop: Default::default(),
        };
        if explicit {
            self.queued.push_front(job);
        } else {
            self.queued.push_back(job);
        }
        self.pump().await;
        true
    }

    /// Send the still kept for a video or document. Returns true when the
    /// UI already tried to make one: an empty still means it could not.
    fn send_still(&self, m: &StoredMessage, info: &MediaInfo) -> bool {
        if !matches!(info.kind, MediaKind::Video | MediaKind::Document) {
            return false;
        }
        match self.report(self.store.archive.still(m.id)) {
            Some(Some(jpeg)) => {
                if !jpeg.is_empty() {
                    (self.publish)(Update::Still { id: m.id, jpeg });
                }
                true
            }
            _ => false,
        }
    }

    /// Queue lookups for missing or old pictures.
    /// Whether the rules let a file of `kind` in `chat` download now.
    fn auto_allowed(&mut self, kind: MediaKind, chat: &str) -> bool {
        if self.rules.excluded.contains(chat) {
            return false;
        }
        let rule = self.rules.rule(storage::group(kind));
        match rule {
            storage::Auto::Always => true,
            storage::Auto::Never => false,
            storage::Auto::WifiOnly => !self.metered(),
        }
    }

    /// Whether the connection is metered, checked at most every 30 s.
    fn metered(&mut self) -> bool {
        if let Some((at, value)) = self.metered_at
            && at.elapsed() < METERED_FRESH
        {
            return value;
        }
        let value = (self.config.metered)();
        self.metered_at = Some((Instant::now(), value));
        value
    }

    /// When the next running download turns slow or times out.
    fn plan_transfers(&mut self) {
        let (slow, timeout) = (self.config.slow_after, self.config.download_timeout);
        self.transfer_due = self
            .active
            .iter()
            .filter_map(|j| {
                let started = j.moved.or(j.started)?;
                Some(if j.explicit && !j.slow {
                    started + slow.min(timeout)
                } else {
                    started + timeout
                })
            })
            .min();
    }

    /// Report slow downloads and fail the ones past the timeout.
    async fn check_transfers(&mut self) {
        let now = Instant::now();
        let (slow, timeout) = (self.config.slow_after, self.config.download_timeout);
        let mut expired = vec![];
        for job in &mut self.active {
            let Some(started) = job.moved.or(job.started) else {
                continue;
            };
            let ran = now.duration_since(started);
            if ran >= timeout {
                expired.push(job.id);
            } else if ran >= slow && job.explicit && !job.slow {
                job.slow = true;
                (self.publish)(Update::DownloadSlow {
                    chat: job.chat.clone(),
                    id: job.id,
                });
            }
        }
        for id in expired {
            if let Some(i) = self.active.iter().position(|j| j.id == id) {
                let job = self.active.remove(i);
                self.failed.insert(id);
                (self.publish)(Update::DownloadFailed {
                    chat: job.chat,
                    id,
                    reason: "The download timed out. Check the connection and try again".into(),
                    gone: false,
                });
            }
        }
        self.plan_transfers();
        self.pump().await;
    }

    /// Home page statistics: the archive's counts and the media cache.
    fn stats(&self, offset_ms: i64) {
        let Some(archive) = self.report(self.store.archive.stats(
            sup_protocol::now_ms(),
            offset_ms,
            5,
        )) else {
            return;
        };
        let cache = self.report(self.store.media.usage()).unwrap_or_default();
        (self.publish)(Update::Stats(Box::new(StatsReport {
            archive,
            files: cache.items,
            file_bytes: cache.bytes,
        })));
    }

    /// What Sup keeps on disk. Files cached before kinds were stored get
    /// theirs from the archive, a few hundred per report.
    fn storage_report(&self) {
        let media = &self.store.media;
        if let Some(untyped) = self.report(media.untyped(500)) {
            for (chat, remote_id) in untyped {
                let kind = self
                    .report(self.store.archive.find(&chat, &remote_id))
                    .flatten()
                    .and_then(|m| m.media.map(|i| storage::kind_name(i.kind)))
                    .unwrap_or("other");
                self.report(media.set_kind(&chat, &remote_id, kind));
            }
        }
        let names: std::collections::HashMap<String, String> = self
            .report(self.store.archive.chats())
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.jid, c.name))
            .collect();
        let chats = self
            .report(media.chat_usage())
            .unwrap_or_default()
            .into_iter()
            .map(|usage| storage::ChatReport {
                name: names.get(&usage.chat).cloned().unwrap_or_default(),
                chat: usage.chat.clone(),
                usage,
            })
            .collect();
        (self.publish)(Update::Storage(storage::Report {
            archive_bytes: storage::file_bytes(&self.store.archive_path()),
            cache: self.report(media.usage()).unwrap_or_default(),
            cache_file_bytes: storage::file_bytes(media.path()),
            budget: media.budget(),
            cache_path: media.path().display().to_string(),
            free: media.free_space(),
            chats,
            corrupt: media.corrupt_reads(),
        }));
    }

    /// Tell the UI which messages lost their files, then report.
    fn cleaned(&mut self, cleanup: sup_store::media::Cleanup) {
        let ids: Vec<i64> = cleanup
            .removed
            .iter()
            .filter_map(|c| {
                self.report(self.store.archive.find(&c.chat, &c.remote_id))
                    .flatten()
                    .map(|m| m.id)
            })
            .collect();
        for id in &ids {
            self.failed.remove(id);
        }
        if !ids.is_empty() {
            (self.publish)(Update::MediaRemoved(ids));
        }
        (self.publish)(Update::Cleaned {
            files: cleanup.files.max(cleanup.removed.len() as u64),
            bytes: cleanup.bytes,
        });
        self.storage_report();
    }

    /// Files of our messages still waiting to send must stay.
    fn pending_file(&self, chat: &str, remote_id: &str) -> bool {
        self.store
            .archive
            .find(chat, remote_id)
            .ok()
            .flatten()
            .is_some_and(|m| m.from_me && m.delivery == Delivery::Pending)
    }

    fn delete_media(&mut self, selection: &sup_store::media::Selection<'_>) {
        let result = self
            .store
            .media
            .delete_where(selection, &|chat, id| self.pending_file(chat, id));
        if let Some(cleanup) = self.report(result) {
            self.cleaned(cleanup);
        }
    }

    /// Start copying the cache into `folder`. Downloads pause until the
    /// copy finishes; the cache keeps serving reads.
    fn move_cache(&mut self, folder: PathBuf) {
        let fail = |this: &Self, why: &str| {
            (this.publish)(Update::CacheMove(storage::MoveState::Failed(why.into())))
        };
        if self.mover.is_some() {
            return fail(self, "The cache is already moving");
        }
        let target = folder.join(sup_store::media::FILE_NAME);
        if target == self.store.media.path() {
            return (self.publish)(Update::CacheMove(storage::MoveState::Done(
                target.display().to_string(),
            )));
        }
        if target.exists() {
            return fail(self, "That folder already has a Sup cache. Pick another");
        }
        let need = storage::file_bytes(self.store.media.path());
        if sup_platform_free(&folder).is_some_and(|free| free < need + sup_store::media::RESERVE) {
            return fail(self, "That drive does not have enough free space");
        }
        self.start_copy(folder, target, 1);
    }

    fn start_copy(&mut self, folder: PathBuf, target: PathBuf, attempts: u32) {
        if self.report(self.store.media.checkpoint()).is_none() {
            (self.publish)(Update::CacheMove(storage::MoveState::Failed(
                "The cache could not be prepared for the move".into(),
            )));
            return;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let from = self.store.media.path().to_path_buf();
        let to = target.clone();
        tokio::task::spawn_blocking(move || {
            let mut last = Instant::now() - Duration::from_secs(1);
            let result = sup_store::media::copy_file(&from, &to, |done, total| {
                // A few updates a second are plenty.
                if done == total || last.elapsed() >= Duration::from_millis(100) {
                    last = Instant::now();
                    let _ = tx.send(MoveMsg::Progress(done, total));
                }
            });
            let _ = tx.send(MoveMsg::Done(result.map_err(|e| e.to_string())));
        });
        self.mover = Some(Mover {
            target,
            folder,
            writes: self.store.media.writes(),
            attempts,
            rx,
        });
    }

    /// A message from the cache copy.
    async fn moved(&mut self, msg: Option<MoveMsg>) {
        let Some(msg) = msg else {
            self.mover = None;
            return;
        };
        match msg {
            MoveMsg::Progress(done, total) => {
                (self.publish)(Update::CacheMove(storage::MoveState::Copying {
                    done,
                    total,
                }))
            }
            MoveMsg::Done(result) => {
                let Some(m) = self.mover.take() else { return };
                if let Err(e) = result {
                    (self.publish)(Update::CacheMove(storage::MoveState::Failed(format!(
                        "The cache could not be copied: {e}"
                    ))));
                    self.pump().await;
                    return;
                }
                // Files arrived during the copy: copy again.
                if self.store.media.writes() != m.writes {
                    let _ = std::fs::remove_file(&m.target);
                    if m.attempts < 3 {
                        self.start_copy(m.folder, m.target, m.attempts + 1);
                    } else {
                        (self.publish)(Update::CacheMove(storage::MoveState::Failed(
                            "Files kept arriving during the move. Try again later".into(),
                        )));
                        self.pump().await;
                    }
                    return;
                }
                let opened = sup_store::MediaCache::open(
                    &m.target,
                    self.store.media_key(),
                    self.store.media.budget(),
                );
                match opened {
                    Ok(cache) => {
                        let old = std::mem::replace(&mut self.store.media, Arc::new(cache));
                        let old_path = old.path().to_path_buf();
                        drop(old);
                        for suffix in ["", "-wal", "-shm"] {
                            let mut p = old_path.as_os_str().to_owned();
                            p.push(suffix);
                            let _ = std::fs::remove_file(PathBuf::from(p));
                        }
                        let folder = m.folder.display().to_string();
                        let default = self.store.default_media_path() == m.target;
                        self.report(self.store.archive.set_state(
                            sup_store::media::DIR_STATE,
                            (!default).then_some(folder.as_str()),
                        ));
                        (self.publish)(Update::CacheMove(storage::MoveState::Done(
                            m.target.display().to_string(),
                        )));
                        self.storage_report();
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&m.target);
                        (self.publish)(Update::CacheMove(storage::MoveState::Failed(format!(
                            "The moved cache could not be opened: {e}"
                        ))));
                    }
                }
                self.pump().await;
            }
        }
    }

    async fn want_pictures(&mut self, jids: Vec<String>) {
        let now = self.now();
        let mut fresh = vec![];
        for jid in jids {
            if jid.is_empty() || !self.picture_seen.insert(jid.clone()) {
                continue;
            }
            let stored = self.report(self.store.archive.picture(&jid)).flatten();
            if stored.is_some_and(|p| now - p.checked < self.config.picture_refresh) {
                continue;
            }
            fresh.push(jid);
        }
        for jid in fresh.into_iter().rev() {
            self.pictures.push_front(jid);
        }
        // Dropped lookups may be asked for again later.
        while self.pictures.len() > PICTURE_QUEUE {
            if let Some(jid) = self.pictures.pop_back() {
                self.picture_seen.remove(&jid);
            }
        }
        self.pump_pictures().await;
    }

    /// Start the next picture lookup when its turn has come.
    async fn pump_pictures(&mut self) {
        if !self.online || self.picture_busy.is_some() {
            return;
        }
        if self.picture_due.is_some_and(|t| t > Instant::now()) {
            return;
        }
        self.picture_due = None;
        let Some(jid) = self.pictures.pop_front() else {
            return;
        };
        let known = self
            .report(self.store.archive.picture(&jid))
            .flatten()
            .filter(|p| p.bytes.is_some())
            .map(|p| p.id);
        self.picture_busy = Some(jid.clone());
        let Some(link) = &self.link else { return };
        if link
            .commands
            .send(Command::Picture {
                jid,
                known,
                full: false,
            })
            .await
            .is_err()
        {
            self.dropped();
        }
    }

    /// WhatsApp answered a picture lookup.
    fn picture(&mut self, jid: String, picture: sup_protocol::Picture) {
        use sup_protocol::Picture;
        if self.picture_busy.as_ref() == Some(&jid) {
            self.picture_busy = None;
        }
        let now = self.now();
        let archive = &self.store.archive;
        let mut gap = self.config.picture_gap;
        match picture {
            Picture::Found { id, bytes } => {
                self.report(archive.set_picture(&jid, &id, Some(&bytes), now));
                (self.publish)(Update::Pictures(vec![(jid, bytes)]));
            }
            Picture::Unchanged => {
                self.report(archive.picture_checked(&jid, now));
            }
            Picture::Absent => {
                let had = self
                    .report(archive.picture(&jid))
                    .flatten()
                    .is_some_and(|p| p.bytes.is_some());
                self.report(archive.set_picture(&jid, "", None, now));
                if had {
                    (self.publish)(Update::Pictures(vec![(jid, vec![])]));
                }
            }
            // Asked again on a later visit.
            Picture::Failed => {
                self.picture_seen.remove(&jid);
            }
            Picture::Slow { wait } => {
                gap = wait.unwrap_or_default().max(PICTURE_PAUSE);
                self.pictures.push_front(jid);
                self.slow_down(gap);
            }
        }
        later(&mut self.picture_due, Instant::now() + gap);
    }

    fn publish_chats(&self) {
        if let Some(chats) = self.report(self.store.archive.chats()) {
            (self.publish)(Update::Chats(chats));
        }
    }

    /// Restore pins outside the first page without loading the intervening history.
    fn publish_page(&self, chat: &str) {
        let archive = &self.store.archive;
        if let Some(messages) = self.report(archive.messages(chat, None, self.config.page)) {
            let mut pins = self
                .report(archive.pinned_messages(chat))
                .unwrap_or_default();
            pins.retain(|p| !messages.iter().any(|m| m.id == p.id));
            (self.publish)(Update::History {
                chat: chat.into(),
                messages,
                older: false,
            });
            for pin in pins {
                (self.publish)(Update::Changed(pin));
            }
        }
    }

    /// Cached chats and saved UI state go out before any network work.
    fn publish_cache(&self) {
        let archive = &self.store.archive;
        let states = self.report(archive.states());
        if let Some(states) = &states {
            (self.publish)(Update::State(states.clone()));
        }
        for &id in &self.paused {
            (self.publish)(Update::SendPaused { id, paused: true });
        }
        if let Some(pictures) = self.report(archive.pictures())
            && !pictures.is_empty()
        {
            (self.publish)(Update::Pictures(pictures));
        }
        let Some(chats) = self.report(archive.chats()) else {
            return;
        };
        // The list shows first: the open chat's page, then each other
        // chat's newest message. Pages for the top of the list follow, and
        // the rest load when the UI opens them.
        let selected = states
            .iter()
            .flatten()
            .find(|(k, _)| k == "selected")
            .map(|(_, v)| v.clone())
            .filter(|jid| chats.iter().any(|c| c.jid == *jid));
        if let Some(jid) = &selected {
            self.publish_page(jid);
        }
        let previews: Vec<StoredMessage> = chats
            .iter()
            .filter(|c| Some(&c.jid) != selected.as_ref())
            .filter_map(|c| self.report(archive.messages(&c.jid, None, 1)))
            .flatten()
            .collect();
        if !previews.is_empty() {
            (self.publish)(Update::Previews(previews));
        }
        (self.publish)(Update::Chats(chats.clone()));
        let paged = chats
            .iter()
            .filter(|c| Some(&c.jid) != selected.as_ref())
            .take(self.config.startup_pages.saturating_sub(1));
        for chat in paged {
            self.publish_page(&chat.jid);
        }
        for chat in &chats {
            if chat.is_group
                && let Some(members) = self.members(&chat.jid)
                && !members.is_empty()
            {
                (self.publish)(Update::Members {
                    chat: chat.jid.clone(),
                    members,
                });
            }
            if chat.is_group {
                self.publish_group_info(&chat.jid);
            }
        }
        // The previews read a page from every chat; those stay on disk.
        self.report(self.store.shrink_memory());
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Request>) {
        self.sweep();
        self.load_switches();
        self.merge_twins(false);
        self.publish_cache();
        // Message menus need the favorites before the sticker tab opens.
        self.publish_library();
        self.publish_lists(None);
        self.publish_quick_replies();
        // A blocked chat has no composer.
        self.publish_account();
        self.meaning_resume();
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
                self.prime_polls();
            }
            tokio::select! {
                request = rx.recv() => match request {
                    None | Some(Request::Shutdown) => break,
                    Some(Request::EraseLocal) if self.online => (self.publish)(Update::Error(
                        "Unlink this PC before deleting its history".into(),
                    )),
                    Some(Request::EraseLocal) if self.mover.is_some() => (self.publish)(Update::Error(
                        "Wait for the media cache to finish moving".into(),
                    )),
                    Some(Request::EraseLocal) => return self.erase(),
                    Some(r) => self.request(r).await,
                },
                event = next_event(&mut self.link) => match event {
                    Some(e) => self.event(e).await,
                    None => self.dropped(),
                },
                _ = wait_until(self.reconnect_at), if self.link.is_none() => {}
                _ = wait_until(self.read_due), if self.read_due.is_some() => self.send_reads().await,
                _ = wait_until(self.picture_due), if self.picture_wait() => self.pump_pictures().await,
                _ = wait_until(self.lookup_due), if self.lookup_wait() => self.pump_lookups().await,
                _ = wait_until(self.presence.due), if self.presence_wait() => self.pump_presence().await,
                _ = wait_until(self.presence.typing_due), if self.typing_wait() => self.pump_typing().await,
                _ = wait_until(self.presence.online_due), if self.online_wait() => self.pump_online().await,
                _ = wait_until(self.transfer_due), if self.transfer_due.is_some() => self.check_transfers().await,
                _ = wait_until(self.stickers.due), if self.sticker_wait() => self.pump_stickers().await,
                _ = wait_until(self.state.due), if self.state_wait() => self.pump_state().await,
                _ = wait_until(self.account.due), if self.account_wait() => self.pump_account().await,
                msg = next_move(&mut self.mover) => self.moved(msg).await,
                Some((id, result)) = self.copies.1.recv() => self.copied(id, result).await,
                Some((run, out)) = self.meaning.out.1.recv() => self.meaning_out(run, out),
                _ = sweep.tick() => self.sweep(),
                Some((url, preview)) = self.preview_done.1.recv() => {
                    self.preview_busy = false;
                    if self.preview_cache.len() >= PREVIEW_CACHE {
                        self.preview_cache.clear();
                    }
                    self.preview_cache.insert(url.clone(), preview.clone());
                    (self.publish)(Update::Preview { url, preview });
                    self.next_preview();
                }
            }
            self.meaning_poke();
        }
    }

    /// Delete this account's local data and stop, as the user asked. Every
    /// connection closes first: the link, the archive, the session and the
    /// media cache.
    fn erase(mut self) {
        let chats = self.report(self.store.archive.chats()).unwrap_or_default();
        self.link = None;
        self.meaning_erase();
        let dir = self.store.dir.clone();
        let media = self.store.media.path().to_path_buf();
        let Self { store, publish, .. } = self;
        drop(store);
        match sup_store::erase_account(&dir, &media) {
            Ok(()) => {
                for c in chats {
                    publish(Update::ChatRemoved { chat: c.jid });
                }
                publish(Update::Erased);
            }
            Err(e) => publish(Update::Error(format!(
                "Could not delete everything: {e}. Close Sup and delete {} yourself",
                dir.display()
            ))),
        }
    }

    fn dropped(&mut self) {
        self.link = None;
        self.online = false;
        self.votes_lost();
        self.account_dropped();
        // Downloads in flight start again after the next connect.
        for mut job in self.active.drain(..).rev() {
            job.started = None;
            self.queued.push_front(job);
        }
        self.transfer_due = None;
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

    /// A group's members. Groups often list this account by its LID; that
    /// entry takes the account's phone-number address, so the UI knows it
    /// is "You" and never marks it as unsaved.
    fn members(&self, chat: &str) -> Option<Vec<Member>> {
        let mut members = self.report(self.store.archive.members(chat))?;
        let account = self
            .report(self.store.session.get("account"))
            .flatten()
            .and_then(|a| String::from_utf8(a).ok())
            .filter(|a| !a.is_empty());
        if let (Some(account), Some(names)) = (account, self.report(self.store.archive.names())) {
            for m in &mut members {
                if m.jid != account && names.pn(&m.jid) == Some(account.as_str()) {
                    m.jid = account.clone();
                    m.saved = true;
                }
            }
        }
        Some(members)
    }

    /// Merge direct chats kept under both forms of one person. `live` sends
    /// the UI the changes; at startup the cache publish covers them.
    fn merge_twins(&self, live: bool) {
        let Some(pairs) = self.report(self.store.archive.merge_twin_chats()) else {
            return;
        };
        for (lid, pn) in &pairs {
            self.report(self.store.media.rename_chat(lid, pn));
            if live {
                (self.publish)(Update::ChatRemoved { chat: lid.clone() });
                if let Some(messages) =
                    self.report(self.store.archive.messages(pn, None, self.config.page))
                {
                    (self.publish)(Update::History {
                        chat: pn.clone(),
                        messages,
                        older: false,
                    });
                }
            }
        }
        if live && !pairs.is_empty() {
            self.publish_chats();
        }
    }

    /// A lookup waits only for its turn.
    fn picture_wait(&self) -> bool {
        self.online
            && self.picture_due.is_some()
            && self.picture_busy.is_none()
            && !self.pictures.is_empty()
    }

    /// Ask the phone for messages older than stored message `before`.
    /// Never for a chat whose history the phone finished sending. At most
    /// one request per chat every [`OLDER_GAP`]. Returns true when it went out.
    async fn ask_phone_for_older(&mut self, chat: &str, before: i64) -> bool {
        // The phone already said it holds nothing older.
        let complete = self
            .report(self.store.session.get(&history_end_key(chat)))
            .flatten()
            .is_some();
        if complete
            || !self.online
            || self
                .older_asks
                .get(chat)
                .is_some_and(|(_, at)| at.elapsed() < OLDER_GAP)
        {
            return false;
        }
        let Some(Some(oldest)) = self.report(self.store.archive.get(before)) else {
            return false;
        };
        let Some(link) = &self.link else { return false };
        let sent = link
            .commands
            .send(Command::FetchOlder {
                chat: chat.to_owned(),
                oldest_id: oldest.remote_id,
                oldest_from_me: oldest.from_me,
                oldest_ts: oldest.ts,
                count: OLDER_COUNT,
            })
            .await
            .is_ok();
        if sent {
            self.older_asks
                .insert(chat.to_owned(), (before, Instant::now()));
        }
        sent
    }

    /// Send read receipts collected for each chat.
    async fn send_reads(&mut self) {
        self.read_due = None;
        let chats = std::mem::take(&mut self.pending_reads);
        for chat in chats {
            let Some(unseen) = self.report(self.store.archive.mark_read(&chat)) else {
                continue;
            };
            // With receipts off the chat is read here and nowhere else.
            let send = self.online && self.receipts_on() && !unseen.is_empty();
            if let (true, Some(link)) = (send, &self.link) {
                let ids = unseen
                    .into_iter()
                    .map(|m| (m.remote_id, m.sender))
                    .collect();
                let _ = link.commands.send(Command::Read { chat, ids }).await;
            }
        }
        self.send_played().await;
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
                remote_id: m.remote_id,
            });
        }
    }

    /// Serve queued previews from the cache, then start the next fetch.
    fn next_preview(&mut self) {
        while !self.preview_busy {
            let Some(url) = self.preview_queue.pop_front() else {
                return;
            };
            if let Some(known) = self.preview_cache.get(&url) {
                (self.publish)(Update::Preview {
                    url,
                    preview: known.clone(),
                });
                continue;
            }
            self.fetch_preview(url);
        }
    }

    /// Start a preview fetch off the engine's thread. Only `https` links
    /// to public hosts load; see [`preview::allowed`].
    fn fetch_preview(&mut self, url: String) {
        if !preview::allowed(&url) {
            self.preview_cache.insert(url.clone(), None);
            (self.publish)(Update::Preview { url, preview: None });
            return;
        }
        self.preview_busy = true;
        let fetch = self.config.preview.clone();
        let done = self.preview_done.0.clone();
        tokio::task::spawn_blocking(move || {
            let preview = fetch(&url);
            let _ = done.send((url, preview));
        });
    }

    /// The people a text mentions: each `@123` that names a member of the
    /// chat, or the other person in a direct chat.
    fn mentions(&self, chat: &str, text: &str) -> Vec<String> {
        let tokens = sup_protocol::mention_tokens(text);
        if tokens.is_empty() {
            return vec![];
        }
        let mut known: Vec<String> = if sup_protocol::is_group(chat) {
            self.report(self.store.archive.members(chat))
                .unwrap_or_default()
                .into_iter()
                .map(|m| m.jid)
                .collect()
        } else {
            vec![chat.to_owned()]
        };
        known.dedup();
        tokens
            .into_iter()
            .filter_map(|t| {
                known
                    .iter()
                    .find(|j| sup_protocol::user_part(j) == t)
                    .cloned()
            })
            .collect()
    }

    /// The link preview an edit to `text` carries, as WhatsApp Web keeps
    /// it: the old one while its link stays in the text, else one this PC
    /// already loaded for the first link. A caption carries none.
    fn edit_preview(&self, m: &StoredMessage, text: &str) -> Option<sup_core::rich::LinkPreview> {
        if m.media.is_some() {
            return None;
        }
        if let Some(sup_core::Rich::Link(p)) = &m.extra.rich
            && !p.url.is_empty()
            && text.contains(&p.url)
        {
            return Some(p.clone());
        }
        let url = preview::first_link(text)?;
        self.preview_cache.get(&url).cloned().flatten()
    }

    /// Queue copies of messages in each chat, in order, with the forward
    /// label. Sends go through the usual queue, so they are paced.
    async fn forward(&mut self, ids: Vec<i64>, to: Vec<String>) {
        let sources: Vec<StoredMessage> = ids
            .iter()
            .filter_map(|id| self.report(self.store.archive.get(*id)).flatten())
            .collect();
        let mut results = vec![];
        let mut queued = vec![];
        for chat in to.into_iter().take(MAX_FORWARD) {
            let mut count = 0;
            let mut failure = None;
            for m in &sources {
                match self.forward_copy(&chat, m) {
                    Ok(copy) => {
                        count += 1;
                        queued.push(copy);
                    }
                    Err(reason) => failure = Some(reason),
                }
            }
            results.push((chat, failure.filter(|_| count == 0).map_or(Ok(count), Err)));
        }
        (self.publish)(Update::Forwarded(results));
        for m in &queued {
            self.send(m).await;
        }
    }

    fn forward_copy(&mut self, chat: &str, m: &StoredMessage) -> Result<StoredMessage, String> {
        if !forwardable(m) {
            return Err("This message cannot be forwarded".into());
        }
        let group = sup_protocol::is_group(chat);
        self.report(self.store.archive.upsert_chat(chat, "", group));
        let id = new_message_id();
        let now = self.now();
        let mut media = m.media.clone();
        if let Some(info) = media.as_mut() {
            let bytes = self
                .report(self.store.media.get(&m.chat, &m.remote_id, now))
                .flatten();
            if info.handle.is_empty() && bytes.is_none() {
                return Err("A file is not on this PC".into());
            }
            if let Some(bytes) = bytes {
                self.report(self.store.media.put(chat, &id, &bytes, true, now))
                    .ok_or("A file could not be copied")?;
            }
        }
        let extra = sup_core::Extra {
            rich: m
                .extra
                .rich
                .clone()
                .filter(|r| matches!(r, sup_core::Rich::Link(_)) || forwards_as_content(r)),
            forward: m.extra.forward.next(),
            header: None,
        };
        let stored = self.report(self.store.archive.insert(&NewMessage {
            chat,
            remote_id: &id,
            sender_name: sup_core::YOU,
            from_me: true,
            text: &m.text,
            ts: now,
            delivery: Delivery::Pending,
            media: media.as_ref(),
            extra: Some(&extra),
            ..Default::default()
        }));
        match stored {
            Some(Inserted::New(copy)) => {
                (self.publish)(Update::Message(copy.clone()));
                Ok(copy)
            }
            _ => Err("The copy could not be stored".into()),
        }
    }

    async fn send(&mut self, m: &StoredMessage) {
        self.send_as(m, true).await;
    }

    /// Send a queued message. `count` adds an attempt toward
    /// [`MAX_ATTEMPTS`]; a resumed upload does not.
    async fn send_as(&mut self, m: &StoredMessage, count: bool) {
        if !self.online
            || self.link.is_none()
            || self.preparing.contains(&m.id)
            || self.paused.contains(&m.id)
        {
            return;
        }
        // Pace sends so a long queue does not burst.
        if let Some(last) = self.last_send {
            let wait = self.config.send_gap.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        let attempts = if count {
            self.report(self.store.archive.count_attempt(m.id))
                .unwrap_or(0)
        } else {
            0
        };
        if attempts > MAX_ATTEMPTS {
            self.advance(&m.remote_id, Delivery::Failed);
            return;
        }
        let created = m.extra.rich.clone().filter(polls::created);
        // The timer the message was stored with, so a retry sends the same.
        let expiration = m.expires_at.map_or(0, |at| {
            ((at - m.ts) / 1000).clamp(0, u32::MAX as i64) as u32
        });
        let command = match (&m.media, created) {
            (Some(media), _) => {
                // A forwarded file still on WhatsApp's servers goes again
                // by its handle, without an upload. A large file streams
                // from the cache.
                let size = if media.handle.is_empty() {
                    self.report(self.store.media.size_of(&m.chat, &m.remote_id))
                        .flatten()
                } else {
                    None
                };
                let mut source = None;
                let bytes = if !media.handle.is_empty() {
                    Some(Vec::new())
                } else if let Some(len) = size.filter(|&l| l > STREAM_SEND_BYTES) {
                    let (media, chat, id) = (
                        self.store.media.clone(),
                        m.chat.clone(),
                        m.remote_id.clone(),
                    );
                    source = Some(sup_protocol::Source::new(len, move || {
                        let now = sup_protocol::now_ms();
                        match media.reader(&chat, &id, now) {
                            Ok(Some(r)) => Ok(Box::new(r) as Box<dyn std::io::Read + Send>),
                            Ok(None) => Err(std::io::ErrorKind::NotFound.into()),
                            Err(e) => Err(std::io::Error::other(e.to_string())),
                        }
                    }));
                    Some(Vec::new())
                } else {
                    self.report(self.store.media.get(&m.chat, &m.remote_id, self.now()))
                        .flatten()
                };
                let Some(bytes) = bytes else {
                    self.advance(&m.remote_id, Delivery::Failed);
                    (self.publish)(Update::Error(
                        "The file for this message is missing, so it cannot be sent".into(),
                    ));
                    return;
                };
                if media.handle.is_empty() {
                    self.uploading.insert(m.remote_id.clone(), m.id);
                }
                Command::SendMedia {
                    id: m.remote_id.clone(),
                    to: m.chat.clone(),
                    media: media.clone(),
                    bytes,
                    source,
                    caption: m.text.clone(),
                    quote: m.quote.clone(),
                    mentions: self.mentions(&m.chat, &m.text),
                    forward: forward_score(m.extra.forward),
                    expiration,
                }
            }
            (None, Some(rich)) => {
                // A poll's or an event's secret went in with it, so a retry
                // sends the same one.
                let secret = self
                    .report(self.store.archive.poll_key(&m.chat, &m.remote_id))
                    .flatten()
                    .map(|k| k.secret)
                    .unwrap_or_default();
                Command::SendRich {
                    id: m.remote_id.clone(),
                    to: m.chat.clone(),
                    rich,
                    quote: m.quote.clone(),
                    secret,
                    forward: forward_score(m.extra.forward),
                    expiration,
                }
            }
            (None, None) => Command::Send {
                id: m.remote_id.clone(),
                to: m.chat.clone(),
                text: m.text.clone(),
                quote: m.quote.clone(),
                mentions: self.mentions(&m.chat, &m.text),
                forward: forward_score(m.extra.forward),
                preview: match &m.extra.rich {
                    Some(sup_core::Rich::Link(p)) => Some(p.clone()),
                    _ => None,
                },
                expiration,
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
            .filter(|m| {
                !self.held.contains(&m.id)
                    && !self.preparing.contains(&m.id)
                    && !self.paused.contains(&m.id)
            })
            .collect();
        for m in &ready {
            self.send(m).await;
        }
    }

    /// Store a history page in one transaction, then send the UI only the
    /// newest page of each chat it touched. A first sync can bring tens of
    /// thousands of messages; older ones load when the user scrolls.
    fn history(&mut self, mut messages: Vec<Incoming>) {
        use std::collections::{BTreeMap, HashMap};
        // One chat per person, as for live messages.
        let mut seen: HashMap<String, String> = HashMap::new();
        for m in messages
            .iter_mut()
            .filter(|m| !sup_protocol::is_group(&m.chat))
        {
            let chat = seen
                .entry(m.chat.clone())
                .or_insert_with(|| {
                    self.store
                        .archive
                        .existing_chat(&m.chat)
                        .unwrap_or_else(|_| m.chat.clone())
                })
                .clone();
            m.chat = chat;
        }
        let archive = &self.store.archive;
        let mut chats: BTreeMap<String, String> = BTreeMap::new();
        // Push names carried by the messages, newest last.
        let mut pushed: HashMap<&str, &str> = HashMap::new();
        for m in &messages {
            let group = sup_protocol::is_group(&m.chat);
            let entry = chats.entry(m.chat.clone()).or_default();
            if entry.is_empty() && !group {
                *entry = m.chat_name.clone();
            }
            if !m.from_me && !m.sender_name.trim().is_empty() {
                pushed.insert(&m.sender, &m.sender_name);
            }
        }
        for (jid, name) in &chats {
            self.report(archive.upsert_chat(jid, name, sup_protocol::is_group(jid)));
        }
        let pushed: Vec<(String, String)> = pushed
            .into_iter()
            .map(|(j, n)| (j.to_owned(), n.to_owned()))
            .collect();
        self.learn_push_names(&pushed, false);
        // Rows keep the name the message carried. Display names resolve
        // when read, so later contacts and aliases apply to old rows too.
        let rows: Vec<NewMessage> = messages
            .iter()
            .map(|m| NewMessage {
                chat: &m.chat,
                remote_id: &m.id,
                sender: &m.sender,
                sender_name: &m.sender_name,
                from_me: m.from_me,
                text: &m.text,
                ts: m.ts,
                delivery: Delivery::None,
                quote: m.quote.as_deref(),
                expires_at: m.expires_at,
                view_once: m.view_once,
                media: m.media.as_ref(),
                extra: Some(&m.extra),
            })
            .collect();
        let added = self.report(archive.insert_many(&rows)).unwrap_or(0);
        // The newest timer each chat's page reports, set once per chat.
        let mut newest: HashMap<&str, &Incoming> = HashMap::new();
        for m in messages.iter().filter(|m| timer_of(m).is_some()) {
            let slot = newest.entry(m.chat.as_str()).or_insert(m);
            if m.ts >= slot.ts {
                *slot = m;
            }
        }
        let timers = newest.values().filter(|m| self.learn_timer(m)).count();
        for m in self
            .report(archive.backfill_media(&rows))
            .unwrap_or_default()
        {
            (self.publish)(Update::Changed(m));
        }
        // Even a page of duplicates completes a pending request.
        // Pages the phone sent on request go above what the UI shows.
        for jid in chats.keys() {
            if let Some((before, _)) = self.older_asks.remove(jid)
                && let Some(page) =
                    self.report(archive.messages(jid, Some(before), self.config.page))
            {
                (self.publish)(Update::History {
                    chat: jid.clone(),
                    messages: page,
                    older: true,
                });
            }
        }
        if added == 0 {
            if timers > 0 {
                self.publish_chats();
            }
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
        if !self.pending_pins.is_empty() {
            for m in &messages {
                self.apply_pending_pin(m);
            }
        }
        self.publish_chats();
    }

    fn apply_pending_pin(&mut self, m: &Incoming) {
        let Some(pins) = self.pending_pins.get_mut(&m.chat) else {
            return;
        };
        let Some(ts) = pins.remove(&m.id) else { return };
        if pins.is_empty() {
            self.pending_pins.remove(&m.chat);
        }
        if let Some(Some(stored)) =
            self.report(self.store.archive.pin_message(&m.chat, &m.id, true, ts))
        {
            (self.publish)(Update::Changed(stored));
        }
    }

    fn store_incoming(&self, m: &Incoming) -> Option<StoredMessage> {
        let archive = &self.store.archive;
        let group = sup_protocol::is_group(&m.chat);
        // One chat per person: a message to the other form of a known
        // person goes to the chat already kept.
        let chat = if group {
            m.chat.clone()
        } else {
            self.report(archive.existing_chat(&m.chat))
                .unwrap_or_else(|| m.chat.clone())
        };
        let m = &Incoming { chat, ..m.clone() };
        let chat_name = if group { "" } else { m.chat_name.as_str() };
        self.report(archive.upsert_chat(&m.chat, chat_name, group));
        let stored = self.report(archive.insert(&NewMessage {
            chat: &m.chat,
            remote_id: &m.id,
            sender: &m.sender,
            sender_name: &m.sender_name,
            from_me: m.from_me,
            text: &m.text,
            ts: m.ts,
            delivery: Delivery::None,
            quote: m.quote.as_deref(),
            expires_at: m.expires_at,
            view_once: m.view_once,
            media: m.media.as_ref(),
            extra: Some(&m.extra),
        }));
        match stored {
            Some(Inserted::New(stored)) => {
                if self.learn_timer(m) {
                    self.publish_chats();
                }
                Some(stored)
            }
            _ => None,
        }
    }

    /// Keep the chat's disappearing-message timer that a stored message
    /// reports: a timer notice sets it, and a timed message shows it is
    /// on. A message without a timer says nothing, since older clients
    /// leave it out. Returns whether the timer changed.
    fn learn_timer(&self, m: &Incoming) -> bool {
        let Some(seconds) = timer_of(m) else {
            return false;
        };
        self.report(self.store.archive.set_timer(&m.chat, seconds, m.ts))
            .unwrap_or(false)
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
                self.store.archive.set_account(&account);
                self.online = true;
                self.connected_at = Some(Instant::now());
                (self.publish)(Update::Status(Status::Online {
                    account,
                    name: name.clone(),
                }));
                // A lookup lost with the last connection runs again.
                if let Some(jid) = self.picture_busy.take() {
                    self.pictures.push_front(jid);
                }
                if let Some(lookup) = self.lookup_busy.take() {
                    self.lookups.push_front(lookup);
                }
                self.flush().await;
                self.send_played().await;
                self.pump().await;
                self.pump_pictures().await;
                self.pump_lookups().await;
                self.presence_connected().await;
                self.stickers_online();
                self.state_online();
                self.account_online(&name).await;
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
                // The protocol's own session is dead. The next start
                // clears it and links from scratch. History stays.
                if let Err(e) = sup_store::mark_unlinked(&self.store.dir) {
                    (self.publish)(Update::Error(format!("Could not note the unlink: {e}")));
                }
                self.link = None;
                self.online = false;
                self.reconnect_at = None;
                self.meaning_logged_out();
                (self.publish)(Update::Status(Status::LoggedOut));
            }
            Event::Message(m) => {
                let pushed = !m.from_me
                    && !m.sender_name.trim().is_empty()
                    && self
                        .report(self.store.archive.names())
                        .is_some_and(|n| n.push(&m.sender) != Some(m.sender_name.trim()));
                // A chat known only from synced state, such as an archived
                // one, appears now. The list goes first, so the UI knows
                // its state before the message lands.
                let hidden = self
                    .report(self.store.archive.chat_hidden(&m.chat))
                    .unwrap_or(false);
                if let Some(stored) = self.store_incoming(&m) {
                    if hidden {
                        self.publish_chats();
                    }
                    (self.publish)(Update::Message(stored));
                    self.apply_pending_pin(&m);
                }
                if pushed {
                    self.learn_push_names(&[(m.sender.clone(), m.sender_name.clone())], true);
                }
            }
            Event::Aliases(pairs) => {
                let Some(before) = self.report(self.store.archive.names()) else {
                    return;
                };
                if let Some(changed) = self.report(self.store.archive.add_aliases(&pairs))
                    && !changed.is_empty()
                {
                    let jids = changed.into_iter().flat_map(|(l, p)| [l, p]).collect();
                    self.renamed(&before, jids, true);
                    self.merge_twins(true);
                }
            }
            Event::PushNames(list) => {
                let pairs: Vec<(String, String)> =
                    list.into_iter().map(|c| (c.jid, c.name)).collect();
                self.learn_push_names(&pairs, true);
            }
            Event::ChatState {
                chat: raw,
                change,
                ts,
            } => {
                let Some(chat) = self.report(self.store.archive.existing_chat(&raw)) else {
                    return;
                };
                if !self.remote_state_applies(&chat, &change, ts) {
                    return;
                }
                self.change_chat(&chat, change, ts, true);
                // Changes Sup sends name the chat the way the phone does.
                if !sup_protocol::is_group(&chat) {
                    self.report(self.store.archive.set_state_jid(&chat, &raw));
                }
                self.publish_chats();
            }
            Event::Starred { chat, id, starred } => {
                let Some(chat) = self.report(self.store.archive.existing_chat(&chat)) else {
                    return;
                };
                if let Some(Some(m)) =
                    self.report(self.store.archive.set_starred(&chat, &id, starred))
                {
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::DeletedForMe { chat, id } => {
                let archive = &self.store.archive;
                let Some(chat) = self.report(archive.existing_chat(&chat)) else {
                    return;
                };
                if let Some(Some(m)) = self.report(archive.find(&chat, &id))
                    && self.report(archive.delete_local(m.id)).flatten().is_some()
                {
                    self.forget_media(&chat, &m.remote_id);
                    (self.publish)(Update::Removed {
                        chat,
                        id: m.id,
                        remote_id: m.remote_id,
                    });
                }
            }
            Event::HdCopy { of, message } => {
                let chat = self
                    .report(self.store.archive.existing_chat(&message.chat))
                    .unwrap_or_else(|| message.chat.clone());
                let standard = self.report(self.store.archive.find(&chat, &of)).flatten();
                match (standard, message.media.as_ref()) {
                    (Some(m), Some(media)) if !m.deleted => {
                        // The standard file goes, so the HD one is fetched
                        // under the same rules.
                        self.forget_media(&chat, &m.remote_id);
                        if let Some(Some(upgraded)) =
                            self.report(self.store.archive.upgrade_media(m.id, media))
                        {
                            (self.publish)(Update::Changed(upgraded));
                        }
                    }
                    (Some(_), _) => {}
                    (None, _) => Box::pin(self.event(Event::Message(message))).await,
                }
            }
            Event::HistoryComplete { chat } => {
                let Some(chat) = self.report(self.store.archive.existing_chat(&chat)) else {
                    return;
                };
                self.report(self.store.session.set(&history_end_key(&chat), b"1"));
                // A request still waiting gets its answer now.
                if self.older_asks.remove(&chat).is_some() {
                    (self.publish)(Update::History {
                        chat,
                        messages: Vec::new(),
                        older: true,
                    });
                }
            }
            Event::NoOlderMessages { chat } => {
                if self.older_asks.remove(&chat).is_some() {
                    (self.publish)(Update::History {
                        chat,
                        messages: Vec::new(),
                        older: true,
                    });
                }
            }
            Event::History { messages, .. } => self.history(messages),
            Event::Picture {
                jid,
                picture,
                full: false,
            } => {
                self.picture(jid, picture);
                self.pump_pictures().await;
            }
            Event::Picture {
                jid,
                picture,
                full: true,
            } => {
                self.full_picture(jid, picture);
                self.pump_lookups().await;
            }
            Event::Profile { jid, profile } => {
                self.profile_answer(jid, profile);
                self.pump_lookups().await;
            }
            Event::InviteLink { group, link } => {
                self.invite_answer(group, link);
                self.pump_lookups().await;
            }
            Event::BlockChanged { jid, blocked, ok } => {
                self.block_changed(jid.clone(), blocked, ok);
                self.account_block_changed(&jid, blocked, ok).await;
            }
            e @ (Event::Account(_)
            | Event::AccountSet { .. }
            | Event::AccountChanged(_)
            | Event::Privacy(_)
            | Event::PrivacySet { .. }
            | Event::PrivacyChanged(_)
            | Event::Blocklist(_)
            | Event::BlocklistChanged { .. }) => self.account_event(e).await,
            Event::GroupInfo { jid, info } => {
                self.report(self.store.archive.set_group_info(&jid, &info));
                self.publish_group_info(&jid);
            }
            Event::Contacts(contacts) => {
                let Some(before) = self.report(self.store.archive.names()) else {
                    return;
                };
                for c in &contacts {
                    self.report(self.store.archive.upsert_contact(&c.jid, &c.name));
                }
                let jids = contacts.into_iter().map(|c| c.jid).collect();
                self.renamed(&before, jids, true);
            }
            Event::Group { jid, name, members } => {
                self.report(self.store.archive.upsert_chat(&jid, &name, true));
                self.report(self.store.archive.set_members(&jid, &members));
                if let Some(members) = self.members(&jid) {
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
            Event::Downloaded { chat, id, bytes }
                if stickers::sticker_download(&chat, &id).is_some() =>
            {
                let hash = stickers::sticker_download(&chat, &id).unwrap_or_default();
                self.sticker_file(hash, Some(bytes)).await;
            }
            Event::DownloadFailed { chat, id, .. }
                if stickers::sticker_download(&chat, &id).is_some() =>
            {
                let hash = stickers::sticker_download(&chat, &id).unwrap_or_default();
                self.sticker_file(hash, None).await;
            }
            Event::Downloaded { chat, id, bytes }
                if stickers::sound_download(&chat, &id).is_some() =>
            {
                let id = stickers::sound_download(&chat, &id).unwrap_or_default();
                (self.publish)(Update::StickerSound {
                    id,
                    sound: Ok(bytes),
                });
            }
            Event::DownloadFailed {
                chat, id, reason, ..
            } if stickers::sound_download(&chat, &id).is_some() => {
                let id = stickers::sound_download(&chat, &id).unwrap_or_default();
                (self.publish)(Update::StickerSound {
                    id,
                    sound: Err(reason),
                });
            }
            Event::StickerFavorite {
                hash,
                media,
                favorite,
                ts,
            } => self.sticker_event(hash, media, favorite, ts).await,
            Event::StickerFavoriteSent { hash, ok } => self.sticker_sent(hash, ok).await,
            Event::StateSent { tag, ok } => self.state_sent(tag, ok).await,
            Event::List {
                id,
                name,
                color,
                kind,
                predefined,
                list_type,
                order,
                deleted,
                ts,
            } => self.list_event(
                id, name, color, kind, predefined, list_type, order, deleted, ts,
            ),
            Event::ListChat { id, chat, on, ts } => self.list_chat_event(id, chat, on, ts),
            Event::Favorites { chats, ts } => self.favorites_event(chats, ts),
            Event::QuickReply { reply, ts } => self.quick_reply_event(reply, ts),
            Event::RecentStickerRemoved { hash, until } => self.recent_removed_event(hash, until),
            Event::ContactRemoved(jid) => self.contact_removed(jid),
            Event::Business => self.found_business(),
            Event::Downloaded { chat, id, .. } | Event::DownloadFailed { chat, id, .. }
                if self.cancelled.remove(&(chat.clone(), id.clone())) =>
            {
                self.take_active(&chat, &id);
                self.pump().await;
            }
            Event::PollVote {
                chat,
                id,
                voter,
                options,
                ts,
            } => {
                if let Some(Some(m)) = self.report(
                    self.store
                        .archive
                        .set_vote(&chat, &id, &voter, &options, ts),
                ) {
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::EventResponse {
                chat,
                id,
                responder,
                response,
                ts,
            } => {
                let answer = [response.code().to_owned()];
                if let Some(Some(m)) = self.report(
                    self.store
                        .archive
                        .set_vote(&chat, &id, &responder, &answer, ts),
                ) {
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::Timer { chat, seconds, ts } => {
                let Some(chat) = self.report(self.store.archive.existing_chat(&chat)) else {
                    return;
                };
                if self
                    .report(self.store.archive.set_timer(&chat, seconds, ts))
                    .unwrap_or(false)
                {
                    self.publish_chats();
                }
            }
            Event::Pinned {
                chat,
                id,
                pinned,
                ts,
            } => {
                if let Some(pins) = self.pending_pins.get_mut(&chat) {
                    pins.remove(&id);
                }
                let archive = &self.store.archive;
                if let Some(Some(m)) = self.report(archive.pin_message(&chat, &id, pinned, ts)) {
                    (self.publish)(Update::Changed(m));
                } else if pinned && matches!(self.report(archive.find(&chat, &id)), Some(None)) {
                    self.pending_pins.entry(chat).or_default().insert(id, ts);
                }
            }
            Event::Presence {
                jid,
                online,
                last_seen,
            } => self.presence_event(jid, online, last_seen),
            Event::Typing {
                chat,
                sender,
                activity,
            } => self.typing_event(chat, sender, activity),
            Event::Syncing {
                chats,
                percent,
                done,
            } => (self.publish)(Update::Syncing {
                chats,
                percent,
                done,
            }),
            Event::DownloadProgress {
                chat,
                id,
                received,
                total,
            } => {
                let now = Instant::now();
                // Bytes moved: the slow and timeout clocks start again.
                let job = self
                    .active
                    .iter_mut()
                    .find(|j| j.chat == chat && j.remote_id == id)
                    .map(|job| {
                        job.moved = Some(now);
                        job.slow = false;
                        job.id
                    });
                if let Some(message) = job {
                    (self.publish)(Update::DownloadProgress {
                        chat,
                        id: message,
                        received,
                        total,
                    });
                    self.plan_transfers();
                }
            }
            Event::Downloaded { chat, id, bytes } => {
                let job = self.take_active(&chat, &id);
                // A download that timed out has no job left, and its late
                // file streamed into the cache like any other.
                let streamed = job.as_ref().map_or(bytes.is_empty(), |j| j.streamed);
                let message = self.report(self.store.archive.find(&chat, &id)).flatten();
                // The message may have been deleted while its file was on the way.
                if let Some(m) = message.filter(|m| !m.deleted && m.media.is_some()) {
                    let keep = job.as_ref().is_some_and(|j| j.keep);
                    let now = self.now();
                    let kind = m
                        .media
                        .as_ref()
                        .map(|i| storage::kind_name(i.kind))
                        .unwrap_or("");
                    let mut bytes = bytes;
                    let stored = if bytes.is_empty() && streamed {
                        // The file streamed into the cache. Reading it back
                        // checks its size and hash; a damaged copy is
                        // dropped there.
                        if keep {
                            self.report(self.store.media.keep(&chat, &id));
                        }
                        match self.report(self.store.media.get(&chat, &id, now)) {
                            Some(Some(file)) => {
                                bytes = file;
                                Ok(())
                            }
                            _ => Err("The file was damaged on the way. Try again".to_string()),
                        }
                    } else if bytes.is_empty() {
                        Err("The file arrived empty. Try again".to_string())
                    } else {
                        match self.store.media.put_as(&chat, &id, &bytes, keep, now, kind) {
                            Ok(_) => Ok(()),
                            Err(sup_store::StoreError::DiskFull { .. }) => Err(
                                "Not enough disk space to keep this file. Free some space or lower the cache budget in Settings"
                                    .to_string(),
                            ),
                            Err(e) => {
                                (self.publish)(Update::Error(e.to_string()));
                                Ok(())
                            }
                        }
                    };
                    match stored {
                        Ok(()) => {
                            self.failed.remove(&m.id);
                            (self.publish)(Update::Downloaded {
                                chat,
                                id: m.id,
                                bytes,
                            });
                        }
                        Err(reason) => {
                            self.failed.insert(m.id);
                            (self.publish)(Update::DownloadFailed {
                                chat,
                                id: m.id,
                                reason,
                                gone: false,
                            });
                        }
                    }
                } else if streamed {
                    // Deleted on the way: its streamed file goes too.
                    self.report(self.store.media.remove(&chat, &id));
                }
                self.plan_transfers();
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
                // The archive names the reaction when it is read.
                let ts = self.now();
                if let Some(Some(m)) = self.report(self.store.archive.set_reaction(
                    &chat,
                    &id,
                    &sender,
                    &sender_name,
                    &emoji,
                    ts,
                )) {
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::Edited { chat, id, text } => {
                if let Some(Some(m)) = self.report(self.store.archive.edit(&chat, &id, &text)) {
                    (self.publish)(Update::Changed(m));
                }
            }
            Event::Ack { id } if self.vote_sent(&id) => {}
            Event::SendFailed { id, .. } if self.vote_failed(&id) => {}
            Event::PollKeys(keys) => {
                self.report(self.store.archive.set_poll_keys(&keys));
            }
            Event::Ack { id } => {
                self.uploading.remove(&id);
                self.advance(&id, Delivery::Sent)
            }
            Event::UploadProgress { id, sent, total } => {
                if let Some(&id) = self.uploading.get(&id) {
                    (self.publish)(Update::UploadProgress { id, sent, total });
                }
            }
            Event::Receipt {
                id,
                from,
                status,
                ts,
                ..
            } => self.receipt(&id, &from, status, ts),
            Event::Played { chat, ids } => self.played_elsewhere(&chat, &ids),
            Event::ReadElsewhere { chat, ids, ts } => self.read_elsewhere(&chat, &ids, ts),
            Event::SendFailed { id, .. } => {
                // A paused upload failing is the pause itself.
                match self.uploading.remove(&id) {
                    Some(m) if self.paused.contains(&m) => {}
                    _ => self.advance(&id, Delivery::Failed),
                }
            }
        }
    }

    /// Store push names and tell the UI about senders they rename.
    /// `publish` also refreshes the chat list.
    fn learn_push_names(&self, pairs: &[(String, String)], publish: bool) {
        if pairs.is_empty() {
            return;
        }
        let Some(before) = self.report(self.store.archive.names()) else {
            return;
        };
        if let Some(changed) = self.report(self.store.archive.set_push_names(pairs))
            && !changed.is_empty()
        {
            self.renamed(&before, changed, publish);
        }
    }

    /// Compare display names before and after a change to contacts, push
    /// names or aliases, and publish what changed: renamed senders, the
    /// member lists that show them and the chat list. Rows are never
    /// rewritten; names resolve when read.
    fn renamed(&self, before: &Names, jids: Vec<String>, chats: bool) {
        let archive = &self.store.archive;
        let Some(after) = self.report(archive.names()) else {
            return;
        };
        let mut all: std::collections::BTreeSet<String> = jids.into_iter().collect();
        let others: Vec<String> = all
            .iter()
            .filter_map(|j| after.counterpart(j).map(str::to_owned))
            .collect();
        all.extend(others);
        let renames: Vec<Rename> = all
            .iter()
            .filter_map(|jid| {
                let name = after.person(jid, "");
                (name != before.person(jid, "")).then(|| Rename {
                    jid: jid.clone(),
                    weak: after.book(jid).or(after.push(jid)).is_none(),
                    name,
                })
            })
            .collect();
        if renames.is_empty() {
            return;
        }
        (self.publish)(Update::Renamed(renames));
        let members: Vec<String> = all.into_iter().collect();
        for chat in self
            .report(archive.groups_with(&members))
            .unwrap_or_default()
        {
            if let Some(members) = self.members(&chat) {
                (self.publish)(Update::Members { chat, members });
            }
        }
        if chats {
            self.publish_chats();
        }
    }

    /// Apply a chat change. `remote` changes came from another device;
    /// local ones come from the user. The caller queues those for other
    /// devices. Marking read also sends receipts for new messages only.
    fn change_chat(&mut self, chat: &str, change: ChatChange, ts: i64, remote: bool) {
        let archive = &self.store.archive;
        let group = sup_protocol::is_group(chat);
        let lasting = matches!(
            change,
            ChatChange::Archive(true) | ChatChange::Pin(true) | ChatChange::Read(false)
        ) || matches!(change, ChatChange::Mute(until) if until != 0);
        if remote && lasting {
            self.report(archive.ensure_chat(chat, group));
        }
        match change {
            ChatChange::Archive(on) => {
                self.report(archive.set_archived(chat, on));
            }
            ChatChange::Pin(on) => {
                self.report(archive.set_pinned(chat, if on { ts.max(1) } else { 0 }));
            }
            ChatChange::Mute(until) => {
                self.report(archive.set_muted(chat, until));
            }
            ChatChange::Read(false) => {
                self.report(archive.set_marked_unread(chat, true));
            }
            ChatChange::Unread(count) => {
                self.report(archive.raise_unread(chat, count));
            }
            // Another device read the chat and sent the receipts itself.
            ChatChange::Read(true) if remote => {
                self.report(archive.read_elsewhere(chat));
            }
            ChatChange::Read(true) => {
                self.report(archive.set_marked_unread(chat, false));
                self.pending_reads.insert(chat.to_owned());
                if self.read_due.is_none() {
                    self.read_due = Some(Instant::now() + self.config.read_delay);
                }
            }
            ChatChange::Clear { until } => {
                self.forget_chat_media(chat, until);
                let archive = &self.store.archive;
                if self.report(archive.clear_chat(chat, until)).unwrap_or(0) > 0 {
                    self.republish(chat);
                }
            }
            ChatChange::Delete { until } => {
                self.forget_chat_media(chat, until);
                match self.report(self.store.archive.delete_chat(chat, until)) {
                    Some(true) => (self.publish)(Update::ChatRemoved { chat: chat.into() }),
                    Some(false) => self.republish(chat),
                    None => {}
                }
            }
        }
    }

    /// Drop the files of a chat's media messages up to `until`.
    fn forget_chat_media(&mut self, chat: &str, until: Option<i64>) {
        for id in self
            .report(self.store.archive.media_ids(chat, until))
            .unwrap_or_default()
        {
            self.forget_media(chat, &id);
        }
    }

    /// A chat lost messages: the UI drops what it holds and takes the
    /// newest page again.
    fn republish(&self, chat: &str) {
        (self.publish)(Update::Cleared { chat: chat.into() });
        self.publish_page(chat);
    }

    async fn command(&mut self, command: Command) {
        let Some(link) = &self.link else { return };
        if link.commands.send(command).await.is_err() {
            self.dropped();
        }
    }

    /// Store and queue a large file. The message shows at once; the file
    /// streams into the cache on another thread, then the send starts in
    /// [`Self::copied`].
    fn send_file(
        &mut self,
        chat: String,
        media: &mut MediaInfo,
        path: std::path::PathBuf,
        caption: String,
        quote: Option<String>,
    ) {
        let len = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => m.len(),
            _ => {
                return (self.publish)(Update::Error(
                    "The file could not be read, so it was not sent".into(),
                ));
            }
        };
        if len > MAX_SEND_BYTES {
            return (self.publish)(Update::Error(
                "Files over 2 GB cannot be sent on WhatsApp".into(),
            ));
        }
        if let Err(sup_store::StoreError::DiskFull { .. }) = self.store.media.check_space(len) {
            return (self.publish)(Update::Error(
                "Not enough disk space to send this file. Free some space and try again".into(),
            ));
        }
        self.sent_to(&chat);
        let group = sup_protocol::is_group(&chat);
        self.report(self.store.archive.upsert_chat(&chat, "", group));
        let id = new_message_id();
        media.handle.clear();
        media.size = len;
        let now = self.now();
        let Some(Inserted::New(m)) = self.report(self.store.archive.insert(&NewMessage {
            chat: &chat,
            remote_id: &id,
            sender_name: sup_core::YOU,
            from_me: true,
            text: &caption,
            ts: now,
            delivery: Delivery::Pending,
            quote: quote.as_deref(),
            media: Some(media),
            ..Default::default()
        })) else {
            return;
        };
        self.preparing.insert(m.id);
        (self.publish)(Update::Message(m.clone()));
        let cache = self.store.media.clone();
        let kind = storage::kind_name(media.kind).to_string();
        let done = self.copies.0.clone();
        let message = m.id;
        tokio::task::spawn_blocking(move || {
            let result = std::fs::File::open(&path)
                .map_err(|e| e.to_string())
                .and_then(|file| {
                    let reader = std::io::BufReader::with_capacity(1 << 20, file);
                    cache
                        .put_reader(&chat, &id, reader, len, true, now, &kind)
                        .map(|_| ())
                        .map_err(|e| match e {
                            sup_store::StoreError::DiskFull { .. } => {
                                "Not enough disk space to send this file. Free some space and try again".to_string()
                            }
                            e => e.to_string(),
                        })
                });
            let _ = done.send((message, result));
        });
    }

    /// A large file finished streaming into the cache: send it, or fail
    /// the message and say why.
    async fn copied(&mut self, id: i64, result: Result<(), String>) {
        self.preparing.remove(&id);
        let message = self.report(self.store.archive.get(id)).flatten();
        match (message, result) {
            (Some(m), Ok(())) if m.delivery == Delivery::Pending => self.send(&m).await,
            // Withdrawn while it was copying: the file goes too.
            (None, Ok(())) => {}
            (Some(m), Err(reason)) => {
                self.advance(&m.remote_id, Delivery::Failed);
                (self.publish)(Update::Error(reason));
            }
            _ => {}
        }
    }

    /// Stop an upload the user paused. It stays pending and waits.
    async fn pause_send(&mut self, id: i64) {
        let Some(Some(m)) = self.report(self.store.archive.get(id)) else {
            return;
        };
        if m.delivery != Delivery::Pending || m.media.is_none() {
            return;
        }
        if self.paused.insert(id) {
            self.save_paused();
        }
        (self.publish)(Update::SendPaused { id, paused: true });
        if self.uploading.contains_key(&m.remote_id)
            && let Some(link) = &self.link
        {
            let _ = link
                .commands
                .send(Command::PauseUpload {
                    id: m.remote_id.clone(),
                })
                .await;
        }
    }

    fn save_paused(&self) {
        let list = self
            .paused
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        self.report(
            self.store
                .archive
                .set_state(PAUSED_KEY, (!list.is_empty()).then_some(list.as_str())),
        );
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
            | Request::SendWithPreview { .. }
            | Request::Forward { .. }
            | Request::SendMedia { .. }
            | Request::SendFile { .. }
            | Request::React { .. }
            | Request::Vote { .. }
            | Request::SendRich { .. }
            | Request::Respond { .. }
            | Request::Edit { .. }
            | Request::Delete { everyone: true, .. }
                if self.refuse_locked() => {}
            Request::Vote { id, option } => self.vote(id, &option).await,
            Request::Respond { id, response } => self.respond(id, response).await,
            Request::SendRich { chat, rich, quote } => self.send_rich(chat, rich, quote).await,
            Request::AddressBook => {
                if let Some(book) = self.report(self.store.archive.address_book()) {
                    (self.publish)(Update::AddressBook(book));
                }
            }
            Request::SendWithPreview {
                chat,
                text,
                quote,
                preview,
            } => {
                let group = sup_protocol::is_group(&chat);
                self.report(self.store.archive.upsert_chat(&chat, "", group));
                let id = new_message_id();
                let extra = sup_core::Extra {
                    rich: Some(sup_core::Rich::Link(preview)),
                    ..Default::default()
                };
                let stored = self.report(self.store.archive.insert(&NewMessage {
                    chat: &chat,
                    remote_id: &id,
                    sender_name: sup_core::YOU,
                    from_me: true,
                    text: &text,
                    ts: self.now(),
                    delivery: Delivery::Pending,
                    quote: quote.as_deref(),
                    extra: Some(&extra),
                    ..Default::default()
                }));
                if let Some(Inserted::New(m)) = stored {
                    (self.publish)(Update::Message(m.clone()));
                    self.send(&m).await;
                }
            }
            Request::Forward { ids, to } => self.forward(ids, to).await,
            Request::FetchPreview(url) => {
                self.preview_queue.retain(|u| *u != url);
                self.preview_queue.push_front(url);
                self.next_preview();
            }
            Request::FetchPreviews(urls) => {
                for url in urls {
                    if !self.preview_queue.contains(&url)
                        && self.preview_queue.len() < PREVIEW_QUEUE
                    {
                        self.preview_queue.push_back(url);
                    }
                }
                self.next_preview();
            }
            Request::Send { chat, text, quote } => {
                self.sent_to(&chat);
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
                self.sent_to(&chat);
                let group = sup_protocol::is_group(&chat);
                self.report(self.store.archive.upsert_chat(&chat, "", group));
                let id = new_message_id();
                media.handle.clear();
                media.size = bytes.len() as u64;
                let now = self.now();
                // The file goes in first, so a crash never leaves a queued
                // message without its file.
                let kind = storage::kind_name(media.kind);
                match self.store.media.put_as(&chat, &id, &bytes, true, now, kind) {
                    Ok(_) => {}
                    Err(sup_store::StoreError::DiskFull { .. }) => {
                        (self.publish)(Update::Error(
                            "Not enough disk space to send this file. Free some space and try again"
                                .into(),
                        ));
                        return;
                    }
                    Err(e) => {
                        (self.publish)(Update::Error(e.to_string()));
                        return;
                    }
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
            Request::SendFile {
                chat,
                mut media,
                path,
                caption,
                quote,
            } => self.send_file(chat, &mut media, path, caption, quote),
            Request::PauseSend(id) => self.pause_send(id).await,
            Request::ResumeSend(id) => {
                if self.paused.remove(&id) {
                    self.save_paused();
                    (self.publish)(Update::SendPaused { id, paused: false });
                    if let Some(Some(m)) = self.report(self.store.archive.get(id))
                        && m.delivery == Delivery::Pending
                    {
                        self.send_as(&m, false).await;
                    }
                }
            }
            Request::Download { id, keep } => {
                self.download(id, keep, true).await;
            }
            Request::CancelDownload(id) => {
                let before = self.queued.len();
                self.queued.retain(|j| j.id != id);
                let mut stopped = self.queued.len() != before;
                if let Some(i) = self.active.iter().position(|j| j.id == id) {
                    let job = self.active.remove(i);
                    // Its cache writer refuses the next bytes, which stops
                    // the transfer.
                    job.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.cancelled.insert((job.chat, job.remote_id));
                    stopped = true;
                }
                if stopped && let Some(Some(m)) = self.report(self.store.archive.get(id)) {
                    (self.publish)(Update::DownloadCancelled { chat: m.chat, id });
                }
                self.pump().await;
            }
            Request::Pictures(jids) => self.want_pictures(jids).await,
            Request::OpenProfile(jid) => self.open_profile(jid).await,
            Request::FullPicture(jid) => self.want_full_picture(jid).await,
            Request::InviteLink(group) => self.want_invite(group).await,
            Request::Account(ask) => self.account_ask(ask).await,
            Request::Ask(ask) => self.ask(ask).await,
            Request::Block { .. } if self.refuse_locked() => {}
            Request::Block { jid, block } => self.block(jid, block).await,
            Request::Prefetch(ids) => {
                // What is near the viewport now goes first. Earlier prefetches
                // wait behind it, up to a limit: the UI asks for each row
                // once, so a dropped row would never load.
                let earlier: Vec<Job> = self
                    .queued
                    .iter()
                    .filter(|j| !j.explicit)
                    .cloned()
                    .collect();
                self.queued.retain(|j| j.explicit);
                for id in ids {
                    self.download(id, false, false).await;
                }
                for job in earlier {
                    let waiting = self.queued.iter().filter(|j| !j.explicit).count();
                    if waiting >= PREFETCH_QUEUE {
                        break;
                    }
                    if !self
                        .queued
                        .iter()
                        .chain(&self.active)
                        .any(|j| j.id == job.id)
                    {
                        self.queued.push_back(job);
                    }
                }
                self.pump().await;
            }
            Request::SaveStill { id, jpeg } => {
                self.report(self.store.archive.set_still(id, &jpeg));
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
                    if self.paused.remove(&id) {
                        self.save_paused();
                    }
                    self.forget_media(&m.chat, &m.remote_id);
                    (self.publish)(Update::Removed {
                        chat: m.chat,
                        id,
                        remote_id: m.remote_id,
                    });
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
                        (self.publish)(Update::Removed {
                            chat: m.chat,
                            id,
                            remote_id: m.remote_id,
                        });
                    }
                }
            }
            Request::Played(id) => self.play(id),
            Request::MessageInfo(id) => self.message_info(id),
            Request::MarkRead(chat) => {
                // A chat marked unread loses the mark on every device.
                if self
                    .report(self.store.archive.chat(&chat))
                    .flatten()
                    .is_some_and(|c| c.marked_unread)
                {
                    let ts = self.now();
                    self.queue_chat_state(&chat, ChatChange::Read(true), ts);
                }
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
            Request::LoadPage(chat) => self.publish_page(&chat),
            Request::ReleaseMemory => {
                self.report(self.store.shrink_memory());
            }
            Request::LoadOlder { chat, before } => {
                let Some(messages) = self.report(self.store.archive.messages(
                    &chat,
                    Some(before),
                    self.config.page,
                )) else {
                    // End the pending page without treating an archive error
                    // as the beginning of history or asking the phone.
                    return (self.publish)(Update::OlderFailed { chat });
                };
                // The archive ran out: ask the phone, as WhatsApp Web does.
                let asked = messages.is_empty() && self.ask_phone_for_older(&chat, before).await;
                (self.publish)(Update::History {
                    chat: chat.clone(),
                    messages,
                    older: true,
                });
                if asked {
                    (self.publish)(Update::AskedPhone { chat });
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
                let preview = self.edit_preview(&m, &text);
                let before = match &m.extra.rich {
                    Some(sup_core::Rich::Link(p)) => Some(p),
                    _ => None,
                };
                if let Some(Some(changed)) =
                    self.report(self.store.archive.edit(&m.chat, &m.remote_id, &text))
                {
                    (self.publish)(Update::Changed(changed));
                }
                if before != preview.as_ref()
                    && let Some(Some(changed)) = self.report(self.store.archive.set_link(
                        &m.chat,
                        &m.remote_id,
                        preview.as_ref(),
                    ))
                {
                    (self.publish)(Update::Changed(changed));
                }
                let mentions = self.mentions(&m.chat, &text);
                self.command(Command::Edit {
                    chat: m.chat,
                    id: m.remote_id,
                    text,
                    media: m.media,
                    mentions,
                    preview,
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
                        if synced(&m) {
                            self.queue_delete_for_me(&m);
                        }
                        (self.publish)(Update::Removed {
                            chat: m.chat,
                            id,
                            remote_id: m.remote_id,
                        });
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
            Request::Search {
                filter,
                before,
                limit,
            } => {
                if let Some(messages) =
                    self.report(self.store.archive.search_filtered(&filter, before, limit))
                {
                    (self.publish)(Update::Results {
                        filter,
                        before,
                        messages,
                    });
                }
            }
            Request::SearchMeaning { filter, limit } => self.meaning_search(filter, limit),
            Request::Meaning(ask) => self.meaning_ask(ask),
            Request::ChangeChats { chats, change } => {
                if change == ChatChange::Pin(true) {
                    let pinned = self.report(self.store.archive.pinned_count()).unwrap_or(0);
                    let adding = chats
                        .iter()
                        .filter(|c| {
                            self.report(self.store.archive.chat(c))
                                .flatten()
                                .is_some_and(|r| r.pinned_at == 0)
                        })
                        .count();
                    if pinned + adding > MAX_PINNED {
                        return (self.publish)(Update::Error(format!(
                            "You can pin up to {MAX_PINNED} chats"
                        )));
                    }
                }
                let ts = self.now();
                for chat in chats {
                    self.change_chat(&chat, change, ts, false);
                    self.queue_chat_state(&chat, change, ts);
                }
                self.publish_chats();
            }
            Request::Star { id, starred } => {
                if let Some(Some(m)) = self.report(self.store.archive.star(id, starred)) {
                    if synced(&m) {
                        self.queue_star(&m, starred);
                    }
                    (self.publish)(Update::Changed(m));
                }
            }
            Request::Starred { limit } => {
                if let Some(list) = self.report(self.store.archive.starred(limit)) {
                    (self.publish)(Update::Starred(list));
                }
            }
            Request::Stickers { recent, legacy } => self.sticker_lists(recent, legacy),
            Request::AddStickers(files) => self.add_stickers(files),
            Request::RemoveSticker(hash) => self.remove_sticker(&hash),
            Request::FavoriteSticker { hash, favorite } => {
                self.favorite_hash(&hash, favorite).await
            }
            Request::FavoriteStickerFile { file, message } => {
                self.favorite_file(file, message).await
            }
            Request::StickerSound(id) => self.sticker_sound(id).await,
            Request::RemoveRecentSticker(hash) => self.remove_recent_sticker(&hash),
            Request::SaveList {
                id,
                name,
                color,
                chats,
            } => self.save_list(id, &name, color, chats),
            Request::DeleteList(id) => self.delete_list(&id),
            Request::ListChats { id, chats, on } => self.change_list_chats(&id, chats, on),
            Request::Favorite { chats, on } => self.favorite_chats(chats, on),
            Request::SaveQuickReply {
                id,
                shortcut,
                message,
                keywords,
            } => self.save_quick_reply(id, &shortcut, &message, keywords),
            Request::DeleteQuickReply(id) => self.delete_quick_reply(&id),
            Request::SaveContact { jid, first, last } => self.save_contact(&jid, &first, &last),
            Request::SharedMedia(chat) => {
                if let Some(messages) =
                    self.report(self.store.archive.shared_media(&chat, SHARED_CAP))
                {
                    (self.publish)(Update::SharedMedia { chat, messages });
                }
            }
            Request::LoadRange { chat, from, before } => {
                if let Some(messages) = self.report(self.store.archive.messages_range(
                    &chat,
                    from,
                    before,
                    JUMP_MARGIN,
                    JUMP_CAP,
                )) {
                    (self.publish)(Update::History {
                        chat,
                        older: before.is_some(),
                        messages,
                    });
                }
            }
            Request::SaveState { key, value } => {
                self.report(self.store.archive.set_state(&key, value.as_deref()));
                self.switch_saved(&key, value.as_deref()).await;
                if self.rules.apply(&key, value.as_deref()) && key == storage::BUDGET {
                    let budget = self
                        .rules
                        .budget
                        .unwrap_or(sup_store::media::DEFAULT_BUDGET);
                    self.store.media.set_budget(budget);
                    self.report(self.store.media.evict());
                    self.storage_report();
                }
            }
            Request::Watch(chat) => self.watch(chat).await,
            Request::Typing { chat, activity } => self.typing(chat, activity).await,
            Request::Focus(focused) => self.focus(focused).await,
            Request::StorageReport => self.storage_report(),
            Request::Stats { offset_ms } => self.stats(offset_ms),
            Request::DeleteMedia {
                chat,
                kinds,
                min_size,
            } => {
                let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
                self.delete_media(&sup_store::media::Selection {
                    chat: Some(&chat),
                    kinds: &kinds,
                    min_size,
                    skip_kept: false,
                });
            }
            Request::ClearCache => self.delete_media(&sup_store::media::Selection {
                skip_kept: true,
                ..Default::default()
            }),
            Request::Dedupe => {
                if let Some(cleanup) = self.report(self.store.media.dedupe()) {
                    self.cleaned(cleanup);
                }
            }
            Request::MoveCache(folder) => self.move_cache(folder),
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
            Request::ResyncHistory => {
                let message = if !self.online {
                    "Re-syncing needs a connection. Try again when online"
                } else if self.resynced {
                    "History was already requested this session"
                } else if let Some(link) = &self.link {
                    if link.commands.send(Command::ResyncHistory).await.is_ok() {
                        self.resynced = true;
                        "Asked your phone for the full history. It can take a few minutes"
                    } else {
                        "Could not reach your phone. Try again"
                    }
                } else {
                    "Re-syncing needs a connection. Try again when online"
                };
                (self.publish)(Update::Error(message.into()));
            }
            Request::Logout => {
                let sent = match &self.link {
                    Some(link) if self.online => link.commands.send(Command::Logout).await.is_ok(),
                    _ => false,
                };
                if !sent {
                    (self.publish)(Update::Error(
                        "Unlinking needs a connection. Try again when online, or remove Sup under Linked devices on your phone".into(),
                    ));
                }
            }
            // Handled in the run loop, which stops after it.
            Request::EraseLocal | Request::Shutdown => {}
        }
    }
}

/// WhatsApp's forwarding score for a stored label. Sup keeps only the
/// label, so a forward of a forward counts as one hop.
/// The disappearing-message timer a message reports, in seconds: a timer
/// notice's value, or the length of a timed message's timer.
fn timer_of(m: &Incoming) -> Option<u32> {
    match (&m.extra.rich, m.expires_at) {
        (Some(sup_core::Rich::Notice(n)), _) if n.kind == sup_core::rich::NoticeKind::Ephemeral => {
            Some(n.value.parse::<u32>().unwrap_or(0))
        }
        (_, Some(at)) if at > m.ts => Some(((at - m.ts) / 1000).clamp(0, u32::MAX as i64) as u32),
        _ => None,
    }
}

fn forward_score(forward: sup_core::Forward) -> u32 {
    forward.0
}

/// Content a forward copies as it is: contact cards and static
/// locations, as WhatsApp forwards them. Polls and events carry a secret
/// for their votes and answers, which a copy cannot share, and live
/// locations keep moving, so they stay behind.
fn forwards_as_content(rich: &sup_core::Rich) -> bool {
    match rich {
        sup_core::Rich::Contacts(cards) => !cards.is_empty(),
        sup_core::Rich::Location(l) => !l.live,
        _ => false,
    }
}

/// Text, files, link previews, contact cards and static locations
/// forward. Deleted, view-once, polls, events, live locations, cards and
/// notices do not.
pub fn forwardable(m: &StoredMessage) -> bool {
    !m.deleted
        && !m.view_once
        && (m.media.is_some()
            || m.extra.rich.as_ref().is_some_and(forwards_as_content)
            || matches!(m.extra.rich, None | Some(sup_core::Rich::Link(_))) && !m.text.is_empty())
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;

    #[test]
    fn shutdown_drains_a_full_request_queue() {
        let (tx, mut rx) = mpsc::channel(1);
        let save = Request::SaveState {
            key: "test".into(),
            value: Some("saved".into()),
        };
        tx.try_send(save.clone()).unwrap();
        let (done, result) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            // Shutdown must close the sender even if it cannot enqueue a command.
            let deadline = Instant::now() + Duration::from_secs(10);
            while !rx.is_closed() && Instant::now() < deadline {
                std::thread::yield_now();
            }
            done.send((rx.is_closed(), rx.try_recv().ok())).unwrap();
        });
        Engine {
            tx: Some(tx),
            thread: Some(worker),
        }
        .shutdown();
        assert_eq!(result.recv().unwrap(), (true, Some(save)));
    }
}
