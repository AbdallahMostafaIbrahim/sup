//! Composer helpers beyond formatting: undo and redo, `:emoji`
//! autocomplete, mentions as WhatsApp sends them, rich paste, the words
//! spell checking looks at and the overlay that underlines them. Pure
//! functions, so the UI and the tests share them.

use std::time::{Duration, Instant};

/// One state of the draft: its text and selection as byte offsets.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub text: String,
    pub anchor: usize,
    pub cursor: usize,
}

/// Typing within this gap joins one undo step, until a space or a line
/// break ends the word.
const JOIN: Duration = Duration::from_millis(1200);
/// Undo steps kept per draft.
const DEPTH: usize = 200;

/// Undo and redo for one draft. Slint's own stack empties whenever Rust
/// sets the text, as formatting, mentions and emoji do, so Sup keeps its
/// own.
#[derive(Default)]
pub struct Undo {
    current: Option<Snapshot>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last: Option<Instant>,
}

impl Undo {
    /// The draft became `now`. Typing joins the step before it; a pause,
    /// a word break or `force` starts a new one.
    pub fn record(&mut self, now: Snapshot, force: bool) {
        self.record_at(now, force, Instant::now());
    }

    fn record_at(&mut self, now: Snapshot, force: bool, at: Instant) {
        let Some(current) = self.current.take() else {
            self.current = Some(now);
            self.last = Some(at);
            return;
        };
        if current.text == now.text {
            self.current = Some(now);
            return;
        }
        let typed = now.text.len().abs_diff(current.text.len()) <= 4;
        let paused = self.last.is_none_or(|l| at.duration_since(l) > JOIN);
        // A word ends when typing resumes after a space or a line break.
        let breaks = current
            .text
            .get(
                current.cursor.saturating_sub(1).min(current.text.len())
                    ..current.cursor.min(current.text.len()),
            )
            .is_some_and(|c| c == " " || c == "\n")
            && now.text.len() > current.text.len();
        if force || paused || !typed || breaks || self.undo.is_empty() {
            self.undo.push(current);
            if self.undo.len() > DEPTH {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.current = Some(now);
        self.last = Some(at);
    }

    /// Step back. Returns the state to show.
    pub fn undo(&mut self) -> Option<Snapshot> {
        let back = self.undo.pop()?;
        if let Some(c) = self.current.replace(back.clone()) {
            self.redo.push(c);
        }
        self.last = None;
        Some(back)
    }

    pub fn redo(&mut self) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        if let Some(c) = self.current.replace(next.clone()) {
            self.undo.push(c);
        }
        self.last = None;
        Some(next)
    }

    /// Start over, as after sending or switching chats.
    pub fn reset(&mut self, now: Snapshot) {
        *self = Self::default();
        self.current = Some(now);
    }
}

/// The `:query` being typed before byte offset `cursor`: the offset of
/// the colon and the query. The colon starts the text or follows a space,
/// and at least two letters follow it, as in `:smi`.
pub fn emoji_query(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = text.get(..cursor)?;
    let colon = before.rfind(':')?;
    let query = &before[colon + 1..];
    let lead = before[..colon].chars().next_back();
    let ok = query.chars().count() >= 2
        && query.chars().count() <= 30
        && query
            .chars()
            .all(|c| c.is_alphanumeric() || "_+-".contains(c))
        && lead.is_none_or(|c| c.is_whitespace() || "([{\"'".contains(c));
    ok.then_some((colon, query))
}

/// Replace the `:query` between `colon` and `cursor` with `emoji`.
pub fn insert_emoji(text: &str, colon: usize, cursor: usize, emoji: &str) -> (String, usize) {
    let out = format!(
        "{}{emoji}{}",
        &text[..colon],
        &text[cursor.min(text.len())..]
    );
    (out, colon + emoji.len())
}

/// A picked mention: the name shown in the composer and the address.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub name: String,
    pub jid: String,
}

/// The text WhatsApp sends: each picked `@Name` becomes `@` and the user
/// part of the address, which recipients' apps turn back into a name.
pub fn to_wire(text: &str, picked: &[Picked]) -> String {
    let mut out = text.to_owned();
    // Longer names first, so "@Nadia Saleh" wins over "@Nadia".
    let mut picked: Vec<&Picked> = picked.iter().collect();
    picked.sort_by_key(|p| std::cmp::Reverse(p.name.len()));
    for p in picked {
        let from = format!("@{}", p.name);
        let to = format!("@{}", sup_protocol::user_part(&p.jid));
        let mut at = 0;
        while let Some(rel) = out[at..].find(&from) {
            let start = at + rel;
            let end = start + from.len();
            let before = out[..start].chars().next_back();
            let after = out[end..].chars().next();
            let bounded = before.is_none_or(|c| !c.is_alphanumeric())
                && after.is_none_or(|c| !c.is_alphanumeric());
            if bounded {
                out.replace_range(start..end, &to);
                at = start + to.len();
            } else {
                at = end;
            }
        }
    }
    out
}

