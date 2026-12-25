//! Dates and times as the event dialog shows, reads and offers them. The
//! dialog is in `ui/create.slint`; its state is in `src/inbox/create.rs`.

use crate::{CalDay, TimeChoice};
use chrono::{Datelike, Days, Local, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};

/// Arabic-Indic digits as ASCII, trimmed and in lower case.
fn ascii(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| match c {
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (c as u32 - 0x0660) as u8),
            '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (c as u32 - 0x06F0) as u8),
            '\u{066B}' | '.' => ':',
            '\u{060C}' => ',',
            c => c,
        })
        .collect::<String>()
        .to_lowercase()
}

/// A date as Sup shows it: "Sat, 26 Dec". The year joins when it is not
/// this year, or when the day has passed, so the text reads back the same.
pub(crate) fn show_date(day: NaiveDate, today: NaiveDate) -> String {
    if day.year() == today.year() && day >= today {
        day.format("%a, %-d %b").to_string()
    } else {
        day.format("%a, %-d %b %Y").to_string()
    }
}

/// Read a date: "Sat, 26 Dec", "26 December 2026", "Dec 26", 2026-12-31,
/// 31/12/2026 or 31-12-2026. Without a year it is the next such day.
pub(crate) fn read_date(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    let text = ascii(text).replace(':', "-").replace(',', " ");
    let mut words: Vec<&str> = text.split_whitespace().collect();
    // The weekday repeats what the date says.
    if words.len() > 1 && words[0].parse::<chrono::Weekday>().is_ok() {
        words.remove(0);
    }
    let text = words.join(" ");
    let full = [
        "%Y-%m-%d", "%d/%m/%Y", "%d-%m-%Y", "%Y/%m/%d", "%d %b %Y", "%d %B %Y", "%b %d %Y",
        "%B %d %Y",
    ];
    let read = |t: &str| {
        full.iter()
            .find_map(|f| NaiveDate::parse_from_str(t, f).ok())
    };
    if let Some(day) = read(&text) {
        // "31/12/26" reads as the year 26.
        return match day.year() {
            0..100 => day.with_year(day.year() + 2000),
            1970.. => Some(day),
            _ => None,
        };
    }
    let with_year = |year: i32| {
        if text.contains('/') {
            read(&format!("{text}/{year}"))
        } else {
            read(&format!("{text} {year}"))
        }
    };
    (today.year()..today.year() + 5)
        .filter_map(with_year)
        .find(|d| *d >= today)
}

/// Read a time: 19:30, 19.30, 7:30 pm or 19.
pub(crate) fn read_time(text: &str) -> Option<NaiveTime> {
    use chrono::Timelike;
    let time = ascii(text).replace(' ', "");
    let (time, half) = if let Some(t) = time.strip_suffix("pm") {
        (t.to_owned(), Some(true))
    } else if let Some(t) = time.strip_suffix("am") {
        (t.to_owned(), Some(false))
    } else {
        (time, None)
    };
    let clock = NaiveTime::parse_from_str(&time, "%H:%M").ok().or_else(|| {
        let hour: u32 = time.parse().ok()?;
        NaiveTime::from_hms_opt(hour, 0, 0)
    })?;
    let Some(pm) = half else {
        return Some(clock);
    };
    match (clock.hour(), pm) {
        (0 | 13.., _) => None,
        (12, false) => clock.with_hour(0),
        (h @ 1..=11, true) => clock.with_hour(h + 12),
        _ => Some(clock),
    }
}

/// A start or end from a date and a time, in Unix milliseconds of local
/// time.
pub(crate) fn parse_when(date: &str, time: &str) -> Option<i64> {
    let day = read_date(date, Local::now().date_naive())?;
    millis(NaiveDateTime::new(day, read_time(time)?))
}

pub(crate) fn millis(at: NaiveDateTime) -> Option<i64> {
    Local
        .from_local_datetime(&at)
        .earliest()
        .map(|t| t.timestamp_millis())
}

pub(crate) fn local(ms: i64) -> Option<NaiveDateTime> {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&Local).naive_local())
}

/// The month an open calendar shows and the day the keyboard is on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Calendar {
    pub cursor: NaiveDate,
    /// The day in the field, if it reads as one.
    pub picked: Option<NaiveDate>,
    /// Days before this one cannot be picked.
    pub first: NaiveDate,
}

impl Calendar {
    pub fn title(&self) -> String {
        self.cursor.format("%B %Y").to_string()
    }

    /// The Monday the grid starts with.
    fn start(&self) -> NaiveDate {
        let month = self.cursor.with_day(1).unwrap_or(self.cursor);
        month - Days::new(month.weekday().num_days_from_monday().into())
    }

    pub fn day(&self, cell: usize) -> NaiveDate {
        self.start() + Days::new(cell as u64)
    }

    /// Six weeks, so the panel keeps its size from month to month.
    pub fn days(&self, today: NaiveDate) -> Vec<CalDay> {
        (0..42)
            .map(|i| self.day(i))
            .map(|d| CalDay {
                label: d.day().to_string().into(),
                spoken: d.format("%A, %-d %B %Y").to_string().into(),
                inside: d.month() == self.cursor.month(),
                today: d == today,
                picked: self.picked == Some(d),
                cursor: self.cursor == d,
                enabled: d >= self.first,
            })
            .collect()
    }

    pub fn move_days(&mut self, n: i64) {
        self.cursor = (self.cursor + chrono::Duration::days(n)).max(self.first);
    }

    pub fn move_months(&mut self, n: i32) {
        let months = Months::new(n.unsigned_abs());
        let to = if n < 0 {
            self.cursor.checked_sub_months(months)
        } else {
            self.cursor.checked_add_months(months)
        };
        self.cursor = to.unwrap_or(self.cursor).max(self.first);
    }
}

/// "45 min", "1 h" or "1 h 30 min".
pub(crate) fn span(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The times a list offers, 15 minutes apart. A start time runs through
/// the day. An end time runs from the start for a day, with how long the
/// event would take.
pub(crate) fn choices(start: Option<NaiveDateTime>) -> Vec<(NaiveDateTime, TimeChoice)> {
    let from = start.unwrap_or_default();
    let skip = i64::from(start.is_some());
    (skip..96 + skip)
        .map(|n| {
            let at = from + chrono::Duration::minutes(n * 15);
            let note = if start.is_some() {
                span(n * 15)
            } else {
                String::new()
            };
            let choice = TimeChoice {
                time: at.format("%H:%M").to_string().into(),
                note: note.into(),
            };
            (at, choice)
        })
        .collect()
}
