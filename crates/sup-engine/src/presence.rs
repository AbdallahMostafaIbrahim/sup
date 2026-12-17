//! Presence, typing and read receipt preferences. Traffic rules:
//!
//! - Presence subscriptions follow the user. One goes out when the user
//!   opens a one-to-one chat, as WhatsApp Web does, at most one every
//!   [`Config::presence_gap`]. Flipping through chats subscribes only to
//!   the last one. The same person waits [`Config::presence_refresh`]
//!   before a second subscription on one connection. Nothing subscribes in
//!   bulk, and a reconnect subscribes again only to the chat on screen.
//! - Our own typing goes out only when [`keys::SEND_TYPING`] is on (off by
//!   default). "Typing" repeats at most every [`Config::typing_renew`] while
//!   the user keeps typing, "paused" follows only a "typing" or "recording"
//!   we sent, and chat states go out at most one every
//!   [`Config::typing_gap`].
//! - Sup never announces itself online unless [`keys::APPEAR_ONLINE`] is on
//!   (off by default), and then only while the window has focus. Changes go
//!   out at most one every [`Config::online_gap`]. Offline goes out only
//!   after an online.
//! - [`keys::READ_RECEIPTS`] off sends no read receipts at all.
//!
//! The UI saves these switches as UI state. The engine reads them from the
//! archive at startup and watches their saves, so a receipt never goes out
//! before the saved setting applies.
//!
//! [`Config::presence_gap`]: crate::Config::presence_gap
//! [`Config::presence_refresh`]: crate::Config::presence_refresh
//! [`Config::typing_renew`]: crate::Config::typing_renew
//! [`Config::typing_gap`]: crate::Config::typing_gap
//! [`Config::online_gap`]: crate::Config::online_gap

use crate::{Update, Worker};
use std::time::Instant;
use sup_protocol::{Activity, Command};

/// UI state keys for the switches the engine obeys. Values are `on` or
/// `off`.
pub mod keys {
    /// Send read receipts. On by default.
    pub const READ_RECEIPTS: &str = "settings.read-receipts";
    /// Subscribe to the presence of the person in an open one-to-one chat
    /// and show typing and online. On by default.
    pub const PRESENCE: &str = "settings.presence";
    /// Send our own typing and recording states. Off by default.
    pub const SEND_TYPING: &str = "settings.send-typing";
    /// Appear online while the Sup window has focus. Off by default.
    pub const APPEAR_ONLINE: &str = "settings.appear-online";
}

/// Chat states waiting for their turn. Each chat keeps only its latest.
const TYPING_QUEUE: usize = 4;

/// The switches, with their defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Switches {
    pub receipts: bool,
    pub presence: bool,
    pub typing: bool,
    pub online: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Self {
            receipts: true,
            presence: true,
            typing: false,
            online: false,
        }
    }
}

impl Switches {
    /// Apply one saved value. Returns false for keys it does not own.
    pub fn apply(&mut self, key: &str, value: Option<&str>) -> bool {
        let defaults = Self::default();
        let on = |default: bool| value.map_or(default, |v| v == "on");
        match key {
            keys::READ_RECEIPTS => self.receipts = on(defaults.receipts),
            keys::PRESENCE => self.presence = on(defaults.presence),
            keys::SEND_TYPING => self.typing = on(defaults.typing),
            keys::APPEAR_ONLINE => self.online = on(defaults.online),
            _ => return false,
        }
        true
    }
}

/// Presence and chat state bookkeeping for one engine.
#[derive(Default)]
pub(crate) struct Presence {
    pub switches: Switches,
    /// The one-to-one chat on screen.
    watching: Option<String>,
    /// The next subscription, when its turn comes.
    want: Option<String>,
    pub due: Option<Instant>,
    /// People subscribed on this connection, and when.
    subscribed: std::collections::HashMap<String, Instant>,
    /// The last chat state we sent: chat, activity and when.
    sent: Option<(String, Activity, Instant)>,
    /// Chat states waiting for their turn.
    typing: std::collections::VecDeque<(String, Activity)>,
    pub typing_due: Option<Instant>,
    /// The window has focus.
    focused: bool,
    /// What the server last heard about our own presence.
    announced: Option<bool>,
    pub online_due: Option<Instant>,
}

