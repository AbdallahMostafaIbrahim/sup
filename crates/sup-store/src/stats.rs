//! Statistics for the home page, from the local archive only. Recent
//! counts read a range of the `messages_by_ts` index. All-time totals and
//! the streak scan the table once per request, never per frame.

use crate::{Archive, Result};
use rusqlite::params;

const DAY: i64 = 86_400_000;

/// Days the day chart covers, today included.
pub const DAYS: usize = 14;
/// Days the hour chart covers.
pub const HOUR_DAYS: i64 = 90;

/// Messages sent and received.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub sent: u64,
    pub received: u64,
}

impl Tally {
    pub fn total(self) -> u64 {
        self.sent + self.received
    }

    fn add(&mut self, from_me: bool, n: u64) {
        if from_me {
            self.sent += n;
        } else {
            self.received += n;
        }
    }
}

/// A chat ranked by its messages in the last 7 days.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopChat {
    pub jid: String,
    pub name: String,
    pub messages: u64,
    pub sent: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Since local midnight.
    pub today: Tally,
    /// Today and the 6 days before it.
    pub week: Tally,
    pub total: Tally,
    /// The last [`DAYS`] days, oldest first, today last.
    pub days: Vec<Tally>,
    /// Messages per local hour of the day over the last [`HOUR_DAYS`] days.
    pub hours: [u64; 24],
    /// The busiest chats of the last 7 days, busiest first.
    pub top: Vec<TopChat>,
    /// The oldest message's time, in Unix milliseconds.
    pub first: Option<i64>,
    /// The most days in a row with a message sent, and the run that ends
    /// today or yesterday.
    pub longest_streak: u32,
    pub streak: u32,
    /// Messages with a photo, video, audio file, document or sticker.
    pub media: u64,
    pub chats: u64,
    pub groups: u64,
}

