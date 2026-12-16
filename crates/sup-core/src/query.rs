//! Search queries: the filter the archive and the demo understand, the
//! query syntax that writes it, and helpers that show where text matched.
//!
//! `from:ahmed has:image in:"Work group" after:2026-01-01 كتاب` reads as
//! text `كتاب` from a sender whose name contains `ahmed`, in chats whose
//! name contains `Work group`, with a photo, on or after 1 January 2026.

use crate::{index_text, search_key};
use std::ops::Range;

/// A kind of content a message carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Image,
    Document,
    Voice,
    Link,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Image, Kind::Document, Kind::Voice, Kind::Link];

    /// The word after `has:`.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Image => "image",
            Kind::Document => "document",
            Kind::Voice => "voice",
            Kind::Link => "link",
        }
    }

    /// The chip label.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => "Photos",
            Kind::Document => "Documents",
            Kind::Voice => "Voice",
            Kind::Link => "Links",
        }
    }

    pub fn parse(word: &str) -> Option<Kind> {
        Some(match word.to_lowercase().as_str() {
            "image" | "images" | "photo" | "photos" | "picture" => Kind::Image,
            "document" | "documents" | "doc" | "file" | "files" | "pdf" => Kind::Document,
            "voice" | "audio" | "ptt" => Kind::Voice,
            "link" | "links" | "url" => Kind::Link,
            _ => return None,
        })
    }

    /// Whether archived text names this kind. The archive stores media as a
    /// label such as `Photo: caption` or `Document: plan.pdf`.
    pub fn in_text(self, text: &str) -> bool {
        let label = |l: &str| text == l || text.starts_with(&format!("{l}: "));
        match self {
            Kind::Image => label("Photo"),
            Kind::Document => label("Document"),
            Kind::Voice => text == "Voice message",
            Kind::Link => has_link(text),
        }
    }
}

/// Whether text contains a web address.
pub fn has_link(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("http://") || lower.contains("https://") || lower.contains("www.")
}

/// A calendar day from `YYYY-MM-DD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Day {
    pub fn parse(text: &str) -> Option<Day> {
        // Arabic-Indic digits fold to ASCII first.
        let text = search_key(text);
        let mut parts = text.split(['-', '/', '.']);
        let year: i32 = parts.next()?.parse().ok()?;
        let month: u32 = parts.next()?.parse().ok()?;
        let day: u32 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || !(1..=12).contains(&month) || !(1000..=9999).contains(&year) {
            return None;
        }
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let days = [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        (1..=days[month as usize - 1])
            .contains(&day)
            .then_some(Day { year, month, day })
    }

    /// Days since 1970-01-01.
    pub fn days(self) -> i64 {
        // Howard Hinnant's days_from_civil.
        let y = self.year as i64 - (self.month <= 2) as i64;
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = self.month as i64;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + self.day as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// Midnight at the start of this day, in Unix milliseconds, for a local
    /// time zone `offset_ms` ahead of UTC.
    pub fn start_ms(self, offset_ms: i64) -> i64 {
        self.days() * 86_400_000 - offset_ms
    }
}

impl std::fmt::Display for Day {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// What the archive searches for. Every part narrows the results.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchFilter {
    /// Words to find. Words of three or more characters match anywhere;
    /// shorter words match the start of a word.
    pub text: String,
    /// One chat, by protocol address.
    pub chat: Option<String>,
    /// Chats whose folded name contains this.
    pub chat_name: Option<String>,
    /// Senders whose folded name contains this. `me` or `you` finds our own
    /// messages.
    pub from: Option<String>,
    pub kind: Option<Kind>,
    /// Unix milliseconds, inclusive.
    pub after: Option<i64>,
    /// Unix milliseconds, exclusive.
    pub before: Option<i64>,
    pub starred: bool,
}

impl SearchFilter {
    /// A filter that matches nothing in particular. Searching it returns no
    /// results rather than every message.
    pub fn is_empty(&self) -> bool {
        self.words().is_empty()
            && self.chat_name.is_none()
            && self.from.is_none()
            && self.kind.is_none()
            && self.after.is_none()
            && self.before.is_none()
            && !self.starred
    }

    /// Folded words of the text part.
    pub fn words(&self) -> Vec<String> {
        index_text(&self.text)
            .split_whitespace()
            .map(String::from)
            .collect()
    }
}

/// Whether `from:` names our own messages.
pub fn means_me(from: &str) -> bool {
    matches!(search_key(from).trim(), "me" | "you" | "انا" | "أنا")
}

/// Whether every folded word matches text stored as [`index_text`]. Long
/// words match anywhere, short words the start of a word, as the archive
/// does.
pub fn words_match(words: &[String], indexed: &str) -> bool {
    words.iter().all(|w| {
        if w.chars().count() >= 3 {
            indexed.contains(w.as_str())
        } else {
            indexed.contains(&format!(" {w}"))
        }
    })
}

/// A parsed query: free text plus the filters its keywords set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub text: String,
    pub from: Option<String>,
    pub chat: Option<String>,
    pub kind: Option<Kind>,
    pub before: Option<Day>,
    pub after: Option<Day>,
    pub starred: bool,
}

