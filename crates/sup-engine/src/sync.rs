//! Account state that syncs with the phone as WhatsApp app state: chat
//! lists (WhatsApp's labels) and the chats in each, favorite chats, quick
//! replies, stickers removed from the recent list, and contact names.
//!
//! Traffic rules, the same as for chat changes (see [`crate::state`]):
//!
//! - A change goes to WhatsApp only when the user makes it. It waits in
//!   the archive's outbox, so a change made offline goes out on the next
//!   connection. One change goes at a time, at most one every
//!   [`Config::state_gap`]. A refused one waits twice as long each time, up
//!   to ten minutes. Nothing goes while sending is locked.
//! - A change from the phone applies when it is at least as new as the
//!   stored one, and then replaces a queued change of the same kind.
//! - Quick replies are a WhatsApp Business feature. Sup keeps them on this
//!   PC and sends them only once it knows the account is a business
//!   account: pairing said so, or the phone sent a quick reply.
//!
//! [`Config::state_gap`]: crate::Config::state_gap

use crate::{Update, Worker};
use sup_protocol::{ListKind as WireKind, StateChange};
use sup_store::{ListKind, ListRow, OutboxRow, QuickReply};

/// The sync flag that records a business account.
const BUSINESS: &str = "business";
/// WhatsApp's `ListType` for a custom list.
const LIST_TYPE_CUSTOM: i32 = 5;
/// WhatsApp's list colours run 0 to 19 on every client.
pub const LIST_COLORS: i32 = 20;
/// The longest list name Sup sends. WhatsApp's own limit is not in the
/// protocol sources; the phone cuts names at about this length.
pub const LIST_NAME_MAX: usize = 25;
/// The longest quick reply shortcut, as WhatsApp Business allows.
pub const SHORTCUT_MAX: usize = 25;

/// The outbox kind of a list's definition or of a chat in it.
fn list_key(id: &str) -> String {
    format!("list:{id}")
}

fn quick_key(id: &str) -> String {
    format!("quick:{id}")
}

