//! Who is typing, and who is online, for the chat list and the chat
//! header. Pure state with an injected clock, so tests drive it directly.
//!
//! - A typing or recording state lasts [`TYPING_TTL`] unless renewed, as
//!   WhatsApp Web clears a stale indicator. A message from that sender
//!   clears it at once.
//! - Presence arrives only for the person in an open one-to-one chat, after
//!   Sup subscribed. "online" wins over "last seen".

use std::collections::HashMap;
use sup_engine::Activity as Kind;

/// How long a typing state shows without a renewal, in milliseconds.
pub const TYPING_TTL: i64 = 25_000;

#[derive(Clone, Debug, PartialEq)]
struct Typist {
    sender: String,
    name: String,
    kind: Kind,
    until: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    online: bool,
    last_seen: Option<i64>,
}

/// What the header says under the chat name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// Typing or recording, drawn in the accent color.
    pub live: bool,
}

#[derive(Default)]
pub struct Activity {
    typing: HashMap<String, Vec<Typist>>,
    seen: HashMap<String, Seen>,
}

/// The name a typing line uses: the first name, the whole phone number,
/// or "Someone" when Sup knows no name.
fn first_name(name: &str) -> &str {
    let name = name.trim_start_matches('~').trim();
    if name.is_empty() || name.contains('@') || name.starts_with("Unknown") {
        return "Someone";
    }
    if name.starts_with('+') {
        return name;
    }
    name.split_whitespace().next().unwrap_or(name)
}

impl Activity {
    /// `sender` started or stopped typing or recording in `chat`.
    pub fn typing(&mut self, chat: &str, sender: &str, name: &str, kind: Kind, now: i64) {
        let list = self.typing.entry(chat.into()).or_default();
        list.retain(|t| t.sender != sender);
        if kind != Kind::Idle {
            list.push(Typist {
                sender: sender.into(),
                name: name.into(),
                kind,
                until: now + TYPING_TTL,
            });
        }
        if list.is_empty() {
            self.typing.remove(chat);
        }
    }

    /// A message from `sender` arrived, so they stopped typing.
    pub fn message(&mut self, chat: &str, sender: &str) -> bool {
        let Some(list) = self.typing.get_mut(chat) else {
            return false;
        };
        let before = list.len();
        // In a one-to-one chat the sender may be written as the chat.
        list.retain(|t| t.sender != sender && !(t.sender == chat && !sender.is_empty()));
        let changed = list.len() != before;
        if list.is_empty() {
            self.typing.remove(chat);
        }
        changed
    }

    pub fn presence(&mut self, jid: &str, online: bool, last_seen: Option<i64>) {
        let keep = self.seen.get(jid).and_then(|s| s.last_seen);
        self.seen.insert(
            jid.into(),
            Seen {
                online,
                last_seen: last_seen.or(keep),
            },
        );
    }

    /// Forget everything, as when the switch turns off.
    pub fn clear(&mut self) {
        self.typing.clear();
        self.seen.clear();
    }

    /// Drop states past their time. Returns true when something changed.
    pub fn expire(&mut self, now: i64) -> bool {
        let mut changed = false;
        self.typing.retain(|_, list| {
            let before = list.len();
            list.retain(|t| t.until > now);
            changed |= list.len() != before;
            !list.is_empty()
        });
        changed
    }

    /// When the next typing state runs out.
    pub fn next_expiry(&self) -> Option<i64> {
        self.typing.values().flatten().map(|t| t.until).min()
    }

    /// "typing…", "recording audio…", "Nadia is typing…" or "Nadia and
    /// Omar are typing…". `None` when nobody is.
    pub fn typing_text(&self, chat: &str, group: bool, now: i64) -> Option<String> {
        let list: Vec<&Typist> = self
            .typing
            .get(chat)?
            .iter()
            .filter(|t| t.until > now)
            .collect();
        let last = *list.last()?;
        let verb = |kind: Kind, many: bool| match (kind, many) {
            (Kind::Recording, false) => "is recording audio…",
            (Kind::Recording, true) => "are recording audio…",
            (_, false) => "is typing…",
            (_, true) => "are typing…",
        };
        if !group {
            return Some(match last.kind {
                Kind::Recording => "recording audio…".into(),
                _ => "typing…".into(),
            });
        }
        let names: Vec<&str> = list.iter().map(|t| first_name(&t.name)).collect();
        Some(match names.as_slice() {
            [one] => format!("{one} {}", verb(last.kind, false)),
            [a, b] => format!("{a} and {b} {}", verb(last.kind, true)),
            [a, rest @ ..] => format!("{a} and {} others {}", rest.len(), verb(last.kind, true)),
            [] => return None,
        })
    }

    /// The header line for a chat: typing first, then online or last seen
    /// for a one-to-one chat. `when` formats a last seen time.
    pub fn header(
        &self,
        chat: &str,
        group: bool,
        now: i64,
        when: impl Fn(i64) -> String,
    ) -> Option<Line> {
        if let Some(text) = self.typing_text(chat, group, now) {
            return Some(Line { text, live: true });
        }
        if group {
            return None;
        }
        let seen = self.seen.get(chat)?;
        let text = match (seen.online, seen.last_seen) {
            (true, _) => "online".to_string(),
            (false, Some(ts)) => format!("last seen {}", when(ts)),
            (false, None) => return None,
        };
        Some(Line { text, live: false })
    }
}

