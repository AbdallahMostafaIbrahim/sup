//! Who got, read and played our messages. Each recipient keeps one row per
//! message with the time of each step. A group message turns delivered
//! when every member got it and read when every member read it, as
//! WhatsApp shows it. A voice note counts as played when every recipient
//! played it. Rows leave with their message: deletes cascade and a revoke
//! clears them.

use super::{Archive, COLUMNS, StoredMessage, message, rank};
use crate::Result;
use rusqlite::{Connection, OptionalExtension, params};
use sup_core::Delivery;

/// How far a recipient got with one of our messages. Each step implies
/// the ones before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReceiptStatus {
    Delivered,
    Read,
    Played,
}

/// One recipient of our message, named when read. Times are Unix
/// milliseconds, 0 until that step happened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredReceipt {
    pub jid: String,
    pub name: String,
    pub delivered: i64,
    pub read: i64,
    pub played: i64,
}

/// What a receipt changed.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiptChange {
    /// The message's archive ID.
    pub id: i64,
    /// The message, when its ticks or played mark moved.
    pub message: Option<StoredMessage>,
}

/// The other form of an address, through the stored aliases.
fn counterpart(conn: &Connection, jid: &str) -> rusqlite::Result<Option<String>> {
    if jid.ends_with("@lid") {
        conn.query_row("SELECT pn FROM aliases WHERE lid = ?1", [jid], |r| r.get(0))
            .optional()
    } else {
        conn.query_row(
            "SELECT lid FROM aliases WHERE pn = ?1 LIMIT 1",
            [jid],
            |r| r.get(0),
        )
        .optional()
    }
}

/// Both forms of an address, the given one first.
fn forms(conn: &Connection, jid: &str) -> rusqlite::Result<Vec<String>> {
    let mut out = vec![jid.to_owned()];
    out.extend(counterpart(conn, jid)?.filter(|c| c != jid));
    Ok(out)
}

impl Archive {
    /// Remember this account's address, so it never counts as a recipient.
    pub fn set_account(&self, jid: &str) {
        *self.account.lock().unwrap_or_else(|e| e.into_inner()) = jid.to_owned();
    }