fn quote_open(c: char) -> Option<char> {
    match c {
        '"' => Some('"'),
        '“' => Some('”'),
        '«' => Some('»'),
        _ => None,
    }
}

/// Split on whitespace, keeping quoted runs together. Returns each token
/// and whether its value was quoted.
fn tokens(input: &str) -> Vec<(String, bool)> {
    let mut out = vec![];
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            if !current.is_empty() {
                out.push((std::mem::take(&mut current), quoted));
                quoted = false;
            }
        } else if let Some(close) = quote_open(c) {
            quoted = true;
            for q in chars.by_ref() {
                if q == close || (close == '"' && q == '”') {
                    break;
                }
                current.push(q);
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        out.push((current, quoted));
    }
    out
}

fn quote(value: &str) -> String {
    if value.chars().any(|c| c.is_whitespace() || c == ':') {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

impl Query {
    /// Read a query. Unknown or malformed keywords stay as text, so
    /// `time: 5pm` searches for those words.
    pub fn parse(input: &str) -> Query {
        let mut q = Query::default();
        let mut text = vec![];
        // A quoted keyword value arrives whole, as in `in:Work Group`.
        for (token, quoted) in tokens(input) {
            let Some((key, value)) = token.split_once(':') else {
                text.push(if quoted && token.contains(char::is_whitespace) {
                    format!("\"{token}\"")
                } else {
                    token
                });
                continue;
            };
            let value = value.trim().to_string();
            let used = match key.to_lowercase().as_str() {
                "from" if !value.is_empty() => {
                    q.from = Some(value);
                    true
                }
                "in" if !value.is_empty() => {
                    q.chat = Some(value);
                    true
                }
                "has" => Kind::parse(&value).map(|k| q.kind = Some(k)).is_some(),
                "before" => Day::parse(&value).map(|d| q.before = Some(d)).is_some(),
                "after" => Day::parse(&value).map(|d| q.after = Some(d)).is_some(),
                "is" if matches!(value.to_lowercase().as_str(), "starred" | "star") => {
                    q.starred = true;
                    true
                }
                _ => false,
            };
            if !used {
                text.push(token);
            }
        }
        q.text = text.join(" ");
        q
    }

    /// Whether the query asks for anything.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.from.is_none()
            && self.chat.is_none()
            && self.kind.is_none()
            && self.before.is_none()
            && self.after.is_none()
            && !self.starred
    }

    /// The archive filter. `offset_ms` is the local time zone's distance
    /// from UTC, so days start at local midnight.
    pub fn filter(&self, offset_ms: i64) -> SearchFilter {
        SearchFilter {
            text: self.text.replace('"', " "),
            chat: None,
            chat_name: self.chat.clone(),
            from: self.from.clone(),
            kind: self.kind,
            after: self.after.map(|d| d.start_ms(offset_ms)),
            before: self.before.map(|d| d.start_ms(offset_ms)),
            starred: self.starred,
        }
    }
}

impl std::fmt::Display for Query {
    /// Write the query back as text, filters first. Parsing the result gives
    /// the same query.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = vec![];
        if let Some(from) = &self.from {
            parts.push(format!("from:{}", quote(from)));
        }
        if let Some(chat) = &self.chat {
            parts.push(format!("in:{}", quote(chat)));
        }
        if let Some(kind) = self.kind {
            parts.push(format!("has:{}", kind.word()));
        }
        if let Some(day) = self.after {
            parts.push(format!("after:{day}"));
        }
        if let Some(day) = self.before {
            parts.push(format!("before:{day}"));
        }
        if self.starred {
            parts.push("is:starred".into());
        }
        if !self.text.trim().is_empty() {
            parts.push(self.text.trim().to_string());
        }
        write!(f, "{}", parts.join(" "))
    }
}

