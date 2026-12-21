//! Chat changes made in Sup reach the phone and other linked devices:
//! archive, pin, mute, read and unread, clear, delete, stars and delete
//! for me. Each change waits in the archive's outbox, so a change made
//! offline goes out on the next connection. One goes at a time, at most
//! one every [`Config::state_gap`]. A refused change waits and tries
//! again, longer each time.
//!
//! A chat is named the way the phone names it. See
//! [`sup_store::Archive::state_jid`].
//!
//! A change from another device wins over a queued one only when it is
//! newer. An older one, such as the echo of a change Sup already
//! replaced, is skipped.
//!
//! Lists, favorite chats, quick replies, recent stickers and contacts
//! wait in the same outbox and go out the same way. See [`crate::sync`].
//!
//! [`Config::state_gap`]: crate::Config::state_gap

use super::{Update, Worker};
use std::time::{Duration, Instant};
use sup_protocol::{ChatChange, Command, StateChange};
use sup_store::{OutboxRow, StoredMessage};

const MAX_BACKOFF: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(crate) struct Sync {
    /// The change on its way: outbox row, the time of the change and its
    /// kind.
    busy: Option<(i64, i64, String)>,
    /// The next change may go out then.
    pub due: Option<Instant>,
    last: Option<Instant>,
    failures: u32,
}

/// The outbox kind of a chat change. `None` for changes that never go.
pub(crate) fn key_of(change: &ChatChange) -> Option<&'static str> {
    Some(match change {
        ChatChange::Archive(_) => "archive",
        ChatChange::Pin(_) => "pin",
        ChatChange::Mute(_) => "mute",
        ChatChange::Read(_) => "read",
        ChatChange::Clear { .. } => "clear",
        ChatChange::Delete { .. } => "delete",
        ChatChange::Unread(_) => return None,
    })
}

/// The protocol change a chat change in the outbox stands for.
fn chat_change_of(row: &OutboxRow) -> Option<StateChange> {
    let on = row.value != 0;
    Some(
        match row.key.split_once(':').map_or(row.key.as_str(), |(k, _)| k) {
            "archive" => StateChange::Archive(on),
            "pin" => StateChange::Pin(on),
            "mute" => StateChange::Mute(row.value),
            "read" => StateChange::Read(on),
            "clear" => StateChange::Clear,
            "delete" => StateChange::Delete,
            "star" => StateChange::Star {
                id: row.target.clone(),
                sender: row.sender.clone(),
                from_me: row.from_me,
                starred: on,
            },
            "forme" => StateChange::DeleteForMe {
                id: row.target.clone(),
                sender: row.sender.clone(),
                from_me: row.from_me,
                ts: row.ts,
            },
            "list" => StateChange::ListChat {
                id: row.key["list:".len()..].to_owned(),
                on,
            },
            _ => return None,
        },
    )
}

impl<P: Fn(Update)> Worker<P> {
    /// Queue a chat change the user made in Sup.
    pub(super) fn queue_chat_state(&mut self, chat: &str, change: ChatChange, ts: i64) {
        let Some(key) = key_of(&change) else {
            return;
        };
        let value = match change {
            ChatChange::Archive(on) | ChatChange::Pin(on) | ChatChange::Read(on) => on as i64,
            ChatChange::Mute(until) => until,
            _ => 0,
        };
        self.queue_state(OutboxRow {
            chat: chat.to_owned(),
            key: key.to_owned(),
            value,
            ts,
            ..Default::default()
        });
    }

    /// Queue a star the user set or cleared in Sup.
    pub(super) fn queue_star(&mut self, m: &StoredMessage, starred: bool) {
        let ts = self.now();
        self.queue_state(OutboxRow {
            chat: m.chat.clone(),
            key: format!("star:{}", m.remote_id),
            value: starred as i64,
            target: m.remote_id.clone(),
            sender: m.sender.clone(),
            from_me: m.from_me,
            ts,
            ..Default::default()
        });
    }

    /// Queue a delete for me the user made in Sup.
    pub(super) fn queue_delete_for_me(&mut self, m: &StoredMessage) {
        self.queue_state(OutboxRow {
            chat: m.chat.clone(),
            key: format!("forme:{}", m.remote_id),
            target: m.remote_id.clone(),
            sender: m.sender.clone(),
            from_me: m.from_me,
            ts: m.ts,
            ..Default::default()
        });
    }

    pub(super) fn queue_state(&mut self, row: OutboxRow) {
        if self.report(self.store.archive.queue_state(&row)).is_none() {
            return;
        }
        if self.state.due.is_none() {
            let gap = self.config.state_gap;
            let earliest = self.state.last.map_or_else(Instant::now, |t| t + gap);
            self.state.due = Some(earliest.max(Instant::now()));
        }
    }

    /// Whether a change from another device should apply. A queued change
    /// of the same kind that is newer wins; an older one gives way.
    pub(super) fn remote_state_applies(&self, chat: &str, change: &ChatChange, ts: i64) -> bool {
        let Some(key) = key_of(change) else {
            return true;
        };
        match self
            .report(self.store.archive.queued_state(chat, key))
            .flatten()
        {
            Some(queued) if queued > ts => false,
            Some(_) => {
                self.report(self.store.archive.drop_state(chat, key));
                true
            }
            None => true,
        }
    }

    /// The connection came up: queued changes go out after one gap.
    pub(crate) fn state_online(&mut self) {
        self.state.busy = None;
        self.state.due = Some(Instant::now() + self.config.state_gap);
    }

    pub(crate) fn state_wait(&self) -> bool {
        self.online && !self.locked && self.state.busy.is_none() && self.state.due.is_some()
    }

    /// Send the oldest queued change when its turn came.
    pub(crate) async fn pump_state(&mut self) {
        if !self.online
            || self.locked
            || self.state.busy.is_some()
            || self.state.due.is_none_or(|t| t > Instant::now())
        {
            return;
        }
        self.state.due = None;
        let Some(next) = self.report(self.store.archive.next_state()).flatten() else {
            return;
        };
        let Some((chat, change)) = self.outgoing(&next) else {
            self.report(self.store.archive.state_sent(next.id, next.ts));
            self.state.due = Some(Instant::now());
            return;
        };
        self.state.busy = Some((next.id, next.ts, next.key.clone()));
        self.state.last = Some(Instant::now());
        self.command(Command::SyncState {
            tag: next.id,
            chat,
            change,
        })
        .await;
    }

    /// The address and protocol change an outbox row stands for. `None`
    /// drops a row that names nothing Sup can send.
    fn outgoing(&self, row: &OutboxRow) -> Option<(String, StateChange)> {
        if let Some(account) = self.account_change(row) {
            return account;
        }
        let change = chat_change_of(row)?;
        let chat = self.report(self.store.archive.state_jid(&row.chat))?;
        Some((chat, change))
    }

    /// WhatsApp answered a change.
    pub(crate) async fn state_sent(&mut self, tag: i64, ok: bool) {
        let Some((busy, ts, key)) = self.state.busy.take() else {
            return;
        };
        if busy != tag {
            self.state.busy = Some((busy, ts, key));
            return;
        }
        let gap = self.config.state_gap;
        if ok {
            self.state.failures = 0;
            self.report(self.store.archive.state_sent(tag, ts));
            self.state_taken(&key, ts);
            self.state.due = Some(Instant::now() + gap);
        } else {
            self.state.failures += 1;
            let wait = (gap * 2u32.saturating_pow(self.state.failures.min(10))).min(MAX_BACKOFF);
            self.state.due = Some(Instant::now() + wait);
        }
        self.pump_state().await;
    }
}
