//! Typing, presence and read receipts in the inbox.
//!
//! - The chat list and header show who is typing, and the header shows
//!   "online" or "last seen" for the person in an open one-to-one chat.
//!   The engine subscribes to that person only when the user opens the
//!   chat, and only with the presence switch on.
//! - The composer reports typing at most every [`TYPING_RENEW`] and goes
//!   idle [`TYPING_IDLE`] after the last keystroke. The engine sends nothing
//!   unless the user turned on sending typing.
//! - Read receipts follow what the user can see: the chat on screen, in a
//!   focused and unlocked window, scrolled to the newest message.

use super::Inbox;
use crate::{
    App,
    activity::{self, Line},
};
use slint::{ComponentHandle, SharedString, TimerMode};
use std::time::Duration;
use sup_core::Media;
use sup_engine::{Activity as Kind, Request, Update};

/// The composer reports typing again after this long while the user types,
/// in milliseconds.
pub const TYPING_RENEW: i64 = 5_000;
/// The composer counts as idle this long after the last keystroke.
pub const TYPING_IDLE: Duration = Duration::from_secs(3);

impl Inbox {
    /// A typing or presence update from the engine.
    pub(super) fn apply_activity(&mut self, app: &App, update: Update) {
        let now = sup_protocol::now_ms();
        match update {
            Update::Typing {
                chat,
                sender,
                name,
                activity,
            } => self.activity.typing(&chat, &sender, &name, activity, now),
            Update::Presence {
                jid,
                online,
                last_seen,
            } => self.activity.presence(&jid, online, last_seen),
            _ => return,
        }
        self.arm_activity(app);
        self.render(app);
    }

    /// A message arrived: its sender stopped typing.
    pub(super) fn typed_message(&mut self, chat: &str, sender: &str) {
        self.activity.message(chat, sender);
    }

    /// Forget typing and presence, as when the switch turns off.
    pub fn clear_activity(&mut self, app: &App) {
        self.activity.clear();
        self.activity_timer.stop();
        self.render(app);
    }

