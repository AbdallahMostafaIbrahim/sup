//! A deterministic, in-process WhatsApp-like server. It links devices with
//! pairing codes, routes direct and group messages, acknowledges sends,
//! sends delivery and read receipts, queues messages for offline accounts
//! and recognizes repeated message IDs. Faults reproduce lost
//! acknowledgments, refused sends, duplicate deliveries and unreachable
//! networks. It stores sent files and serves downloads; faults expire a
//! file or interrupt a download. It is Sup's own mock and does not model the
//! real protocol's encryption or framing.

use crate::{
    Activity, Answer, Command, Connector, Contact, Event, GroupInfo, Incoming, Jid, Link,
    MediaInfo, Picture, ProfileInfo, Receipt, Source, is_group, now_ms,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

/// Files this large or larger report download progress at each quarter.
pub const PROGRESS_FROM: u64 = 1 << 20;
/// The share of a held download's bytes it reports, in thousandths.
pub const HELD_SHARE: u64 = 413;
/// How much the mock writes into a sink at a time.
const STREAM_PIECE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Accept the next send but lose its acknowledgment.
    DropNextAck,
    /// Refuse the next send.
    FailNextSend,
    /// Deliver the next message twice.
    DuplicateNextDelivery,
    /// Answer the next download as if the server deleted the file.
    ExpireNextDownload,
    /// Interrupt the next download. Trying again works. Into a sink, it
    /// stops halfway.
    FailNextDownload,
    /// Stream half of the next download into its sink, then fail it as a
    /// file whose check did not pass.
    DamageNextDownload,
    /// Restart the next download into a sink a third of the way in, as
    /// when a media host drops and the next one serves the file.
    RetryNextDownload,
    /// Answer the next picture lookup with a rate limit.
    SlowNextPicture,
    /// Answer the next profile lookup with a rate limit.
    SlowNextProfile,
    /// Refuse the next app state change, such as a favorite sticker.
    FailNextAppState,
    /// Answer the next account, privacy or blocklist request with a rate
    /// limit.
    SlowNextAccount,
    /// Refuse the next account, privacy or blocklist request.
    FailNextAccount,
}

mod account;
pub use account::default_privacy;

#[derive(Default)]
struct Account {
    name: String,
    /// IDs this account has sent, to recognize retries.
    sent: HashSet<String>,
    queue: Vec<Event>,
    reachable: bool,
    /// Older messages sent as history pages on the first link.
    history: Vec<Incoming>,
    page: usize,
    /// Messages only the phone still has, served on request.
    phone: Vec<Incoming>,
}

struct Client {
    account: Option<Jid>,
    tx: Outbox,
}

/// Events on their way to one connection. The server buffers them and a
/// task hands them over in order as the client takes them, as a network
/// buffer would. A burst of thousands of messages loses none.
#[derive(Clone)]
struct Outbox(mpsc::UnboundedSender<Event>);

impl Outbox {
    /// Must run inside a Tokio runtime.
    fn new(link: mpsc::Sender<Event>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Event>();
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                if link.send(event).await.is_err() {
                    break;
                }
            }
        });
        Self(tx)
    }

    fn try_send(&self, event: Event) -> Result<(), ()> {
        self.0.send(event).map_err(|_| ())
    }
}

struct Group {
    name: String,
    members: Vec<Jid>,
}

#[derive(Default)]
struct State {
    accounts: HashMap<Jid, Account>,
    groups: HashMap<Jid, Group>,
    tokens: HashMap<String, Jid>,
    codes: HashMap<String, u64>,
    clients: HashMap<u64, Client>,
    /// Message ID to its sender, the chat as the sender sees it, and the
    /// recipients still waiting for delivery.
    waiting: HashMap<String, (Jid, Jid, HashSet<Jid>)>,
    /// Message ID to its author and chat, to route reactions and check
    /// that only the author edits or deletes.
    authors: HashMap<String, (Jid, Jid)>,
    deliveries: HashMap<String, usize>,
    faults: Vec<Fault>,
    reads: usize,
    /// Played receipts sent, as (listener, message ID), in order.
    played: Vec<(Jid, String)>,
    auto_pair: Option<Jid>,
    next: u64,
    /// Files by handle, as the media server keeps them.
    media: HashMap<String, Vec<u8>>,
    expired: HashSet<String>,
    downloads: usize,
    /// While set, downloads wait in `parked` until released.
    hold_downloads: bool,
    parked: Vec<(u64, Command)>,
    /// While set, file sends wait in `uploading` halfway through, as a slow
    /// upload would. A pause drops one; releasing sends the rest.
    hold_uploads: bool,
    uploading: Vec<(u64, Command)>,
    /// Profile pictures by address: picture ID and bytes.
    pictures: HashMap<Jid, (String, Vec<u8>)>,
    /// Picture lookups answered, in order.
    lookups: Vec<Jid>,
    /// Older-history requests answered.
    older: usize,
    /// Full history re-syncs answered.
    resyncs: usize,
    /// Full-size picture lookups answered, in order.
    full_lookups: Vec<Jid>,
    /// Full-size pictures by address. Without one, the preview serves.
    full_pictures: HashMap<Jid, (String, Vec<u8>)>,
    /// About text, usernames and business details by address.
    profiles: HashMap<Jid, ProfileInfo>,
    /// Profile lookups answered, in order.
    profile_lookups: Vec<Jid>,
    /// Invite link lookups answered, in order.
    invite_lookups: Vec<Jid>,
    /// Group details by group address.
    group_info: HashMap<Jid, GroupInfo>,
    /// Accounts left out of everyone's address book.
    strangers: HashSet<Jid>,
    /// Addresses blocked by any account.
    blocked: HashSet<Jid>,
    /// Presence subscriptions as (subscriber, person), in order.
    subscriptions: Vec<(Jid, Jid)>,
    /// Chat states sent as (sender, chat, activity), in order.
    chat_states: Vec<(Jid, Jid, Activity)>,
    /// Presence announcements as (account, online), in order.
    presence_sets: Vec<(Jid, bool)>,
    /// Accounts that announced themselves online.
    available: HashSet<Jid>,
    /// When each account was last online, in Unix milliseconds.
    last_seen: HashMap<Jid, i64>,
    /// Votes cast, in order.
    votes: Vec<CastVote>,
    /// IDs of the poll keys connections sent on connect, in order.
    primed_polls: Vec<String>,
    /// Favorite sticker changes as (account, hash, favorite), in order.
    sticker_favorites: Vec<(Jid, String, bool)>,
    /// App state changes each account sent, as (account, chat, change).
    state_changes: Vec<(Jid, Jid, crate::StateChange)>,
    /// Polls, events, contacts and locations sent, in order.
    created: Vec<Created>,
    edits: Vec<RoutedEdit>,
    /// Event answers sent, in order.
    responses: Vec<CastResponse>,
    /// About texts, usernames, privacy settings and blocklists.
    account: account::Accounts,
}

/// Structured content a client created and the server accepted. The mock
/// keeps only the secret's length.
#[derive(Clone, Debug, PartialEq)]
pub struct Created {
    pub sender: Jid,
    pub to: Jid,
    pub rich: crate::Rich,
    pub secret: usize,
}

/// An edit the server routed: what it carried besides the text.
#[derive(Clone, Debug, PartialEq)]
pub struct RoutedEdit {
    pub id: String,
    pub text: String,
    /// The kind of the file whose caption changed.
    pub media: Option<crate::MediaKind>,
    pub mentions: Vec<Jid>,
    pub preview: Option<crate::LinkPreview>,
}

/// An event answer the server accepted.
#[derive(Clone, Debug, PartialEq)]
pub struct CastResponse {
    pub responder: Jid,
    pub chat: Jid,
    pub event: String,
    pub author: Jid,
    pub response: crate::Rsvp,
}

/// A vote the server accepted: who cast it, in which chat and poll, and
/// the options. The mock never sees a key's secret, only its length.
#[derive(Clone, Debug, PartialEq)]
pub struct CastVote {
    pub voter: Jid,
    pub chat: Jid,
    pub poll: String,
    pub author: Jid,
    pub options: Vec<String>,
}

#[derive(Clone, Default)]
pub struct MockServer(Arc<Mutex<State>>);

impl MockServer {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn register(&self, jid: &str, name: &str) {
        self.state().accounts.insert(
            jid.into(),
            Account {
                name: name.into(),
                reachable: true,
                ..Default::default()
            },
        );
    }

    pub fn group(&self, jid: &str, name: &str, members: &[&str]) {
        self.state().groups.insert(
            jid.into(),
            Group {
                name: name.into(),
                members: members.iter().map(|m| m.to_string()).collect(),
            },
        );
    }

    /// Link unpaired connections to `jid` right after showing the code, as
    /// if the phone scanned it.
    pub fn set_auto_pair(&self, jid: Option<&str>) {
        self.state().auto_pair = jid.map(Into::into);
    }

    /// History the account receives in pages when it first links, newest
    /// page first, as phones send it.
    pub fn seed_history(&self, jid: &str, messages: Vec<Incoming>, page: usize) {
        if let Some(a) = self.state().accounts.get_mut(jid) {
            a.history = messages;
            a.page = page.max(1);
        }
    }