/// A clean name: no control characters, trimmed and cut.
fn clean(name: &str, max: usize) -> String {
    let s: String = name.chars().filter(|c| !c.is_control()).collect();
    s.trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// A shortcut as WhatsApp keeps it: no leading slash and no spaces.
pub fn clean_shortcut(shortcut: &str) -> String {
    clean(shortcut.trim().trim_start_matches('/'), SHORTCUT_MAX)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

impl<P: Fn(Update)> Worker<P> {
    /// The lists and favorites as the UI shows them. `created` names a
    /// list the user just made.
    pub(crate) fn publish_lists(&self, created: Option<String>) {
        let archive = &self.store.archive;
        let (Some(lists), Some(favorites), Some(favorites_known)) = (
            self.report(archive.lists()),
            self.report(archive.favorites()),
            self.report(archive.favorites_known()),
        ) else {
            return;
        };
        (self.publish)(Update::Lists {
            lists,
            favorites,
            favorites_known,
            created,
        });
    }

    pub(crate) fn publish_quick_replies(&self) {
        let Some(replies) = self.report(self.store.archive.quick_replies()) else {
            return;
        };
        (self.publish)(Update::QuickReplies {
            replies,
            business: self.business(),
        });
    }

    fn business(&self) -> bool {
        self.report(self.store.archive.sync_flag(BUSINESS)) == Some(1)
    }

    /// The account turned out to be a business account: quick replies made
    /// on this PC go to the phone now.
    pub(crate) fn found_business(&mut self) {
        if self.business() {
            return;
        }
        self.report(self.store.archive.set_sync_flag(BUSINESS, 1));
        for q in self
            .report(self.store.archive.unsynced_quick_replies())
            .unwrap_or_default()
        {
            self.queue_account(&quick_key(&q.id), 0, q.ts);
        }
        self.publish_quick_replies();
    }

    fn queue_account(&mut self, key: &str, value: i64, ts: i64) {
        self.queue_state(OutboxRow {
            key: key.to_owned(),
            value,
            ts,
            ..Default::default()
        });
    }

    fn drop_queued(&self, chat: &str, key: &str) {
        self.report(self.store.archive.drop_state(chat, key));
    }

    // ---- Requests ----

    /// Create a list, or rename or recolour list `id`, and set its chats.
    pub(crate) fn save_list(
        &mut self,
        id: Option<String>,
        name: &str,
        color: Option<i32>,
        chats: Vec<String>,
    ) {
        let name = clean(name, LIST_NAME_MAX);
        if name.is_empty() {
            (self.publish)(Update::Error("Give the list a name".into()));
            return;
        }
        let archive = &self.store.archive;
        let lists = self.report(archive.lists()).unwrap_or_default();
        let taken = lists
            .iter()
            .any(|l| Some(&l.id) != id.as_ref() && l.name.to_lowercase() == name.to_lowercase());
        if taken {
            (self.publish)(Update::Error("A list with this name exists".into()));
            return;
        }
        let now = self.now();
        let existing = id
            .as_deref()
            .and_then(|id| self.report(archive.list(id)).flatten())
            .filter(|r| !r.deleted);
        let created = existing.is_none();
        let Some(id) = id
            .filter(|_| !created)
            .or_else(|| self.report(archive.next_list_id()))
        else {
            return;
        };
        let mut row = existing.unwrap_or_else(|| ListRow {
            id: id.clone(),
            color: lists.len() as i32 % LIST_COLORS,
            list_type: LIST_TYPE_CUSTOM,
            predefined: -1,
            order: lists.len() as i32,
            ..Default::default()
        });
        let changed = created || row.name != name || color.is_some_and(|c| c != row.color);
        row.name = name;
        if let Some(c) = color {
            row.color = c.rem_euclid(LIST_COLORS);
        }
        row.ts = now;
        if changed {
            self.report(archive.put_list(&row));
            self.queue_account(&list_key(&id), 0, now);
        }
        let before: Vec<String> = lists
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.chats.clone())
            .unwrap_or_default();
        let added: Vec<String> = chats
            .iter()
            .filter(|c| !before.contains(c))
            .cloned()
            .collect();
        let removed: Vec<String> = before.into_iter().filter(|c| !chats.contains(c)).collect();
        self.list_chats(&id, &added, true, now);
        self.list_chats(&id, &removed, false, now);
        self.publish_lists(created.then_some(id));
    }

    fn list_chats(&mut self, id: &str, chats: &[String], on: bool, ts: i64) {
        for chat in chats {
            self.report(self.store.archive.put_list_chat(id, chat, on, ts));
            self.queue_state(OutboxRow {
                chat: chat.clone(),
                key: list_key(id),
                value: on as i64,
                ts,
                ..Default::default()
            });
        }
    }

    /// Put chats in list `id` or take them out.
    pub(crate) fn change_list_chats(&mut self, id: &str, chats: Vec<String>, on: bool) {
        let known = self
            .report(self.store.archive.list(id))
            .flatten()
            .is_some_and(|r| !r.deleted);
        if !known {
            return;
        }
        let now = self.now();
        self.list_chats(id, &chats, on, now);
        self.publish_lists(None);
    }

    pub(crate) fn delete_list(&mut self, id: &str) {
        let Some(mut row) = self
            .report(self.store.archive.list(id))
            .flatten()
            .filter(|r| !r.deleted)
        else {
            return;
        };
        let now = self.now();
        row.deleted = true;
        row.ts = now;
        self.report(self.store.archive.put_list(&row));
        self.queue_account(&list_key(id), 0, now);
        self.publish_lists(None);
    }

    /// Add chats to the favorites, at the end, or take them out.
    pub(crate) fn favorite_chats(&mut self, chats: Vec<String>, on: bool) {
        let archive = &self.store.archive;
        let mut list = self.report(archive.favorites()).unwrap_or_default();
        let before = list.clone();
        if on {
            for c in chats {
                if !list.contains(&c) {
                    list.push(c);
                }
            }
        } else {
            list.retain(|c| !chats.contains(c));
        }
        if list == before {
            return;
        }
        let now = self.now();
        self.report(archive.put_favorites(&list, now));
        self.queue_account("favorites", 0, now);
        self.publish_lists(None);
    }

    /// Create quick reply `id`, or a new one, or change it.
    pub(crate) fn save_quick_reply(
        &mut self,
        id: Option<String>,
        shortcut: &str,
        message: &str,
        keywords: Vec<String>,
    ) {
        let shortcut = clean_shortcut(shortcut);
        let message = message.trim().to_owned();
        if shortcut.is_empty() || message.is_empty() {
            (self.publish)(Update::Error(
                "A quick reply needs a shortcut and a message".into(),
            ));
            return;
        }
        let archive = &self.store.archive;
        let replies = self.report(archive.quick_replies()).unwrap_or_default();
        if replies.iter().any(|q| {
            Some(&q.id) != id.as_ref() && q.shortcut.to_lowercase() == shortcut.to_lowercase()
        }) {
            (self.publish)(Update::Error(format!("The shortcut /{shortcut} is taken")));
            return;
        }
        let existing = id
            .as_deref()
            .and_then(|id| replies.iter().find(|q| q.id == id));
        let Some(id) = existing
            .map(|q| q.id.clone())
            .or_else(|| self.report(archive.next_quick_reply_id()))
        else {
            return;
        };
        let now = self.now();
        let keywords = keywords
            .into_iter()
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .collect();
        let q = QuickReply {
            id: id.clone(),
            shortcut,
            message,
            keywords,
            count: existing.map_or(0, |q| q.count),
            deleted: false,
            ts: now,
            synced: false,
        };
        self.report(archive.put_quick_reply(&q));
        if self.business() {
            self.queue_account(&quick_key(&id), 0, now);
        }
        self.publish_quick_replies();
    }

    pub(crate) fn delete_quick_reply(&mut self, id: &str) {
        let Some(mut q) = self
            .report(self.store.archive.quick_reply(id))
            .flatten()
            .filter(|q| !q.deleted)
        else {
            return;
        };
        let now = self.now();
        q.deleted = true;
        q.ts = now;
        q.synced = false;
        self.report(self.store.archive.put_quick_reply(&q));
        if self.business() {
            self.queue_account(&quick_key(id), 0, now);
        }
        self.publish_quick_replies();
    }

    /// Take a sticker out of the recent list here and on the phone.
    pub(crate) fn remove_recent_sticker(&mut self, hash: &str) {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let now = self.now();
        self.report(self.store.archive.hide_recent_sticker(hash, now));
        self.queue_account(&format!("unrecent:{hash}"), now, now);
        self.refresh_recent();
    }

    /// The picker shows recent stickers: list them again.
    fn refresh_recent(&mut self) {
        if let Some(recent) = self.stickers.recent_asked {
            self.sticker_lists(recent, vec![]);
        }
    }

    /// Save or rename a contact here and in the phone's address book.
    pub(crate) fn save_contact(&mut self, jid: &str, first: &str, last: &str) {
        let first = clean(first, 100);
        let last = clean(last, 100);
        let full = [first.as_str(), last.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if full.is_empty() {
            (self.publish)(Update::Error("Give the contact a name".into()));
            return;
        }
        let archive = &self.store.archive;
        let Some(before) = self.report(archive.names()) else {
            return;
        };
        let pn = if sup_protocol::is_lid(jid) {
            before.pn(jid).map(str::to_owned)
        } else {
            Some(jid.to_owned())
        };
        let Some(pn) = pn.filter(|j| j.ends_with("@s.whatsapp.net")) else {
            (self.publish)(Update::Error(
                "Sup needs this person's phone number to save them as a contact".into(),
            ));
            return;
        };
        self.report(archive.upsert_contact(&pn, &full));
        self.renamed(&before, vec![pn.clone()], true);
        let now = self.now();
        self.queue_state(OutboxRow {
            chat: pn,
            key: "contact".into(),
            target: if first.is_empty() { full } else { first },
            ts: now,
            ..Default::default()
        });
    }

    // ---- The outbox ----

    /// The change an account-level outbox row stands for. `None` when the
    /// row is a chat change; `Some(None)` drops a row naming nothing.
    pub(crate) fn account_change(&self, row: &OutboxRow) -> Option<Option<(String, StateChange)>> {
        let archive = &self.store.archive;
        let (kind, rest) = row.key.split_once(':').unwrap_or((row.key.as_str(), ""));
        Some(match kind {
            "list" if row.chat.is_empty() => self.report(archive.list(rest)).flatten().map(|r| {
                (
                    String::new(),
                    StateChange::List {
                        id: r.id,
                        name: r.name,
                        color: r.color,
                        predefined: r.predefined,
                        list_type: r.list_type,
                        order: r.order,
                        deleted: r.deleted,
                    },
                )
            }),
            "favorites" => {
                let chats = self.report(archive.favorites())?;
                let chats = chats
                    .iter()
                    .filter_map(|c| self.report(archive.state_jid(c)))
                    .collect();
                Some((String::new(), StateChange::Favorites(chats)))
            }
            "quick" => self.report(archive.quick_reply(rest)).flatten().map(|q| {
                (
                    String::new(),
                    StateChange::QuickReply(sup_protocol::QuickReply {
                        id: q.id,
                        shortcut: q.shortcut,
                        message: q.message,
                        keywords: q.keywords,
                        count: q.count,
                        deleted: q.deleted,
                    }),
                )
            }),
            "unrecent" => Some((
                String::new(),
                StateChange::RemoveRecentSticker {
                    hash: rest.to_owned(),
                    last_sent: row.value,
                },
            )),
            "contact" => {
                let names = self.report(archive.names())?;
                let full = names.book(&row.chat)?.to_owned();
                Some((
                    row.chat.clone(),
                    StateChange::Contact {
                        full_name: full,
                        first_name: row.target.clone(),
                    },
                ))
            }
            _ => return None,
        })
    }

    /// WhatsApp took an outbox row of `key` as it stood at `ts`.
    pub(crate) fn state_taken(&self, key: &str, ts: i64) {
        if let Some(id) = key.strip_prefix("quick:") {
            self.report(self.store.archive.quick_reply_synced(id, ts));
            // Settings stops saying it waits.
            self.publish_quick_replies();
        }
    }

    // ---- Changes from the phone ----

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list_event(
        &mut self,
        id: String,
        name: String,
        color: i32,
        kind: WireKind,
        predefined: i32,
        list_type: i32,
        order: i32,
        deleted: bool,
        ts: i64,
    ) {
        if id.is_empty() {
            return;
        }
        let kind = match kind {
            WireKind::Custom => ListKind::Custom,
            WireKind::Business => ListKind::Business,
            WireKind::Hidden => ListKind::Hidden,
        };
        let archive = &self.store.archive;
        let stored = self.report(archive.list(&id)).flatten();
        // A deletion carries no name or type: keep what was known.
        let (name, kind) = match (&stored, deleted) {
            (Some(s), true) => (s.name.clone(), s.kind),
            _ => (name, kind),
        };
        let row = ListRow {
            id: id.clone(),
            name,
            color,
            kind,
            predefined: match (&stored, deleted) {
                (Some(s), true) => s.predefined,
                _ => predefined,
            },
            list_type: match (&stored, deleted) {
                (Some(s), true) => s.list_type,
                _ => list_type,
            },
            order,
            deleted,
            ts,
        };
        if self.report(archive.put_list(&row)) == Some(true) {
            self.drop_queued("", &list_key(&id));
            self.publish_lists(None);
        }
    }

    pub(crate) fn list_chat_event(&mut self, id: String, raw: String, on: bool, ts: i64) {
        let archive = &self.store.archive;
        let Some(chat) = self.report(archive.existing_chat(&raw)) else {
            return;
        };
        if self.report(archive.put_list_chat(&id, &chat, on, ts)) == Some(true) {
            self.drop_queued(&chat, &list_key(&id));
            if !sup_protocol::is_group(&chat) {
                self.report(archive.set_state_jid(&chat, &raw));
            }
            self.publish_lists(None);
        }
    }

    pub(crate) fn favorites_event(&mut self, raw: Vec<String>, ts: i64) {
        let archive = &self.store.archive;
        let pairs: Vec<(String, String)> = raw
            .into_iter()
            .filter_map(|j| Some((self.report(archive.existing_chat(&j))?, j)))
            .collect();
        let chats: Vec<String> = pairs.iter().map(|(c, _)| c.clone()).collect();
        if self.report(archive.put_favorites(&chats, ts)) == Some(true) {
            self.drop_queued("", "favorites");
            for (chat, raw) in &pairs {
                if !sup_protocol::is_group(chat) {
                    self.report(archive.set_state_jid(chat, raw));
                }
            }
            self.publish_lists(None);
        }
    }

    pub(crate) fn quick_reply_event(&mut self, reply: sup_protocol::QuickReply, ts: i64) {
        self.found_business();
        if reply.id.is_empty() {
            return;
        }
        let q = QuickReply {
            id: reply.id.clone(),
            shortcut: clean_shortcut(&reply.shortcut),
            message: reply.message,
            keywords: reply.keywords,
            count: reply.count,
            deleted: reply.deleted,
            ts,
            synced: true,
        };
        if self.report(self.store.archive.put_quick_reply(&q)) == Some(true) {
            self.drop_queued("", &quick_key(&reply.id));
            self.publish_quick_replies();
        }
    }

    pub(crate) fn recent_removed_event(&mut self, hash: String, until: i64) {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        self.report(self.store.archive.hide_recent_sticker(&hash, until));
        self.refresh_recent();
    }

    pub(crate) fn contact_removed(&mut self, jid: String) {
        let archive = &self.store.archive;
        let Some(before) = self.report(archive.names()) else {
            return;
        };
        self.report(archive.remove_contact(&jid));
        self.renamed(&before, vec![jid], true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_and_names_come_out_clean() {
        assert_eq!(clean_shortcut(" /thanks you "), "thanksyou");
        assert_eq!(clean_shortcut("//مرحبا"), "مرحبا");
        assert_eq!(clean("  Work\u{7} ", LIST_NAME_MAX), "Work");
        assert_eq!(clean(&"x".repeat(40), LIST_NAME_MAX).len(), LIST_NAME_MAX);
    }
}
