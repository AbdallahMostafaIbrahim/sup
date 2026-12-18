//! Search queries: the filter the archive and the demo understand, the
//! query syntax that writes it, and helpers that show where text matched.
//!
//! `from:ahmed has:image in:"Work group" after:2026-01-01 كتاب` reads as
//! text `كتاب` from a sender whose name contains `ahmed`, in chats whose
//! name contains `Work group`, with a photo, on or after 1 January 2026.
//! `file:plan` matches file names only and `link:example.com` web
//! addresses only. Plain words match text, file names and links.

use crate::{index_text, search_key};
use std::ops::Range;

/// A kind of content a message carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Image,
    Video,
    Document,
    Voice,
    Link,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Image,
        Kind::Video,
        Kind::Document,
        Kind::Voice,
        Kind::Link,
    ];

    /// The word after `has:`.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Image => "image",
            Kind::Video => "video",
            Kind::Document => "document",
            Kind::Voice => "voice",
            Kind::Link => "link",
        }
    }

    /// The chip label.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => "Photos",
            Kind::Video => "Videos",
            Kind::Document => "Documents",
            Kind::Voice => "Voice",
            Kind::Link => "Links",
        }
    }

    pub fn parse(word: &str) -> Option<Kind> {
        Some(match word.to_lowercase().as_str() {
            "image" | "images" | "photo" | "photos" | "picture" => Kind::Image,
            "video" | "videos" | "gif" => Kind::Video,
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
            Kind::Video => label("Video"),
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

/// Whether a whitespace-separated word is a web address.
fn is_link(word: &str) -> bool {
    let lower = word.to_lowercase();
    lower.contains("http://") || lower.contains("https://") || lower.starts_with("www.")
}

/// The web addresses in text, in order.
pub fn links(text: &str) -> Vec<&str> {
    text.split_whitespace().filter(|w| is_link(w)).collect()
}

/// Text without its web addresses.
pub fn without_links(text: &str) -> String {
    text.split_whitespace()
        .filter(|w| !is_link(w))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A web address as the link field indexes it: without the scheme or
/// `www.`, so `link:example.com` finds `https://www.example.com/a`.
pub fn link_words(url: &str) -> String {
    let mut rest = url.trim();
    if let Some(at) = rest.to_ascii_lowercase().find("://") {
        rest = &rest[at + 3..];
    }
    if rest.len() >= 4 && rest.is_char_boundary(4) && rest[..4].eq_ignore_ascii_case("www.") {
        rest = &rest[4..];
    }
    rest.to_string()
}

/// The three searchable fields of a message, each folded with
/// [`index_text`]. Body holds the text without web addresses and the words
/// of structured content. File holds the file name. Link holds the web
/// addresses from the text and from a link preview.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    pub body: String,
    pub file: String,
    pub link: String,
}

impl Fields {
    /// `words` are structured-content words, such as a poll question;
    /// `urls` are addresses from structured content, such as a preview.
    pub fn new(text: &str, file_name: &str, words: &str, urls: &[&str]) -> Fields {
        let mut all: Vec<String> = links(text).into_iter().map(link_words).collect();
        all.extend(
            urls.iter()
                .filter(|u| !u.trim().is_empty())
                .map(|u| link_words(u)),
        );
        Fields {
            body: index_text(&format!("{} {words}", without_links(text))),
            file: index_text(file_name),
            link: index_text(&all.join(" ")),
        }
    }

    /// Which field the words matched. Text wins over a file name, a file
    /// name over a link. `None` when no single field holds every word.
    pub fn hit(&self, words: &[String]) -> Option<Field> {
        if words.is_empty() {
            return None;
        }
        [
            (Field::Text, &self.body),
            (Field::File, &self.file),
            (Field::Link, &self.link),
        ]
        .into_iter()
        .find(|(_, f)| words_match(words, f))
        .map(|(field, _)| field)
    }
}

/// Where a result matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Text,
    File,
    Link,
}

impl Field {
    /// The word the UI uses for the field.
    pub fn word(self) -> &'static str {
        match self {
            Field::Text => "text",
            Field::File => "file",
            Field::Link => "link",
        }
    }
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
    /// Words to find in file names only.
    pub file: Option<String>,
    /// Words to find in web addresses only.
    pub link: Option<String>,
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
            && self.file_words().is_empty()
            && self.link_words().is_empty()
            && self.after.is_none()
            && self.before.is_none()
            && !self.starred
    }

    /// Folded words of the text part.
    pub fn words(&self) -> Vec<String> {
        folded_words(&self.text)
    }

    /// Folded words that must match a file name.
    pub fn file_words(&self) -> Vec<String> {
        self.file.as_deref().map(folded_words).unwrap_or_default()
    }

    /// Folded words that must match a web address.
    pub fn link_words(&self) -> Vec<String> {
        self.link
            .as_deref()
            .map(|l| folded_words(&link_words(l)))
            .unwrap_or_default()
    }

    /// Every folded word a result highlights: text, file and link words.
    pub fn highlight(&self) -> Vec<String> {
        let mut all = self.words();
        all.extend(self.file_words());
        all.extend(self.link_words());
        all
    }
}

