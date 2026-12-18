//! The home page: what the chat area shows once every tab is closed. Its
//! numbers come from the engine's archive (`Request::Stats`). The offline
//! demo has no archive, so it counts the chats in memory instead.

use super::{Inbox, list};
use crate::{App, HomeBar, HomeRow, HomeStats, HomeTally, HomeTop};
use chrono::{Datelike, Local, TimeZone, Timelike};
use std::time::{Duration, Instant};
use sup_engine::{Request, StatsReport};
use sup_store::{Stats, Tally, TopChat};

/// Statistics refresh at most this often while the home page shows.
const REFRESH: Duration = Duration::from_secs(20);
const DAY: i64 = 86_400_000;

fn offset_ms() -> i64 {
    Local::now().offset().local_minus_utc() as i64 * 1000
}

/// 12480 as "12,480".
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn messages(n: u64) -> String {
    format!(
        "{} {}",
        grouped(n),
        if n == 1 { "message" } else { "messages" }
    )
}

/// An hour of the day as "9 AM" or "12 PM".
pub fn hour_label(hour: usize) -> String {
    match hour % 24 {
        0 => "12 AM".into(),
        12 => "12 PM".into(),
        h if h < 12 => format!("{h} AM"),
        h => format!("{} PM", h - 12),
    }
}

fn days(n: u32) -> String {
    format!("{n} {}", if n == 1 { "day" } else { "days" })
}

fn greeting(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    }
}

impl Inbox {
    /// Close the only tab. The chat keeps its draft and reading position
    /// for when it opens again.
    pub(super) fn close_last_tab(&mut self, app: &App) {
        self.save_open_draft(app);
        if let Some(anchor) = self.anchor(app) {
            self.positions.insert(self.current, anchor);
        }
        self.hide_editor(app);
        if self.sender.take().is_some() {
            app.set_sender_filter("".into());
            self.history.set_filter(None);
        }
        self.set_selection(|c| c.clear_selection());
        if !app.get_query().is_empty() {
            app.set_query("".into());
            self.refresh(app);
        }
        app.set_is_search(false);
        app.set_split_open(false);
        app.set_info(false);
        self.stop_typing(app);
        self.voice_switched(app);
        self.nav = Default::default();
        self.tabs.close(0);
        self.persist_tabs();
        self.home_shown(app);
    }

    /// The home page came up: fresh statistics, and focus leaves the
    /// hidden composer.
    pub(super) fn home_shown(&mut self, app: &App) {
        self.stats_asked.set(None);
        self.render(app);
        app.invoke_type_here();
    }

    /// Open `chat` from the home page in a new tab. Returns false when a
    /// tab is open already.
    pub(super) fn leave_home(&mut self, app: &App, chat: usize) -> bool {
        if !self.home() || chat >= self.chats.len() {
            return false;
        }
        self.tabs.open(chat);
        // Switch even to the chat that was open last: it marks it read and
        // restores its place.
        self.switch(app, chat);
        self.persist_tabs();
        crate::background::opened(&self.current_jid());
        true
    }

    /// The open chat, or none on the home page.
    pub fn open_chat(&self) -> Option<usize> {
        (!self.home()).then_some(self.current)
    }

    /// The open chat's address, or empty on the home page.
    pub fn shown_jid(&self) -> String {
        if self.home() {
            String::new()
        } else {
            self.current_jid()
        }
    }

    /// Fill the home page while it shows. Synced inboxes ask the engine,
    /// at most every [`REFRESH`].
    pub(super) fn render_home(&self, app: &App) {
        app.set_home(self.home());
        if !self.home() {
            return;
        }
        let stale = self
            .stats_asked
            .get()
            .is_none_or(|at| at.elapsed() >= REFRESH);
        if self.backend.is_some() {
            if stale {
                self.stats_asked.set(Some(Instant::now()));
                self.ask(
                    app,
                    Request::Stats {
                        offset_ms: offset_ms(),
                    },
                );
            }
            if let Some(report) = &*self.stats.borrow() {
                self.show_stats(app, report);
            } else {
                self.show_stats(app, &StatsReport::default());
            }
        } else {
            self.show_stats(app, &self.local_stats());
        }
    }

    /// The engine answered `Request::Stats`.
    pub(super) fn stats_arrived(&self, app: &App, report: StatsReport) {
        *self.stats.borrow_mut() = Some(report);
        if self.home()
            && let Some(report) = &*self.stats.borrow()
        {
            self.show_stats(app, report);
        }
    }