    /// Messages the phone keeps but did not send on the first link. A
    /// [`Command::FetchOlder`] gets the ones older than its oldest message.
    pub fn seed_phone_history(&self, jid: &str, messages: Vec<Incoming>) {
        if let Some(a) = self.state().accounts.get_mut(jid) {
            a.phone = messages;
        }
    }

    /// How many full history re-syncs the server answered.
    pub fn resyncs(&self) -> usize {
        self.state().resyncs
    }

    /// How many older-history requests the server answered.
    pub fn older_requests(&self) -> usize {
        self.state().older
    }

    /// `sender` deletes message `id` for everyone in `chat`.
    pub fn revoke_message(&self, sender: &str, chat: &str, id: &str) {
        let mut s = self.state();
        let (recipients, seen_as): (Vec<Jid>, Jid) = if is_group(chat) {
            let members = s
                .groups
                .get(chat)
                .map(|g| g.members.iter().filter(|m| *m != sender).cloned().collect())
                .unwrap_or_default();
            (members, chat.to_string())
        } else {
            (vec![chat.to_string()], sender.to_string())
        };
        for r in recipients {
            s.deliver(
                &r,
                Event::Revoked {
                    chat: seen_as.clone(),
                    id: id.into(),
                },
            );
        }
    }

    /// Keep a file on the media server under `handle`.
    pub fn seed_media(&self, handle: &str, bytes: Vec<u8>) {
        self.state().media.insert(handle.into(), bytes);
    }

    /// Give `jid` a profile picture. A new `id` stands for a changed picture.
    pub fn seed_picture(&self, jid: &str, id: &str, bytes: Vec<u8>) {
        self.state().pictures.insert(jid.into(), (id.into(), bytes));
    }

    /// Addresses whose picture was looked up, in order.
    pub fn picture_lookups(&self) -> Vec<Jid> {
        self.state().lookups.clone()
    }

    /// Give `jid` a full-size profile picture.
    pub fn seed_full_picture(&self, jid: &str, id: &str, bytes: Vec<u8>) {
        self.state()
            .full_pictures
            .insert(jid.into(), (id.into(), bytes));
    }

    /// Addresses whose full-size picture was looked up, in order.
    pub fn full_picture_lookups(&self) -> Vec<Jid> {
        self.state().full_lookups.clone()
    }

    /// Give `jid` an about text, a username or business details.
    pub fn seed_profile(&self, jid: &str, profile: ProfileInfo) {
        self.state().profiles.insert(jid.into(), profile);
    }

    /// Addresses whose profile was looked up, in order.
    pub fn profile_lookups(&self) -> Vec<Jid> {
        self.state().profile_lookups.clone()
    }

    /// Groups whose invite link was looked up, in order.
    pub fn invite_lookups(&self) -> Vec<Jid> {
        self.state().invite_lookups.clone()
    }

    /// Give a group a description, a creator and a creation time.
    pub fn seed_group_info(&self, jid: &str, info: GroupInfo) {
        self.state().group_info.insert(jid.into(), info);
    }

    /// Register an account that no one has in their address book.
    pub fn register_stranger(&self, jid: &str, name: &str) {
        self.register(jid, name);
        self.state().strangers.insert(jid.into());
    }

    /// Whether any account blocked `jid`.
    pub fn is_blocked(&self, jid: &str) -> bool {
        self.state().blocked.contains(jid)
    }

    /// The server deletes the file, as WhatsApp does after some weeks.
    pub fn expire_media(&self, handle: &str) {
        self.state().expired.insert(handle.into());
    }

    /// How many downloads the server answered or parked.
    pub fn downloads(&self) -> usize {
        self.state().downloads
    }

    /// Park downloads instead of answering them, to observe how many run at
    /// once. Releasing answers the parked ones in order.
    pub fn hold_downloads(&self, hold: bool) {
        let mut s = self.state();
        s.hold_downloads = hold;
        if !hold {
            for (client, cmd) in std::mem::take(&mut s.parked) {
                s.handle(client, cmd);
            }
        }
    }

    /// Hold file sends halfway, to observe progress and pauses. Each one
    /// reports half its bytes sent. Releasing finishes the held ones.
    pub fn hold_uploads(&self, hold: bool) {
        let mut s = self.state();
        s.hold_uploads = hold;
        if !hold {
            for (client, cmd) in std::mem::take(&mut s.uploading) {
                s.handle(client, cmd);
            }
        }
    }