fn folded_words(text: &str) -> Vec<String> {
    index_text(text)
        .split_whitespace()
        .map(String::from)
        .collect()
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
    pub file: Option<String>,
    pub link: Option<String>,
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
                "file" if !value.is_empty() => {
                    q.file = Some(value);
                    true
                }
                "link" | "url" if !value.is_empty() => {
                    q.link = Some(value);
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
            && self.file.is_none()
            && self.link.is_none()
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
            file: self.file.clone(),
            link: self.link.clone(),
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
        if let Some(file) = &self.file {
            parts.push(format!("file:{}", quote(file)));
        }
        if let Some(link) = &self.link {
            parts.push(format!("link:{}", quote(link)));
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

    #[test]
    fn file_and_link_keywords_read_and_write_back() {
        let q = Query::parse(r#"file:"Q3 plan" link:example.com has:video تقرير"#);
        assert_eq!(q.file.as_deref(), Some("Q3 plan"));
        assert_eq!(q.link.as_deref(), Some("example.com"));
        assert_eq!(q.kind, Some(Kind::Video));
        assert_eq!(q.text, "تقرير");
        assert_eq!(Query::parse(&q.to_string()), q);
        let f = q.filter(0);
        assert_eq!(f.file_words(), ["q3", "plan"]);
        assert_eq!(f.link_words(), ["example", "com"]);
        assert_eq!(f.highlight(), ["تقرير", "q3", "plan", "example", "com"]);
        assert!(!Query::parse("file:report.pdf").filter(0).is_empty());
        // An empty value stays text.
        assert_eq!(Query::parse("file: link:").text, "file: link:");
        assert_eq!(
            Query::parse("url:https://www.example.com/a")
                .filter(0)
                .link_words(),
            ["example", "com", "a"]
        );
    }

    #[test]
    fn fields_split_text_files_and_links() {
        let f = Fields::new(
            "التقرير هنا https://www.Example.com/Plan?q=1 شكراً",
            "Budget_2026.pdf",
            "Weekly sync",
            &["http://docs.example.org/sheet"],
        );
        assert_eq!(f.body, " التقرير هنا شكرا weekly sync ");
        assert_eq!(f.file, " budget 2026 pdf ");
        assert_eq!(f.link, " example com plan q 1 docs example org sheet ");
        let w = |s: &str| SearchFilter {
            text: s.into(),
            ..Default::default()
        };
        assert_eq!(f.hit(&w("تقرير").words()), Some(Field::Text));
        assert_eq!(f.hit(&w("budget").words()), Some(Field::File));
        assert_eq!(f.hit(&w("example").words()), Some(Field::Link));
        assert_eq!(f.hit(&w("sync").words()), Some(Field::Text));
        // Words spread over two fields match no single one.
        assert_eq!(f.hit(&w("budget example").words()), None);
        assert_eq!(f.hit(&[]), None);
        assert_eq!(link_words("WWW.example.com"), "example.com");
        assert_eq!(
            links("see www.a.com and https://b.org/x now"),
            ["www.a.com", "https://b.org/x"]
        );
        assert_eq!(without_links("see www.a.com now"), "see now");
    }

    #[test]
    fn arabic_short_words_and_digits_match_mixed_text() {
        let indexed = index_text("موعدنا في المدرسة الساعة ٥ with Sara ok");
        let words = |s: &str| {
            SearchFilter {
                text: s.into(),
                ..Default::default()
            }
            .words()
        };
        // Ta marbuta and ha meet in the middle, so either spelling finds it.
        assert!(words_match(&words("مدرسه"), &indexed));
        assert!(words_match(&words("المدرسة"), &indexed));
        assert!(words_match(&words("ساعه 5"), &indexed));
        assert!(words_match(&words("في sara"), &indexed));
        // Short words match word starts only.
        assert!(words_match(&words("ok"), &indexed));
        assert!(!words_match(&words("ra"), &indexed));
        assert!(words_match(&words("sa"), &indexed));
        // Alef maqsura and ya.
        assert!(words_match(&words("مستشفي"), &index_text("في المستشفى")));
        // The highlight still covers the original letters.
        let text = "زرت المستشفى أمس";
        let range = find_match(text, &words("مستشفي")).unwrap();
        assert_eq!(&text[range], "مستشفى");
    }
}
