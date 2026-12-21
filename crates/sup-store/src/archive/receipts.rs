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
    /// Earlier messages of ours in the same direct chat that a read
    /// marked read too. Someone who read a message saw the ones above it.
    pub earlier: Vec<StoredMessage>,
}

/// Receipts kept for messages not stored yet: a week at most, and only
/// the newest few thousand.
const EARLY_AGE: i64 = 7 * 86_400_000;
const EARLY_KEEP: i64 = 5_000;
/// Earlier messages one read can mark read in a direct chat.
const EARLIER_LIMIT: i64 = 500;

impl ReceiptStatus {
    fn rank(self) -> i64 {
        match self {
            ReceiptStatus::Delivered => 1,
            ReceiptStatus::Read => 2,
            ReceiptStatus::Played => 3,
        }
    }

    fn from_rank(rank: i64) -> Self {
        match rank {
            1 => ReceiptStatus::Delivered,
            2 => ReceiptStatus::Read,
            _ => ReceiptStatus::Played,
        }
    }
}

/// Keep a receipt for a message that is not stored yet. Old and
/// surplus ones go.
fn park(
    conn: &Connection,
    remote_id: &str,
    from: &str,
    status: ReceiptStatus,
    ts: i64,
) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT OR IGNORE INTO early_receipts (remote_id, jid, status, ts) VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![remote_id, from, status.rank(), ts])?;
    conn.prepare_cached("DELETE FROM early_receipts WHERE ts < ?1")?
        .execute([ts - EARLY_AGE])?;
    let count: i64 = conn.query_row("SELECT count(*) FROM early_receipts", [], |r| r.get(0))?;
    if count > EARLY_KEEP {
        conn.execute(
            "DELETE FROM early_receipts WHERE ts <
                 (SELECT ts FROM early_receipts ORDER BY ts DESC LIMIT 1 OFFSET ?1)",
            [EARLY_KEEP - 1],
        )?;
    }
    Ok(())
}