    /// File sends held by [`MockServer::hold_uploads`], by message ID.
    pub fn held_uploads(&self) -> Vec<String> {
        self.state()
            .uploading
            .iter()
            .filter_map(|(_, c)| match c {
                Command::SendMedia { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    /// Downloads waiting while [`MockServer::hold_downloads`] is on.
    pub fn parked_downloads(&self) -> usize {
        self.state().parked.len()
    }

    /// `sender` sends a message to `to`, a contact or group, as if from
    /// their phone. Returns the message ID. A file in `media` is stored and
    /// its handle filled in.
    pub fn send_as(
        &self,
        sender: &str,
        to: &str,
        text: &str,
        media: Option<(MediaInfo, Vec<u8>)>,
    ) -> String {
        let id = crate::new_message_id();
        self.state().route(
            None,
            sender,
            &id,
            to,
            text.into(),
            None,
            media,
            Extras::default(),
        );
        id
    }

    /// Votes the server accepted, in order.
    pub fn votes(&self) -> Vec<CastVote> {
        self.state().votes.clone()
    }

    /// IDs of the poll keys connections sent when they connected.
    pub fn primed_polls(&self) -> Vec<String> {
        self.state().primed_polls.clone()
    }

    /// Polls, events, contacts and locations the server accepted, in order.
    pub fn created(&self) -> Vec<Created> {
        self.state().created.clone()
    }

    /// Edits the server routed, in order.
    pub fn edits(&self) -> Vec<RoutedEdit> {
        self.state().edits.clone()
    }

    /// Event answers the server accepted, in order.
    pub fn responses(&self) -> Vec<CastResponse> {
        self.state().responses.clone()
    }

    /// `from` called `to` and nobody answered: `to` gets a missed call
    /// record, as the adapter makes from a live call that rang out.
    /// Synthetic: Sup never answers calls.
    pub fn missed_call(&self, to: &str, from: &str, video: bool) -> String {
        let id = crate::new_message_id();
        let mut s = self.state();
        let name = s
            .accounts
            .get(from)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        s.deliver(
            to,
            Event::Message(Incoming {
                id: id.clone(),
                chat: from.to_string(),
                chat_name: name.clone(),
                sender: from.to_string(),
                sender_name: name,
                ts: now_ms(),
                extra: crate::Extra {
                    rich: Some(crate::Rich::Call(crate::rich::Call {
                        video,
                        outcome: crate::rich::CallOutcome::Missed,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
        id
    }

    /// `by` sets the disappearing-message timer of `chat`, as seen by
    /// `by`, to `seconds`, 0 for off. Everyone else in the chat gets the
    /// timer notice, as WhatsApp's ephemeral setting message delivers it.
    /// Returns the notice's ID.
    pub fn set_timer(&self, by: &str, chat: &str, seconds: u32) -> String {
        let id = crate::new_message_id();
        let mut s = self.state();
        let name = s
            .accounts
            .get(by)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        for (recipient, seen_as) in s.audience(by, chat) {
            let notice = Incoming {
                id: id.clone(),
                chat: seen_as,
                sender: by.to_string(),
                sender_name: name.clone(),
                ts: now_ms(),
                extra: crate::Extra {
                    rich: Some(crate::Rich::Notice(crate::rich::Notice {
                        kind: crate::rich::NoticeKind::Ephemeral,
                        actor: by.to_string(),
                        targets: vec![],
                        value: seconds.to_string(),
                    })),
                    ..Default::default()
                },
                ..Default::default()
            };
            s.deliver(&recipient, Event::Message(notice));
        }
        id
    }

    /// Presence subscriptions as (subscriber, person), in order.
    pub fn subscriptions(&self) -> Vec<(Jid, Jid)> {
        self.state().subscriptions.clone()
    }

    /// Chat states sent as (sender, chat, activity), in order.
    pub fn chat_states(&self) -> Vec<(Jid, Jid, Activity)> {
        self.state().chat_states.clone()
    }

    /// Presence announcements as (account, online), in order.
    pub fn presence_sets(&self) -> Vec<(Jid, bool)> {
        self.state().presence_sets.clone()
    }

    /// Show `jid` online, or offline and last seen at `last_seen`.
    /// Subscribers who are online hear about it.
    pub fn set_presence(&self, jid: &str, online: bool, last_seen: Option<i64>) {
        let mut s = self.state();
        if online {
            s.available.insert(jid.into());
        } else {
            s.available.remove(jid);
        }
        if let Some(ts) = last_seen {
            s.last_seen.insert(jid.into(), ts);
        }
        s.announce(jid);
    }

    /// `sender` types, records or stops in `chat`, as if on their phone.
    /// Only online members hear it; chat states never queue.
    /// Favorite sticker changes the server took, as (account, hash,
    /// favorite), in order.
    pub fn sticker_favorites(&self) -> Vec<(Jid, String, bool)> {
        self.state().sticker_favorites.clone()
    }

    /// Chat changes the server accepted, as (account, chat, change).
    pub fn state_changes(&self) -> Vec<(Jid, Jid, crate::StateChange)> {
        self.state().state_changes.clone()
    }

    /// The account's phone adds a sticker to the favorites or removes it.
    /// Its linked devices hear of it as WhatsApp's app state sync would
    /// tell them.
    pub fn favorite_sticker_as(&self, jid: &str, hash: &str, media: MediaInfo, favorite: bool) {
        let mut state = self.state();
        state
            .sticker_favorites
            .push((jid.to_owned(), hash.to_owned(), favorite));
        state.deliver(
            jid,
            Event::StickerFavorite {
                hash: hash.to_owned(),
                media,
                favorite,
                ts: now_ms(),
            },
        );
    }

    pub fn chat_state_as(&self, sender: &str, chat: &str, activity: Activity) {
        self.state().chat_state(sender, chat, activity);
    }

    /// Deliver any event to `jid`, as the real server would: a rich
    /// message, a poll vote, a pin or sync progress. Queued while offline.
    pub fn push(&self, jid: &str, event: Event) {
        self.state().deliver(jid, event);
    }

    pub fn inject(&self, fault: Fault) {
        self.state().faults.push(fault);
    }

    /// Simulate the phone scanning a pairing code.
    pub fn scan(&self, code: &str, jid: &str) -> bool {
        let mut s = self.state();
        let Some(client) = s.codes.remove(code) else {
            return false;
        };
        s.pair(client, jid)
    }

    /// Drop every connection of `jid`, as a network failure would.
    pub fn disconnect(&self, jid: &str) {
        self.state()
            .clients
            .retain(|_, c| c.account.as_deref() != Some(jid));
    }

    /// Tell every connection of `jid` that the server blocked it, then
    /// drop them, as a temporary ban would.
    pub fn block(&self, jid: &str, reason: &str) {
        let mut s = self.state();
        for c in s
            .clients
            .values()
            .filter(|c| c.account.as_deref() == Some(jid))
        {
            let _ = c.tx.try_send(Event::Blocked {
                reason: reason.into(),
            });
        }
        s.clients.retain(|_, c| c.account.as_deref() != Some(jid));
    }

    /// Make new connections for `jid` fail until it is reachable again.
    pub fn set_reachable(&self, jid: &str, reachable: bool) {
        let mut s = self.state();
        if let Some(a) = s.accounts.get_mut(jid) {
            a.reachable = reachable;
        }
        if !reachable {
            s.clients.retain(|_, c| c.account.as_deref() != Some(jid));
        }
    }

    /// The phone unlinks the device: tokens stop working.
    pub fn revoke(&self, jid: &str) {
        let mut s = self.state();
        s.tokens.retain(|_, a| a != jid);
        for c in s
            .clients
            .values()
            .filter(|c| c.account.as_deref() == Some(jid))
        {
            let _ = c.tx.try_send(Event::LoggedOut);
        }
        s.clients.retain(|_, c| c.account.as_deref() != Some(jid));
    }

    /// How many read-receipt commands the server received.
    /// Played receipts the server passed on, as (listener, message ID).
    pub fn played_receipts(&self) -> Vec<(Jid, String)> {
        self.state().played.clone()
    }

    pub fn read_commands(&self) -> usize {
        self.state().reads
    }

    /// How many times the server handed message `id` to a recipient.
    pub fn deliveries(&self, id: &str) -> usize {
        self.state().deliveries.get(id).copied().unwrap_or(0)
    }

    pub fn is_online(&self, jid: &str) -> bool {
        self.state()
            .clients
            .values()
            .any(|c| c.account.as_deref() == Some(jid))
    }

    /// Open a connection. Must run inside a Tokio runtime.
    pub fn open(&self, token: Option<String>) -> Link {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(64);
        let (ev_tx, ev_rx) = mpsc::channel::<Event>(256);
        let id = {
            let mut s = self.state();
            s.next += 1;
            let id = s.next;
            let resumed = token.as_ref().and_then(|t| s.tokens.get(t).cloned());
            let blocked = |s: &State, jid: &Jid| s.accounts.get(jid).is_some_and(|a| !a.reachable);
            match resumed {
                Some(jid) if blocked(&s, &jid) => {
                    return Link {
                        commands: cmd_tx,
                        events: closed(),
                    };
                }
                Some(jid) => {
                    s.clients.insert(
                        id,
                        Client {
                            account: None,
                            tx: Outbox::new(ev_tx),
                        },
                    );
                    s.connect(id, jid, token.unwrap());
                }
                None => {
                    let code = format!("2@mock-{id}-{}", crate::new_message_id());
                    let tx = Outbox::new(ev_tx);
                    let _ = tx.try_send(Event::Pairing { code: code.clone() });
                    s.clients.insert(id, Client { account: None, tx });
                    if let Some(jid) = s.auto_pair.clone() {
                        s.pair(id, &jid);
                    } else {
                        s.codes.insert(code, id);
                    }
                }
            }
            id
        };
        let server = self.clone();
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                if !server.state().handle(id, cmd) {
                    break;
                }
            }
            server.state().clients.remove(&id);
        });
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    }
}

fn closed() -> mpsc::Receiver<Event> {
    mpsc::channel(1).1
}

impl Connector for MockServer {
    fn connect(&self, token: Option<String>) -> Link {
        self.open(token)
    }
}

impl State {
    fn pair(&mut self, client: u64, jid: &str) -> bool {
        if !self.accounts.contains_key(jid) || !self.clients.contains_key(&client) {
            return false;
        }
        let token = format!("token-{}", crate::new_message_id());
        self.tokens.insert(token.clone(), jid.into());
        self.connect(client, jid.into(), token);
        true
    }

    fn connect(&mut self, client: u64, jid: Jid, token: String) {
        let name = self
            .accounts
            .get(&jid)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let contacts: Vec<Contact> = self
            .accounts
            .iter()
            .filter(|(j, _)| **j != jid && !self.strangers.contains(*j))
            .map(|(j, a)| Contact {
                jid: j.clone(),
                name: a.name.clone(),
            })
            .collect();
        // People outside the address book are known by the names they chose.
        let pushed: Vec<Contact> = self
            .strangers
            .iter()
            .filter(|j| **j != jid)
            .filter_map(|j| {
                self.accounts.get(j).map(|a| Contact {
                    jid: j.clone(),
                    name: a.name.clone(),
                })
            })
            .collect();
        let groups: Vec<Event> = self
            .groups
            .iter()
            .filter(|(_, g)| g.members.contains(&jid))
            .flat_map(|(g_jid, g)| {
                let group = Event::Group {
                    jid: g_jid.clone(),
                    name: g.name.clone(),
                    members: g
                        .members
                        .iter()
                        .enumerate()
                        .map(|(i, m)| (m.clone(), if i == 0 { "admin" } else { "member" }.into()))
                        .collect(),
                };
                let info = self.group_info.get(g_jid).map(|info| Event::GroupInfo {
                    jid: g_jid.clone(),
                    info: info.clone(),
                });
                std::iter::once(group).chain(info)
            })
            .collect();
        let history = self
            .accounts
            .get_mut(&jid)
            .map(|a| (std::mem::take(&mut a.history), a.page));
        let Some(c) = self.clients.get_mut(&client) else {
            return;
        };
        c.account = Some(jid.clone());
        let _ = c.tx.try_send(Event::Connected {
            account: jid.clone(),
            name,
            token,
        });
        let _ = c.tx.try_send(Event::Contacts(contacts));
        if !pushed.is_empty() {
            let _ = c.tx.try_send(Event::PushNames(pushed));
        }
        for g in groups {
            let _ = c.tx.try_send(g);
        }
        if let Some((messages, page)) = history.filter(|(m, _)| !m.is_empty()) {
            let pages: Vec<_> = messages.rchunks(page).map(<[Incoming]>::to_vec).collect();
            let count = pages.len();
            for (i, messages) in pages.into_iter().enumerate() {
                let _ = c.tx.try_send(Event::History {
                    messages,
                    last: i + 1 == count,
                });
            }
        }
        let queued = self
            .accounts
            .get_mut(&jid)
            .map(|a| std::mem::take(&mut a.queue))
            .unwrap_or_default();
        for event in queued {
            self.deliver(&jid, event);
        }
    }

    fn online(&self, jid: &str) -> Vec<Outbox> {
        self.clients
            .values()
            .filter(|c| c.account.as_deref() == Some(jid))
            .map(|c| c.tx.clone())
            .collect()
    }

    /// Hand an event to an account, or queue it until the account is online.
    fn deliver(&mut self, jid: &str, event: Event) {
        let online = self.online(jid);
        if online.is_empty() {
            if let Some(a) = self.accounts.get_mut(jid) {
                a.queue.push(event);
            }
            return;
        }
        let duplicate =
            matches!(event, Event::Message(_)) && self.take(Fault::DuplicateNextDelivery);
        for tx in &online {
            let _ = tx.try_send(event.clone());
            if duplicate {
                let _ = tx.try_send(event.clone());
            }
        }
        if let Event::Message(m) = &event {
            *self.deliveries.entry(m.id.clone()).or_default() += 1;
            // Each recipient's phone confirms delivery on its own, as
            // WhatsApp does. The sender hears from every one.
            if let Some((sender, chat, left)) = self.waiting.get_mut(&m.id)
                && left.remove(jid)
            {
                let (sender, chat) = (sender.clone(), chat.clone());
                if left.is_empty() {
                    self.waiting.remove(&m.id);
                }
                self.deliver(
                    &sender,
                    Event::Receipt {
                        chat,
                        id: m.id.clone(),
                        from: jid.to_string(),
                        status: Receipt::Delivered,
                        ts: now_ms(),
                    },
                );
            }
        }
    }

    /// Tell each author that `me` read or played their messages. A group
    /// receipt names the group; a direct one names the reader.
    fn receipts(&mut self, me: &str, chat: &str, ids: Vec<(String, Jid)>, status: Receipt) {
        let seen_as = if is_group(chat) { chat } else { me }.to_string();
        for (id, sender) in ids {
            self.deliver(
                &sender,
                Event::Receipt {
                    chat: seen_as.clone(),
                    id,
                    from: me.to_string(),
                    status,
                    ts: now_ms(),
                },
            );
        }
    }

    /// Who else sees `chat`, and the chat address each of them uses.
    fn audience(&self, me: &str, chat: &str) -> Vec<(Jid, Jid)> {
        if is_group(chat) {
            self.groups
                .get(chat)
                .map(|g| {
                    g.members
                        .iter()
                        .filter(|m| *m != me)
                        .map(|m| (m.clone(), chat.to_string()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            vec![(chat.to_string(), me.to_string())]
        }
    }

    /// What a subscriber hears about `jid` right now.
    fn presence_of(&self, jid: &str) -> Event {
        Event::Presence {
            jid: jid.into(),
            online: self.available.contains(jid),
            last_seen: self.last_seen.get(jid).copied(),
        }
    }

    /// Tell everyone subscribed to `jid` about its presence. Presence never
    /// queues for offline accounts.
    fn announce(&self, jid: &str) {
        let event = self.presence_of(jid);
        let mut told = HashSet::new();
        for (subscriber, person) in &self.subscriptions {
            if person == jid && told.insert(subscriber.clone()) {
                for tx in self.online(subscriber) {
                    let _ = tx.try_send(event.clone());
                }
            }
        }
    }

    /// Hand a chat state to the chat's online audience.
    fn chat_state(&self, me: &str, chat: &str, activity: Activity) {
        for (recipient, seen_as) in self.audience(me, chat) {
            for tx in self.online(&recipient) {
                let _ = tx.try_send(Event::Typing {
                    chat: seen_as.clone(),
                    sender: me.into(),
                    activity,
                });
            }
        }
    }

    fn take(&mut self, fault: Fault) -> bool {
        match self.faults.iter().position(|f| *f == fault) {
            Some(i) => {
                self.faults.remove(i);
                true
            }
            None => false,
        }
    }

    fn reply(&self, client: u64, event: Event) {
        if let Some(c) = self.clients.get(&client) {
            let _ = c.tx.try_send(event);
        }
    }

    /// Write a file into a download's sink in pieces, as the adapter does.
    /// A file of [`PROGRESS_FROM`] bytes or more reports progress at each
    /// quarter. Faults cut the stream short, damage it or retry it once.
    fn stream(
        &mut self,
        client: u64,
        chat: &str,
        id: &str,
        bytes: &[u8],
        sink: &crate::Sink,
    ) -> Result<(), String> {
        use std::io::Write as _;
        let total = bytes.len() as u64;
        let io = |e: std::io::Error| format!("The file could not be stored: {e}");
        let mut writer = sink.open().map_err(io)?;
        if self.take(Fault::RetryNextDownload) {
            // The first host stops a third of the way; the next one works.
            writer.write_all(&bytes[..bytes.len() / 3]).map_err(io)?;
            writer.restart().map_err(io)?;
        }
        let cut = if self.take(Fault::FailNextDownload) {
            Some("The download was interrupted")
        } else if self.take(Fault::DamageNextDownload) {
            Some("The file did not pass its check. Try again")
        } else {
            None
        };
        let quarter = bytes.len().div_ceil(4).max(1);
        for (n, piece) in bytes.chunks(quarter).enumerate() {
            if let Some(reason) = cut
                && n * 2 >= 4
            {
                // Dropping the writer discards the half it got.
                return Err(reason.into());
            }
            for part in piece.chunks(STREAM_PIECE) {
                writer.write_all(part).map_err(io)?;
            }
            let received = ((n + 1) * quarter).min(bytes.len()) as u64;
            if total >= PROGRESS_FROM && received < total {
                self.reply(
                    client,
                    Event::DownloadProgress {
                        chat: chat.into(),
                        id: id.into(),
                        received,
                        total,
                    },
                );
            }
        }
        writer.finish()
    }

    /// Accept a message from `me` and hand it to its recipients. `client`
    /// gets the acknowledgment, when the sender has a connection.
    #[allow(clippy::too_many_arguments)]
    fn route(
        &mut self,
        client: Option<u64>,
        me: &str,
        id: &str,
        to: &str,
        text: String,
        quote: Option<String>,
        media: Option<(MediaInfo, Vec<u8>)>,
        extras: Extras,
    ) {
        let id = id.to_string();
        let reply = |s: &Self, event: Event| {
            if let Some(c) = client {
                s.reply(c, event);
            }
        };
        if self.take(Fault::FailNextSend) {
            reply(
                self,
                Event::SendFailed {
                    id,
                    reason: "The server refused the message".into(),
                },
            );
            return;
        }
        let first = self
            .accounts
            .get_mut(me)
            .is_some_and(|a| a.sent.insert(id.clone()));
        // The server acknowledges before it routes, as WhatsApp does.
        if !self.take(Fault::DropNextAck) {
            reply(self, Event::Ack { id: id.clone() });
        }
        if !first {
            return;
        }
        let me_name = self
            .accounts
            .get(me)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let (chat, chat_name, recipients) = if is_group(to) {
            let Some(g) = self.groups.get(to) else {
                reply(
                    self,
                    Event::SendFailed {
                        id,
                        reason: "Unknown group".into(),
                    },
                );
                return;
            };
            let members = g
                .members
                .iter()
                .filter(|m| *m != me)
                .cloned()
                .collect::<Vec<_>>();
            (to.to_string(), g.name.clone(), members)
        } else {
            if !self.accounts.contains_key(to) {
                reply(
                    self,
                    Event::SendFailed {
                        id,
                        reason: "Unknown recipient".into(),
                    },
                );
                return;
            }
            (me.to_string(), me_name.clone(), vec![to.to_string()])
        };
        // A forward names a file the server already has instead of
        // uploading it again.
        let media = media.map(|(info, bytes)| {
            if bytes.is_empty()
                && let Some(kept) = self.media.get(&info.handle)
            {
                let kept = kept.clone();
                (info, kept)
            } else {
                (info, bytes)
            }
        });
        let media = media.map(|(mut info, bytes)| {
            info.handle = format!("mock-media-{id}");
            info.size = bytes.len() as u64;
            self.media.insert(info.handle.clone(), bytes);
            info
        });
        let ts = now_ms();
        let incoming = Incoming {
            id: id.clone(),
            chat,
            chat_name,
            sender: me.to_string(),
            sender_name: me_name,
            from_me: false,
            text,
            ts,
            quote,
            // As each device does with `contextInfo.expiration`.
            expires_at: (extras.expiration > 0).then(|| ts + i64::from(extras.expiration) * 1000),
            media,
            extra: crate::Extra {
                rich: extras.rich.clone(),
                forward: crate::rich::Forward(extras.forward),
                header: None,
            },
            ..Default::default()
        };
        self.waiting.insert(
            id.clone(),
            (
                me.to_string(),
                to.to_string(),
                recipients.iter().cloned().collect(),
            ),
        );
        self.authors
            .insert(id.clone(), (me.to_string(), to.to_string()));
        let key = (!extras.secret.is_empty()).then(|| crate::PollKey {
            chat: incoming.chat.clone(),
            id: id.clone(),
            creator: me.to_string(),
            secret: extras.secret.clone(),
            options: match &extras.rich {
                Some(crate::Rich::Poll(p)) => p.options.clone(),
                _ => vec![],
            },
        });
        for r in recipients {
            self.deliver(&r, Event::Message(incoming.clone()));
            // As the adapter does, a poll's or an event's key follows it.
            if let Some(key) = &key {
                self.deliver(&r, Event::PollKeys(vec![key.clone()]));
            }
        }
    }

    /// Returns false when the connection should close.
    fn handle(&mut self, client: u64, cmd: Command) -> bool {
        if let Command::PollKeys(keys) = &cmd {
            self.primed_polls.extend(keys.iter().map(|k| k.id.clone()));
            return true;
        }
        let Some(me) = self.clients.get(&client).and_then(|c| c.account.clone()) else {
            match cmd {
                Command::Send { id, .. }
                | Command::SendMedia { id, .. }
                | Command::SendRich { id, .. }
                | Command::Respond { id, .. }
                | Command::Vote { id, .. } => self.reply(
                    client,
                    Event::SendFailed {
                        id,
                        reason: "This device is not linked".into(),
                    },
                ),
                Command::Download { chat, id, .. } => self.reply(
                    client,
                    Event::DownloadFailed {
                        chat,
                        id,
                        reason: "This device is not linked".into(),
                        gone: false,
                    },
                ),
                _ => {}
            }
            return true;
        };
        if self.hold_downloads && matches!(cmd, Command::Download { .. }) {
            // A large file into a sink reports part of its bytes, as a
            // slow download would, then waits.
            if let Command::Download {
                chat,
                id,
                handle,
                sink: Some(_),
                ..
            } = &cmd
                && let Some(total) = self.media.get(handle).map(|b| b.len() as u64)
                && total >= PROGRESS_FROM
                && !self.parked.iter().any(|(_, c)| c == &cmd)
            {
                let event = Event::DownloadProgress {
                    chat: chat.clone(),
                    id: id.clone(),
                    received: total * HELD_SHARE / 1000,
                    total,
                };
                self.reply(client, event);
            }
            self.parked.push((client, cmd));
            return true;
        }
        if let Command::SendMedia {
            id, bytes, source, ..
        } = &cmd
            && self.hold_uploads
            && !self
                .uploading
                .iter()
                .any(|(_, c)| matches!(c, Command::SendMedia { id: i, .. } if i == id))
        {
            let total = source.as_ref().map_or(bytes.len() as u64, Source::len);
            let id = id.clone();
            self.uploading.push((client, cmd));
            self.reply(
                client,
                Event::UploadProgress {
                    id,
                    sent: total / 2,
                    total,
                },
            );
            return true;
        }
        match cmd {
            Command::Send {
                id,
                to,
                text,
                quote,
                forward,
                preview,
                expiration,
                ..
            } => self.route(
                Some(client),
                &me,
                &id,
                &to,
                text,
                quote,
                None,
                Extras {
                    forward,
                    rich: preview.map(crate::Rich::Link),
                    secret: vec![],
                    expiration,
                },
            ),
            Command::SendMedia {
                id,
                to,
                media,
                bytes,
                source,
                caption,
                quote,
                forward,
                expiration,
                ..
            } => {
                // The mock keeps whole files; a source is read at once.
                let bytes = match source.map(|s| s.read_all()) {
                    Some(Ok(all)) => all,
                    Some(Err(e)) => {
                        self.reply(
                            client,
                            Event::SendFailed {
                                id,
                                reason: format!("The file could not be read: {e}"),
                            },
                        );
                        return true;
                    }
                    None => bytes,
                };
                let total = bytes.len() as u64;
                if total > 0 {
                    self.reply(
                        client,
                        Event::UploadProgress {
                            id: id.clone(),
                            sent: total,
                            total,
                        },
                    );
                }
                self.route(
                    Some(client),
                    &me,
                    &id,
                    &to,
                    caption,
                    quote,
                    Some((media, bytes)),
                    Extras {
                        forward,
                        rich: None,
                        secret: vec![],
                        expiration,
                    },
                )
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
                // A poll or an event needs its whole secret, or nobody
                // could vote or answer.
                let keyed = matches!(&rich, crate::Rich::Poll(_))
                    || matches!(&rich, crate::Rich::Card(c) if c.is_event());
                if keyed && secret.len() != 32 {
                    self.reply(
                        client,
                        Event::SendFailed {
                            id,
                            reason: "The server refused the message".into(),
                        },
                    );
                    return true;
                }
                self.created.push(Created {
                    sender: me.clone(),
                    to: to.clone(),
                    rich: rich.clone(),
                    secret: secret.len(),
                });
                self.route(
                    Some(client),
                    &me,
                    &id,
                    &to,
                    String::new(),
                    quote,
                    None,
                    Extras {
                        forward,
                        rich: Some(rich),
                        secret,
                        expiration,
                    },
                );
            }
            Command::PauseUpload { id } => {
                self.uploading
                    .retain(|(_, c)| !matches!(c, Command::SendMedia { id: i, .. } if *i == id));
            }
            Command::Download {
                chat,
                id,
                handle,
                sink,
                ..
            } => {
                self.downloads += 1;
                let event = if self.take(Fault::ExpireNextDownload)
                    || self.expired.contains(&handle)
                    || !self.media.contains_key(&handle)
                {
                    Event::DownloadFailed {
                        chat,
                        id,
                        reason: "The file is no longer on the server".into(),
                        gone: true,
                    }
                } else if let Some(sink) = sink {
                    let bytes = self.media[&handle].clone();
                    match self.stream(client, &chat, &id, &bytes, &sink) {
                        Ok(()) => Event::Downloaded {
                            chat,
                            id,
                            bytes: vec![],
                        },
                        Err(reason) => Event::DownloadFailed {
                            chat,
                            id,
                            reason,
                            gone: false,
                        },
                    }
                } else if self.take(Fault::FailNextDownload) {
                    Event::DownloadFailed {
                        chat,
                        id,
                        reason: "The download was interrupted".into(),
                        gone: false,
                    }
                } else {
                    Event::Downloaded {
                        chat,
                        id,
                        bytes: self.media[&handle].clone(),
                    }
                };
                self.reply(client, event);
            }
            Command::Picture { jid, known, full } => {
                if full {
                    self.full_lookups.push(jid.clone());
                } else {
                    self.lookups.push(jid.clone());
                }
                let picture = if self.take(Fault::SlowNextPicture) {
                    Picture::Slow {
                        wait: Some(Duration::from_secs(60)),
                    }
                } else {
                    let stored = if full {
                        self.full_pictures
                            .get(&jid)
                            .or_else(|| self.pictures.get(&jid))
                    } else {
                        self.pictures.get(&jid)
                    };
                    match stored {
                        None => Picture::Absent,
                        Some((id, _)) if known.as_ref() == Some(id) => Picture::Unchanged,
                        Some((id, bytes)) => Picture::Found {
                            id: id.clone(),
                            bytes: bytes.clone(),
                        },
                    }
                };
                self.reply(client, Event::Picture { jid, picture, full });
            }
            Command::Profile { jid } => {
                self.profile_lookups.push(jid.clone());
                let profile = if self.take(Fault::SlowNextProfile) {
                    Answer::Slow {
                        wait: Some(Duration::from_secs(60)),
                    }
                } else if self.accounts.contains_key(&jid) {
                    Answer::Found(self.profiles.get(&jid).cloned().unwrap_or_default())
                } else {
                    Answer::Failed
                };
                self.reply(client, Event::Profile { jid, profile });
            }
            Command::InviteLink { group } => {
                self.invite_lookups.push(group.clone());
                let admin = self
                    .groups
                    .get(&group)
                    .is_some_and(|g| g.members.first() == Some(&me));
                let link = if admin {
                    let code: String = group.chars().filter(char::is_ascii_alphanumeric).collect();
                    Answer::Found(format!("https://chat.whatsapp.com/{code}"))
                } else {
                    Answer::Failed
                };
                self.reply(client, Event::InviteLink { group, link });
            }
            Command::Block { jid, block } => {
                if block {
                    self.blocked.insert(jid.clone());
                } else {
                    self.blocked.remove(&jid);
                }
                self.note_block(client, &me, &jid, block);
                self.reply(
                    client,
                    Event::BlockChanged {
                        jid,
                        blocked: block,
                        ok: true,
                    },
                );
            }
            Command::Read { chat, ids } => {
                self.reads += 1;
                self.receipts(&me, &chat, ids, Receipt::Read);
            }
            Command::Played { chat, ids } => {
                for (id, _) in &ids {
                    self.played.push((me.clone(), id.clone()));
                }
                self.receipts(&me, &chat, ids, Receipt::Played);
            }
            Command::React {
                chat, id, emoji, ..
            } => {
                let name = self
                    .accounts
                    .get(&me)
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                for (recipient, seen_as) in self.audience(&me, &chat) {
                    self.deliver(
                        &recipient,
                        Event::Reaction {
                            chat: seen_as,
                            id: id.clone(),
                            sender: me.clone(),
                            sender_name: name.clone(),
                            emoji: emoji.clone(),
                        },
                    );
                }
            }
            Command::Vote {
                id,
                chat,
                poll,
                author,
                options,
                key,
            } => {
                // WhatsApp's server never sees a vote's options; the mock
                // refuses a vote without a whole secret as a client would.
                if key.secret.len() != 32 || self.take(Fault::FailNextSend) {
                    self.reply(
                        client,
                        Event::SendFailed {
                            id,
                            reason: "The server refused the vote".into(),
                        },
                    );
                    return true;
                }
                self.reply(client, Event::Ack { id });
                self.votes.push(CastVote {
                    voter: me.clone(),
                    chat: chat.clone(),
                    poll: poll.clone(),
                    author,
                    options: options.clone(),
                });
                for (recipient, seen_as) in self.audience(&me, &chat) {
                    self.deliver(
                        &recipient,
                        Event::PollVote {
                            chat: seen_as,
                            id: poll.clone(),
                            voter: me.clone(),
                            options: options.clone(),
                            ts: now_ms(),
                        },
                    );
                }
            }
            Command::PollKeys(_) => {}
            Command::Respond {
                id,
                chat,
                event,
                author,
                response,
                key,
            } => {
                if key.secret.len() != 32 || self.take(Fault::FailNextSend) {
                    self.reply(
                        client,
                        Event::SendFailed {
                            id,
                            reason: "The server refused the answer".into(),
                        },
                    );
                    return true;
                }
                self.reply(client, Event::Ack { id });
                self.responses.push(CastResponse {
                    responder: me.clone(),
                    chat: chat.clone(),
                    event: event.clone(),
                    author,
                    response,
                });
                for (recipient, seen_as) in self.audience(&me, &chat) {
                    self.deliver(
                        &recipient,
                        Event::EventResponse {
                            chat: seen_as,
                            id: event.clone(),
                            responder: me.clone(),
                            response,
                            ts: now_ms(),
                        },
                    );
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
                if self
                    .authors
                    .get(&id)
                    .is_some_and(|(author, _)| *author == me)
                {
                    self.edits.push(RoutedEdit {
                        id: id.clone(),
                        text: text.clone(),
                        media: media.map(|m| m.kind),
                        mentions,
                        preview,
                    });
                    for (recipient, seen_as) in self.audience(&me, &chat) {
                        self.deliver(
                            &recipient,
                            Event::Edited {
                                chat: seen_as,
                                id: id.clone(),
                                text: text.clone(),
                            },
                        );
                    }
                }
            }
            Command::Revoke { chat, id } => {
                if self
                    .authors
                    .get(&id)
                    .is_some_and(|(author, _)| *author == me)
                {
                    for (recipient, seen_as) in self.audience(&me, &chat) {
                        self.deliver(
                            &recipient,
                            Event::Revoked {
                                chat: seen_as,
                                id: id.clone(),
                            },
                        );
                    }
                }
            }
            Command::ResyncHistory => {
                self.resyncs += 1;
                let history = self
                    .accounts
                    .get(&me)
                    .map(|a| a.history.clone())
                    .unwrap_or_default();
                self.reply(
                    client,
                    Event::History {
                        messages: history,
                        last: true,
                    },
                );
            }
            Command::FetchOlder {
                chat,
                oldest_ts,
                count,
                ..
            } => {
                self.older += 1;
                let mut older: Vec<Incoming> = self
                    .accounts
                    .get(&me)
                    .map(|a| {
                        a.phone
                            .iter()
                            .filter(|m| m.chat == chat && m.ts < oldest_ts)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                older.sort_by_key(|m| std::cmp::Reverse(m.ts));
                older.truncate(count as usize);
                let response = if older.is_empty() {
                    Event::NoOlderMessages { chat }
                } else {
                    Event::History {
                        messages: older,
                        last: true,
                    }
                };
                self.reply(client, response);
            }
            Command::Subscribe { jid } => {
                self.subscriptions.push((me.clone(), jid.clone()));
                let event = self.presence_of(&jid);
                self.reply(client, event);
            }
            Command::ChatState { chat, activity } => {
                self.chat_states.push((me.clone(), chat.clone(), activity));
                self.chat_state(&me, &chat, activity);
            }
            Command::Presence { online } => {
                self.presence_sets.push((me.clone(), online));
                if online {
                    self.available.insert(me.clone());
                } else {
                    self.available.remove(&me);
                    self.last_seen.insert(me.clone(), now_ms());
                }
                self.announce(&me);
            }
            Command::FavoriteSticker {
                hash,
                media,
                favorite,
            } => {
                let ok = !self.take(Fault::FailNextAppState);
                if ok {
                    self.sticker_favorites
                        .push((me.clone(), hash.clone(), favorite));
                    // The account's other devices hear of it.
                    let others: Vec<u64> = self
                        .clients
                        .iter()
                        .filter(|(id, c)| **id != client && c.account.as_deref() == Some(&me))
                        .map(|(id, _)| *id)
                        .collect();
                    for other in others {
                        self.reply(
                            other,
                            Event::StickerFavorite {
                                hash: hash.clone(),
                                media: media.clone(),
                                favorite,
                                ts: now_ms(),
                            },
                        );
                    }
                }
                self.reply(client, Event::StickerFavoriteSent { hash, ok });
            }
            Command::SyncState { tag, chat, change } => {
                let ok = !self.take(Fault::FailNextAppState);
                if ok {
                    // The account's other devices hear of list, favorite,
                    // quick reply, sticker and contact changes.
                    if let Some(event) = echo(&chat, &change) {
                        let others: Vec<u64> = self
                            .clients
                            .iter()
                            .filter(|(id, c)| **id != client && c.account.as_deref() == Some(&me))
                            .map(|(id, _)| *id)
                            .collect();
                        for other in others {
                            self.reply(other, event.clone());
                        }
                    }
                    self.state_changes.push((me.clone(), chat, change));
                }
                self.reply(client, Event::StateSent { tag, ok });
            }
            cmd @ (Command::Account
            | Command::SetAccount(_)
            | Command::Privacy
            | Command::SetPrivacy(_)
            | Command::Blocklist) => self.account_command(client, &me, cmd),
            Command::Logout => {
                self.tokens.retain(|_, a| *a != me);
                self.reply(client, Event::LoggedOut);
                self.clients.remove(&client);
                return false;
            }
        }
        true
    }
}

/// What another device of the account hears when one sends `change`, as
/// app state sync tells it. Chat state that Sup tests apply through
/// scripted connections stays out.
fn echo(chat: &str, change: &crate::StateChange) -> Option<Event> {
    use crate::StateChange as S;
    let ts = now_ms();
    Some(match change.clone() {
        S::List {
            id,
            name,
            color,
            predefined,
            list_type,
            order,
            deleted,
        } => Event::List {
            id,
            name,
            color,
            kind: crate::ListKind::Custom,
            predefined,
            list_type,
            order,
            deleted,
            ts,
        },
        S::ListChat { id, on } => Event::ListChat {
            id,
            chat: chat.to_owned(),
            on,
            ts,
        },
        S::Favorites(chats) => Event::Favorites { chats, ts },
        S::QuickReply(reply) => Event::QuickReply { reply, ts },
        S::RemoveRecentSticker { hash, last_sent } => Event::RecentStickerRemoved {
            hash,
            until: last_sent,
        },
        S::Contact { full_name, .. } => Event::Contacts(vec![crate::Contact {
            jid: chat.to_owned(),
            name: full_name,
        }]),
        _ => return None,
    })
}

/// A scripted contact for mock mode. It reads each message after `delay`,
/// then replies with `reply(text)`. In groups it replies only when its first
/// name appears in the text.
pub fn spawn_bot(
    server: &MockServer,
    jid: &str,
    reply: fn(&str) -> String,
    delay: Duration,
) -> tokio::task::JoinHandle<()> {
    let jid = jid.to_string();
    let first_name = server
        .state()
        .accounts
        .get(&jid)
        .map(|a| a.name.split(' ').next().unwrap_or("").to_lowercase())
        .unwrap_or_default();
    let mut link = {
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (ev_tx, ev_rx) = mpsc::channel(256);
        let mut s = server.state();
        s.next += 1;
        let id = s.next;
        s.clients.insert(
            id,
            Client {
                account: None,
                tx: Outbox::new(ev_tx),
            },
        );
        let token = format!("bot-{jid}");
        s.tokens.insert(token.clone(), jid.clone());
        s.connect(id, jid.clone(), token);
        // Scripted contacts stay online, so presence shows them that way.
        s.available.insert(jid.clone());
        drop(s);
        let server = server.clone();
        let mut cmd_rx: mpsc::Receiver<Command> = cmd_rx;
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                if !server.state().handle(id, cmd) {
                    break;
                }
            }
        });
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    };
    tokio::spawn(async move {
        while let Some(event) = link.events.recv().await {
            // A poll or an event in a direct chat gets a vote on its first
            // option or a "Going" after a moment.
            if let Event::PollKeys(keys) = &event {
                for key in keys.iter().filter(|k| !is_group(&k.chat)) {
                    tokio::time::sleep(delay).await;
                    let id = crate::new_message_id();
                    let command = match key.options.first() {
                        Some(first) => Command::Vote {
                            id,
                            chat: key.chat.clone(),
                            poll: key.id.clone(),
                            author: key.creator.clone(),
                            options: vec![first.clone()],
                            key: key.clone(),
                        },
                        None => Command::Respond {
                            id,
                            chat: key.chat.clone(),
                            event: key.id.clone(),
                            author: key.creator.clone(),
                            response: crate::Rsvp::Going,
                            key: key.clone(),
                        },
                    };
                    let _ = link.commands.send(command).await;
                }
                continue;
            }
            let Event::Message(m) = event else { continue };
            let m = match (&m.extra.rich, m.text.is_empty()) {
                // Created content gets a reply that names it.
                (Some(rich), true) => {
                    let label = rich.label(false, &|j: &str| j.to_string());
                    Incoming { text: label, ..m }
                }
                _ => m,
            };
            if is_group(&m.chat) && !m.text.to_lowercase().contains(&first_name) {
                continue;
            }
            tokio::time::sleep(delay).await;
            let _ = link
                .commands
                .send(Command::Read {
                    chat: m.chat.clone(),
                    ids: vec![(m.id.clone(), m.sender.clone())],
                })
                .await;
            // A voice note gets played too, so its microphone turns blue.
            if m.media
                .as_ref()
                .is_some_and(|i| i.kind == crate::MediaKind::Voice)
            {
                let _ = link
                    .commands
                    .send(Command::Played {
                        chat: m.chat.clone(),
                        ids: vec![(m.id.clone(), m.sender.clone())],
                    })
                    .await;
            }
            let to = if is_group(&m.chat) {
                m.chat.clone()
            } else {
                m.sender.clone()
            };
            // Type for a moment first, as a person would.
            let _ = link
                .commands
                .send(Command::ChatState {
                    chat: to.clone(),
                    activity: Activity::Typing,
                })
                .await;
            tokio::time::sleep(delay).await;
            let _ = link
                .commands
                .send(Command::Send {
                    id: crate::new_message_id(),
                    to,
                    text: reply(match (&m.media, m.text.as_str()) {
                        (Some(media), "") => media.kind.label(),
                        _ => &m.text,
                    }),
                    quote: Some(m.id),
                    mentions: vec![],
                    forward: 0,
                    preview: None,
                    expiration: 0,
                })
                .await;
        }
    })
}

/// What a send carries besides its text and file.
#[derive(Default)]
struct Extras {
    forward: u32,
    /// A link preview or created content.
    rich: Option<crate::Rich>,
    /// A poll's or an event's secret. Recipients get its key.
    secret: Vec<u8>,
    /// The disappearing-message timer the send carried, in seconds.
    expiration: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The next event, skipping address book and group details.
    async fn next(link: &mut Link) -> Event {
        loop {
            let e = tokio::time::timeout(Duration::from_secs(2), link.events.recv())
                .await
                .expect("event in time")
                .expect("connection open");
            if !matches!(e, Event::Contacts(_) | Event::Group { .. }) {
                return e;
            }
        }
    }

    #[tokio::test]
    async fn link_sends_contacts_groups_history_and_revokes() {
        let s = server();
        s.group(
            "g@g.us",
            "Mock group",
            &["a@s.whatsapp.net", "b@s.whatsapp.net"],
        );
        let old = |i: i64| Incoming {
            id: format!("h{i}"),
            chat: "b@s.whatsapp.net".into(),
            sender: "b@s.whatsapp.net".into(),
            text: format!("old {i}"),
            ts: 1_000 + i,
            ..Default::default()
        };
        s.seed_history("a@s.whatsapp.net", (0..5).map(old).collect(), 2);
        let mut link = s.open(None);
        let Event::Pairing { code } = next(&mut link).await else {
            panic!()
        };
        s.scan(&code, "a@s.whatsapp.net");
        let mut seen = vec![];
        while let Ok(Some(e)) =
            tokio::time::timeout(Duration::from_millis(200), link.events.recv()).await
        {
            seen.push(e);
        }
        assert!(
            seen.iter()
                .any(|e| matches!(e, Event::Contacts(c) if c.len() == 1 && c[0].name == "Bo Mock"))
        );
        assert!(
            seen.iter()
                .any(|e| matches!(e, Event::Group { members, .. } if members[0].1 == "admin"))
        );
        let pages: Vec<_> = seen
            .iter()
            .filter_map(|e| match e {
                Event::History { messages, last } => Some((messages.len(), *last)),
                _ => None,
            })
            .collect();
        assert_eq!(
            pages,
            [(2, false), (2, false), (1, true)],
            "newest page first"
        );
        s.revoke_message("b@s.whatsapp.net", "a@s.whatsapp.net", "h4");
        assert_eq!(
            next(&mut link).await,
            Event::Revoked {
                chat: "b@s.whatsapp.net".into(),
                id: "h4".into()
            }
        );
    }

    fn server() -> MockServer {
        let s = MockServer::new();
        s.register("a@s.whatsapp.net", "Ada Mock");
        s.register("b@s.whatsapp.net", "Bo Mock");
        s
    }

    async fn linked(s: &MockServer, jid: &str) -> (Link, String) {
        let mut link = s.open(None);
        let Event::Pairing { code } = next(&mut link).await else {
            panic!()
        };
        assert!(s.scan(&code, jid));
        let Event::Connected { token, .. } = next(&mut link).await else {
            panic!()
        };
        (link, token)
    }

    #[tokio::test]
    async fn pairing_resume_and_logout() {
        let s = server();
        let (link, token) = linked(&s, "a@s.whatsapp.net").await;
        assert!(!s.scan("2@unknown", "a@s.whatsapp.net"));
        drop(link);
        let mut again = s.open(Some(token.clone()));
        assert!(
            matches!(next(&mut again).await, Event::Connected { .. }),
            "the token resumes"
        );
        again.commands.send(Command::Logout).await.unwrap();
        assert_eq!(next(&mut again).await, Event::LoggedOut);
        let mut after = s.open(Some(token));
        assert!(
            matches!(next(&mut after).await, Event::Pairing { .. }),
            "a revoked token pairs again"
        );
    }

    #[tokio::test]
    async fn send_ack_receipts_and_offline_queue() {
        let s = server();
        let (mut a, _) = linked(&s, "a@s.whatsapp.net").await;
        let send = |id: &str| Command::Send {
            id: id.into(),
            to: "b@s.whatsapp.net".into(),
            text: "hi".into(),
            quote: None,
            mentions: vec![],
            forward: 0,
            preview: None,
            expiration: 0,
        };
        a.commands.send(send("m1")).await.unwrap();
        assert_eq!(next(&mut a).await, Event::Ack { id: "m1".into() });
        assert_eq!(
            s.deliveries("m1"),
            0,
            "B is offline, so the server queues it"
        );
        let (mut b, _) = linked(&s, "b@s.whatsapp.net").await;
        let Event::Message(m) = next(&mut b).await else {
            panic!()
        };
        assert_eq!((m.id.as_str(), m.chat.as_str()), ("m1", "a@s.whatsapp.net"));
        let receipt = |e: Event| match e {
            Event::Receipt {
                chat,
                id,
                from,
                status,
                ts,
            } => {
                assert!(ts > 0);
                (chat, id, from, status)
            }
            other => panic!("expected a receipt, got {other:?}"),
        };
        let b_jid = "b@s.whatsapp.net".to_string();
        assert_eq!(
            receipt(next(&mut a).await),
            (
                b_jid.clone(),
                "m1".into(),
                b_jid.clone(),
                Receipt::Delivered
            )
        );
        b.commands
            .send(Command::Read {
                chat: m.chat.clone(),
                ids: vec![("m1".into(), m.sender.clone())],
            })
            .await
            .unwrap();
        assert_eq!(
            receipt(next(&mut a).await),
            (b_jid.clone(), "m1".into(), b_jid.clone(), Receipt::Read)
        );
        b.commands
            .send(Command::Played {
                chat: m.chat,
                ids: vec![("m1".into(), m.sender)],
            })
            .await
            .unwrap();
        assert_eq!(
            receipt(next(&mut a).await),
            (b_jid.clone(), "m1".into(), b_jid.clone(), Receipt::Played)
        );
        assert_eq!(s.played_receipts(), [(b_jid, "m1".to_string())]);
        // A retry with the same ID gets an ack but no second delivery.
        a.commands.send(send("m1")).await.unwrap();
        assert_eq!(next(&mut a).await, Event::Ack { id: "m1".into() });
        assert_eq!(s.deliveries("m1"), 1);
    }

    #[tokio::test]
    async fn media_routes_downloads_and_expires() {
        let s = server();
        let (mut a, _) = linked(&s, "a@s.whatsapp.net").await;
        let (mut b, _) = linked(&s, "b@s.whatsapp.net").await;
        let photo = MediaInfo {
            kind: crate::MediaKind::Photo,
            mime: "image/png".into(),
            thumbnail: vec![1, 2, 3],
            ..Default::default()
        };
        a.commands
            .send(Command::SendMedia {
                id: "p1".into(),
                to: "b@s.whatsapp.net".into(),
                media: photo,
                bytes: vec![9; 1000],
                source: None,
                caption: "مرحبا sunset".into(),
                quote: None,
                mentions: vec![],
                forward: 0,
                expiration: 0,
            })
            .await
            .unwrap();
        assert_eq!(
            next(&mut a).await,
            Event::UploadProgress {
                id: "p1".into(),
                sent: 1000,
                total: 1000
            }
        );
        assert_eq!(next(&mut a).await, Event::Ack { id: "p1".into() });
        let Event::Message(m) = next(&mut b).await else {
            panic!()
        };
        let media = m.media.expect("media metadata");
        assert_eq!((m.text.as_str(), media.size), ("مرحبا sunset", 1000));
        assert_eq!(media.thumbnail, [1, 2, 3]);
        let download = |handle: &str| Command::Download {
            chat: m.chat.clone(),
            id: "p1".into(),
            handle: handle.into(),
            sender: String::new(),
            mine: false,
            recover: true,
            sink: None,
        };
        b.commands.send(download(&media.handle)).await.unwrap();
        assert!(matches!(
            next(&mut b).await,
            Event::Downloaded { bytes, .. } if bytes.len() == 1000
        ));
        s.inject(Fault::FailNextDownload);
        b.commands.send(download(&media.handle)).await.unwrap();
        assert!(matches!(
            next(&mut b).await,
            Event::DownloadFailed { gone: false, .. }
        ));
        s.expire_media(&media.handle);
        b.commands.send(download(&media.handle)).await.unwrap();
        assert!(matches!(
            next(&mut b).await,
            Event::DownloadFailed { gone: true, .. }
        ));
        s.seed_media("seeded", vec![7; 3]);
        s.hold_downloads(true);
        b.commands.send(download("seeded")).await.unwrap();
        b.commands.send(download("seeded")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(s.parked_downloads(), 2);
        s.hold_downloads(false);
        for _ in 0..2 {
            assert!(matches!(next(&mut b).await, Event::Downloaded { .. }));
        }
        assert_eq!(s.downloads(), 5);
    }

    /// What a test sink holds: bytes so far, the finished file and how
    /// many restarts it took.
    type Held = (Vec<u8>, Option<Vec<u8>>, usize);

    /// A sink that keeps what it gets, for the stream checks.
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Held>>);

    struct KeptWriter(Kept);

    impl std::io::Write for KeptWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            (self.0).0.lock().unwrap().0.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl crate::SinkWriter for KeptWriter {
        fn restart(&mut self) -> std::io::Result<()> {
            let mut k = (self.0).0.lock().unwrap();
            k.0.clear();
            k.2 += 1;
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<(), String> {
            let mut k = (self.0).0.lock().unwrap();
            k.1 = Some(std::mem::take(&mut k.0));
            Ok(())
        }
    }

    impl Kept {
        fn sink(&self) -> crate::Sink {
            let kept = self.clone();
            crate::Sink::new(move || {
                kept.0.lock().unwrap().0.clear();
                Ok(Box::new(KeptWriter(kept.clone())))
            })
        }
        fn stored(&self) -> Option<Vec<u8>> {
            self.0.lock().unwrap().1.clone()
        }
    }

    #[tokio::test]
    async fn downloads_into_a_sink_stream_report_quarters_and_drop_damage() {
        let s = server();
        let (mut b, _) = linked(&s, "b@s.whatsapp.net").await;
        let big: Vec<u8> = (0..(PROGRESS_FROM * 2) as usize)
            .map(|i| (i % 253) as u8)
            .collect();
        s.seed_media("big", big.clone());
        s.seed_media("small", vec![4; 10]);
        let download = |handle: &str, sink: &Kept| Command::Download {
            chat: "a@s.whatsapp.net".into(),
            id: handle.into(),
            handle: handle.into(),
            sender: String::new(),
            mine: false,
            recover: false,
            sink: Some(sink.sink()),
        };
        let kept = Kept::default();
        b.commands.send(download("big", &kept)).await.unwrap();
        let mut seen = vec![];
        loop {
            match next(&mut b).await {
                Event::DownloadProgress {
                    received, total, ..
                } => seen.push((received, total)),
                Event::Downloaded { bytes, .. } => {
                    assert!(bytes.is_empty(), "the sink has the file");
                    break;
                }
                e => panic!("unexpected {e:?}"),
            }
        }
        let total = big.len() as u64;
        assert_eq!(
            seen,
            [
                (total / 4, total),
                (total / 2, total),
                (total * 3 / 4, total)
            ]
        );
        assert_eq!(kept.stored().as_deref(), Some(&big[..]));

        // A small file reports nothing before it lands.
        let small = Kept::default();
        b.commands.send(download("small", &small)).await.unwrap();
        assert!(matches!(next(&mut b).await, Event::Downloaded { .. }));
        assert_eq!(small.stored(), Some(vec![4; 10]));

        // A retry restarts the writer and still stores the file whole.
        let retried = Kept::default();
        s.inject(Fault::RetryNextDownload);
        b.commands.send(download("big", &retried)).await.unwrap();
        while !matches!(next(&mut b).await, Event::Downloaded { .. }) {}
        assert_eq!(retried.stored().as_deref(), Some(&big[..]));
        assert_eq!(retried.0.lock().unwrap().2, 1, "one restart");

        // A damaged stream is never finished.
        let damaged = Kept::default();
        s.inject(Fault::DamageNextDownload);
        b.commands.send(download("big", &damaged)).await.unwrap();
        loop {
            match next(&mut b).await {
                Event::DownloadProgress { received, .. } => assert!(received <= total / 2),
                Event::DownloadFailed { gone, .. } => {
                    assert!(!gone);
                    break;
                }
                e => panic!("unexpected {e:?}"),
            }
        }
        assert_eq!(damaged.stored(), None);

        // A held download reports part of its bytes and waits.
        s.hold_downloads(true);
        let held = Kept::default();
        b.commands.send(download("big", &held)).await.unwrap();
        assert_eq!(
            next(&mut b).await,
            Event::DownloadProgress {
                chat: "a@s.whatsapp.net".into(),
                id: "big".into(),
                received: total * HELD_SHARE / 1000,
                total,
            }
        );
        s.hold_downloads(false);
        while !matches!(next(&mut b).await, Event::Downloaded { .. }) {}
        assert_eq!(held.stored().as_deref(), Some(&big[..]));
    }

    #[tokio::test]
    async fn group_receipts_name_each_member() {
        let s = server();
        s.register("c@s.whatsapp.net", "Cy Mock");
        s.group(
            "g@g.us",
            "Mock group",
            &["a@s.whatsapp.net", "b@s.whatsapp.net", "c@s.whatsapp.net"],
        );
        let (mut a, _) = linked(&s, "a@s.whatsapp.net").await;
        let (mut b, _) = linked(&s, "b@s.whatsapp.net").await;
        a.commands
            .send(Command::Send {
                id: "g1".into(),
                to: "g@g.us".into(),
                text: "voice".into(),
                quote: None,
                mentions: vec![],
                forward: 0,
                preview: None,
                expiration: 0,
            })
            .await
            .unwrap();
        assert_eq!(next(&mut a).await, Event::Ack { id: "g1".into() });
        let Event::Message(m) = next(&mut b).await else {
            panic!()
        };
        let mut seen = vec![];
        let mut take = |e: Event| {
            let Event::Receipt {
                chat, from, status, ..
            } = e
            else {
                panic!("expected a receipt, got {e:?}")
            };
            assert_eq!(chat, "g@g.us", "group receipts name the group");
            seen.push((from, status));
        };
        take(next(&mut a).await);
        b.commands
            .send(Command::Played {
                chat: m.chat.clone(),
                ids: vec![(m.id.clone(), m.sender.clone())],
            })
            .await
            .unwrap();
        take(next(&mut a).await);
        // C was offline. Its delivery comes when it connects.
        let (_c, _) = linked(&s, "c@s.whatsapp.net").await;
        take(next(&mut a).await);
        assert_eq!(
            seen,
            [
                ("b@s.whatsapp.net".to_string(), Receipt::Delivered),
                ("b@s.whatsapp.net".to_string(), Receipt::Played),
                ("c@s.whatsapp.net".to_string(), Receipt::Delivered),
            ]
        );
    }

    #[tokio::test]
    async fn faults_and_groups() {
        let s = server();
        s.register("c@s.whatsapp.net", "Cy Mock");
        s.group(
            "g@g.us",
            "Mock group",
            &["a@s.whatsapp.net", "b@s.whatsapp.net", "c@s.whatsapp.net"],
        );
        let (mut a, _) = linked(&s, "a@s.whatsapp.net").await;
        let (mut b, _) = linked(&s, "b@s.whatsapp.net").await;
        s.inject(Fault::FailNextSend);
        a.commands
            .send(Command::Send {
                id: "x".into(),
                to: "g@g.us".into(),
                text: "hey".into(),
                quote: None,
                mentions: vec![],
                forward: 0,
                preview: None,
                expiration: 0,
            })
            .await
            .unwrap();
        assert!(matches!(next(&mut a).await, Event::SendFailed { .. }));
        s.inject(Fault::DuplicateNextDelivery);
        s.inject(Fault::DropNextAck);
        a.commands
            .send(Command::Send {
                id: "g1".into(),
                to: "g@g.us".into(),
                text: "hey".into(),
                quote: None,
                mentions: vec![],
                forward: 0,
                preview: None,
                expiration: 0,
            })
            .await
            .unwrap();
        let Event::Message(m1) = next(&mut b).await else {
            panic!()
        };
        let Event::Message(m2) = next(&mut b).await else {
            panic!()
        };
        assert_eq!(m1, m2, "the duplicate fault repeats the delivery");
        assert_eq!(m1.chat, "g@g.us");
        // B's delivery comes once, even for a repeated delivery.
        assert!(matches!(
            next(&mut a).await,
            Event::Receipt {
                status: Receipt::Delivered,
                ..
            }
        ));
        s.set_reachable("a@s.whatsapp.net", false);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), a.events.recv())
                .await
                .unwrap()
                .is_none()
        );
        assert!(!s.is_online("a@s.whatsapp.net"));
    }
}