/// The phone number in an account address, as a mention writes it:
/// `15550100` for `15550100:3@s.whatsapp.net`.
pub fn account_digits(account: &str) -> &str {
    let user = account.split('@').next().unwrap_or("");
    let user = user.split(':').next().unwrap_or("");
    if user.chars().all(|c| c.is_ascii_digit()) {
        user
    } else {
        ""
    }
}

/// "today at 14:02", "yesterday at 09:10", "12 Dec at 18:00" or
/// "12 Dec 2025" for a last seen time in Unix milliseconds.
pub fn last_seen_text(ts: i64, now: i64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let (Some(at), Some(today)) = (
        Local.timestamp_millis_opt(ts).single(),
        Local.timestamp_millis_opt(now).single(),
    ) else {
        return "recently".into();
    };
    let days = today
        .date_naive()
        .signed_duration_since(at.date_naive())
        .num_days();
    let clock = at.format("%H:%M");
    match days {
        ..=0 => format!("today at {clock}"),
        1 => format!("yesterday at {clock}"),
        _ if at.year() == today.year() => format!("{} at {clock}", at.format("%-d %b")),
        _ => at.format("%-d %b %Y").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn typing_shows_until_it_stops_expires_or_a_message_arrives() {
        let mut a = Activity::default();
        a.typing("m@s", "m@s", "Mira Haddad", Kind::Typing, NOW);
        assert_eq!(a.typing_text("m@s", false, NOW).as_deref(), Some("typing…"));
        a.typing("m@s", "m@s", "Mira Haddad", Kind::Recording, NOW);
        assert_eq!(
            a.typing_text("m@s", false, NOW).as_deref(),
            Some("recording audio…")
        );
        a.typing("m@s", "m@s", "Mira Haddad", Kind::Idle, NOW);
        assert_eq!(a.typing_text("m@s", false, NOW), None);

        a.typing("m@s", "m@s", "Mira", Kind::Typing, NOW);
        assert_eq!(a.next_expiry(), Some(NOW + TYPING_TTL));
        assert!(!a.expire(NOW + TYPING_TTL - 1));
        assert!(a.expire(NOW + TYPING_TTL));
        assert_eq!(a.typing_text("m@s", false, NOW + TYPING_TTL), None);

        a.typing("m@s", "m@s", "Mira", Kind::Typing, NOW);
        assert!(a.message("m@s", "m@s"));
        assert_eq!(a.typing_text("m@s", false, NOW), None);
    }

    #[test]
    fn groups_name_who_is_typing() {
        let mut a = Activity::default();
        let g = "g@g.us";
        a.typing(g, "n@s", "Nadia Saleh", Kind::Typing, NOW);
        assert_eq!(
            a.typing_text(g, true, NOW).as_deref(),
            Some("Nadia is typing…")
        );
        a.typing(g, "o@s", "~ Omar", Kind::Typing, NOW);
        assert_eq!(
            a.typing_text(g, true, NOW).as_deref(),
            Some("Nadia and Omar are typing…")
        );
        assert_eq!(first_name("Unknown contact"), "Someone");
        assert_eq!(first_name("+1 555 0100"), "+1 555 0100");
        a.typing(g, "l@s", "ليلى", Kind::Recording, NOW);
        assert_eq!(
            a.typing_text(g, true, NOW).as_deref(),
            Some("Nadia and 2 others are recording audio…")
        );
        // One message ends only its sender's typing.
        a.message(g, "n@s");
        assert_eq!(
            a.typing_text(g, true, NOW).as_deref(),
            Some("Omar and ليلى are recording audio…")
        );
    }

    #[test]
    fn the_header_prefers_typing_then_online_then_last_seen() {
        let mut a = Activity::default();
        let when = |ts: i64| format!("at {ts}");
        assert_eq!(a.header("m@s", false, NOW, when), None);
        a.presence("m@s", false, Some(5));
        assert_eq!(
            a.header("m@s", false, NOW, when),
            Some(Line {
                text: "last seen at 5".into(),
                live: false
            })
        );
        // Coming online keeps the last seen time for later.
        a.presence("m@s", true, None);
        assert_eq!(a.header("m@s", false, NOW, when).unwrap().text, "online");
        a.presence("m@s", false, None);
        assert_eq!(
            a.header("m@s", false, NOW, when).unwrap().text,
            "last seen at 5"
        );
        a.typing("m@s", "m@s", "Mira", Kind::Typing, NOW);
        assert_eq!(
            a.header("m@s", false, NOW, when),
            Some(Line {
                text: "typing…".into(),
                live: true
            })
        );
        // Groups never show presence.
        a.presence("g@g.us", true, None);
        assert_eq!(a.header("g@g.us", true, NOW, when), None);
        a.clear();
        assert_eq!(a.header("m@s", false, NOW, when), None);
    }

    #[test]
    fn last_seen_reads_like_whatsapp() {
        use chrono::{Local, TimeZone};
        let now = Local
            .with_ymd_and_hms(2026, 12, 17, 15, 0, 0)
            .unwrap()
            .timestamp_millis();
        let at = |d: u32, h: u32, y: i32| {
            Local
                .with_ymd_and_hms(y, 12, d, h, 5, 0)
                .unwrap()
                .timestamp_millis()
        };
        assert_eq!(last_seen_text(at(17, 9, 2026), now), "today at 09:05");
        assert_eq!(last_seen_text(at(16, 22, 2026), now), "yesterday at 22:05");
        assert_eq!(last_seen_text(at(2, 8, 2026), now), "2 Dec at 08:05");
        assert_eq!(last_seen_text(at(2, 8, 2025), now), "2 Dec 2025");
    }
}
