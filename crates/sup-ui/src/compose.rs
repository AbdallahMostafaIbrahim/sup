//! Composer text rules: WhatsApp formatting markers, @mentions, text
//! direction and the markup that bubbles render. Pure functions, so the UI
//! and the tests share them.

use std::cell::RefCell;

/// WhatsApp's monospace marker. Bold, italic and strikethrough use `*`,
/// `_` and `~`.
pub const MONO: &str = "```";

/// WhatsApp refuses longer messages. The composer warns near the end.
pub const LIMIT: usize = 65_536;
/// The composer shows how many characters are left below this many.
pub const WARN_LEFT: usize = 500;

/// Wrap the selection between byte offsets `a` and `b` in `marker`. A
/// selection already wrapped in it loses the marker instead. With nothing
/// selected, insert an empty pair and put the cursor inside it.
///
/// Returns the new text and the new selection (anchor, cursor).
pub fn wrap(text: &str, a: usize, b: usize, marker: &str) -> (String, usize, usize) {
    let (start, end) = (a.min(b).min(text.len()), a.max(b).min(text.len()));
    let (start, end) = (floor(text, start), floor(text, end));
    let m = marker.len();
    let inside = &text[start..end];
    // The selection includes the markers.
    if inside.len() >= 2 * m && inside.starts_with(marker) && inside.ends_with(marker) {
        let inner = &inside[m..inside.len() - m];
        let out = format!("{}{inner}{}", &text[..start], &text[end..]);
        return (out, start, start + inner.len());
    }
    // The markers sit just outside the selection.
    if start >= m && text[..start].ends_with(marker) && text[end..].starts_with(marker) {
        let out = format!("{}{inside}{}", &text[..start - m], &text[end + m..]);
        return (out, start - m, end - m);
    }
    let out = format!("{}{marker}{inside}{marker}{}", &text[..start], &text[end..]);
    (out, start + m, end + m)
}

fn floor(text: &str, mut i: usize) -> usize {
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The mention being typed before byte offset `cursor`: the offset of its
/// "@" and the text after it. The "@" starts the text or follows a space,
/// and the query has no spaces yet.
pub fn mention_query(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = text.get(..cursor)?;
    let at = before.rfind('@')?;
    let query = &before[at + 1..];
    if query.chars().any(char::is_whitespace) || query.chars().count() > 30 {
        return None;
    }
    let lead = before[..at].chars().next_back();
    if lead.is_some_and(|c| !c.is_whitespace() && !"([{\"'".contains(c)) {
        return None;
    }
    Some((at, query))
}

/// Members whose name has a word starting with `query`, ignoring case. An
/// empty query lists everyone. "~" marks push names; it never counts.
pub fn mention_matches<'a>(
    members: impl IntoIterator<Item = &'a str>,
    query: &str,
    max: usize,
) -> Vec<&'a str> {
    let q = query.to_lowercase();
    let mut out: Vec<&str> = members
        .into_iter()
        .filter(|name| {
            q.is_empty()
                || name.trim_start_matches('~').split_whitespace().any(|w| {
                    w.trim_start_matches(['~', '+'])
                        .to_lowercase()
                        .starts_with(&q)
                })
        })
        .collect();
    // Names that start with the query come first.
    out.sort_by_key(|n| !n.trim_start_matches('~').to_lowercase().starts_with(&q));
    out.truncate(max);
    out
}

/// Replace the "@query" between `at` and `cursor` with "@name " and return
/// the new text and cursor.
pub fn insert_mention(text: &str, at: usize, cursor: usize, name: &str) -> (String, usize) {
    let name = name.trim_start_matches('~').trim_start();
    let mention = format!("@{name} ");
    let out = format!(
        "{}{mention}{}",
        &text[..at],
        &text[cursor.min(text.len())..]
    );
    (out, at + mention.len())
}