impl Archive {
    /// Statistics as of `now`, in a time zone `offset_ms` ahead of UTC.
    /// Deleted messages do not count.
    pub fn stats(&self, now: i64, offset_ms: i64, top: usize) -> Result<Stats> {
        let today = (now + offset_ms).div_euclid(DAY);
        let day_start = today * DAY - offset_ms;
        let week_start = day_start - 6 * DAY;
        let window = day_start - (DAYS as i64 - 1) * DAY;
        let mut s = Stats {
            days: vec![Tally::default(); DAYS],
            ..Default::default()
        };
        self.read(|c| {
            c.query_row(
                "SELECT coalesce(sum(from_me), 0), count(*),
                        min(CASE WHEN ts > 0 THEN ts END),
                        coalesce(sum(media_kind IS NOT NULL), 0)
                 FROM messages WHERE deleted = 0",
                [],
                |r| {
                    let sent: i64 = r.get(0)?;
                    let all: i64 = r.get(1)?;
                    s.total = Tally {
                        sent: sent as u64,
                        received: (all - sent) as u64,
                    };
                    s.first = r.get(2)?;
                    s.media = r.get::<_, i64>(3)? as u64;
                    Ok(())
                },
            )?;
            // The last two weeks, by local day and direction.
            let mut q = c.prepare_cached(
                "SELECT (ts + ?1) / 86400000 AS day, from_me, count(*) FROM messages
                 WHERE ts >= ?2 AND ts < ?3 AND deleted = 0 GROUP BY day, from_me",
            )?;
            let rows = q.query_map(params![offset_ms, window, day_start + DAY], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            for row in rows {
                let (day, mine, n) = row?;
                let back = today - day;
                if !(0..DAYS as i64).contains(&back) {
                    continue;
                }
                s.days[DAYS - 1 - back as usize].add(mine, n as u64);
                if back < 7 {
                    s.week.add(mine, n as u64);
                }
                if back == 0 {
                    s.today.add(mine, n as u64);
                }
            }
            let mut q = c.prepare_cached(
                "SELECT ((ts + ?1) / 3600000) % 24 AS hour, count(*) FROM messages
                 WHERE ts >= ?2 AND deleted = 0 GROUP BY hour",
            )?;
            let since = day_start - (HOUR_DAYS - 1) * DAY;
            let rows = q.query_map(params![offset_ms, since], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (hour, n) = row?;
                if let Some(slot) = s.hours.get_mut(hour.rem_euclid(24) as usize) {
                    *slot += n as u64;
                }
            }
            let mut q = c.prepare_cached(
                "SELECT chat, count(*) AS n, coalesce(sum(from_me), 0) FROM messages
                 WHERE ts >= ?1 AND deleted = 0
                 GROUP BY chat ORDER BY n DESC, chat LIMIT ?2",
            )?;
            s.top = q
                .query_map(params![week_start, top as i64], |r| {
                    Ok(TopChat {
                        jid: r.get(0)?,
                        name: String::new(),
                        messages: r.get::<_, i64>(1)? as u64,
                        sent: r.get::<_, i64>(2)? as u64,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            // Local days with a message sent, oldest first.
            let mut q = c.prepare_cached(
                "SELECT DISTINCT (ts + ?1) / 86400000 AS day FROM messages
                 WHERE from_me = 1 AND deleted = 0 AND ts > 0 ORDER BY day",
            )?;
            let days: Vec<i64> = q
                .query_map([offset_ms], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let (longest, current) = streaks(&days, today);
            s.longest_streak = longest;
            s.streak = current;
            c.query_row(
                "SELECT count(*), coalesce(sum(is_group), 0) FROM chats",
                [],
                |r| {
                    s.chats = r.get::<_, i64>(0)? as u64;
                    s.groups = r.get::<_, i64>(1)? as u64;
                    Ok(())
                },
            )?;
            Ok(())
        })?;
        for t in &mut s.top {
            t.name = self
                .chat(&t.jid)?
                .map(|c| c.name)
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| t.jid.clone());
        }
        Ok(s)
    }
}

/// The longest run of consecutive days, and the run that ends today or
/// yesterday. `days` is sorted and unique.
pub fn streaks(days: &[i64], today: i64) -> (u32, u32) {
    let mut longest = 0;
    let mut run = 0;
    let mut last = None;
    for &d in days {
        run = if last == Some(d - 1) { run + 1 } else { 1 };
        longest = longest.max(run);
        last = Some(d);
    }
    let current = match last {
        Some(d) if d == today || d == today - 1 => run,
        _ => 0,
    };
    (longest, current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountStore, NewMessage, Unprotected};
    use sup_core::{Delivery, MediaInfo, MediaKind};

    // Noon on a fixed day, two hours ahead of UTC.
    const OFFSET: i64 = 2 * HOUR_MS;
    const HOUR_MS: i64 = 3_600_000;
    const NOW: i64 = 1_765_000_000_000 - (1_765_000_000_000 + OFFSET) % DAY + 12 * HOUR_MS;

    fn store() -> (tempfile::TempDir, AccountStore) {
        let root = tempfile::tempdir().unwrap();
        let store = AccountStore::open(root.path(), "stats", &Unprotected).unwrap();
        (root, store)
    }

    fn at<'a>(chat: &'a str, id: &'a str, mine: bool, ts: i64) -> NewMessage<'a> {
        NewMessage {
            chat,
            remote_id: id,
            sender: if mine { "me" } else { "mock-1@s.whatsapp.net" },
            sender_name: "",
            from_me: mine,
            text: "synthetic",
            ts,
            delivery: Delivery::None,
            ..Default::default()
        }
    }

    #[test]
    fn counts_days_weeks_hours_and_top_chats() {
        let (_root, s) = store();
        let a = &s.archive;
        a.upsert_chat("a@mock", "Ada (mock)", false).unwrap();
        a.upsert_chat("g@mock", "مجموعة Group", true).unwrap();
        let photo = MediaInfo {
            kind: MediaKind::Photo,
            ..Default::default()
        };
        let ids: Vec<String> = (0..12).map(|i| format!("m{i}")).collect();
        let mut rows = vec![
            // Today: two sent, one received, at 12:00 local.
            at("a@mock", &ids[0], true, NOW),
            at("a@mock", &ids[1], true, NOW - 1000),
            at("g@mock", &ids[2], false, NOW - 2000),
            // Yesterday and three days ago: sent.
            at("g@mock", &ids[3], true, NOW - DAY),
            at("g@mock", &ids[4], false, NOW - DAY),
            at("g@mock", &ids[5], true, NOW - 3 * DAY),
            // Ten days ago: in the day chart, not the week.
            at("a@mock", &ids[6], false, NOW - 10 * DAY),
            // A year ago: only in the totals. Three sent days in a row.
            at("a@mock", &ids[7], true, NOW - 400 * DAY),
            at("a@mock", &ids[8], true, NOW - 399 * DAY),
            at("a@mock", &ids[9], true, NOW - 398 * DAY),
        ];
        let mut deleted = at("a@mock", &ids[10], true, NOW);
        deleted.text = "";
        rows.push(at("a@mock", &ids[11], false, NOW - 5));
        rows[10].media = Some(&photo);
        a.insert_many(&rows).unwrap();
        a.insert(&deleted).unwrap();
        a.revoke("a@mock", &ids[10]).unwrap();

        let st = a.stats(NOW, OFFSET, 5).unwrap();
        assert_eq!(
            st.today,
            Tally {
                sent: 2,
                received: 2
            }
        );
        assert_eq!(
            st.week,
            Tally {
                sent: 4,
                received: 3
            }
        );
        assert_eq!(
            st.total,
            Tally {
                sent: 7,
                received: 4
            }
        );
        assert_eq!(st.days.len(), DAYS);
        assert_eq!(st.days[DAYS - 1], st.today);
        assert_eq!(
            st.days[DAYS - 2],
            Tally {
                sent: 1,
                received: 1
            }
        );
        assert_eq!(
            st.days[DAYS - 11],
            Tally {
                sent: 0,
                received: 1
            }
        );
        // Recent messages landed at 12:00 local time or just before.
        assert_eq!(st.hours[12], 5);
        assert_eq!(st.hours[11], 3);
        assert_eq!(st.hours.iter().sum::<u64>(), 8);
        assert_eq!(st.top.len(), 2);
        assert_eq!(
            (st.top[0].name.as_str(), st.top[0].messages),
            ("مجموعة Group", 4)
        );
        assert_eq!(st.top[1].sent, 2);
        assert_eq!(st.first, Some(NOW - 400 * DAY));
        assert_eq!((st.longest_streak, st.streak), (3, 2));
        assert_eq!(st.media, 1);
        assert_eq!((st.chats, st.groups), (2, 1));
    }

    #[test]
    fn an_empty_archive_has_zero_stats() {
        let (_root, s) = store();
        let st = s.archive.stats(NOW, OFFSET, 5).unwrap();
        assert_eq!(st.total.total(), 0);
        assert_eq!(st.first, None);
        assert!(st.top.is_empty());
        assert_eq!(st.days, vec![Tally::default(); DAYS]);
    }

    #[test]
    fn streaks_need_consecutive_days() {
        assert_eq!(streaks(&[], 10), (0, 0));
        assert_eq!(streaks(&[1, 2, 3, 7, 8], 10), (3, 0));
        assert_eq!(streaks(&[1, 2, 3, 8, 9], 10), (3, 2));
        assert_eq!(streaks(&[5, 6, 7, 8, 9, 10], 10), (6, 6));
    }

    #[test]
    fn stats_stay_quick_on_a_large_archive() {
        let (_root, s) = store();
        let a = &s.archive;
        let chats: Vec<String> = (0..200).map(|i| format!("c{i}@mock")).collect();
        for c in &chats {
            a.upsert_chat(c, "Synthetic", false).unwrap();
        }
        let ids: Vec<String> = (0..60_000).map(|i| format!("r{i}")).collect();
        let rows: Vec<NewMessage> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                at(
                    &chats[i % chats.len()],
                    id,
                    i % 3 == 0,
                    NOW - i as i64 * 600_000,
                )
            })
            .collect();
        for chunk in rows.chunks(5000) {
            a.insert_many(chunk).unwrap();
        }
        let started = std::time::Instant::now();
        let st = a.stats(NOW, OFFSET, 5).unwrap();
        let took = started.elapsed();
        eprintln!("stats over 60,000 messages took {took:?}");
        assert_eq!(st.total.total(), 60_000);
        assert_eq!(st.top.len(), 5);
        // A generous bound for slow test machines; it measures in
        // milliseconds on a desktop.
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    }
}