    /// Statistics from the chats in memory, for the offline demo. Demo
    /// messages without a time count as today's.
    fn local_stats(&self) -> StatsReport {
        let now = sup_protocol::now_ms();
        let offset = offset_ms();
        let today = (now + offset).div_euclid(DAY);
        let mut s = Stats {
            days: vec![Tally::default(); sup_store::stats::DAYS],
            ..Default::default()
        };
        let mut sent_days = vec![];
        let mut top = vec![];
        for chat in &self.chats {
            let c = chat.borrow();
            let mut week = TopChat {
                jid: c.jid.clone(),
                name: c.name.clone(),
                ..Default::default()
            };
            for m in c.messages() {
                if m.deleted {
                    continue;
                }
                let ts = if m.ts > 0 {
                    m.ts
                } else {
                    let (h, min) = m.time.split_once(':').unwrap_or(("12", "0"));
                    let minutes = h.trim().parse::<i64>().unwrap_or(12) * 60
                        + min.trim().parse::<i64>().unwrap_or(0);
                    today * DAY - offset + minutes * 60_000
                };
                s.total.sent += u64::from(m.mine);
                s.total.received += u64::from(!m.mine);
                s.first = Some(s.first.map_or(ts, |f| f.min(ts)));
                s.media += u64::from(m.media.is_some());
                let back = today - (ts + offset).div_euclid(DAY);
                if (0..s.days.len() as i64).contains(&back) {
                    let n = s.days.len();
                    let t = &mut s.days[n - 1 - back as usize];
                    t.sent += u64::from(m.mine);
                    t.received += u64::from(!m.mine);
                }
                if back < 7 {
                    s.week.sent += u64::from(m.mine);
                    s.week.received += u64::from(!m.mine);
                    week.messages += 1;
                    week.sent += u64::from(m.mine);
                }
                if back == 0 {
                    s.today.sent += u64::from(m.mine);
                    s.today.received += u64::from(!m.mine);
                }
                if back < sup_store::stats::HOUR_DAYS {
                    let hour = ((ts + offset).rem_euclid(DAY) / 3_600_000) as usize;
                    s.hours[hour % 24] += 1;
                }
                if m.mine {
                    sent_days.push((ts + offset).div_euclid(DAY));
                }
            }
            s.chats += 1;
            s.groups += u64::from(c.is_group());
            if week.messages > 0 {
                top.push(week);
            }
        }
        top.sort_by(|a, b| b.messages.cmp(&a.messages).then(a.name.cmp(&b.name)));
        top.truncate(5);
        s.top = top;
        sent_days.sort_unstable();
        sent_days.dedup();
        (s.longest_streak, s.streak) = sup_store::stats::streaks(&sent_days, today);
        StatsReport {
            files: s.media,
            archive: s,
            file_bytes: 0,
        }
    }