/// Where the first of `words` appears in `text`, as a byte range of the
/// original text. Matching folds Arabic variants, diacritics and digits, so
/// the range covers the diacritics inside the word.
pub fn find_match(text: &str, words: &[String]) -> Option<Range<usize>> {
    // Fold character by character, remembering where each folded character
    // came from.
    let mut folded = String::new();
    let mut origin: Vec<(usize, usize)> = vec![];
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        let key = search_key(c.encode_utf8(&mut [0; 4]));
        let key: String = key
            .chars()
            .map(|k| if k.is_alphanumeric() { k } else { ' ' })
            .collect();
        for k in key.chars() {
            folded.push(k);
            origin.push((at, end));
        }
        if key.is_empty()
            && let Some(last) = origin.last_mut()
        {
            // A dropped mark joins the character before it.
            last.1 = end;
        }
    }
    let chars: Vec<char> = folded.chars().collect();
    let mut best: Option<(usize, usize)> = None;
    for w in words {
        let needle: Vec<char> = w.chars().collect();
        if needle.is_empty() || needle.len() > chars.len() {
            continue;
        }
        let short = needle.len() < 3;
        let found = (0..=chars.len() - needle.len()).find(|&i| {
            chars[i..i + needle.len()] == needle[..]
                && (!short || i == 0 || !chars[i - 1].is_alphanumeric())
        });
        if let Some(i) = found
            && best.is_none_or(|(b, _)| i < b)
        {
            best = Some((i, i + needle.len()));
        }
    }
    let (start, end) = best?;
    Some(origin[start].0..origin[end - 1].1)
}