impl<P: Fn(Update)> Worker<P> {
    /// Read the switches from saved UI state.
    pub(crate) fn load_switches(&mut self) {
        for (key, value) in self.report(self.store.archive.states()).unwrap_or_default() {
            self.presence.switches.apply(&key, Some(&value));
        }
    }

    /// A UI state save. Switches take effect at once.
    pub(crate) async fn switch_saved(&mut self, key: &str, value: Option<&str>) {
        let before = self.presence.switches;
        if !self.presence.switches.apply(key, value) {
            return;
        }
        let now = self.presence.switches;
        if before.presence && !now.presence {
            self.presence.want = None;
        }
        if !before.presence
            && now.presence
            && let Some(jid) = self.presence.watching.clone()
        {
            self.want_presence(jid).await;
        }
        // Clear a "typing" the other side still shows.
        if before.typing && !now.typing {
            self.presence.typing.clear();
            if let Some((chat, activity, _)) = self.presence.sent.clone()
                && activity != Activity::Idle
            {
                self.presence.typing.push_back((chat, Activity::Idle));
                self.pump_typing().await;
            }
        }
        if before.online != now.online {
            self.want_online().await;
        }
    }

    pub fn receipts_on(&self) -> bool {
        self.presence.switches.receipts
    }

    /// The user opened a chat, or left the chat list with none open.
    pub(crate) async fn watch(&mut self, chat: Option<String>) {
        let chat = chat.filter(|c| !c.is_empty() && !sup_protocol::is_group(c));
        self.presence.watching = chat.clone();
        match chat {
            Some(jid) => self.want_presence(jid).await,
            None => self.presence.want = None,
        }
    }

    async fn want_presence(&mut self, jid: String) {
        if !self.presence.switches.presence {
            return;
        }
        let refresh = self.config.presence_refresh;
        if self
            .presence
            .subscribed
            .get(&jid)
            .is_some_and(|at| at.elapsed() < refresh)
        {
            self.presence.want = None;
            return;
        }
        // Only the latest chat counts: flipping through chats never
        // subscribes to each one.
        self.presence.want = Some(jid);
        self.pump_presence().await;
    }

    pub(crate) fn presence_wait(&self) -> bool {
        self.online && self.presence.due.is_some() && self.presence.want.is_some()
    }

    pub(crate) async fn pump_presence(&mut self) {
        if !self.online || self.presence.due.is_some_and(|t| t > Instant::now()) {
            return;
        }
        self.presence.due = None;
        let Some(jid) = self.presence.want.take() else {
            return;
        };
        let now = Instant::now();
        self.presence.subscribed.insert(jid.clone(), now);
        self.presence.due = Some(now + self.config.presence_gap);
        self.command(Command::Subscribe { jid }).await;
    }

    /// The UI reports what the user is doing in the composer.
    pub(crate) async fn typing(&mut self, chat: String, activity: Activity) {
        if chat.is_empty() || !self.presence.switches.typing || self.locked {
            return;
        }
        let renew = self.config.typing_renew;
        let last = self
            .presence
            .sent
            .as_ref()
            .filter(|(c, ..)| *c == chat)
            .map(|(_, a, at)| (*a, *at));
        match (activity, last) {
            // Still typing: nothing new to say yet.
            (a, Some((b, at))) if a == b && (a == Activity::Idle || at.elapsed() < renew) => {
                self.presence.typing.retain(|(c, _)| *c != chat);
                return;
            }
            // Nothing to clear: the other side never saw us type.
            (Activity::Idle, None | Some((Activity::Idle, _))) => {
                self.presence.typing.retain(|(c, _)| *c != chat);
                return;
            }
            _ => {}
        }
        let queue = &mut self.presence.typing;
        match queue.iter_mut().find(|(c, _)| *c == chat) {
            Some(entry) => entry.1 = activity,
            None => queue.push_back((chat, activity)),
        }
        // Drop the oldest "typing" first; a pending "paused" matters more.
        while queue.len() > TYPING_QUEUE {
            match queue.iter().position(|(_, a)| *a != Activity::Idle) {
                Some(i) => queue.remove(i),
                None => queue.pop_front(),
            };
        }
        self.pump_typing().await;
    }