    /// Wake up when the next typing state runs out.
    fn arm_activity(&self, app: &App) {
        let Some(at) = self.activity.next_expiry() else {
            self.activity_timer.stop();
            return;
        };
        let wait = (at - sup_protocol::now_ms()).max(50) as u64;
        let (me, main) = (self.me.clone(), app.as_weak());
        self.activity_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(wait),
            move || {
                let (Some(me), Some(app)) = (me.upgrade(), main.upgrade()) else {
                    return;
                };
                if let Ok(mut s) = me.try_borrow_mut()
                    && s.activity.expire(sup_protocol::now_ms())
                {
                    s.arm_activity(&app);
                    s.render(&app);
                }
            },
        );
    }

    /// The chat list line for a typing chat, or empty.
    pub(super) fn row_typing(&self, id: usize) -> SharedString {
        let chat = self.chats[id].borrow();
        self.activity
            .typing_text(&chat.jid, chat.is_group(), sup_protocol::now_ms())
            .unwrap_or_default()
            .into()
    }

    /// The line under the chat name: typing, online or last seen, and
    /// otherwise the members or message count.
    pub(super) fn render_detail(&self, app: &App) {
        let now = sup_protocol::now_ms();
        let line = {
            let chat = self.chats[self.current].borrow();
            self.activity.header(&chat.jid, chat.is_group(), now, |ts| {
                activity::last_seen_text(ts, now)
            })
        };
        let Line { text, live } = line.unwrap_or_else(|| Line {
            text: self.detail_of(self.current),
            live: false,
        });
        app.set_detail(text.into());
        app.set_detail_live(live);
    }

    /// Another chat is on screen: stop typing in the old one and let the
    /// engine subscribe to the new person's presence.
    pub(super) fn chat_switched(&mut self, app: &App) {
        self.stop_typing(app);
        let jid = self.current_jid();
        let watch = (!jid.is_empty() && self.synced(self.current)).then_some(jid);
        self.ask(app, Request::Watch(watch));
    }

    /// The composer changed. Typing goes to the engine, which sends it
    /// only when the user allowed it.
    pub(super) fn composer_typed(&mut self, app: &App) {
        let jid = self.current_jid();
        if jid.is_empty() || !self.synced(self.current) || self.locked.get() {
            return;
        }
        if app.get_draft().trim().is_empty() {
            return self.stop_typing(app);
        }
        let now = sup_protocol::now_ms();
        let fresh = self.typing_chat.as_deref() != Some(jid.as_str());
        if fresh || now - self.typing_at >= TYPING_RENEW {
            self.stop_typing(app);
            self.typing_chat = Some(jid.clone());
            self.typing_at = now;
            self.ask(
                app,
                Request::Typing {
                    chat: jid,
                    activity: Kind::Typing,
                },
            );
        }
        let (me, main) = (self.me.clone(), app.as_weak());
        self.typing_idle
            .start(TimerMode::SingleShot, TYPING_IDLE, move || {
                if let (Some(me), Some(app)) = (me.upgrade(), main.upgrade())
                    && let Ok(mut s) = me.try_borrow_mut()
                {
                    s.stop_typing(&app);
                }
            });
    }

    /// Tell the engine the user stopped typing.
    pub(super) fn stop_typing(&mut self, app: &App) {
        self.typing_idle.stop();
        if let Some(chat) = self.typing_chat.take() {
            self.ask(
                app,
                Request::Typing {
                    chat,
                    activity: Kind::Idle,
                },
            );
        }
    }

    /// Whether the user can see the newest messages of the open chat now.
    fn reading(&self, app: &App) -> bool {
        app.get_window_active() && !self.locked.get() && app.get_following()
    }

    /// Mark the open chat read when the user can see it, or wait until
    /// they can. Opening a chat counts as seeing it, as in WhatsApp Web.
    pub(super) fn read_now(&mut self, app: &App, jid: String, opened: bool) {
        let visible =
            app.get_window_active() && !self.locked.get() && (opened || app.get_following());
        if visible {
            self.ask(app, Request::MarkRead(jid));
        } else {
            self.read_pending = true;
        }
    }

    /// Send receipts held back while the window was away, locked or
    /// scrolled up, once the user can see the chat.
    pub fn flush_reads(&mut self, app: &App) {
        self.flush_played(app);
        if self.read_pending && self.reading(app) && self.synced(self.current) {
            self.read_pending = false;
            let jid = self.chat().jid.clone();
            self.ask(app, Request::MarkRead(jid));
        }
    }

    /// The window gained or lost focus.
    pub fn focus_changed(&mut self, app: &App, focused: bool) {
        self.ask(app, Request::Focus(focused));
        if focused {
            self.flush_reads(app);
        } else {
            self.stop_typing(app);
        }
    }

    /// The user can act on what they hear: the window is in front and
    /// unlocked. Played receipts wait for this, like read receipts.
    fn listening(&self, app: &App) -> bool {
        app.get_window_active() && !self.locked.get()
    }

    /// An incoming voice note started playing. The first play turns its
    /// accent grey and sends WhatsApp a played receipt, at once when the
    /// user can see Sup, else when they come back. The engine sends it
    /// once and never for history.
    pub fn voice_started(&mut self, app: &App, store_id: i64) {
        let mut found = false;
        for (i, chat) in self.chats.iter().enumerate() {
            let mut c = chat.borrow_mut();
            let Some(id) = c.by_store_id(store_id) else {
                continue;
            };
            let Some(m) = c
                .get_mut(id)
                .filter(|m| !m.mine && !m.played && matches!(m.media, Some(Media::Voice { .. })))
            else {
                continue;
            };
            m.played = true;
            found = true;
            drop(c);
            if i == self.current {
                self.history.changed(id);
            }
            self.mirror(i, |h| h.changed(id));
        }
        if !found || self.backend.is_none() {
            return;
        }
        if self.listening(app) {
            self.ask(app, Request::Played(store_id));
        } else if !self.played_pending.contains(&store_id) {
            self.played_pending.push(store_id);
        }
    }

    /// Send played receipts held while the window was away or locked.
    fn flush_played(&mut self, app: &App) {
        if self.played_pending.is_empty() || !self.listening(app) {
            return;
        }
        for id in std::mem::take(&mut self.played_pending) {
            self.ask(app, Request::Played(id));
        }
    }

    /// Sup locked or unlocked. Locked, nothing counts as read.
    pub fn set_locked(&mut self, app: &App, locked: bool) {
        self.locked.set(locked);
        self.lock_windows(locked);
        if locked {
            self.stop_typing(app);
        } else {
            self.flush_reads(app);
        }
    }

    /// Whether a message mentions this account or replies to one of its
    /// messages, for "Mentions and replies" notifications.
    pub fn mentions_me(&self, chat: &str, text: &str, quote: Option<&str>) -> bool {
        let digits = activity::account_digits(&self.account);
        if !digits.is_empty() && text.contains(&format!("@{digits}")) {
            return true;
        }
        let (Some(q), Some(i)) = (quote, self.index_of(chat)) else {
            return false;
        };
        let c = self.chats[i].borrow();
        c.by_remote_id(q)
            .and_then(|id| c.get(id))
            .is_some_and(|m| m.mine)
    }

    /// The first group chat, for screenshots.
    pub fn first_group(&self) -> Option<usize> {
        self.chats
            .iter()
            .position(|c| c.borrow().is_group() && !c.borrow().jid.is_empty())
    }

    /// Screenshots: someone types in the open chat and in a group, or the
    /// open chat's person is online.
    pub fn stage_activity(&mut self, app: &App, typing: bool) {
        let now = sup_protocol::now_ms();
        let (jid, group) = {
            let c = self.chat();
            (c.jid.clone(), c.is_group())
        };
        if typing {
            let name = self.chat().name.clone();
            self.activity.typing(&jid, &jid, &name, Kind::Typing, now);
            if let Some(g) = self.first_group().filter(|&g| g != self.current) {
                let c = self.chats[g].borrow();
                // The last sender who is not you, as a real group would show.
                let member = c
                    .messages()
                    .iter()
                    .rev()
                    .find(|m| !m.mine && !m.sender.is_empty())
                    .map(|m| m.sender.clone())
                    .unwrap_or_else(|| "Nadia Saleh".into());
                let gj = c.jid.clone();
                drop(c);
                self.activity
                    .typing(&gj, "stage@s.whatsapp.net", &member, Kind::Typing, now);
            }
        } else if !group {
            self.activity.presence(&jid, false, Some(now - 47 * 60_000));
        }
        self.arm_activity(app);
        self.render(app);
    }

    /// Chats with unread messages, leaving out muted and archived ones, for
    /// the taskbar badge.
    pub fn unread_chats(&self, now: i64) -> usize {
        self.chats
            .iter()
            .filter(|c| {
                let c = c.borrow();
                (c.unread > 0 || c.marked_unread) && !c.muted(now) && !c.archived
            })
            .count()
    }
}