/// True when the first letter with a strong direction is right to left,
/// as in Arabic or Hebrew. Lines then align to the right.
pub fn rtl(text: &str) -> bool {
    for c in text.chars() {
        let u = c as u32;
        let strong_rtl = matches!(u,
            0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF);
        if strong_rtl {
            return true;
        }
        if c.is_alphabetic() {
            return false;
        }
    }
    false
}

/// Characters left before the limit, once the warning starts. `None`
/// means the hint stays hidden.
pub fn chars_left(text: &str) -> Option<i64> {
    let n = text.chars().count();
    (n + WARN_LEFT > LIMIT).then(|| LIMIT as i64 - n as i64)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mark {
    Bold,
    Italic,
    Strike,
}

impl Mark {
    fn of(c: char) -> Option<Self> {
        match c {
            '*' => Some(Mark::Bold),
            '_' => Some(Mark::Italic),
            '~' => Some(Mark::Strike),
            _ => None,
        }
    }
    fn markdown(self) -> &'static str {
        match self {
            Mark::Bold => "**",
            Mark::Italic => "*",
            Mark::Strike => "~~",
        }
    }
}

/// Convert WhatsApp text to the CommonMark subset that Slint's
/// `StyledText` renders. `*bold*`, `_italic_`, `~strike~` and
/// ```` ```mono``` ```` become styles. Everything else stays literal:
/// punctuation is escaped, lines stay lines and links become clickable.
#[cfg(test)]
pub fn to_markdown(text: &str) -> String {
    to_markdown_with(text, &|_| None)
}

/// Who an `@123` mention names, for bubbles.
#[derive(Clone, Debug, PartialEq)]
pub enum Named {
    /// The user. Drawn in the accent color.
    Me,
    /// Someone else: their name and address. Drawn as a link that opens
    /// their profile.
    Person { name: String, jid: String },
}

/// Finds who the digits of an `@123` mention name.
pub type Resolver<'a> = &'a dyn Fn(&str) -> Option<Named>;

/// Colors written into message markdown. Slint's markup takes only fixed
/// colors, so the theme sets them here. See [`set_inks`].
#[derive(Clone, Debug, PartialEq)]
pub struct Inks {
    /// Mentions of the user, and the bar beside a quoted line.
    pub accent: String,
    /// The text of a quoted line.
    pub quote: String,
    /// Words the in-chat search found.
    pub found: String,
}

impl Default for Inks {
    /// The dark theme.
    fn default() -> Self {
        Self {
            accent: "#62dfb9".into(),
            quote: "#c3cdd3".into(),
            found: "#ffc65c".into(),
        }
    }
}

