//! Account state that syncs with the phone as WhatsApp app state: chat
//! lists (labels), the chats in each, favorite chats, quick replies and
//! stickers removed from the recent list.
//!
//! Every row keeps the time of its latest change, here or on the phone.
//! A change from the phone applies only when it is at least as new, so
//! an older echo never undoes a newer change. Deleted lists, removed
//! chats and deleted quick replies stay as rows with that time for the
//! same reason.

use super::Archive;
use crate::Result;
use rusqlite::{OptionalExtension, Row, params};
use std::collections::HashMap;

/// What a list is for, as Sup shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListKind {
    /// A list the user made: WhatsApp's custom lists.
    #[default]
    Custom = 0,
    /// One of WhatsApp Business's predefined labels, such as "New order".
    Business = 1,
    /// A list Sup does not show: Unread, Groups and Favorites, which Sup
    /// has built in, and system lists.
    Hidden = 2,
}

impl ListKind {
    fn from_i64(v: i64) -> Self {
        match v {
            1 => Self::Business,
            2 => Self::Hidden,
            _ => Self::Custom,
        }
    }
}

/// A list's definition as stored, deleted or not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListRow {
    /// WhatsApp's label ID, a decimal number as text.
    pub id: String,
    pub name: String,
    /// WhatsApp's palette index, not a colour value.
    pub color: i32,
    pub kind: ListKind,
    /// WhatsApp's `predefinedId`, or -1.
    pub predefined: i32,
    /// WhatsApp's `ListType` number, or -1 when the phone named none.
    pub list_type: i32,
    /// WhatsApp's `orderIndex`.
    pub order: i32,
    pub deleted: bool,
    /// The latest change, in Unix milliseconds.
    pub ts: i64,
}

/// A list Sup shows, with its chats.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatList {
    pub id: String,
    pub name: String,
    pub color: i32,
    pub kind: ListKind,
    /// Chats as Sup stores them, in the order they joined.
    pub chats: Vec<String>,
}

/// A quick reply: typing `/shortcut` in the composer offers `message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickReply {
    pub id: String,
    pub shortcut: String,
    pub message: String,
    pub keywords: Vec<String>,
    /// WhatsApp's usage count.
    pub count: i32,
    pub deleted: bool,
    pub ts: i64,
    /// The phone has heard of the latest change.
    pub synced: bool,
}

const LIST_COLUMNS: &str = "id, name, color, kind, predefined, list_type, ord, deleted, ts";

fn list_row(r: &Row) -> rusqlite::Result<ListRow> {
    Ok(ListRow {
        id: r.get(0)?,
        name: r.get(1)?,
        color: r.get(2)?,
        kind: ListKind::from_i64(r.get(3)?),
        predefined: r.get(4)?,
        list_type: r.get(5)?,
        order: r.get(6)?,
        deleted: r.get(7)?,
        ts: r.get(8)?,
    })
}

const REPLY_COLUMNS: &str = "id, shortcut, message, keywords, count, deleted, ts, synced";

fn reply_row(r: &Row) -> rusqlite::Result<QuickReply> {
    let keywords: String = r.get(3)?;
    Ok(QuickReply {
        id: r.get(0)?,
        shortcut: r.get(1)?,
        message: r.get(2)?,
        keywords: keywords
            .split('\n')
            .filter(|k| !k.is_empty())
            .map(str::to_owned)
            .collect(),
        count: r.get(4)?,
        deleted: r.get(5)?,
        ts: r.get(6)?,
        synced: r.get(7)?,
    })
}

