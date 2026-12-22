//! Sup's protocol boundary. The engine speaks these types. Adapters
//! translate them to a real protocol library; [`mock`] simulates a server
//! for tests and the offline mock mode. No library type crosses this line.

pub mod account;
pub mod mock;
pub mod progress;

pub use account::{
    AccountChange, AccountEdit, AccountField, AccountInfo, PrivacyKey, PrivacySettings,
    PrivacyValue, Setting, StatusAudience,
};

pub use progress::{Sink, SinkWriter, Throttle};
use tokio::sync::mpsc;

pub use sup_core::rich::LinkPreview;
pub use sup_core::{
    BusinessProfile, Extra, GroupInfo, ME, MediaInfo, MediaKind, PollKey, ProfileInfo, Rich, Rsvp,
    create, rich,
};

/// A WhatsApp address, such as `name@s.whatsapp.net` or `id@g.us`.
pub type Jid = String;

/// The reason of a download that failed because WhatsApp's copy expired.
/// A download with `recover` set asks the phone for the file again.
pub const MEDIA_EXPIRED: &str = "Expired on WhatsApp. Click to get it from your phone";

pub fn is_group(jid: &str) -> bool {
    jid.ends_with("@g.us")
}

/// The user part of an address: `123` for `123:4@s.whatsapp.net`.
pub fn user_part(jid: &str) -> &str {
    let user = jid.split('@').next().unwrap_or_default();
    user.split(':').next().unwrap_or_default()
}

/// The `@123` tokens in a text, as WhatsApp writes mentions: an `@`
/// at the start or after a space or punctuation, then 5 to 20 digits.
/// Returns the digits.
pub fn mention_tokens(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(rel) = text[i..].find('@') {
        let at = i + rel;
        let starts = at == 0 || {
            let before = text[..at].chars().next_back().unwrap_or(' ');
            before.is_whitespace() || (before.is_ascii_punctuation() && before != '@')
        };
        let mut end = at + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let digits = end - at - 1;
        let ends = text[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '@');
        if starts && ends && (5..=20).contains(&digits) && !out.contains(&&text[at + 1..end]) {
            out.push(&text[at + 1..end]);
        }
        i = end.max(at + 1);
    }
    out
}

/// A message that arrived from the network.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Incoming {
    pub id: String,
    pub chat: Jid,
    pub chat_name: String,
    pub sender: Jid,
    pub sender_name: String,
    pub from_me: bool,
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub ts: i64,
    pub quote: Option<String>,
    /// Disappearing messages: when to delete, in Unix milliseconds.
    pub expires_at: Option<i64>,
    /// View-once content. Sup keeps only a notice.
    pub view_once: bool,
    /// Photo, video, audio, document or sticker details. `text` holds the
    /// caption.
    pub media: Option<MediaInfo>,
    /// Locations, contacts, polls, link previews, cards, notices and
    /// calls, with forward labels and status or channel headers. `text`
    /// holds a caption or a readable fallback.
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Contact {
    pub jid: Jid,
    pub name: String,
}

/// Whether a JID is an anonymous LID address, such as `123@lid`.
pub fn is_lid(jid: &str) -> bool {
    jid.ends_with("@lid")
}