thread_local! {
    static INKS: RefCell<Inks> = RefCell::default();
    static FOUND: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Use the theme's colors in message text. Returns whether they changed,
/// so the caller can draw the rows again.
pub fn set_inks(inks: Inks) -> bool {
    INKS.with(|i| i.replace(inks.clone()) != inks)
}

/// Run `f` with `words` marked in the markdown it makes. The words are
/// folded as [`sup_core::index_text`] folds them.
pub fn marking<T>(words: &[String], f: impl FnOnce() -> T) -> T {
    let old = FOUND.with(|w| w.replace(words.to_vec()));
    let out = f();
    FOUND.with(|w| w.replace(old));
    out
}

/// How many characters from `i` match the start of a word with one of the
/// searched words. The longest match wins.
fn found_at(chars: &[(usize, char)], i: usize) -> Option<usize> {
    let fold = |c: char| sup_core::search_key(c.encode_utf8(&mut [0; 4]));
    FOUND.with(|words| {
        let words = words.borrow();
        if words.is_empty() || !fold(chars[i].1).starts_with(char::is_alphanumeric) {
            return None;
        }
        // Marks such as Arabic diacritics fold to nothing: look past them.
        let before = chars[..i].iter().rev().map(|&(_, c)| fold(c));
        if before
            .into_iter()
            .find(|k| !k.is_empty())
            .is_some_and(|k| k.ends_with(char::is_alphanumeric))
        {
            return None;
        }
        let length = |word: &str| {
            let mut rest = word;
            let mut j = i;
            while !rest.is_empty() {
                rest = rest.strip_prefix(fold(chars.get(j)?.1).as_str())?;
                j += 1;
            }
            // Marks on the last letter belong to it.
            while chars.get(j).is_some_and(|&(_, c)| fold(c).is_empty()) {
                j += 1;
            }
            Some(j - i)
        };
        words.iter().filter_map(|w| length(w)).max()
    })
}
/// Links in bubbles that open a profile start with this.
pub const MENTION_LINK: &str = "sup-mention:";

/// [`to_markdown`], with `@123` mentions drawn as names.
pub fn to_markdown_with(text: &str, names: Resolver) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            // CommonMark drops blank lines. A no-break space keeps them.
            out.push('\u{a0}');
            continue;
        }
        // Leading spaces would start a code block.
        let body = line.trim_start_matches(' ');
        for _ in 0..line.len() - body.len() {
            out.push('\u{a0}');
        }
        match block(body) {
            Block::Quote(rest) => {
                // A bar and softer text, as WhatsApp draws a quote.
                out.push_str("<font color=\"");
                INKS.with(|i| out.push_str(&i.borrow().accent));
                out.push_str("\">\u{258e}</font>\u{a0}<font color=\"");
                INKS.with(|i| out.push_str(&i.borrow().quote));
                out.push_str("\">");
                inline(rest, &mut out, names);
                out.push_str("</font>");
            }
            Block::Bullet(rest) => {
                out.push_str("\u{2022}\u{a0}\u{a0}");
                inline(rest, &mut out, names);
            }
            Block::Number(n, rest) => {
                out.push_str(n);
                out.push_str("\\.\u{a0}\u{a0}");
                inline(rest, &mut out, names);
            }
            Block::Plain => inline(body, &mut out, names),
        }
    }
    out
}

/// How a line starts, by WhatsApp's rules: `> ` quotes, `* ` and `- `
/// bullets, `1. ` numbered items. The marker needs the space after it.
#[derive(Debug, PartialEq)]
enum Block<'a> {
    Quote(&'a str),
    Bullet(&'a str),
    Number(&'a str, &'a str),
    Plain,
}

fn block(line: &str) -> Block<'_> {
    let rest_after = |n: usize| line[n..].trim_start_matches(' ');
    if line.starts_with("> ") && !rest_after(2).is_empty() {
        return Block::Quote(rest_after(2));
    }
    if (line.starts_with("* ") || line.starts_with("- ")) && !rest_after(2).is_empty() {
        return Block::Bullet(rest_after(2));
    }
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if (1..=3).contains(&digits)
        && line[digits..].starts_with(". ")
        && !rest_after(digits + 2).is_empty()
    {
        return Block::Number(&line[..digits], rest_after(digits + 2));
    }
    Block::Plain
}

/// `text` without the marks of WhatsApp formatting: `*bold*` gives "bold".
/// A mark that formats nothing stays, as in "2 * 3".
pub fn unmarked(text: &str) -> String {
    if !text.contains(['*', '_', '~', '`']) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        strip(line, &mut out);
    }
    out
}

/// The same walk as [`inline`], without the output's own marks.
fn strip(line: &str, out: &mut String) {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let after = |end: usize| chars.partition_point(|(o, _)| *o < end);
    let mut i = 0;
    while i < chars.len() {
        let (at, c) = chars[i];
        if line[at..].starts_with(MONO)
            && let Some(rel) = line[at + 3..].find(MONO)
            && rel > 0
        {
            out.push_str(&line[at + 3..at + 3 + rel]);
            i = after(at + rel + 6);
        } else if c == '`'
            && !line[at..].starts_with("``")
            && let Some(rel) = line[at + 1..].find('`')
            && rel > 0
        {
            out.push_str(&line[at + 1..at + 1 + rel]);
            i = after(at + rel + 2);
        } else if Mark::of(c).is_some()
            && opens(&chars, i)
            && let Some(j) = closing(&chars, i, c)
        {
            strip(&line[chars[i + 1].0..chars[j].0], out);
            i = j + 1;
        } else if let Some(len) = link_at(&line[at..]) {
            out.push_str(&line[at..at + len]);
            i = after(at + len);
        } else {
            out.push(c);
            i += 1;
        }
    }
}