    fn show_stats(&self, app: &App, report: &StatsReport) {
        let s = &report.archive;
        let now = Local::now();
        let tally = |label: &str, t: Tally| HomeTally {
            label: label.into(),
            sent: grouped(t.sent).into(),
            received: grouped(t.received).into(),
            total: grouped(t.total()).into(),
            share: if t.total() == 0 {
                0.0
            } else {
                t.sent as f32 / t.total() as f32
            },
        };
        let headline = match (s.today.sent, s.today.received) {
            (0, 0) if s.total.total() == 0 => "Your archive is empty so far.".to_string(),
            (0, 0) => "A quiet day so far. No messages yet today.".to_string(),
            (sent, received) => format!(
                "Today you sent {} and received {}.",
                messages(sent),
                grouped(received)
            ),
        };
        let busiest = s.top.first().map(|t| t.messages).unwrap_or(0).max(1);
        let top = s
            .top
            .iter()
            .map(|t| {
                let chat = self.index_of(&t.jid).or_else(|| {
                    self.chats
                        .iter()
                        .position(|c| c.borrow().name == t.name && t.jid.is_empty())
                });
                let e = chat.map(|i| self.entry(i)).unwrap_or_default();
                HomeTop {
                    chat: chat.map(|i| i as i32).unwrap_or(-1),
                    name: if e.name.is_empty() {
                        t.name.as_str().into()
                    } else {
                        e.name
                    },
                    photo: e.photo,
                    initials: e.initials,
                    tint: e.tint,
                    count: grouped(t.messages).into(),
                    note: if t.sent == 0 {
                        "none from you".into()
                    } else {
                        format!("{} from you", grouped(t.sent)).into()
                    },
                    share: t.messages as f32 / busiest as f32,
                }
            })
            .collect::<Vec<_>>();
        let peak_value = s.hours.iter().copied().max().unwrap_or(0);
        let peak = s.hours.iter().position(|&h| h == peak_value && h > 0);
        let hours = s
            .hours
            .iter()
            .map(|&h| h as f32 / peak_value.max(1) as f32)
            .collect::<Vec<f32>>();
        let day_max = s.days.iter().map(|t| t.total()).max().unwrap_or(0).max(1);
        let n = s.days.len();
        let day_bars = s
            .days
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let back = (n - 1 - i) as i64;
                let date = now - chrono::Duration::days(back);
                HomeBar {
                    label: date
                        .format("%a")
                        .to_string()
                        .chars()
                        .take(2)
                        .collect::<String>()
                        .into(),
                    sent: t.sent as f32 / day_max as f32,
                    received: t.received as f32 / day_max as f32,
                    total: t.total() as i32,
                    note: format!(
                        "{}: {} sent, {} received",
                        if back == 0 {
                            "Today".to_string()
                        } else {
                            date.format("%a %-d %b").to_string()
                        },
                        grouped(t.sent),
                        grouped(t.received)
                    )
                    .into(),
                    today: back == 0,
                }
            })
            .collect::<Vec<_>>();
        let fortnight: u64 = s.days.iter().map(|t| t.total()).sum();
        let folders = self
            .chip_keys()
            .into_iter()
            .map(|k| {
                let (chats, unread) = self
                    .order
                    .iter()
                    .filter(|&&i| self.chip_matches(i, &k))
                    .map(|&i| self.chats[i].borrow())
                    .filter(|c| !c.archived && (c.unread > 0 || c.marked_unread))
                    .fold((0usize, 0usize), |(n, u), c| (n + 1, u + c.unread));
                HomeRow {
                    label: self.chip_label(&k).into(),
                    value: grouped(unread as u64).into(),
                    note: match chats {
                        0 => "all read".into(),
                        1 => "in 1 chat".into(),
                        n => format!("in {n} chats").into(),
                    },
                }
            })
            .collect::<Vec<_>>();
        let store = vec![
            HomeRow {
                label: "Files kept".into(),
                value: grouped(report.files).into(),
                note: if report.file_bytes > 0 {
                    sup_core::file_size(report.file_bytes).into()
                } else {
                    "".into()
                },
            },
            HomeRow {
                label: "Messages with media".into(),
                value: grouped(s.media).into(),
                note: "".into(),
            },
            HomeRow {
                label: "Chats".into(),
                value: grouped(s.chats).into(),
                note: match s.groups {
                    0 => "".into(),
                    1 => "1 group".into(),
                    g => format!("{} groups", grouped(g)).into(),
                },
            },
        ];
        let first = s
            .first
            .and_then(|ts| Local.timestamp_millis_opt(ts).single());
        let archive = vec![
            HomeRow {
                label: "First message".into(),
                value: first
                    .map(|d| d.format("%-d %b %Y").to_string())
                    .unwrap_or_else(|| "None yet".into())
                    .into(),
                note: first
                    .map(|d| {
                        let days = (now.date_naive() - d.date_naive()).num_days().max(0) as u32;
                        match days {
                            0 => "today".to_string(),
                            d if d < 60 => format!("{} ago", self::days(d)),
                            d if d < 730 => format!("{} months ago", d / 30),
                            d => format!("{} years ago", d / 365),
                        }
                    })
                    .unwrap_or_default()
                    .into(),
            },
            HomeRow {
                label: "Longest streak".into(),
                value: days(s.longest_streak).into(),
                note: "sending every day".into(),
            },
            HomeRow {
                label: "Current streak".into(),
                value: days(s.streak).into(),
                note: if s.streak > 0 {
                    "keep it going".into()
                } else {
                    "send one to start".into()
                },
            },
        ];
        app.set_home_stats(HomeStats {
            greeting: greeting(now.hour()).into(),
            date: format!("{}, {} {}", now.format("%A"), now.day(), now.format("%B")).into(),
            headline: headline.into(),
            tallies: list(vec![
                tally("Today", s.today),
                tally("Last 7 days", s.week),
                tally("All time", s.total),
            ]),
            top: list(top),
            hours: list(hours),
            peak: peak.map(|p| p as i32).unwrap_or(-1),
            hours_note: match peak {
                Some(p) => format!("Busiest around {}", hour_label(p)).into(),
                None => "No messages in the last 90 days".into(),
            },
            days: list(day_bars),
            days_note: format!("{} in two weeks", messages(fortnight)).into(),
            folders: list(folders),
            store: list(store),
            archive: list(archive),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_hours_read_plainly() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(hour_label(0), "12 AM");
        assert_eq!(hour_label(9), "9 AM");
        assert_eq!(hour_label(12), "12 PM");
        assert_eq!(hour_label(21), "9 PM");
        assert_eq!(messages(1), "1 message");
    }
}
