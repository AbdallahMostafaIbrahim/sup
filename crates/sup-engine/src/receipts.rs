//! Per-recipient receipts and played voice notes. Receipts for our
//! messages go to the archive, which moves the ticks once every recipient
//! got or read the message. A receipt that comes before its message waits
//! in the archive. Reads on another device of ours lower unread counts.
//! The message info panel watches one message and gets its recipients
//! again whenever a receipt for it arrives.
//!
//! A played receipt goes out when the user plays an incoming voice note,
//! once per note, never for history. The UI asks only from a focused,
//! unlocked window. The receipt waits with read receipts for the next
//! batch, so it is paced like them. Turning read receipts off does not stop
//! it, as in WhatsApp. Receipts are never logged.

use super::{Update, Worker};
use sup_protocol::{Command, Receipt};
use sup_store::ReceiptStatus;

/// Played receipts kept while offline. Older ones are dropped.
const PLAYED_QUEUE: usize = 256;

impl<P: Fn(Update)> Worker<P> {
    /// `from` got, read or played our message `id`.
    pub(super) fn receipt(&mut self, id: &str, from: &str, status: Receipt, ts: i64) {
        let status = match status {
            Receipt::Delivered => ReceiptStatus::Delivered,
            Receipt::Read => ReceiptStatus::Read,
            Receipt::Played => ReceiptStatus::Played,
        };
        let ts = if ts > 0 { ts } else { self.now() };
        let Some(Some(change)) =
            self.report(self.store.archive.record_receipt(id, from, status, ts))
        else {
            return;
        };
        for m in change.message.into_iter().chain(change.earlier) {
            (self.publish)(Update::Changed(m));
        }
        if self.info_open == Some(change.id) {
            self.publish_info(change.id);
        }
    }

    /// Another device of ours played these voice notes.
    pub(super) fn played_elsewhere(&mut self, chat: &str, ids: &[String]) {
        let Some(chat) = self.report(self.store.archive.existing_chat(chat)) else {
            return;
        };
        for m in self
            .report(self.store.archive.played_elsewhere(&chat, ids))
            .unwrap_or_default()
        {
            (self.publish)(Update::Changed(m));
        }
    }

    /// Another device of ours read messages in `chat` at `ts`. Sup sends
    /// no receipts for them; the chat's unread count drops.
    pub(super) fn read_elsewhere(&mut self, chat: &str, ids: &[String], ts: i64) {
        let Some(chat) = self.report(self.store.archive.existing_chat(chat)) else {
            return;
        };
        if self
            .report(self.store.archive.read_elsewhere_until(&chat, ids, ts))
            .unwrap_or(false)
        {
            self.publish_chats();
        }
    }

    /// The user played incoming voice note `id`. The first play marks it
    /// and queues its played receipt.
    pub(super) fn play(&mut self, id: i64) {
        let Some(Some(m)) = self.report(self.store.archive.set_played(id)) else {
            return;
        };
        if self.pending_played.len() >= PLAYED_QUEUE {
            self.pending_played.remove(0);
        }
        self.pending_played
            .push((m.chat.clone(), m.remote_id.clone(), m.sender.clone()));
        if self.read_due.is_none() {
            self.read_due = Some(std::time::Instant::now() + self.config.read_delay);
        }
        (self.publish)(Update::Changed(m));
    }

    /// Send queued played receipts, one command per chat. Offline, they
    /// wait for the next connection.
    pub(super) async fn send_played(&mut self) {
        if !self.online || self.link.is_none() || self.pending_played.is_empty() {
            return;
        }
        let mut chats: Vec<(String, Vec<(String, String)>)> = vec![];
        for (chat, id, sender) in std::mem::take(&mut self.pending_played) {
            match chats.iter_mut().find(|(c, _)| *c == chat) {
                Some((_, ids)) => ids.push((id, sender)),
                None => chats.push((chat, vec![(id, sender)])),
            }
        }
        for (chat, ids) in chats {
            self.command(Command::Played { chat, ids }).await;
        }
    }

    /// The message info panel opened on `id`, or closed with `None`.
    pub(super) fn message_info(&mut self, id: Option<i64>) {
        self.info_open = id;
        if let Some(id) = id {
            self.publish_info(id);
        }
    }

    fn publish_info(&self, id: i64) {
        if let Some(receipts) = self.report(self.store.archive.receipts(id)) {
            (self.publish)(Update::MessageInfo { id, receipts });
        }
    }
}