/// Plain text with `@123` mentions written as names, for previews that
/// show no formatting: the chat list, notifications and reply bars.
pub fn plain_with(text: &str, names: Resolver) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before: Option<char> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '@'
            && let Some(digits) = mention_at(rest, before)
            && let Some(named) = names(digits)
        {
            out.push('@');
            match named {
                Named::Me => out.push_str(sup_core::YOU),
                Named::Person { name, .. } => out.push_str(name.trim_start_matches('~').trim()),
            }
            rest = &rest[1 + digits.len()..];
            before = digits.chars().last();
            continue;
        }
        out.push(c);
        before = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The digits of an `@123` mention at the start of `s`, when the text
/// before it allows one. See [`sup_protocol::mention_tokens`].
fn mention_at(s: &str, before: Option<char>) -> Option<&str> {
    let rest = s.strip_prefix('@')?;
    if before.is_some_and(|b| !(b.is_whitespace() || (b.is_ascii_punctuation() && b != '@'))) {
        return None;
    }
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let after = rest[digits..].chars().next();
    ((5..=20).contains(&digits) && after.is_none_or(|c| !c.is_alphanumeric() && c != '@'))
        .then(|| &rest[..digits])
}

fn inline(line: &str, out: &mut String, names: Resolver) {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (at, c) = chars[i];
        // Monospace: ```text```
        if line[at..].starts_with(MONO)
            && let Some(rel) = line[at + 3..].find(MONO)
            && rel > 0
        {
            let inner = &line[at + 3..at + 3 + rel];
            code(inner, out);
            let end = at + 3 + rel + 3;
            i = chars.partition_point(|(o, _)| *o < end);
            continue;
        }
        // Inline code: `text`, not part of a ``` fence, with no backtick
        // inside and no space just inside the marks.
        if c == '`'
            && !line[at..].starts_with("``")
            && let Some(rel) = line[at + 1..].find('`')
            && rel > 0
            && !line[at + 1..at + 1 + rel].starts_with(' ')
            && !line[at + 1..at + 1 + rel].ends_with(' ')
            && !line[at + 1 + rel..].starts_with("``")
        {
            code(&line[at + 1..at + 1 + rel], out);
            let end = at + 1 + rel + 1;
            i = chars.partition_point(|(o, _)| *o < end);
            continue;
        }
        if let Some(mark) = Mark::of(c)
            && opens(&chars, i)
            && let Some(j) = closing(&chars, i, c)
        {
            let inner = &line[chars[i + 1].0..chars[j].0];
            out.push_str(mark.markdown());
            inline(inner, out, names);
            out.push_str(mark.markdown());
            i = j + 1;
            continue;
        }
        if c == '@'
            && let Some(digits) = mention_at(&line[at..], i.checked_sub(1).map(|p| chars[p].1))
            && let Some(named) = names(digits)
        {
            match named {
                Named::Me => {
                    out.push_str("<font color=\"");
                    INKS.with(|i| out.push_str(&i.borrow().accent));
                    out.push_str("\">@You</font>");
                }
                Named::Person { name, jid } => {
                    out.push_str("[@");
                    escape(name.trim_start_matches('~').trim(), out);
                    out.push_str("](<");
                    out.push_str(MENTION_LINK);
                    out.push_str(&jid.replace(['<', '>', ' '], ""));
                    out.push_str(">)");
                }
            }
            let end = at + 1 + digits.len();
            i = chars.partition_point(|(o, _)| *o < end);
            continue;
        }
        if let Some(len) = link_at(&line[at..]) {
            let url = &line[at..at + len];
            let target = if url.starts_with("www.") {
                format!("https://{url}")
            } else {
                url.to_string()
            };
            out.push('[');
            escape(url, out);
            out.push_str("](<");
            out.push_str(&target.replace(['<', '>'], ""));
            out.push_str(">)");
            i = chars.partition_point(|(o, _)| *o < at + len);
            continue;
        }
        if let Some(n) = found_at(&chars, i) {
            out.push_str("<u><font color=\"");
            INKS.with(|k| out.push_str(&k.borrow().found));
            out.push_str("\">");
            for &(_, c) in &chars[i..i + n] {
                escape_char(c, out);
            }
            out.push_str("</font></u>");
            i += n;
            continue;
        }
        escape_char(c, out);
        i += 1;
    }
}

