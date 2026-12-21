//! Chat changes made in Sup that wait for WhatsApp, so the phone and
//! other linked devices apply them too. One row per chat and kind: a newer
//! change replaces an older one that has not gone yet. A row leaves once
//! WhatsApp takes it, unless the user changed it again meanwhile. Rows
//! survive a restart, so changes made offline go out on the next
//! connection.

use super::Archive;
use crate::Result;
use rusqlite::{OptionalExtension, params};

/// A change waiting to go. The engine turns it into a protocol command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutboxRow {
    pub id: i64,
    /// The chat as Sup stores it.
    pub chat: String,
    /// `pin`, `archive`, `mute`, `read`, `clear`, `delete`, or `star:` and
    /// `forme:` followed by the message ID.
    pub key: String,
    /// On or off, or the mute end for `mute`.
    pub value: i64,
    /// The message ID for stars and deletes for me.
    pub target: String,
    /// Who wrote that message.
    pub sender: String,
    pub from_me: bool,
    /// When the user made the change, in Unix milliseconds. For a delete
    /// for me, when the message was sent.
    pub ts: i64,
}

impl Archive {
    /// Queue a change. It replaces an unsent change of the same kind for
    /// the same chat.
    pub fn queue_state(&self, row: &OutboxRow) -> Result<()> {
        self.write().execute(
            "INSERT INTO state_outbox (chat, key, value, target, sender, from_me, ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (chat, key) DO UPDATE SET
                 value = excluded.value, target = excluded.target,
                 sender = excluded.sender, from_me = excluded.from_me, ts = excluded.ts",
            params![
                row.chat,
                row.key,
                row.value,
                row.target,
                row.sender,
                row.from_me,
                row.ts
            ],
        )?;
        Ok(())
    }

    /// The oldest change waiting to go.
    pub fn next_state(&self) -> Result<Option<OutboxRow>> {
        self.read(|c| {
            c.query_row(
                "SELECT id, chat, key, value, target, sender, from_me, ts
                 FROM state_outbox ORDER BY ts, id LIMIT 1",
                [],
                |r| {
                    Ok(OutboxRow {
                        id: r.get(0)?,
                        chat: r.get(1)?,
                        key: r.get(2)?,
                        value: r.get(3)?,
                        target: r.get(4)?,
                        sender: r.get(5)?,
                        from_me: r.get(6)?,
                        ts: r.get(7)?,
                    })
                },
            )
            .optional()
        })
    }

    /// WhatsApp took change `id` as it stood at `ts`. A change made since
    /// stays queued.
    pub fn state_sent(&self, id: i64, ts: i64) -> Result<()> {
        self.write().execute(
            "DELETE FROM state_outbox WHERE id = ?1 AND ts = ?2",
            params![id, ts],
        )?;
        Ok(())
    }

    /// When the queued change of this kind was made, if one waits.
    pub fn queued_state(&self, chat: &str, key: &str) -> Result<Option<i64>> {
        self.read(|c| {
            c.query_row(
                "SELECT ts FROM state_outbox WHERE chat = ?1 AND key = ?2",
                params![chat, key],
                |r| r.get(0),
            )
            .optional()
        })
    }

    /// Drop a queued change that a newer change from another device
    /// replaced.
    pub fn drop_state(&self, chat: &str, key: &str) -> Result<()> {
        self.write().execute(
            "DELETE FROM state_outbox WHERE chat = ?1 AND key = ?2",
            params![chat, key],
        )?;
        Ok(())
    }

    /// Remember the address the phone used for `chat` in its own changes.
    pub fn set_state_jid(&self, chat: &str, jid: &str) -> Result<()> {
        self.write().execute(
            "UPDATE chats SET state_jid = ?2 WHERE jid = ?1 AND state_jid != ?2",
            params![chat, jid],
        )?;
        Ok(())
    }

    /// The address to name `chat` by in a change for other devices: the
    /// one the phone used, else the person's LID when known, as WhatsApp
    /// addresses direct chats on accounts that moved to LIDs, else the
    /// chat as stored. Groups keep their address.
    pub fn state_jid(&self, chat: &str) -> Result<String> {
        if chat.ends_with("@g.us") {
            return Ok(chat.to_owned());
        }
        let seen: Option<String> = self.read(|c| {
            c.query_row("SELECT state_jid FROM chats WHERE jid = ?1", [chat], |r| {
                r.get(0)
            })
            .optional()
        })?;
        if let Some(seen) = seen.filter(|s| !s.is_empty()) {
            return Ok(seen);
        }
        if chat.ends_with("@lid") {
            return Ok(chat.to_owned());
        }
        let names = self.names()?;
        Ok(names
            .counterpart(chat)
            .filter(|c| c.ends_with("@lid"))
            .map_or_else(|| chat.to_owned(), str::to_owned))
    }
}