/// The next free decimal ID after `ids`, starting at 1.
fn next_id<'a>(ids: impl Iterator<Item = &'a str>) -> String {
    let max = ids
        .filter_map(|id| id.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    (max + 1).to_string()
}

impl Archive {
    /// Store a list's definition when `row.ts` is at least as new as the
    /// stored one. Returns whether it applied.
    pub fn put_list(&self, row: &ListRow) -> Result<bool> {
        let n = self.write().execute(
            "INSERT INTO lists (id, name, color, kind, predefined, list_type, ord, deleted, ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (id) DO UPDATE SET
                 name = excluded.name, color = excluded.color, kind = excluded.kind,
                 predefined = excluded.predefined, list_type = excluded.list_type,
                 ord = excluded.ord, deleted = excluded.deleted, ts = excluded.ts
             WHERE excluded.ts >= lists.ts",
            params![
                row.id,
                row.name,
                row.color,
                row.kind as i64,
                row.predefined,
                row.list_type,
                row.order,
                row.deleted,
                row.ts
            ],
        )?;
        Ok(n > 0)
    }

    /// A list's definition, deleted or not.
    pub fn list(&self, id: &str) -> Result<Option<ListRow>> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {LIST_COLUMNS} FROM lists WHERE id = ?1"),
                [id],
                list_row,
            )
            .optional()
        })
    }

    /// The ID for a new list: one past the highest WhatsApp or Sup used,
    /// deleted lists included.
    pub fn next_list_id(&self) -> Result<String> {
        let ids: Vec<String> = self.read(|c| {
            c.prepare_cached("SELECT id FROM lists")?
                .query_map([], |r| r.get(0))?
                .collect()
        })?;
        Ok(next_id(ids.iter().map(String::as_str)))
    }

    /// Put `chat` in list `id` or take it out, when `ts` is at least as new
    /// as the stored change. Returns whether it applied.
    pub fn put_list_chat(&self, id: &str, chat: &str, on: bool, ts: i64) -> Result<bool> {
        let n = self.write().execute(
            "INSERT INTO list_chats (list, chat, labeled, ts) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (list, chat) DO UPDATE SET labeled = excluded.labeled, ts = excluded.ts
             WHERE excluded.ts >= list_chats.ts",
            params![id, chat, on, ts],
        )?;
        Ok(n > 0)
    }

    /// The lists Sup shows, in WhatsApp's order, with their chats.
    pub fn lists(&self) -> Result<Vec<ChatList>> {
        let rows: Vec<ListRow> = self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {LIST_COLUMNS} FROM lists WHERE deleted = 0 AND kind != 2
                 ORDER BY ord, CAST(id AS INTEGER), id"
            ))?
            .query_map([], list_row)?
            .collect()
        })?;
        let members: Vec<(String, String)> = self.read(|c| {
            c.prepare_cached(
                "SELECT list, chat FROM list_chats WHERE labeled = 1 ORDER BY ts, chat",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        })?;
        let mut by_list: HashMap<String, Vec<String>> = HashMap::new();
        for (list, chat) in members {
            by_list.entry(list).or_default().push(chat);
        }
        Ok(rows
            .into_iter()
            .map(|r| ChatList {
                chats: by_list.remove(&r.id).unwrap_or_default(),
                id: r.id,
                name: r.name,
                color: r.color,
                kind: r.kind,
            })
            .collect())
    }

    /// Replace the favorite chats when `ts` is at least as new as the
    /// stored list. Returns whether it applied.
    pub fn put_favorites(&self, chats: &[String], ts: i64) -> Result<bool> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let stored: i64 = tx
            .query_row(
                "SELECT value FROM sync_flags WHERE key = 'favorites'",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(-1);
        if ts < stored {
            return Ok(false);
        }
        tx.execute("DELETE FROM favorites", [])?;
        let mut seen = std::collections::HashSet::new();
        for (pos, chat) in chats.iter().filter(|c| seen.insert(*c)).enumerate() {
            tx.execute(
                "INSERT INTO favorites (chat, pos) VALUES (?1, ?2)",
                params![chat, pos as i64],
            )?;
        }
        tx.execute(
            "INSERT INTO sync_flags (key, value) VALUES ('favorites', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [ts],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// The favorite chats in order.
    pub fn favorites(&self) -> Result<Vec<String>> {
        self.read(|c| {
            c.prepare_cached("SELECT chat FROM favorites ORDER BY pos")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
    }

    /// Whether favorites came from the phone or from Sup at least once.
    pub fn favorites_known(&self) -> Result<bool> {
        self.read(|c| {
            c.query_row(
                "SELECT EXISTS (SELECT 1 FROM sync_flags WHERE key = 'favorites')",
                [],
                |r| r.get(0),
            )
        })
    }

    /// A number Sup keeps about the account's sync, 0 when unset.
    pub fn sync_flag(&self, key: &str) -> Result<i64> {
        Ok(self
            .read(|c| {
                c.query_row("SELECT value FROM sync_flags WHERE key = ?1", [key], |r| {
                    r.get(0)
                })
                .optional()
            })?
            .unwrap_or(0))
    }

    pub fn set_sync_flag(&self, key: &str, value: i64) -> Result<()> {
        self.write().execute(
            "INSERT INTO sync_flags (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Store a quick reply when `q.ts` is at least as new as the stored
    /// one. Returns whether it applied.
    pub fn put_quick_reply(&self, q: &QuickReply) -> Result<bool> {
        let n = self.write().execute(
            "INSERT INTO quick_replies (id, shortcut, message, keywords, count, deleted, ts, synced)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET
                 shortcut = excluded.shortcut, message = excluded.message,
                 keywords = excluded.keywords, count = excluded.count,
                 deleted = excluded.deleted, ts = excluded.ts, synced = excluded.synced
             WHERE excluded.ts >= quick_replies.ts",
            params![
                q.id,
                q.shortcut,
                q.message,
                q.keywords.join("\n"),
                q.count,
                q.deleted,
                q.ts,
                q.synced
            ],
        )?;
        Ok(n > 0)
    }

    /// A quick reply, deleted or not.
    pub fn quick_reply(&self, id: &str) -> Result<Option<QuickReply>> {
        self.read(|c| {
            c.query_row(
                &format!("SELECT {REPLY_COLUMNS} FROM quick_replies WHERE id = ?1"),
                [id],
                reply_row,
            )
            .optional()
        })
    }

    /// Quick replies that are not deleted, by shortcut.
    pub fn quick_replies(&self) -> Result<Vec<QuickReply>> {
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {REPLY_COLUMNS} FROM quick_replies WHERE deleted = 0
                 ORDER BY shortcut COLLATE NOCASE, id"
            ))?
            .query_map([], reply_row)?
            .collect()
        })
    }

    /// Quick replies whose latest change the phone has not heard of,
    /// deleted ones included.
    pub fn unsynced_quick_replies(&self) -> Result<Vec<QuickReply>> {
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {REPLY_COLUMNS} FROM quick_replies WHERE synced = 0 ORDER BY ts, id"
            ))?
            .query_map([], reply_row)?
            .collect()
        })
    }

    /// The phone took quick reply `id` as it stood at `ts`.
    pub fn quick_reply_synced(&self, id: &str, ts: i64) -> Result<()> {
        self.write().execute(
            "UPDATE quick_replies SET synced = 1 WHERE id = ?1 AND ts = ?2",
            params![id, ts],
        )?;
        Ok(())
    }

    /// The ID for a new quick reply.
    pub fn next_quick_reply_id(&self) -> Result<String> {
        let ids: Vec<String> = self.read(|c| {
            c.prepare_cached("SELECT id FROM quick_replies")?
                .query_map([], |r| r.get(0))?
                .collect()
        })?;
        Ok(next_id(ids.iter().map(String::as_str)))
    }

    /// Hide sticker file `hash` from the recent list for messages sent up
    /// to `until`, in Unix milliseconds. A later time wins.
    pub fn hide_recent_sticker(&self, hash: &str, until: i64) -> Result<()> {
        self.write().execute(
            "INSERT INTO unrecent_stickers (hash, until) VALUES (?1, ?2)
             ON CONFLICT (hash) DO UPDATE SET until = max(until, excluded.until)",
            params![hash, until],
        )?;
        Ok(())
    }

    /// Stickers removed from the recent list: file hash and the time up
    /// to which their messages stay out of it.
    pub fn hidden_recent_stickers(&self) -> Result<HashMap<String, i64>> {
        self.read(|c| {
            c.prepare_cached("SELECT hash, until FROM unrecent_stickers")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
    }

    /// Forget an address book name, as when the phone removes a contact.
    pub fn remove_contact(&self, jid: &str) -> Result<()> {
        self.write()
            .execute("DELETE FROM contacts WHERE jid = ?1", [jid])?;
        self.patch_names(|n| {
            n.set_book(jid, "");
            true
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::next_id;

    #[test]
    fn new_ids_follow_the_highest_number() {
        assert_eq!(next_id([].into_iter()), "1");
        assert_eq!(next_id(["3", "12", "x", "7"].into_iter()), "13");
    }
}