/// A marker opens a span at the start, after a space or punctuation, and
/// before a letter that is not a space.
fn opens(chars: &[(usize, char)], i: usize) -> bool {
    let before = i.checked_sub(1).map(|p| chars[p].1);
    let after = chars.get(i + 1).map(|p| p.1);
    before.is_none_or(|b| b.is_whitespace() || (b.is_ascii_punctuation() && b != chars[i].1))
        && after.is_some_and(|a| !a.is_whitespace() && a != chars[i].1)
}

/// The closing marker for the span opened at `i`: after a letter that is
/// not a space, and before the end, a space or punctuation.
fn closing(chars: &[(usize, char)], i: usize, c: char) -> Option<usize> {
    (i + 2..chars.len()).find(|&j| {
        chars[j].1 == c
            && !chars[j - 1].1.is_whitespace()
            && chars
                .get(j + 1)
                .is_none_or(|n| n.1.is_whitespace() || n.1.is_ascii_punctuation())
    })
}

fn code(inner: &str, out: &mut String) {
    // A code span needs a fence longer than any run of backticks inside.
    let longest = inner.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    out.push_str(&fence);
    let pad = inner.starts_with('`') || inner.ends_with('`');
    if pad {
        out.push(' ');
    }
    out.push_str(inner);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        escape_char(c, out);
    }
}

/// Escape what CommonMark or Slint's inline HTML would read as markup.
fn escape_char(c: char, out: &mut String) {
    if "\\`*_{}[]()<>#+-.!|~&".contains(c) {
        out.push('\\');
    }
    out.push(c);
}