/// A change made in Sup that the account's other devices apply too, as
/// WhatsApp's app state actions carry it. The chat is addressed the way
/// the phone addresses it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateChange {
    Archive(bool),
    Pin(bool),
    /// 0 unmutes, -1 mutes until changed, anything else mutes until that
    /// time in Unix milliseconds.
    Mute(i64),
    /// `true` marks the chat read, `false` marks it unread.
    Read(bool),
    /// Remove the chat's messages. The chat stays.
    Clear,
    /// Remove the chat and its messages.
    Delete,
    /// Star or unstar message `id`, written by `sender`.
    Star {
        id: String,
        sender: Jid,
        from_me: bool,
        starred: bool,
    },
    /// Delete message `id` for this account only. `ts` is when it was
    /// sent, in Unix milliseconds.
    DeleteForMe {
        id: String,
        sender: Jid,
        from_me: bool,
        ts: i64,
    },
    /// Create, rename or recolour chat list `id`, or delete it, as
    /// WhatsApp's `label_edit` action does. The chat is empty. `color` is
    /// WhatsApp's palette index. `predefined` and `list_type` are
    /// WhatsApp's `predefinedId` and `ListType` numbers, -1 when unset;
    /// a rename writes back what the phone sent.
    List {
        id: String,
        name: String,
        color: i32,
        predefined: i32,
        list_type: i32,
        order: i32,
        deleted: bool,
    },
    /// Put the chat in list `id` or take it out (`label_jid`).
    ListChat {
        id: String,
        on: bool,
    },
    /// The whole list of favorite chats, in order (`favorites`). The chat
    /// is empty.
    Favorites(Vec<Jid>),
    /// Create, edit or delete a quick reply (`quick_reply`). The chat is
    /// empty.
    QuickReply(QuickReply),
    /// Remove a sticker from the recent list on every device
    /// (`removeRecentSticker`). `hash` is the file's SHA-256 in lowercase
    /// hex. Recent entries sent up to `last_sent`, in Unix milliseconds,
    /// go. The chat is empty.
    RemoveRecentSticker {
        hash: String,
        last_sent: i64,
    },
    /// Save or rename the contact the chat names, a phone-number address
    /// (`contact`). The phone keeps it in its address book too.
    Contact {
        full_name: String,
        first_name: String,
    },
}

/// A quick reply: `/shortcut` in the composer offers `message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickReply {
    pub id: String,
    pub shortcut: String,
    pub message: String,
    pub keywords: Vec<String>,
    /// WhatsApp's usage count.
    pub count: i32,
    pub deleted: bool,
}

/// What a chat list from the phone is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
    /// A list the user made.
    Custom,
    /// A WhatsApp Business label such as "New order".
    Business,
    /// Unread, Groups, Favorites and system lists. Sup has the first three
    /// built in and shows none of these as lists.
    Hidden,
}

/// Chat state that WhatsApp syncs between linked devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatChange {
    Archive(bool),
    Pin(bool),
    /// 0 unmutes, -1 mutes until changed, anything else mutes until that
    /// time in Unix milliseconds.
    Mute(i64),
    /// `false` marks the chat unread. `true` means another device read it,
    /// so Sup must not send receipts for it.
    Read(bool),
    /// The phone's unread count, from history sync. It raises the count
    /// Sup keeps and never lowers it.
    Unread(u32),
    /// Remove messages, up to `until` in Unix milliseconds when given. The
    /// chat stays.
    Clear {
        until: Option<i64>,
    },
    /// Remove the chat and its messages up to `until` when given.
    Delete {
        until: Option<i64>,
    },
}

/// What someone is doing in a chat, as WhatsApp's chat states say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    Typing,
    Recording,
    /// Stopped typing or recording.
    #[default]
    Idle,
}

/// Opens a reader over a file from its first byte.
pub type Opener = dyn Fn() -> std::io::Result<Box<dyn std::io::Read + Send>> + Send + Sync;

/// A file the adapter reads while it uploads, so a large file never sits
/// in memory whole. Each upload attempt opens it again from the start.
#[derive(Clone)]
pub struct Source {
    len: u64,
    open: std::sync::Arc<Opener>,
}

impl Source {
    pub fn new(
        len: u64,
        open: impl Fn() -> std::io::Result<Box<dyn std::io::Read + Send>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            len,
            open: std::sync::Arc::new(open),
        }
    }

    /// The file's size in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// A reader from the first byte.
    pub fn open(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        (self.open)()
    }

    /// The whole file, for the mock server and small files.
    pub fn read_all(&self) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.len.min(64 << 20) as usize);
        std::io::Read::read_to_end(&mut self.open()?, &mut out)?;
        Ok(out)
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Source").field("len", &self.len).finish()
    }
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && std::sync::Arc::ptr_eq(&self.open, &other.open)
    }
}