/// A one-line excerpt around the match: text before, the match, text after.
/// Long text before the match is cut to about `lead` characters.
pub fn snippet(text: &str, words: &[String], lead: usize) -> (String, String, String) {
    let flat: String = text
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let Some(range) = find_match(&flat, words) else {
        return (String::new(), String::new(), flat);
    };
    let before = &flat[..range.start];
    let count = before.chars().count();
    let before = if count > lead {
        let skip = count - lead;
        let tail: String = before.chars().skip(skip).collect();
        // Start at a word boundary when one is near.
        let tail = match tail.find(' ') {
            Some(i) if i < tail.len() / 2 => tail[i + 1..].to_string(),
            _ => tail,
        };
        format!("…{tail}")
    } else {
        before.to_string()
    };
    (
        before,
        flat[range.clone()].to_string(),
        flat[range.end..].to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keywords_quotes_and_arabic() {
        let q = Query::parse(r#"from:ahmed has:image in:"Work Group" after:2026-01-01 report"#);
        assert_eq!(q.from.as_deref(), Some("ahmed"));
        assert_eq!(q.kind, Some(Kind::Image));
        assert_eq!(q.chat.as_deref(), Some("Work Group"));
        assert_eq!(
            q.after,
            Some(Day {
                year: 2026,
                month: 1,
                day: 1
            })
        );
        assert_eq!(q.text, "report");

        let q = Query::parse("from:أحمد كتاب in:«رحلات الصيف» before:٢٠٢٥-١٢-٣١");
        assert_eq!(q.from.as_deref(), Some("أحمد"));
        assert_eq!(q.chat.as_deref(), Some("رحلات الصيف"));
        assert_eq!(
            q.before.map(|d| d.to_string()).as_deref(),
            Some("2025-12-31")
        );
        assert_eq!(q.text, "كتاب");

        let q = Query::parse(r#"from:"Nadia Karim" is:starred"#);
        assert_eq!(q.from.as_deref(), Some("Nadia Karim"));
        assert!(q.starred);
        assert!(q.text.is_empty());
    }

    #[test]
    fn malformed_keywords_stay_text() {
        let q = Query::parse("has:banana before:2026-02-30 time: 5pm from:");
        assert_eq!(q.kind, None);
        assert_eq!(q.before, None);
        assert_eq!(q.from, None);
        assert_eq!(q.text, "has:banana before:2026-02-30 time: 5pm from:");
        assert!(Query::parse("  ").is_empty());
    }

    #[test]
    fn writing_a_query_reads_back_the_same() {
        for text in [
            r#"from:ahmed has:document in:"Work Group" after:2026-01-01 before:2026-03-01 plan"#,
            "from:سارة is:starred موعد",
            "has:link",
        ] {
            let q = Query::parse(text);
            assert_eq!(Query::parse(&q.to_string()), q, "{text}");
        }
    }

    #[test]
    fn days_and_local_midnight() {
        let d = Day::parse("2026-01-01").unwrap();
        assert_eq!(d.days(), 20_454);
        assert_eq!(Day::parse("1970-01-01").unwrap().days(), 0);
        assert_eq!(d.start_ms(2 * 3_600_000), 20_454 * 86_400_000 - 7_200_000);
        assert!(Day::parse("2024-02-29").is_some());
        assert!(Day::parse("2025-02-29").is_none());
        assert!(Day::parse("2025-13-01").is_none());
    }

    #[test]
    fn filter_carries_dates_and_kinds() {
        let f = Query::parse("has:voice after:1970-01-02 hello").filter(0);
        assert_eq!(f.kind, Some(Kind::Voice));
        assert_eq!(f.after, Some(86_400_000));
        assert_eq!(f.words(), ["hello"]);
        assert!(!f.is_empty());
        assert!(SearchFilter::default().is_empty());
    }

    #[test]
    fn kinds_read_archive_labels() {
        assert!(Kind::Image.in_text("Photo"));
        assert!(Kind::Image.in_text("Photo: sunset"));
        assert!(!Kind::Image.in_text("Photographs from the trip"));
        assert!(Kind::Document.in_text("Document: plan.pdf"));
        assert!(Kind::Voice.in_text("Voice message"));
        assert!(Kind::Link.in_text("see https://example.com"));
        assert!(!Kind::Link.in_text("no address"));
    }

    #[test]
    fn match_ranges_cover_diacritics_and_short_words() {
        let text = "اشتريت الكِتاب أمس";
        let range = find_match(text, &["كتاب".into()]).unwrap();
        assert_eq!(&text[range], "كِتاب");
        let text = "موعدنا في Cairo";
        let range = find_match(text, &["في".into()]).unwrap();
        assert_eq!(&text[range], "في");
        let range = find_match("Meet in CAIRO", &["cairo".into()]).unwrap();
        assert_eq!(range, 8..13);
        assert!(find_match("nothing here", &["zebra".into()]).is_none());
        // A short word matches only at the start of a word.
        assert!(find_match("often", &["te".into()]).is_none());
    }

    #[test]
    fn snippets_cut_long_leads() {
        let long = "one two three four five six seven eight nine ten eleven needle after";
        let (pre, hit, post) = snippet(long, &["needle".into()], 20);
        assert!(pre.starts_with('…') && pre.chars().count() <= 21, "{pre}");
        assert_eq!(hit, "needle");
        assert_eq!(post, " after");
        let (pre, hit, post) = snippet("no match\nhere", &["zebra".into()], 20);
        assert_eq!(
            (pre.as_str(), hit.as_str(), post.as_str()),
            ("", "", "no match here")
        );
    }

    #[test]
    fn words_match_like_the_archive() {
        let indexed = index_text("موعدنا في Cairo");
        assert!(words_match(&["cairo".into(), "في".into()], &indexed));
        assert!(words_match(&["air".into()], &indexed));
        assert!(!words_match(&["ai".into()], &indexed));
        assert!(means_me("Me") && means_me("you") && !means_me("mira"));
    }
}