    /// List who message `id` goes to: the other person in a direct chat,
    /// every member but us in a group. Runs inside the insert.
    pub(super) fn add_recipients(&self, conn: &Connection, id: i64, chat: &str) -> Result<()> {
        let people: Vec<String> = if chat.ends_with("@g.us") {
            let account = self
                .account
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let own = if account.is_empty() {
                vec![]
            } else {
                forms(conn, &account)?
            };
            let members: Vec<String> = conn
                .prepare_cached("SELECT jid FROM members WHERE chat = ?1")?
                .query_map([chat], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            members.into_iter().filter(|m| !own.contains(m)).collect()
        } else {
            vec![chat.to_owned()]
        };
        let mut add =
            conn.prepare_cached("INSERT OR IGNORE INTO receipts (message, jid) VALUES (?1, ?2)")?;
        for jid in people {
            add.execute(params![id, jid])?;
        }
        Ok(())
    }

    /// Store that `from` got, read or played our message `remote_id` at
    /// `ts`. Steps never move back, and a later step fills earlier ones it
    /// implies. The message's ticks follow the slowest recipient. With an
    /// unknown `from`, the ticks move as one, as before receipts named
    /// anyone. Returns `None` when the message is not ours or not stored.
    pub fn record_receipt(
        &self,
        remote_id: &str,
        from: &str,
        status: ReceiptStatus,
        ts: i64,
    ) -> Result<Option<ReceiptChange>> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let Some((id, delivery, played)) = tx
            .query_row(
                "SELECT id, delivery, played FROM messages
                 WHERE remote_id = ?1 AND from_me = 1 AND deleted = 0
                 ORDER BY id DESC LIMIT 1",
                [remote_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let ts = ts.max(1);
        let at = |step: ReceiptStatus| if status >= step { ts } else { 0 };
        if !from.is_empty() {
            let names = forms(&tx, from)?;
            // A row listed under the other form of the address wins. A
            // LID with a known number is kept by the number otherwise.
            let listed: Option<String> = {
                let mut find =
                    tx.prepare_cached("SELECT jid FROM receipts WHERE message = ?1 AND jid = ?2")?;
                let mut found = None;
                for n in &names {
                    if let Some(j) = find.query_row(params![id, n], |r| r.get(0)).optional()? {
                        found = Some(j);
                        break;
                    }
                }
                found
            };
            let key = listed.unwrap_or_else(|| {
                names
                    .iter()
                    .find(|n| n.ends_with("@s.whatsapp.net"))
                    .unwrap_or(&names[0])
                    .clone()
            });
            tx.execute(
                "INSERT INTO receipts (message, jid, delivered, read, played)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (message, jid) DO UPDATE SET
                     delivered = CASE WHEN delivered = 0 THEN excluded.delivered ELSE delivered END,
                     read = CASE WHEN read = 0 THEN excluded.read ELSE read END,
                     played = CASE WHEN played = 0 THEN excluded.played ELSE played END",
                params![
                    id,
                    key,
                    at(ReceiptStatus::Delivered),
                    at(ReceiptStatus::Read),
                    at(ReceiptStatus::Played)
                ],
            )?;
        }
        // Everyone listed decides the ticks. Nobody listed means an older
        // message or an unknown sender: this receipt alone decides.
        let (all, got, read, heard): (i64, i64, i64, i64) = tx.query_row(
            "SELECT count(*), coalesce(sum(delivered > 0), 0), coalesce(sum(read > 0), 0),
                 coalesce(sum(played > 0), 0)
             FROM receipts WHERE message = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let (reached, all_played) = if all == 0 {
            (Some(status), status == ReceiptStatus::Played)
        } else if read == all {
            (Some(ReceiptStatus::Read), heard == all)
        } else if got == all {
            (Some(ReceiptStatus::Delivered), false)
        } else {
            (None, false)
        };
        let target = reached.map(|r| {
            rank(if r == ReceiptStatus::Delivered {
                Delivery::Delivered
            } else {
                Delivery::Read
            })
        });
        let mut moved = false;
        if let Some(target) = target.filter(|t| delivery < *t && delivery != rank(Delivery::Failed))
        {
            tx.execute(
                "UPDATE messages SET delivery = ?2 WHERE id = ?1",
                params![id, target],
            )?;
            moved = true;
        }
        if all_played && !played {
            tx.execute("UPDATE messages SET played = 1 WHERE id = ?1", [id])?;
            moved = true;
        }
        let message = if moved {
            Some(tx.query_row(
                &format!("SELECT {COLUMNS} FROM messages WHERE id = ?1"),
                [id],
                message,
            )?)
        } else {
            None
        };
        tx.commit()?;
        drop(conn);
        Ok(Some(ReceiptChange { id, message }))
    }

    /// Recipients of our message `id` with their times, named through the
    /// address book, the names they chose, then their numbers.
    pub fn receipts(&self, id: i64) -> Result<Vec<StoredReceipt>> {
        let names = self.names()?;
        self.read(|c| {
            c.prepare_cached(
                "SELECT jid, delivered, read, played FROM receipts WHERE message = ?1
                 ORDER BY played DESC, read DESC, delivered DESC, jid",
            )?
            .query_map([id], |r| {
                let jid: String = r.get(0)?;
                Ok(StoredReceipt {
                    name: names.person(&jid, ""),
                    jid,
                    delivered: r.get(1)?,
                    read: r.get(2)?,
                    played: r.get(3)?,
                })
            })?
            .collect()
        })
    }

    /// The user played incoming voice note `id`. Returns the message the
    /// first time only, so its played receipt goes once. History and our
    /// own messages never change here.
    pub fn set_played(&self, id: i64) -> Result<Option<StoredMessage>> {
        let changed = self.write().execute(
            "UPDATE messages SET played = 1
             WHERE id = ?1 AND from_me = 0 AND played = 0 AND deleted = 0
                 AND media_kind = 'voice'",
            [id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.get(id)
    }

    /// Another of our devices played these voice notes in `chat`. Returns
    /// the ones that changed.
    pub fn played_elsewhere(
        &self,
        chat: &str,
        remote_ids: &[String],
    ) -> Result<Vec<StoredMessage>> {
        let mut changed = vec![];
        for remote_id in remote_ids {
            let Some(m) = self.find(chat, remote_id)? else {
                continue;
            };
            if let Some(m) = self.set_played(m.id)? {
                changed.push(m);
            }
        }
        Ok(changed)
    }
}