/// What a recipient did with one of our messages. Each step implies the
/// ones before it: a played voice note was also read and delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Receipt {
    Delivered,
    Read,
    /// A voice note was played.
    Played,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Send text. The client picks `id`, so a retry with the same ID lets
    /// the server recognize a message it already has.
    Send {
        id: String,
        to: Jid,
        text: String,
        quote: Option<String>,
        /// People the text mentions. The text names each one as `@` and
        /// the user part of their address, as WhatsApp does.
        mentions: Vec<Jid>,
        /// How many times the content was forwarded before, plus one. Zero
        /// for a new message. Recipients see "Forwarded", or "Forwarded
        /// many times" from 5.
        forward: u32,
        /// A link preview Sup built on this PC. See [`LinkPreview`].
        preview: Option<LinkPreview>,
        /// The chat's disappearing-message timer in seconds, 0 for none.
        /// WhatsApp carries it in `contextInfo.expiration`, and every
        /// device deletes the message when it runs out.
        expiration: u32,
    },
    /// Report messages as read. Each entry is a message ID and its sender.
    Read {
        chat: Jid,
        ids: Vec<(String, Jid)>,
    },
    /// Report voice notes as played, as WhatsApp does when the user plays
    /// one. Each entry is a message ID and its sender.
    Played {
        chat: Jid,
        ids: Vec<(String, Jid)>,
    },
    /// React to message `id` written by `author`. An empty emoji removes
    /// our reaction.
    React {
        chat: Jid,
        id: String,
        author: Jid,
        emoji: String,
    },
    /// Vote in poll `poll` written by `author` (`me` for our own). The
    /// vote replaces our earlier one; an empty `options` withdraws it.
    /// `options` are option names: WhatsApp sends their SHA-256 hashes,
    /// encrypted with a key derived from the poll's secret. `id` names
    /// this vote: [`Event::Ack`] or [`Event::SendFailed`] answer with it.
    Vote {
        id: String,
        chat: Jid,
        poll: String,
        author: Jid,
        options: Vec<String>,
        key: PollKey,
    },
    /// Polls and events Sup knows from earlier sessions, sent first on
    /// each connection, so votes and answers on them can be read.
    PollKeys(Vec<PollKey>),
    /// Send structured content the user created or forwarded: a poll, an
    /// event, shared contacts or a static location. A poll or an event carries `secret`,
    /// the 32-byte secret that encrypts its votes or answers; the engine
    /// makes it and keeps it, so a retry with the same `id` sends the same
    /// secret. Other content sends an empty one. Acks and failures arrive
    /// as for text. For a poll or an event the adapter then sends
    /// [`Event::PollKeys`] naming the address it sent from.
    SendRich {
        id: String,
        to: Jid,
        rich: Rich,
        quote: Option<String>,
        secret: Vec<u8>,
        /// As for [`Command::Send`]. A forward copies contact cards and
        /// static locations; polls and events never forward.
        forward: u32,
        expiration: u32,
    },
    /// Answer event `event` written by `author` (`me` for our own). The
    /// answer replaces our earlier one. It travels encrypted with a key
    /// derived from the event's secret, as votes do. `id` names this
    /// answer: [`Event::Ack`] or [`Event::SendFailed`] answer with it.
    Respond {
        id: String,
        chat: Jid,
        event: String,
        author: Jid,
        response: Rsvp,
        key: PollKey,
    },
    /// Replace the text of one of our messages. WhatsApp sends the new
    /// content whole, as its kind: a caption edit names the file again, a
    /// text with mentions lists them, and a text with a link carries its
    /// preview.
    Edit {
        chat: Jid,
        id: String,
        text: String,
        /// The file whose caption `text` is. Its handle, when known, names
        /// the file on WhatsApp's servers.
        media: Option<MediaInfo>,
        /// As for [`Command::Send`].
        mentions: Vec<Jid>,
        /// The link preview the new text keeps or gets.
        preview: Option<LinkPreview>,
    },
    /// Delete one of our messages for everyone.
    Revoke {
        chat: Jid,
        id: String,
    },
    /// Fetch the file of message `id`. `handle` comes from the message's
    /// [`MediaInfo`]. The answer is [`Event::Downloaded`] or
    /// [`Event::DownloadFailed`]. When WhatsApp's copy has expired and
    /// `recover` is set, the phone is asked to upload the file again, as
    /// WhatsApp Web does after a click. Without `recover` the failure says
    /// [`MEDIA_EXPIRED`] and is not final. With a `sink` the file streams
    /// into it and [`Event::Downloaded`] comes with empty bytes; progress
    /// arrives as [`Event::DownloadProgress`].
    Download {
        chat: Jid,
        id: String,
        handle: String,
        /// The author in a group, empty for direct chats and our own.
        sender: Jid,
        mine: bool,
        recover: bool,
        sink: Option<Sink>,
    },
    /// Upload a file and send it. `media` describes it. The caption goes
    /// in `caption`. Acks and failures arrive as for text. With empty
    /// `bytes` and a download handle in `media`, the file is already on
    /// WhatsApp's servers: a forward sends it again without an upload, as
    /// WhatsApp Web does. A large file comes as `source` with empty
    /// `bytes`. Progress arrives as [`Event::UploadProgress`].
    SendMedia {
        id: String,
        to: Jid,
        media: MediaInfo,
        bytes: Vec<u8>,
        source: Option<Source>,
        caption: String,
        quote: Option<String>,
        /// As for [`Command::Send`].
        mentions: Vec<Jid>,
        forward: u32,
        expiration: u32,
    },
    /// Stop uploading the file of message `id`. A later
    /// [`Command::SendMedia`] with the same ID goes on from where the
    /// server stopped, when the server kept the part it got.
    PauseUpload {
        id: String,
    },
    /// Look up the profile picture of a person or group. `known` is the ID
    /// of the picture already cached, so an unchanged picture is not sent
    /// again. `full` asks for the full-size picture instead of the small
    /// preview. The answer is [`Event::Picture`].
    Picture {
        jid: Jid,
        known: Option<String>,
        full: bool,
    },
    /// Look up a person's about text, username and business details. Runs
    /// only when the user opens their profile. The answer is
    /// [`Event::Profile`].
    Profile {
        jid: Jid,
    },
    /// Look up a group's invite link without resetting it. Only admins may
    /// ask. The answer is [`Event::InviteLink`].
    InviteLink {
        group: Jid,
    },
    /// Block or unblock a person. Only on the user's explicit request. The
    /// answer is [`Event::BlockChanged`].
    Block {
        jid: Jid,
        block: bool,
    },
    /// Ask the phone to send the full history again, as a new link does.
    /// Messages Sup already has fill in missing details such as media.
    ResyncHistory,
    /// Ask the phone for up to `count` messages older than the oldest one
    /// stored for `chat`, as WhatsApp Web does when you scroll past local
    /// history. The phone answers, if it can, with [`Event::History`].
    FetchOlder {
        chat: Jid,
        oldest_id: String,
        oldest_from_me: bool,
        oldest_ts: i64,
        count: u32,
    },
    /// Ask for a person's presence: online, last seen and typing in our
    /// chat. WhatsApp Web sends this when the user opens a one-to-one chat.
    /// Answers arrive as [`Event::Presence`] and [`Event::Typing`].
    Subscribe {
        jid: Jid,
    },
    /// Tell a chat that we are typing, recording or stopped.
    ChatState {
        chat: Jid,
        activity: Activity,
    },
    /// Announce this account as online or offline.
    Presence {
        online: bool,
    },
    /// Add a sticker to the favorites on every linked device, or remove
    /// it, as WhatsApp's `favoriteSticker` app state action does. `hash`
    /// is the file's SHA-256 in lowercase hex. `media` carries the
    /// download handle, so the phone can fetch the file. Only on the
    /// user's explicit request. The answer is [`Event::StickerFavoriteSent`].
    FavoriteSticker {
        hash: String,
        media: MediaInfo,
        favorite: bool,
    },
    /// Apply a change made in Sup on every linked device. `tag` comes back
    /// in [`Event::StateSent`]. Only on the user's request.
    SyncState {
        tag: i64,
        chat: Jid,
        change: StateChange,
    },
    /// Look up this account's about text and username. Runs only when the
    /// user opens their own profile in Settings. The answer is
    /// [`Event::Account`].
    Account,
    /// Change this account's name, about text or photo, on the user's
    /// request. The answer is [`Event::AccountSet`].
    SetAccount(AccountEdit),
    /// Read WhatsApp's privacy settings and the default disappearing
    /// timer. Runs only when the user opens Privacy in Settings. The answer
    /// is [`Event::Privacy`].
    Privacy,
    /// Change one privacy setting or the default timer, on the user's
    /// request. The answer is [`Event::PrivacySet`].
    SetPrivacy(Setting),
    /// Read the people this account blocked, from any device. Runs only
    /// when the user opens Privacy in Settings. The answer is
    /// [`Event::Blocklist`].
    Blocklist,
    Logout,
}