/// The reverse of [`to_wire`], for a saved draft: `@123` becomes
/// `@Name` when `name` knows the number.
pub fn from_wire(text: &str, name: impl Fn(&str) -> Option<Picked>) -> (String, Vec<Picked>) {
    let mut out = text.to_owned();
    let mut picked = vec![];
    for digits in sup_protocol::mention_tokens(text) {
        if let Some(p) = name(digits) {
            out = out.replace(&format!("@{digits}"), &format!("@{}", p.name));
            picked.push(p);
        }
    }
    (out, picked)
}

/// WhatsApp formatting for clipboard HTML: bold, italic, strikethrough
/// and code become `*`, `_`, `~` and three backticks; paragraphs and
/// breaks become lines; everything else becomes plain text. Returns None
/// when nothing maps, so the plain text pastes as is.
pub fn html_to_whatsapp(html: &str) -> Option<String> {
    // Windows wraps the copied part in fragment comments.
    let body = match (
        html.find("<!--StartFragment-->"),
        html.find("<!--EndFragment-->"),
    ) {
        (Some(a), Some(b)) if a < b => &html[a + 20..b],
        _ => html,
    };
    let mut out = String::new();
    let mut styled = false;
    let mut rest = body;
    let mut skip = 0usize;
    // Whether each open span is bold, so its closing tag closes the bold.
    let mut spans: Vec<bool> = vec![];
    while let Some(lt) = rest.find('<') {
        if skip == 0 {
            push_text(&rest[..lt], &mut out);
        }
        let Some(gt) = rest[lt..].find('>') else {
            break;
        };
        let tag = rest[lt + 1..lt + gt].trim().to_ascii_lowercase();
        rest = &rest[lt + gt + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if matches!(name.as_str(), "style" | "script" | "head" | "title") {
            skip = if closing {
                skip.saturating_sub(1)
            } else {
                skip + 1
            };
            continue;
        }
        if skip > 0 {
            continue;
        }
        let bold_style = tag.contains("font-weight:bold")
            || tag.contains("font-weight: bold")
            || tag.contains("font-weight:700")
            || tag.contains("font-weight: 700");
        let span_bold = match (name.as_str(), closing) {
            ("span", false) => {
                spans.push(bold_style);
                bold_style
            }
            ("span", true) => spans.pop().unwrap_or(false),
            _ => false,
        };
        let marker = match name.as_str() {
            "b" | "strong" => Some("*"),
            "i" | "em" => Some("_"),
            "s" | "strike" | "del" => Some("~"),
            "code" | "pre" | "tt" => Some("```"),
            "span" if span_bold => Some("*"),
            _ => None,
        };
        if let Some(m) = marker {
            // Markers need a word boundary: trailing spaces move outside.
            if closing {
                let trimmed = out.trim_end_matches(' ').len();
                let spaces = out.len() - trimmed;
                out.truncate(trimmed);
                out.push_str(m);
                out.push_str(&" ".repeat(spaces));
            } else {
                out.push_str(m);
            }
            styled = true;
            continue;
        }
        match name.as_str() {
            "br" => out.push('\n'),
            "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                if closing && !out.ends_with('\n') && !out.is_empty() =>
            {
                out.push('\n')
            }
            "li" if !closing => out.push_str("• "),
            _ => {}
        }
    }
    if skip == 0 {
        push_text(rest, &mut out);
    }
    // Empty pairs mean nothing.
    for m in ["**", "__", "~~", "``````"] {
        out = out.replace(m, "");
    }
    let out = out.trim_matches('\n').to_owned();
    (styled && !out.is_empty()).then_some(out)
}

fn push_text(text: &str, out: &mut String) {
    let decoded = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    // Source line breaks are spaces in HTML.
    let mut last_space = out.ends_with([' ', '\n']) || out.is_empty();
    for c in decoded.chars() {
        let c = if c == '\r' || c == '\n' || c == '\t' {
            ' '
        } else {
            c
        };
        if c == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        out.push(c);
    }
}

/// The words spell checking looks at, as byte ranges: runs of letters,
/// with apostrophes inside English words. Links, mentions, emoji
/// shortcodes, words with digits and code spans are skipped.
pub fn words(text: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut in_code = false;
    for (line_start, line) in lines(text) {
        let mut at = 0;
        let bytes = line.len();
        while at < bytes {
            if line[at..].starts_with(crate::compose::MONO) {
                in_code = !in_code;
                at += 3;
                continue;
            }
            if in_code {
                at += line[at..].chars().next().map_or(1, char::len_utf8);
                continue;
            }
            let rest = &line[at..];
            // Whole tokens to skip.
            let token_end = rest.find(char::is_whitespace).map_or(bytes, |e| at + e);
            let token = &line[at..token_end];
            let lower = token.to_ascii_lowercase();
            if in_code
                || lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("www.")
                || token.starts_with('@')
                || token.starts_with(':')
                || token.contains('@')
            {
                at = token_end.max(at + rest.chars().next().map_or(1, char::len_utf8));
                continue;
            }
            let c = rest.chars().next().expect("not empty");
            if !c.is_alphabetic() {
                at += c.len_utf8();
                continue;
            }
            let start = at;
            let mut end = at;
            for (i, ch) in rest.char_indices() {
                let joins = (ch == '\'' || ch == '’')
                    && rest[i + ch.len_utf8()..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphabetic);
                let mark = matches!(ch as u32, 0x064B..=0x065F | 0x0670 | 0x0640);
                if ch.is_alphabetic() || mark || joins || ch.is_ascii_digit() {
                    end = at + i + ch.len_utf8();
                } else {
                    break;
                }
            }
            let word = &line[start..end];
            if !word.chars().any(|c| c.is_ascii_digit()) && word.chars().count() > 1 {
                out.push((line_start + start, line_start + end));
            }
            at = end.max(start + 1);
        }
    }
    out
}

fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.split('\n').map(move |line| {
        let at = start;
        start += line.len() + 1;
        (at, line)
    })
}