/// The length of a web link at the start of `s`, if there is one.
fn link_at(s: &str) -> Option<usize> {
    let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www."))
    {
        return None;
    }
    let mut end = s
        .find(|c: char| c.is_whitespace() || c == '<' || c == '>')
        .unwrap_or(s.len());
    // Trailing punctuation usually ends the sentence, not the link.
    while end > 0 && s[..end].ends_with(['.', ',', '!', '?', ':', ';', ')', '\'', '"']) {
        end -= 1;
    }
    (end > 8).then_some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_words_are_marked_where_they_start() {
        let mark = |text: &str, words: &[&str]| {
            let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
            marking(&words, || to_markdown_with(text, &|_| None))
        };
        let hit = |w: &str| format!("<u><font color=\"#ffc65c\">{w}</font></u>");
        assert_eq!(
            mark("The other, there", &["the"]),
            format!("{} other, {}re", hit("The"), hit("the"))
        );
        assert_eq!(
            mark("*bold* map", &["bo"]),
            format!("**{}ld** map", hit("bo"))
        );
        // Arabic folds: a hamza, a diacritic and Arabic digits all match.
        assert_eq!(
            mark("أَهلا ٥", &["اهلا", "5"]),
            format!("{} {}", hit("أَهلا"), hit("٥"))
        );
        // Links and code stay whole.
        for text in ["https://map.example", "`map`"] {
            assert_eq!(mark(text, &["map"]), mark(text, &[]));
        }
    }

    #[test]
    fn wrap_toggles_markers_around_the_selection() {
        let (t, a, b) = wrap("make this bold", 5, 9, "*");
        assert_eq!((t.as_str(), a, b), ("make *this* bold", 6, 10));
        // Selected again, the markers come off.
        let (t, a, b) = wrap(&t, a, b, "*");
        assert_eq!((t.as_str(), a, b), ("make this bold", 5, 9));
        // A selection that includes the markers unwraps too.
        let (t, ..) = wrap("_it_", 0, 4, "_");
        assert_eq!(t, "it");
        // Backwards selections and monospace.
        let (t, a, b) = wrap("x code y", 6, 2, MONO);
        assert_eq!((t.as_str(), a, b), ("x ```code``` y", 5, 9));
        // Nothing selected: an empty pair with the cursor inside.
        let (t, a, b) = wrap("hi ", 3, 3, "~");
        assert_eq!((t.as_str(), a, b), ("hi ~~", 4, 4));
        // Arabic selections keep whole characters.
        let s = "قال مرحبا";
        let (t, ..) = wrap(s, "قال ".len(), s.len(), "*");
        assert_eq!(t, "قال *مرحبا*");
    }

    #[test]
    fn mentions_follow_an_at_sign_after_a_space() {
        assert_eq!(mention_query("hi @Na", 6), Some((3, "Na")));
        assert_eq!(mention_query("@", 1), Some((0, "")));
        assert_eq!(mention_query("mail me@home", 12), None, "inside a word");
        assert_eq!(mention_query("hi @Nadia S", 11), None, "a space ends it");
        assert_eq!(
            mention_query("مرحبا @ن", "مرحبا @ن".len()),
            Some(("مرحبا ".len(), "ن"))
        );
        let members = ["Nadia Saleh", "~ Omar", "Lina", "Youssef Nabil", "نور"];
        assert_eq!(
            mention_matches(members, "na", 6),
            ["Nadia Saleh", "Youssef Nabil"]
        );
        assert_eq!(mention_matches(members, "om", 6), ["~ Omar"]);
        assert_eq!(mention_matches(members, "ن", 6), ["نور"]);
        assert_eq!(mention_matches(members, "", 2).len(), 2);
        let (t, c) = insert_mention("hi @Na later", 3, 6, "~Nadia");
        assert_eq!(t, "hi @Nadia  later");
        assert_eq!(&t[..c], "hi @Nadia ");
    }

    #[test]
    fn every_whatsapp_format_renders() {
        // Inline code needs its marks right against the text.
        assert_eq!(to_markdown("run `cargo test` now"), "run `cargo test` now");
        assert_eq!(to_markdown("a ` b ` c"), "a \\` b \\` c");
        // Quotes, bullets and numbered lists need a space after the marker.
        assert_eq!(
            to_markdown("> Meet at *six*"),
            "<font color=\"#62dfb9\">\u{258e}</font>\u{a0}<font color=\"#c3cdd3\">Meet at **six**</font>"
        );
        assert_eq!(to_markdown(">no space"), "\\>no space");
        assert_eq!(
            to_markdown("* eggs\n- milk"),
            "\u{2022}\u{a0}\u{a0}eggs\n\u{2022}\u{a0}\u{a0}milk"
        );
        assert_eq!(
            to_markdown("*bold* start"),
            "**bold** start",
            "a bold line is no bullet"
        );
        assert_eq!(to_markdown("12. done"), "12\\.\u{a0}\u{a0}done");
        assert_eq!(to_markdown("2026. a year"), "2026\\. a year");
        assert_eq!(to_markdown("1.5 kg"), "1\\.5 kg");
        // Mixed Arabic and English in every block.
        for s in [
            "> اقتباس _quote_",
            "- عنصر *bold*",
            "1. أولا ~old~",
            "`كود` and ```mono```",
            "*a* _b_ ~c~ ```d``` `e`",
        ] {
            let md = to_markdown(s);
            assert!(slint::StyledText::from_markdown(&md).is_ok(), "{s}: {md}");
        }
    }

    #[test]
    fn mentions_draw_as_names() {
        let names = |d: &str| match d {
            "201000000001" => Some(Named::Person {
                name: "~ Nadia".into(),
                jid: "201000000001@s.whatsapp.net".into(),
            }),
            "201000000009" => Some(Named::Me),
            _ => None,
        };
        assert_eq!(
            to_markdown_with("hi @201000000001, see *@201000000009*", &names),
            "hi [@Nadia](<sup-mention:201000000001@s.whatsapp.net>), see **<font color=\"#62dfb9\">@You</font>**"
        );
        // Unknown numbers, emails and short numbers stay text.
        assert_eq!(
            to_markdown_with("@555 a@201000000001 @201000000002", &names),
            "@555 a@201000000001 @201000000002"
        );
        let md = to_markdown_with("مرحبا @201000000001 و @201000000009", &names);
        assert!(slint::StyledText::from_markdown(&md).is_ok(), "{md}");
    }

    #[test]
    fn previews_write_mentions_as_names() {
        let names = |d: &str| match d {
            "900000000000123" => Some(Named::Person {
                name: "~ Nour".into(),
                jid: "900000000000123@lid".into(),
            }),
            "201000000009" => Some(Named::Me),
            _ => None,
        };
        assert_eq!(
            plain_with("صباح الخير @900000000000123 و @201000000009", &names),
            "صباح الخير @Nour و @You"
        );
        assert_eq!(
            plain_with("a@900000000000123 @555 @201000000002", &names),
            "a@900000000000123 @555 @201000000002",
            "emails, short and unknown numbers stay"
        );
    }

    #[test]
    fn the_hint_starts_near_the_limit() {
        assert_eq!(chars_left("hello"), None);
        let near = "a".repeat(LIMIT - 10);
        assert_eq!(chars_left(&near), Some(10));
        let over = "م".repeat(LIMIT + 3);
        assert_eq!(chars_left(&over), Some(-3), "counts characters, not bytes");
    }

    #[test]
    fn direction_comes_from_the_first_strong_letter() {
        assert!(rtl("مرحبا hello"));
        assert!(rtl("123 — مرحبا"));
        assert!(!rtl("hello مرحبا"));
        assert!(!rtl("👍 ok"));
        assert!(!rtl(""));
    }

    #[test]
    fn markdown_matches_whatsapp_rules() {
        assert_eq!(to_markdown("a *bold* b"), "a **bold** b");
        assert_eq!(to_markdown("_it_ ~gone~"), "*it* ~~gone~~");
        assert_eq!(to_markdown("*_both_*"), "***both***");
        assert_eq!(to_markdown("```let x = *y*```"), "`let x = *y*`");
        // Markers need a boundary and text that does not start with a space.
        assert_eq!(to_markdown("2*3*4"), "2\\*3\\*4");
        assert_eq!(to_markdown("a * not bold * b"), "a \\* not bold \\* b");
        assert_eq!(to_markdown("snake_case_name"), "snake\\_case\\_name");
        // Markdown syntax that WhatsApp does not use stays literal.
        assert_eq!(to_markdown("# one\n-two"), "\\# one\n\\-two");
        assert_eq!(to_markdown("a\n\nb"), "a\n\u{a0}\nb");
        assert_eq!(to_markdown("*مرحبا* hi"), "**مرحبا** hi");
        assert_eq!(
            to_markdown("see https://example.com/a_b."),
            "see [https://example\\.com/a\\_b](<https://example.com/a_b>)\\."
        );
        // Every result parses.
        for s in ["*a", "a*", "``` ```", "~~", "_*x*_", "www.sup.app", "`one`"] {
            assert!(
                slint::StyledText::from_markdown(&to_markdown(s)).is_ok(),
                "{s}"
            );
        }
    }

    #[test]
    fn previews_drop_the_marks_that_format() {
        for (text, plain) in [
            ("meet at the *north* gate", "meet at the north gate"),
            ("*_both_* and ~gone~", "both and gone"),
            ("2 * 3 * 4", "2 * 3 * 4"),
            ("snake_case_name", "snake_case_name"),
            ("run `cargo test` or ```x*y```", "run cargo test or x*y"),
            (
                "see https://a.example/_x_ now",
                "see https://a.example/_x_ now",
            ),
            ("*غدا* بعد الظهر", "غدا بعد الظهر"),
        ] {
            assert_eq!(unmarked(text), plain);
        }
    }
}