/// The answer to [`Command::Picture`].
#[derive(Clone, Debug, PartialEq)]
pub enum Picture {
    /// The current picture. Its ID changes when the picture does.
    Found { id: String, bytes: Vec<u8> },
    /// The cached picture is still current.
    Unchanged,
    /// No picture, or the person's privacy settings hide it.
    Absent,
    /// The lookup failed. A later lookup may work.
    Failed,
    /// The server asked for fewer lookups. `wait` is its suggested pause.
    Slow { wait: Option<std::time::Duration> },
}

/// The answer to a lookup the user asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer<T> {
    Found(T),
    /// The lookup failed. A later lookup may work.
    Failed,
    /// The server asked for fewer lookups. `wait` is its suggested pause.
    Slow {
        wait: Option<std::time::Duration>,
    },
}

// Messages are most of the traffic; boxing them would add an allocation
// to every one to shrink the rare small events.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Show this code so a phone can link the device.
    Pairing {
        code: String,
    },
    /// Linked and online. Keep `token` to resume without pairing.
    Connected {
        account: Jid,
        name: String,
        token: String,
    },
    /// The phone removed this device. The session is gone.
    LoggedOut,
    Message(Incoming),
    /// The server accepted our message.
    Ack {
        id: String,
    },
    /// A recipient got, read or played our message `id` in `chat`. `from`
    /// is the recipient: the other person in a direct chat, the member in a
    /// group. Empty when unknown. `ts` is when, in Unix milliseconds.
    Receipt {
        chat: Jid,
        id: String,
        from: Jid,
        status: Receipt,
        ts: i64,
    },
    /// Another device of this account played these voice notes in `chat`.
    Played {
        chat: Jid,
        ids: Vec<String>,
    },
    /// Another device of this account read these messages in `chat` at
    /// `ts`, in Unix milliseconds. Everything received in that chat up to
    /// then counts as read, including messages that arrive after this
    /// event. That device already sent the read receipts.
    ReadElsewhere {
        chat: Jid,
        ids: Vec<String>,
        ts: i64,
    },
    SendFailed {
        id: String,
        reason: String,
    },
    /// Address book names.
    Contacts(Vec<Contact>),
    /// Group name and members with roles, such as `admin` or `member`.
    Group {
        jid: Jid,
        name: String,
        members: Vec<(Jid, String)>,
    },
    /// An empty response to FetchOlder needs a chat ID because there
    /// is no message to identify the conversation.
    NoOlderMessages {
        chat: Jid,
    },
    /// The HD copy of message `of`. WhatsApp sends an HD photo or video
    /// twice, a standard copy and then this one, and shows them as one.
    /// When `of` is not stored, `message` stands on its own.
    HdCopy {
        of: String,
        message: Incoming,
    },
    /// The phone sent all it holds for `chat`. Scrolling past the archive
    /// then ends at the start of the chat without asking the phone.
    HistoryComplete {
        chat: Jid,
    },
    /// A page of older messages. It may overlap what is stored and arrive
    /// in any order. `last` marks the final page.
    History {
        messages: Vec<Incoming>,
        last: bool,
    },
    /// The sender deleted a message for everyone.
    Revoked {
        chat: Jid,
        id: String,
    },
    /// `sender` reacted to message `id`. An empty emoji removes it.
    Reaction {
        chat: Jid,
        id: String,
        sender: Jid,
        sender_name: String,
        emoji: String,
    },
    /// The author changed a message's text.
    Edited {
        chat: Jid,
        id: String,
        text: String,
    },
    /// Bytes of message `id`'s file sent so far, of `total`. A few times
    /// a second while it uploads.
    UploadProgress {
        id: String,
        sent: u64,
        total: u64,
    },
    /// Bytes of message `id`'s file received so far, of `total`, which is
    /// 0 when unknown. At most four times a second while a download that
    /// has a sink runs; see [`progress::Throttle`].
    DownloadProgress {
        chat: Jid,
        id: String,
        received: u64,
        total: u64,
    },
    /// The file of message `id`. Empty when it went into the download's
    /// sink.
    Downloaded {
        chat: Jid,
        id: String,
        bytes: Vec<u8>,
    },
    /// The file could not be fetched. `gone` means the server no longer has
    /// it, so trying again will not help.
    DownloadFailed {
        chat: Jid,
        id: String,
        reason: String,
        gone: bool,
    },
    /// The server will not serve this session now: a temporary ban, an
    /// outdated client, or another session replaced this one. Reconnecting
    /// automatically would look like abuse, so the engine stops.
    Blocked {
        reason: String,
    },
    /// LID addresses and the phone-number JIDs they stand for, as
    /// `(lid, pn)` pairs. Names keyed by either form then apply to both.
    Aliases(Vec<(Jid, Jid)>),
    /// Names people chose for themselves. They never replace address
    /// book names.
    PushNames(Vec<Contact>),
    /// Another device changed a chat's state. `ts` is when, in Unix
    /// milliseconds.
    ChatState {
        chat: Jid,
        change: ChatChange,
        ts: i64,
    },
    /// Another device starred or unstarred a message.
    Starred {
        chat: Jid,
        id: String,
        starred: bool,
    },
    /// Another device deleted a message for this account only.
    DeletedForMe {
        chat: Jid,
        id: String,
    },
    /// The answer to [`Command::Picture`]. `full` repeats the request.
    Picture {
        jid: Jid,
        picture: Picture,
        full: bool,
    },
    /// The answer to [`Command::Profile`].
    Profile {
        jid: Jid,
        profile: Answer<ProfileInfo>,
    },
    /// The answer to [`Command::InviteLink`].
    InviteLink {
        group: Jid,
        link: Answer<String>,
    },
    /// The answer to [`Command::Block`]. `ok` is false when WhatsApp
    /// refused the change.
    BlockChanged {
        jid: Jid,
        blocked: bool,
        ok: bool,
    },
    /// Group details that came with its metadata.
    GroupInfo {
        jid: Jid,
        info: GroupInfo,
    },
    /// `voter` chose `options` in poll `id`. It replaces their earlier
    /// vote; an empty list withdraws it. `voter` is `me` for our own.
    PollVote {
        chat: Jid,
        id: String,
        voter: Jid,
        options: Vec<String>,
        ts: i64,
    },
    /// Secrets of polls and events that arrived, so Sup can vote in them,
    /// answer them and read votes and answers after a restart. They follow
    /// the messages they name.
    PollKeys(Vec<PollKey>),
    /// `responder` answered event `id`. The newest answer per person
    /// counts. `responder` is `me` for our own.
    EventResponse {
        chat: Jid,
        id: String,
        responder: Jid,
        response: Rsvp,
        ts: i64,
    },
    /// A chat's disappearing-message timer is `seconds`, 0 for off, as set
    /// at `ts` in Unix milliseconds, or 0 when unknown. History sync sends
    /// it for each chat. Timer notices and timed messages arrive as
    /// [`Event::Message`]; the engine reads the timer from them too.
    Timer {
        chat: Jid,
        seconds: u32,
        ts: i64,
    },
    /// Someone pinned or unpinned message `id` for everyone in the chat.
    Pinned {
        chat: Jid,
        id: String,
        pinned: bool,
        ts: i64,
    },
    /// The first history sync after linking. `chats` counts the
    /// conversations received so far; `done` marks the end.
    Syncing {
        chats: usize,
        percent: Option<u32>,
        done: bool,
    },
    /// A subscribed person came online or went offline. `last_seen` is in
    /// Unix milliseconds, when their privacy settings share it.
    Presence {
        jid: Jid,
        online: bool,
        last_seen: Option<i64>,
    },
    /// `sender` is typing, recording or stopped in `chat`. In a one-to-one
    /// chat the sender is the chat.
    Typing {
        chat: Jid,
        sender: Jid,
        activity: Activity,
    },
    /// Another device added a sticker to the favorites or removed it.
    /// `hash` is the file's SHA-256 in lowercase hex. `media` carries the
    /// download handle and size. `ts` is when, in Unix milliseconds.
    StickerFavorite {
        hash: String,
        media: MediaInfo,
        favorite: bool,
        ts: i64,
    },
    /// The answer to [`Command::FavoriteSticker`]. `ok` is false when
    /// WhatsApp refused the change or the connection dropped.
    StickerFavoriteSent {
        hash: String,
        ok: bool,
    },
    /// The answer to [`Command::SyncState`]. `ok` is false when WhatsApp
    /// refused the change or the connection dropped.
    StateSent {
        tag: i64,
        ok: bool,
    },
    /// Another device created, changed or deleted chat list `id`. `ts` is
    /// when, in Unix milliseconds.
    List {
        id: String,
        name: String,
        color: i32,
        kind: ListKind,
        /// WhatsApp's `predefinedId` and `ListType` numbers, -1 when unset.
        predefined: i32,
        list_type: i32,
        /// WhatsApp's `orderIndex`.
        order: i32,
        deleted: bool,
        ts: i64,
    },
    /// Another device put `chat` in list `id` or took it out.
    ListChat {
        id: String,
        chat: Jid,
        on: bool,
        ts: i64,
    },
    /// Another device changed the favorite chats. The list is whole.
    Favorites {
        chats: Vec<Jid>,
        ts: i64,
    },
    /// Another device created, changed or deleted a quick reply. Only
    /// WhatsApp Business accounts have them.
    QuickReply {
        reply: QuickReply,
        ts: i64,
    },
    /// Another device removed a sticker from the recent list. `hash` is the
    /// file's SHA-256 in lowercase hex. Recent entries sent up to `until`,
    /// in Unix milliseconds, go.
    RecentStickerRemoved {
        hash: String,
        until: i64,
    },
    /// The phone removed `jid` from the address book.
    ContactRemoved(Jid),
    /// The account is a WhatsApp Business account, as pairing reported.
    Business,
    /// The answer to [`Command::Account`].
    Account(Answer<AccountInfo>),
    /// The answer to [`Command::SetAccount`]. A photo change answers with
    /// the new picture's ID; other changes with an empty string.
    AccountSet {
        edit: AccountEdit,
        answer: Answer<String>,
    },
    /// Another device changed this account's profile.
    AccountChanged(AccountChange),
    /// The answer to [`Command::Privacy`].
    Privacy(Answer<PrivacySettings>),
    /// The answer to [`Command::SetPrivacy`].
    PrivacySet {
        setting: Setting,
        answer: Answer<()>,
    },
    /// Another device changed privacy settings, the default timer or who
    /// sees status updates.
    PrivacyChanged(Vec<Setting>),
    /// The answer to [`Command::Blocklist`]: every blocked address.
    Blocklist(Answer<Vec<Jid>>),
    /// Another device blocked or unblocked people. `stale` means WhatsApp
    /// said the list changed without naming who, so the next look needs a
    /// fresh [`Command::Blocklist`].
    BlocklistChanged {
        changes: Vec<(Jid, bool)>,
        stale: bool,
    },
}

/// One connection. When `events` closes, the connection is gone.
pub struct Link {
    pub commands: mpsc::Sender<Command>,
    pub events: mpsc::Receiver<Event>,
}

/// Opens connections. `token` resumes a saved session.
pub trait Connector: Send + Sync + 'static {
    fn connect(&self, token: Option<String>) -> Link;
}

/// A new message ID in the style WhatsApp Web uses.
pub fn new_message_id() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("system random source");
    format!("3EB0{}", hex::encode_upper(bytes))
}

/// A fresh 32-byte message secret for a poll or an event. Votes and
/// answers derive their keys from it.
pub fn new_message_secret() -> Vec<u8> {
    let mut bytes = vec![0u8; 32];
    getrandom::fill(&mut bytes).expect("system random source");
    bytes
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}