/// Whether a word is Arabic, so the Arabic checker reads it.
pub fn arabic(word: &str) -> bool {
    word.chars()
        .any(|c| matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF))
}

/// Markup for the overlay that underlines misspelled words. It lays out
/// exactly like the composer's text: every character keeps its place and
/// only the ranges in `marked` show, in `color` and underlined.
pub fn spell_markup(text: &str, marked: &[(usize, usize)], color: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for (line_start, line) in lines(text) {
        if line_start > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            // CommonMark drops blank lines; a no-break space keeps them.
            out.push('\u{a0}');
            continue;
        }
        let line_end = line_start + line.len();
        let mut at = line_start;
        let mut leading = true;
        while at < line_end {
            let mark = marked
                .iter()
                .find(|(a, b)| *a <= at && at < *b)
                .map(|(_, b)| (*b).min(line_end));
            if let Some(end) = mark {
                out.push_str("<font color=\"");
                out.push_str(color);
                out.push_str("\"><u>");
                for c in text[at..end].chars() {
                    escape(c, &mut out);
                }
                out.push_str("</u></font>");
                at = end;
                leading = false;
                continue;
            }
            let c = text[at..].chars().next().expect("not empty");
            if c == ' ' && (leading || at + 1 == line_end || text[at + 1..].starts_with(' ')) {
                // Leading, trailing and repeated spaces would collapse.
                out.push('\u{a0}');
            } else {
                escape(c, &mut out);
                leading = false;
            }
            at += c.len_utf8();
        }
    }
    out
}

fn escape(c: char, out: &mut String) {
    if c.is_ascii_punctuation() {
        out.push('\\');
    }
    out.push(c);
}