/// Apply the receipts kept for `remote_id` to our message `id`, which was
/// just stored, and forget them. Runs inside the insert.
pub(super) fn apply_early(conn: &Connection, id: i64, remote_id: &str) -> rusqlite::Result<()> {
    let early: Vec<(String, i64, i64)> = conn
        .prepare_cached(
            "SELECT jid, status, ts FROM early_receipts WHERE remote_id = ?1 ORDER BY status, ts",
        )?
        .query_map([remote_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if early.is_empty() {
        return Ok(());
    }
    for (jid, status, ts) in early {
        apply(conn, id, &jid, ReceiptStatus::from_rank(status), ts)?;
    }
    conn.prepare_cached("DELETE FROM early_receipts WHERE remote_id = ?1")?
        .execute([remote_id])?;
    Ok(())
}

/// Store that `from` got, read or played our stored message `id` at `ts`
/// and move its ticks. Returns whether the ticks or played mark moved.
fn apply(
    conn: &Connection,
    id: i64,
    from: &str,
    status: ReceiptStatus,
    ts: i64,
) -> rusqlite::Result<bool> {
    let (delivery, played): (i64, bool) = conn.query_row(
        "SELECT delivery, played FROM messages WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let ts = ts.max(1);
    let at = |step: ReceiptStatus| if status >= step { ts } else { 0 };
    if !from.is_empty() {
        let names = forms(conn, from)?;
        // A row listed under the other form of the address wins. A
        // LID with a known number is kept by the number otherwise.
        let listed: Option<String> = {
            let mut find =
                conn.prepare_cached("SELECT jid FROM receipts WHERE message = ?1 AND jid = ?2")?;
            let mut found = None;
            for n in &names {
                if let Some(j) = find.query_row(params![id, n], |r| r.get(0)).optional()? {
                    found = Some(j);
                    break;
                }
            }
            found
        };
        // A direct chat lists one person. A receipt there comes from them
        // whatever form of their address it names, even one Sup has not
        // linked to their number yet.
        let listed = match listed {
            Some(j) => Some(j),
            None => direct_recipient(conn, id)?,
        };
        let key = listed.unwrap_or_else(|| {
            names
                .iter()
                .find(|n| n.ends_with("@s.whatsapp.net"))
                .unwrap_or(&names[0])
                .clone()
        });
        conn.prepare_cached(
            "INSERT INTO receipts (message, jid, delivered, read, played)
                 VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (message, jid) DO UPDATE SET
                 delivered = CASE WHEN delivered = 0 THEN excluded.delivered ELSE delivered END,
                 read = CASE WHEN read = 0 THEN excluded.read ELSE read END,
                 played = CASE WHEN played = 0 THEN excluded.played ELSE played END",
        )?
        .execute(params![
            id,
            key,
            at(ReceiptStatus::Delivered),
            at(ReceiptStatus::Read),
            at(ReceiptStatus::Played)
        ])?;
    }
    // Everyone listed decides the ticks. Nobody listed means an older
    // message or an unknown sender: this receipt alone decides.
    let (all, got, read, heard): (i64, i64, i64, i64) = conn.query_row(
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
    if let Some(target) = target.filter(|t| delivery < *t && delivery != rank(Delivery::Failed)) {
        conn.execute(
            "UPDATE messages SET delivery = ?2 WHERE id = ?1",
            params![id, target],
        )?;
        moved = true;
    }
    if all_played && !played {
        conn.execute("UPDATE messages SET played = 1 WHERE id = ?1", [id])?;
        moved = true;
    }
    Ok(moved)
}

/// The one person listed for our message `id` in a direct chat.
fn direct_recipient(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    let rows: Vec<String> = conn
        .prepare_cached(
            "SELECT r.jid FROM receipts r JOIN messages m ON m.id = r.message
             WHERE r.message = ?1 AND m.chat NOT LIKE '%@g.us'",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(match rows.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    })
}

/// Mark our messages before `id` in direct chat `chat` read: they were
/// sent at or before `sent` and are past the server. Only messages after
/// the newest one already read are checked. Returns the IDs that moved.
fn read_earlier(
    conn: &Connection,
    chat: &str,
    id: i64,
    sent: i64,
    ts: i64,
) -> rusqlite::Result<Vec<i64>> {
    let read = rank(Delivery::Read);
    let ids: Vec<i64> = conn
        .prepare_cached(
            "SELECT id FROM messages
             WHERE chat = ?1 AND from_me = 1 AND deleted = 0 AND id != ?2 AND ts <= ?3
                 AND delivery IN (?4, ?5, ?6)
                 AND ts >= coalesce((SELECT max(ts) FROM messages
                     WHERE chat = ?1 AND from_me = 1 AND delivery = ?7 AND id != ?2), 0)
             ORDER BY ts DESC LIMIT ?8",
        )?
        .query_map(
            params![
                chat,
                id,
                sent,
                rank(Delivery::None),
                rank(Delivery::Sent),
                rank(Delivery::Delivered),
                read,
                EARLIER_LIMIT
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let ts = ts.max(1);
    for id in &ids {
        conn.prepare_cached("UPDATE messages SET delivery = ?2 WHERE id = ?1")?
            .execute(params![id, read])?;
        conn.prepare_cached(
            "UPDATE receipts SET
                 delivered = CASE WHEN delivered = 0 THEN ?2 ELSE delivered END,
                 read = CASE WHEN read = 0 THEN ?2 ELSE read END
             WHERE message = ?1",
        )?
        .execute(params![id, ts])?;
    }
    Ok(ids)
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
    /// anyone. In a direct chat, a read also marks our earlier messages
    /// read. A receipt for a message not stored yet waits for it, and
    /// `None` comes back, as for a message that is not ours or deleted.
    pub fn record_receipt(
        &self,
        remote_id: &str,
        from: &str,
        status: ReceiptStatus,
        ts: i64,
    ) -> Result<Option<ReceiptChange>> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let ts = ts.max(1);
        let found: Option<(i64, String, i64, bool)> = tx
            .query_row(
                "SELECT id, chat, ts, deleted FROM messages
                 WHERE remote_id = ?1 AND from_me = 1
                 ORDER BY id DESC LIMIT 1",
                [remote_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((id, chat, sent, deleted)) = found else {
            park(&tx, remote_id, from, status, ts)?;
            tx.commit()?;
            return Ok(None);
        };
        if deleted {
            return Ok(None);
        }
        let moved = apply(&tx, id, from, status, ts)?;
        let earlier = if status >= ReceiptStatus::Read && !chat.ends_with("@g.us") {
            read_earlier(&tx, &chat, id, sent, ts)?
        } else {
            vec![]
        };
        let row = |id: i64| {
            tx.query_row(
                &format!("SELECT {COLUMNS} FROM messages WHERE id = ?1"),
                [id],
                message,
            )
        };
        let message = if moved { Some(row(id)?) } else { None };
        let earlier = earlier
            .into_iter()
            .map(row)
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.commit()?;
        drop(conn);
        Ok(Some(ReceiptChange {
            id,
            message,
            earlier,
        }))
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