    /// A message went to `chat`. The other side stops showing our typing
    /// when it arrives, so no "paused" follows.
    pub(crate) fn sent_to(&mut self, chat: &str) {
        self.presence.typing.retain(|(c, _)| c != chat);
        if let Some((c, activity, _)) = &mut self.presence.sent
            && c == chat
        {
            *activity = Activity::Idle;
        }
    }

    pub(crate) fn typing_wait(&self) -> bool {
        self.online && self.presence.typing_due.is_some() && !self.presence.typing.is_empty()
    }

    pub(crate) async fn pump_typing(&mut self) {
        if !self.online {
            // Chat states are of the moment; they never wait for a connect.
            self.presence.typing.clear();
            return;
        }
        if self.presence.typing_due.is_some_and(|t| t > Instant::now()) {
            return;
        }
        self.presence.typing_due = None;
        let Some((chat, activity)) = self.presence.typing.pop_front() else {
            return;
        };
        let now = Instant::now();
        self.presence.sent = Some((chat.clone(), activity, now));
        self.presence.typing_due = Some(now + self.config.typing_gap);
        self.command(Command::ChatState { chat, activity }).await;
    }

    /// The window gained or lost focus.
    pub(crate) async fn focus(&mut self, focused: bool) {
        self.presence.focused = focused;
        self.want_online().await;
    }

    async fn want_online(&mut self) {
        let target = self.presence.switches.online && self.presence.focused;
        // Offline is only worth saying after an online.
        if self.presence.announced.unwrap_or(false) != target {
            self.pump_online().await;
        }
    }

    pub(crate) fn online_wait(&self) -> bool {
        self.online
            && self.presence.online_due.is_some()
            && self.presence.announced.unwrap_or(false)
                != (self.presence.switches.online && self.presence.focused)
    }

    pub(crate) async fn pump_online(&mut self) {
        if !self.online {
            return;
        }
        let now = Instant::now();
        if self.presence.online_due.is_some_and(|t| t > now) {
            return;
        }
        let target = self.presence.switches.online && self.presence.focused;
        if self.presence.announced.unwrap_or(false) == target {
            self.presence.online_due = None;
            return;
        }
        self.presence.announced = Some(target);
        self.presence.online_due = Some(now + self.config.online_gap);
        self.command(Command::Presence { online: target }).await;
    }

    /// A new connection: the server forgot our subscriptions and state.
    pub(crate) async fn presence_connected(&mut self) {
        self.presence.subscribed.clear();
        self.presence.sent = None;
        self.presence.typing.clear();
        self.presence.announced = None;
        self.presence.due = None;
        self.presence.typing_due = None;
        self.presence.online_due = None;
        if let Some(jid) = self.presence.watching.clone() {
            self.want_presence(jid).await;
        }
        self.want_online().await;
    }

    /// Someone's presence changed.
    pub(crate) fn presence_event(&self, jid: String, online: bool, last_seen: Option<i64>) {
        if !self.presence.switches.presence {
            return;
        }
        let Some(jid) = self.report(self.store.archive.existing_chat(&jid)) else {
            return;
        };
        (self.publish)(Update::Presence {
            jid,
            online,
            last_seen,
        });
    }

    /// Someone typed, recorded or stopped in a chat.
    pub(crate) fn typing_event(&self, chat: String, sender: String, activity: Activity) {
        if !self.presence.switches.presence {
            return;
        }
        let archive = &self.store.archive;
        let Some(chat) = self.report(archive.existing_chat(&chat)) else {
            return;
        };
        let name = self
            .report(archive.names())
            .map(|n| n.person(&sender, ""))
            .unwrap_or_default();
        (self.publish)(Update::Typing {
            chat,
            sender,
            name,
            activity,
        });
    }
}