/// The web links in a text, in order.
pub fn links(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| w.trim_end_matches(['.', ',', '!', '?', ':', ';', ')', '\'', '"']))
        .filter(|w| {
            let l = w.to_ascii_lowercase();
            (l.starts_with("https://") || l.starts_with("http://")) && w.len() > 8
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(text: &str) -> Snapshot {
        Snapshot {
            text: text.into(),
            anchor: text.len(),
            cursor: text.len(),
        }
    }

    #[test]
    fn undo_joins_typing_into_words() {
        let mut u = Undo::default();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        u.record_at(snap(""), false, ms(0));
        for (i, text) in ["h", "he", "hel", "hello", "hello "].iter().enumerate() {
            u.record_at(snap(text), false, ms(50 * i as u64 + 50));
        }
        for (i, text) in ["hello w", "hello wo", "hello world"].iter().enumerate() {
            u.record_at(snap(text), false, ms(400 + 50 * i as u64));
        }
        assert_eq!(u.undo().unwrap().text, "hello ");
        assert_eq!(u.undo().unwrap().text, "");
        assert!(u.undo().is_none());
        assert_eq!(u.redo().unwrap().text, "hello ");
        assert_eq!(u.redo().unwrap().text, "hello world");
        // A forced step, such as formatting, always stands alone.
        u.record_at(snap("hello *x*"), true, ms(500));
        assert_eq!(u.redo(), None, "a new edit drops redo");
        assert_eq!(u.undo().unwrap().text, "hello world");
        // A pause starts a new step.
        let mut u = Undo::default();
        u.record_at(snap(""), false, ms(0));
        u.record_at(snap("a"), false, ms(10));
        u.record_at(snap("ab"), false, ms(5000));
        assert_eq!(u.undo().unwrap().text, "a");
    }

    #[test]
    fn emoji_queries_need_a_colon_and_two_letters() {
        assert_eq!(emoji_query("hi :smi", 7), Some((3, "smi")));
        assert_eq!(emoji_query(":+1", 3), Some((0, "+1")));
        assert_eq!(emoji_query("hi :s", 5), None, "one letter");
        assert_eq!(emoji_query("time 10:30", 10), None, "inside a word");
        assert_eq!(emoji_query("hi :sm ile", 10), None, "a space ends it");
        assert_eq!(emoji_query("ok :قلب", ":قلب".len() + 3), Some((3, "قلب")));
        let (t, c) = insert_emoji("hi :smi later", 3, 7, "😄");
        assert_eq!(t, "hi 😄 later");
        assert_eq!(&t[..c], "hi 😄");
    }

    #[test]
    fn mentions_send_as_numbers_and_come_back_as_names() {
        let picked = vec![
            Picked {
                name: "Nadia".into(),
                jid: "201000000001@s.whatsapp.net".into(),
            },
            Picked {
                name: "Nadia Saleh".into(),
                jid: "201000000002@s.whatsapp.net".into(),
            },
            Picked {
                name: "نور".into(),
                jid: "9876543210@lid".into(),
            },
        ];
        let wire = to_wire("@Nadia Saleh and @Nadia, مع @نور. not @Nadiaz", &picked);
        assert_eq!(
            wire,
            "@201000000002 and @201000000001, مع @9876543210. not @Nadiaz"
        );
        let (back, found) = from_wire(&wire, |d| {
            picked.iter().find(|p| p.jid.starts_with(d)).cloned()
        });
        assert_eq!(back, "@Nadia Saleh and @Nadia, مع @نور. not @Nadiaz");
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn rich_paste_keeps_whatsapp_formatting() {
        let html = "Version:0.9\r\n<html><body><!--StartFragment--><p>Meet <b>at six </b>by the\n<i>lake</i></p>\
            <p><s>Not</s> <code>cargo test</code> &amp; <span style=\"font-weight:700\">tea</span></p><!--EndFragment--></body></html>";
        assert_eq!(
            html_to_whatsapp(html).as_deref(),
            Some("Meet *at six* by the _lake_\n~Not~ ```cargo test``` & *tea*")
        );
        assert_eq!(html_to_whatsapp("<p>just text</p>"), None, "nothing maps");
        assert_eq!(
            html_to_whatsapp("<ul><li><b>one</b></li><li>اثنان</li></ul>").as_deref(),
            Some("• *one*\n• اثنان")
        );
        assert_eq!(
            html_to_whatsapp("<style>b{}</style><b>x</b>").as_deref(),
            Some("*x*")
        );
    }

    #[test]
    fn spell_checking_skips_links_mentions_and_code() {
        let text = "Helo wrld, don't check https://exmple.com @201000000001 :smi\n```fn mian``` مرحبا abc123";
        let found: Vec<&str> = words(text).iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(found, ["Helo", "wrld", "don't", "check", "مرحبا"]);
        assert!(arabic("مرحبا") && !arabic("hello"));
    }

    #[test]
    fn the_overlay_keeps_every_character_in_place() {
        let text = "  teh *cat*\n\nsat";
        let md = spell_markup(text, &[(2, 5)], "#ff6b6b");
        assert_eq!(
            md,
            "\u{a0}\u{a0}<font color=\"#ff6b6b\"><u>teh</u></font> \\*cat\\*\n\u{a0}\nsat"
        );
        assert!(slint::StyledText::from_markdown(&md).is_ok());
        let ar = "مرحبا بالعالم";
        let md = spell_markup(ar, &[(0, "مرحبا".len())], "#ff6b6b");
        assert!(slint::StyledText::from_markdown(&md).is_ok());
    }

    #[test]
    fn links_come_out_in_order() {
        assert_eq!(
            links("see https://a.com/x, then http://b.org. www.c.com"),
            ["https://a.com/x", "http://b.org"]
        );
    }
}
