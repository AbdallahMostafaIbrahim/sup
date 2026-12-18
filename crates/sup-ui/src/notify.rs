//! When to notify about a new message, and what the notification says.
//!
//! Rules:
//! - Only live incoming messages notify. History imports never reach here.
//! - Skip our own messages, chats set to notify about nothing, chats set to
//!   mentions only when the message neither mentions nor replies to us,
//!   quiet hours, Do not disturb and the chat the user is reading.
//! - One notification per chat. Messages within [`BURST`] of the last one
//!   for that chat wait, then show together with a count.
//! - Messages older than [`STALE`] on arrival, such as a backlog after
//!   sleep, and messages sent before the connection came up, such as the
//!   server's offline queue, collect into one silent summary.
//! - At most [`PER_MINUTE`] chat notifications show in a minute. More
//!   collect into the summary.
//! - Privacy mode or previews off: no message text. Locked: no chat name,
//!   no text and no actions, and one notification for all chats.

use crate::settings::{Level, Settings};
use std::collections::{BTreeMap, BTreeSet};

/// Coalescing window per chat, in milliseconds.
pub const BURST: i64 = 5_000;
/// Older messages count as a backlog, in milliseconds.
pub const STALE: i64 = 10 * 60_000;
/// Chat notifications allowed in one minute before the rest collect into
/// the summary.
pub const PER_MINUTE: usize = 5;
/// Messages sent this close before the connection came up still count as
/// live, in milliseconds.
pub const CONNECT_SLACK: i64 = 2_000;
const PREVIEW_CHARS: usize = 120;
/// The tag for the backlog summary.
pub const CATCHUP: &str = "catchup";
/// The tag for every notification while locked.
pub const LOCKED: &str = "locked";

/// How much a notification may show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reveal {
    Full,
    /// Chat name and count, no message text.
    Private,
    /// Nothing but "New messages".
    Hidden,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub chat: String,
    pub chat_name: String,
    pub group: bool,
    pub sender: String,
    pub text: String,
    pub ts: i64,
    pub from_me: bool,
    /// It mentions this account or replies to one of its messages.
    pub mentions_me: bool,
    /// The archive ID, so a deleted or expired message can be withdrawn.
    pub message: i64,
}

/// The state of the app when a message arrives or a timer fires.
#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    /// Unix milliseconds.
    pub now: i64,
    /// Minutes after local midnight, for quiet hours.
    pub minute: u16,
    /// The chat on screen in a focused, unlocked window.
    pub reading: Option<String>,
    pub reveal: Reveal,
    /// Quick reply is allowed: sending is on and the app is unlocked.
    pub can_reply: bool,
    /// When the connection came up, in Unix milliseconds. Messages sent
    /// before then are catch-up. 0 when unknown.
    pub connected_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    Disabled,
    Mine,
    Muted,
    /// The chat notifies only for mentions and replies.
    NotMentioned,
    Reading,
    Quiet,
    DoNotDisturb,
}

/// A notification to show. A later one with the same tag replaces it.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub tag: String,
    /// The chat to open on click. Empty opens Sup.
    pub chat: String,
    pub title: String,
    pub lines: Vec<String>,
    pub reply: bool,
    pub mark_read: bool,
    /// Show without a sound.
    pub silent: bool,
}

#[derive(Clone, Debug, Default)]
struct Slot {
    name: String,
    group: bool,
    sender: String,
    text: String,
    /// The archive ID of the message `text` comes from.
    message: i64,
    silent: bool,
    /// Messages since the chat was last read.
    count: usize,
    shown_at: Option<i64>,
    /// A coalesced notification waits until this time.
    due: Option<i64>,
}

#[derive(Default)]
pub struct Notifications {
    chats: BTreeMap<String, Slot>,
    catchup: Slot,
    catchup_chats: BTreeSet<String>,
    /// While locked, every chat shares one notification.
    hidden: Slot,
    /// When chat notifications showed, for [`PER_MINUTE`].
    recent: std::collections::VecDeque<i64>,
}

/// A short tag for a chat. Windows limits tags to 64 characters.
pub fn tag(chat: &str) -> String {
    // FNV-1a keeps tags stable across runs.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in chat.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("c{h:016x}")
}

/// What a notification says about a message: its text, or a short label
/// such as "Photo" for media, with the caption after it.
pub fn preview_text(text: &str, media: Option<&sup_core::MediaInfo>) -> String {
    let text = text.trim();
    match media.map(|m| m.kind.label()) {
        Some(label) if text.is_empty() => label.to_string(),
        Some(label) => format!("{label}: {text}"),
        None if text.is_empty() => "Message".to_string(),
        None => text.to_string(),
    }
}

fn excerpt(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= PREVIEW_CHARS {
        return line;
    }
    let cut: String = line.chars().take(PREVIEW_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

fn new_messages(n: usize) -> String {
    if n == 1 {
        "New message".into()
    } else {
        format!("{n} new messages")
    }
}

/// When a slot can show next: now, or at the end of its burst window.
fn schedule(slot: &mut Slot, now: i64) -> bool {
    if slot.due.is_some() {
        return false;
    }
    match slot.shown_at {
        Some(at) if now - at < BURST => {
            slot.due = Some(at + BURST);
            false
        }
        _ => true,
    }
}

impl Notifications {
    pub fn incoming(
        &mut self,
        m: &Incoming,
        settings: &Settings,
        at: &Moment,
    ) -> Result<Vec<Notice>, Skip> {
        if m.from_me {
            return Err(Skip::Mine);
        }
        if !settings.notifications {
            return Err(Skip::Disabled);
        }
        match settings.level(&m.chat) {
            Level::Nothing => return Err(Skip::Muted),
            Level::Mentions if !m.mentions_me => return Err(Skip::NotMentioned),
            _ => {}
        }
        if at.reading.as_deref() == Some(m.chat.as_str()) {
            return Err(Skip::Reading);
        }
        if settings.quiet.covers(at.minute) {
            return Err(Skip::Quiet);
        }
        if settings.dnd(at.now) {
            return Err(Skip::DoNotDisturb);
        }
        if at.reveal == Reveal::Hidden {
            self.hidden.count += 1;
            if schedule(&mut self.hidden, at.now) {
                return Ok(vec![self.show_hidden(at)]);
            }
            return Ok(vec![]);
        }
        while self.recent.front().is_some_and(|t| at.now - t >= 60_000) {
            self.recent.pop_front();
        }
        let catchup = at.connected_at > 0 && m.ts < at.connected_at - CONNECT_SLACK;
        let flood = self.recent.len() >= PER_MINUTE && !self.chats.contains_key(&m.chat);
        if at.now - m.ts > STALE || catchup || flood {
            self.catchup.count += 1;
            self.catchup_chats.insert(m.chat.clone());
            if schedule(&mut self.catchup, at.now) {
                return Ok(vec![self.show_catchup(at)]);
            }
            return Ok(vec![]);
        }
        let slot = self.chats.entry(m.chat.clone()).or_default();
        slot.name = m.chat_name.clone();
        slot.group = m.group;
        slot.sender = m.sender.clone();
        slot.text = m.text.clone();
        slot.message = m.message;
        slot.silent = settings.silent.contains(&m.chat);
        slot.count += 1;
        if schedule(slot, at.now) {
            return Ok(vec![self.show(&m.chat, at)]);
        }
        Ok(vec![])
    }

    /// The next time [`Notifications::tick`] has work.
    pub fn due(&self) -> Option<i64> {
        self.chats
            .values()
            .chain([&self.catchup, &self.hidden])
            .filter_map(|s| s.due)
            .min()
    }

    /// Show coalesced notifications whose wait is over.
    pub fn tick(&mut self, at: &Moment) -> Vec<Notice> {
        let ready: Vec<String> = self
            .chats
            .iter()
            .filter(|(_, s)| s.due.is_some_and(|d| d <= at.now))
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = vec![];
        for chat in ready {
            // A chat read while waiting has no slot left.
            if at.reading.as_deref() == Some(chat.as_str()) {
                self.read(&chat);
                continue;
            }
            out.push(self.show(&chat, at));
        }
        if self.catchup.due.is_some_and(|d| d <= at.now) {
            out.push(self.show_catchup(at));
        }
        if self.hidden.due.is_some_and(|d| d <= at.now) {
            out.push(self.show_hidden(at));
        }
        out
    }

    /// The chat was read. Returns the tag to withdraw, if one was shown.
    pub fn read(&mut self, chat: &str) -> Option<String> {
        let slot = self.chats.remove(chat)?;
        slot.shown_at.map(|_| tag(chat))
    }

    /// Message `message` in `chat` was deleted or expired. When the chat's
    /// notification shows or waits with its text, it goes. Returns the tag
    /// to withdraw, if one was shown.
    pub fn retract(&mut self, chat: &str, message: i64) -> Option<String> {
        if self.chats.get(chat)?.message != message {
            return None;
        }
        self.read(chat)
    }

    /// Forget everything, as when the app locks and withdraws its toasts.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Withdraw the backlog summary, as when the user opens Sup.
    pub fn read_catchup(&mut self) -> bool {
        let shown = self.catchup.shown_at.is_some();
        self.catchup = Slot::default();
        self.catchup_chats.clear();
        shown
    }

    fn show_hidden(&mut self, at: &Moment) -> Notice {
        let h = &mut self.hidden;
        h.shown_at = Some(at.now);
        h.due = None;
        Notice {
            tag: LOCKED.into(),
            chat: String::new(),
            title: "Sup".into(),
            lines: vec![new_messages(h.count)],
            reply: false,
            mark_read: false,
            silent: false,
        }
    }

    fn show(&mut self, chat: &str, at: &Moment) -> Notice {
        self.recent.push_back(at.now);
        let slot = self.chats.get_mut(chat).expect("slot exists");
        slot.shown_at = Some(at.now);
        slot.due = None;
        let count = slot.count;
        match at.reveal {
            // Unlocked since it was queued: say no more than the lock did.
            Reveal::Hidden | Reveal::Private => Notice {
                tag: tag(chat),
                chat: chat.into(),
                title: slot.name.clone(),
                lines: vec![new_messages(count)],
                reply: false,
                mark_read: true,
                silent: slot.silent,
            },
            Reveal::Full => {
                let text = excerpt(&slot.text);
                let first = if slot.group && !slot.sender.is_empty() {
                    format!("{}: {text}", slot.sender)
                } else {
                    text
                };
                let mut lines = vec![first];
                if count > 1 {
                    lines.push(new_messages(count));
                }
                Notice {
                    tag: tag(chat),
                    chat: chat.into(),
                    title: slot.name.clone(),
                    lines,
                    reply: at.can_reply,
                    mark_read: true,
                    silent: slot.silent,
                }
            }
        }
    }

    fn show_catchup(&mut self, at: &Moment) -> Notice {
        let c = &mut self.catchup;
        c.shown_at = Some(at.now);
        c.due = None;
        let line = match (at.reveal, self.catchup_chats.len()) {
            (Reveal::Hidden, _) => "New messages".to_string(),
            (_, 1) => new_messages(c.count),
            (_, chats) => format!("{} in {chats} chats", new_messages(c.count)),
        };
        Notice {
            tag: CATCHUP.into(),
            chat: String::new(),
            title: "Sup".into(),
            lines: vec![line],
            reply: false,
            mark_read: false,
            // A flood or a backlog should not ring.
            silent: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn moment(now: i64) -> Moment {
        Moment {
            now,
            minute: 12 * 60,
            reading: None,
            reveal: Reveal::Full,
            can_reply: true,
            connected_at: 0,
        }
    }

    fn msg(chat: &str, text: &str, ts: i64) -> Incoming {
        Incoming {
            chat: chat.into(),
            chat_name: format!("Chat {chat}"),
            group: chat.ends_with("@g.us"),
            sender: "Mira".into(),
            text: text.into(),
            ts,
            from_me: false,
            mentions_me: false,
            message: ts,
        }
    }

    #[test]
    fn media_messages_show_a_short_label() {
        use sup_core::{MediaInfo, MediaKind};
        let voice = MediaInfo {
            kind: MediaKind::Voice,
            ..Default::default()
        };
        let photo = MediaInfo {
            kind: MediaKind::Photo,
            ..Default::default()
        };
        assert_eq!(preview_text("", Some(&voice)), "Voice message");
        assert_eq!(preview_text("  ", Some(&photo)), "Photo");
        assert_eq!(preview_text("sunset", Some(&photo)), "Photo: sunset");
        assert_eq!(preview_text("", None), "Message");
        assert_eq!(preview_text("hi", None), "hi");
        // Privacy mode says only how many messages came.
        let mut n = Notifications::default();
        let s = Settings::default();
        let mut at = moment(NOW);
        at.reveal = Reveal::Private;
        let m = msg("a@s", &preview_text("", Some(&voice)), NOW);
        let out = n.incoming(&m, &s, &at).unwrap();
        assert!(!format!("{out:?}").contains("Voice"));
    }

    #[test]
    fn first_message_shows_with_preview_and_actions() {
        let mut n = Notifications::default();
        let s = Settings::default();
        let out = n
            .incoming(&msg("a@s", "Hi there", NOW), &s, &moment(NOW))
            .unwrap();
        assert_eq!(
            out,
            vec![Notice {
                tag: tag("a@s"),
                chat: "a@s".into(),
                title: "Chat a@s".into(),
                lines: vec!["Hi there".into()],
                reply: true,
                mark_read: true,
                silent: false,
            }]
        );
        let group = n
            .incoming(&msg("g@g.us", "صباح الخير", NOW), &s, &moment(NOW))
            .unwrap();
        assert_eq!(group[0].lines, vec!["Mira: صباح الخير".to_string()]);
    }

    #[test]
    fn bursts_coalesce_into_one_notification_with_a_count() {
        let mut n = Notifications::default();
        let s = Settings::default();
        assert_eq!(
            n.incoming(&msg("a", "1", NOW), &s, &moment(NOW))
                .unwrap()
                .len(),
            1
        );
        for i in 1..=4 {
            let t = NOW + i * 500;
            assert!(
                n.incoming(&msg("a", &i.to_string(), t), &s, &moment(t))
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(n.due(), Some(NOW + BURST));
        assert!(n.tick(&moment(NOW + BURST - 1)).is_empty());
        let out = n.tick(&moment(NOW + BURST));
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].lines,
            vec!["4".to_string(), "5 new messages".to_string()]
        );
        assert_eq!(n.due(), None);
        // Another chat is not held back by the first one's burst.
        assert_eq!(
            n.incoming(&msg("b", "x", NOW + 100), &s, &moment(NOW + 100))
                .unwrap()
                .len(),
            1
        );
        // After a quiet gap the next message shows at once.
        let later = NOW + BURST * 3;
        assert_eq!(
            n.incoming(&msg("a", "6", later), &s, &moment(later))
                .unwrap()[0]
                .lines[1],
            "6 new messages"
        );
    }

    #[test]
    fn suppression_rules() {
        let mut n = Notifications::default();
        let mut s = Settings::default();
        let mut mine = msg("a", "x", NOW);
        mine.from_me = true;
        assert_eq!(n.incoming(&mine, &s, &moment(NOW)), Err(Skip::Mine));
        let reading = Moment {
            reading: Some("a".into()),
            ..moment(NOW)
        };
        assert_eq!(
            n.incoming(&msg("a", "x", NOW), &s, &reading),
            Err(Skip::Reading)
        );
        assert_eq!(
            n.incoming(&msg("b", "x", NOW), &s, &reading).unwrap().len(),
            1
        );
        s.muted.insert("c".into());
        assert_eq!(
            n.incoming(&msg("c", "x", NOW), &s, &moment(NOW)),
            Err(Skip::Muted)
        );
        s.quiet = crate::settings::Quiet {
            on: true,
            from: 22 * 60,
            to: 7 * 60,
        };
        let night = Moment {
            minute: 23 * 60,
            ..moment(NOW)
        };
        assert_eq!(
            n.incoming(&msg("d", "x", NOW), &s, &night),
            Err(Skip::Quiet)
        );
        assert!(n.incoming(&msg("d", "x", NOW), &s, &moment(NOW)).is_ok());
        s.notifications = false;
        assert_eq!(
            n.incoming(&msg("e", "x", NOW), &s, &moment(NOW)),
            Err(Skip::Disabled)
        );
    }

    #[test]
    fn privacy_and_lock_hide_content() {
        let s = Settings::default();
        let private = Moment {
            reveal: Reveal::Private,
            ..moment(NOW)
        };
        let out = Notifications::default()
            .incoming(&msg("a", "secret", NOW), &s, &private)
            .unwrap();
        assert_eq!(out[0].title, "Chat a");
        assert_eq!(out[0].lines, vec!["New message".to_string()]);
        assert!(!out[0].reply && out[0].mark_read);

        let mut n = Notifications::default();
        let locked = Moment {
            reveal: Reveal::Hidden,
            can_reply: false,
            ..moment(NOW)
        };
        let first = n.incoming(&msg("a", "secret", NOW), &s, &locked).unwrap();
        assert_eq!(first[0].tag, LOCKED);
        assert_eq!(first[0].lines, vec!["New message".to_string()]);
        // Every chat shares one notification while locked.
        assert!(
            n.incoming(&msg("b", "secret", NOW), &s, &locked)
                .unwrap()
                .is_empty()
        );
        let out = n.tick(&Moment {
            now: NOW + BURST,
            ..locked.clone()
        });
        assert_eq!(
            out,
            vec![Notice {
                tag: LOCKED.into(),
                chat: String::new(),
                title: "Sup".into(),
                lines: vec!["2 new messages".into()],
                reply: false,
                mark_read: false,
                silent: false,
            }]
        );
        let text = format!("{out:?}");
        assert!(!text.contains("secret") && !text.contains("Chat"));
    }

    #[test]
    fn a_backlog_collects_into_one_summary() {
        let mut n = Notifications::default();
        let s = Settings::default();
        let old = NOW - STALE - 1;
        let out = n.incoming(&msg("a", "x", old), &s, &moment(NOW)).unwrap();
        assert_eq!(out[0].tag, CATCHUP);
        assert_eq!(out[0].lines, vec!["New message".to_string()]);
        for (i, chat) in ["a", "b", "c"].iter().enumerate() {
            let t = NOW + 10 + i as i64;
            assert!(
                n.incoming(&msg(chat, "x", old), &s, &moment(t))
                    .unwrap()
                    .is_empty()
            );
        }
        let out = n.tick(&moment(NOW + BURST));
        assert_eq!(out[0].lines, vec!["4 new messages in 3 chats".to_string()]);
        assert!(!format!("{out:?}").contains("Chat"));
    }

    #[test]
    fn reading_a_chat_withdraws_its_notification_and_resets_the_count() {
        let mut n = Notifications::default();
        let s = Settings::default();
        n.incoming(&msg("a", "1", NOW), &s, &moment(NOW)).unwrap();
        n.incoming(&msg("a", "2", NOW + 1), &s, &moment(NOW + 1))
            .unwrap();
        assert_eq!(n.read("a"), Some(tag("a")));
        assert_eq!(n.read("a"), None);
        assert_eq!(n.due(), None);
        let t = NOW + 2;
        let out = n.incoming(&msg("a", "3", t), &s, &moment(t)).unwrap();
        assert_eq!(out[0].lines, vec!["3".to_string()]);
        // A chat opened while its burst waited shows nothing later.
        n.incoming(&msg("a", "4", t + 1), &s, &moment(t + 1))
            .unwrap();
        let reading = Moment {
            reading: Some("a".into()),
            ..moment(t + BURST)
        };
        assert!(n.tick(&reading).is_empty());
    }

    #[test]
    fn a_deleted_or_expired_message_withdraws_its_notification() {
        let mut n = Notifications::default();
        let s = Settings::default();
        // msg() uses the time as the archive ID.
        let out = n
            .incoming(&msg("a", "SECRET-1", NOW), &s, &moment(NOW))
            .unwrap();
        assert_eq!(out[0].lines, vec!["SECRET-1".to_string()]);
        assert_eq!(n.retract("a", NOW + 99), None, "another message");
        assert_eq!(n.retract("a", NOW), Some(tag("a")));
        assert_eq!(n.retract("a", NOW), None);
        // A burst that waits with the gone message's text shows nothing.
        let t = NOW + 10;
        n.incoming(&msg("b", "first", t), &s, &moment(t)).unwrap();
        n.incoming(&msg("b", "SECRET-2", t + 1), &s, &moment(t + 1))
            .unwrap();
        assert_eq!(n.retract("b", t + 1), Some(tag("b")));
        assert!(n.tick(&moment(t + BURST)).is_empty());
    }

    #[test]
    fn per_chat_levels_sound_and_do_not_disturb() {
        use crate::settings::Level;
        let mut n = Notifications::default();
        let mut s = Settings::default();
        s.set_level("g@g.us", Level::Mentions);
        assert_eq!(
            n.incoming(&msg("g@g.us", "lunch?", NOW), &s, &moment(NOW)),
            Err(Skip::NotMentioned)
        );
        let mention = Incoming {
            mentions_me: true,
            ..msg("g@g.us", "@15550100 lunch?", NOW)
        };
        assert_eq!(n.incoming(&mention, &s, &moment(NOW)).unwrap().len(), 1);
        s.set_level("g@g.us", Level::Nothing);
        assert_eq!(n.incoming(&mention, &s, &moment(NOW)), Err(Skip::Muted));
        s.silent.insert("a".into());
        let out = n.incoming(&msg("a", "x", NOW), &s, &moment(NOW)).unwrap();
        assert!(out[0].silent);
        s.dnd_until = NOW + 60_000;
        assert_eq!(
            n.incoming(&msg("b", "x", NOW), &s, &moment(NOW)),
            Err(Skip::DoNotDisturb)
        );
        let after = NOW + 60_000;
        assert!(
            n.incoming(&msg("b", "x", after), &s, &moment(after))
                .is_ok()
        );
        s.dnd_until = -1;
        assert_eq!(
            n.incoming(&msg("c", "x", after), &s, &moment(after)),
            Err(Skip::DoNotDisturb)
        );
    }

    #[test]
    fn catch_up_and_floods_collect_into_a_silent_summary() {
        let s = Settings::default();
        // Messages the server held while Sup was offline.
        let mut n = Notifications::default();
        let at = Moment {
            connected_at: NOW,
            ..moment(NOW + 1_000)
        };
        let queued = n
            .incoming(&msg("a", "sent earlier", NOW - 60_000), &s, &at)
            .unwrap();
        assert_eq!(queued[0].tag, CATCHUP);
        assert!(queued[0].silent);
        assert!(!format!("{queued:?}").contains("earlier"));
        // A message sent as the connection came up is live.
        let live = n.incoming(&msg("b", "hi", NOW - 500), &s, &at).unwrap();
        assert_eq!(live[0].tag, tag("b"));
        assert!(n.read_catchup());
        assert!(!n.read_catchup());

        // Many chats at once: the first few show, the rest collect.
        let mut n = Notifications::default();
        let mut shown = 0;
        for i in 0..12 {
            let t = NOW + i * 100;
            for notice in n
                .incoming(&msg(&format!("c{i}"), "x", t), &s, &moment(t))
                .unwrap()
            {
                if notice.tag != CATCHUP {
                    shown += 1;
                }
            }
        }
        assert_eq!(shown, PER_MINUTE);
        let out = n.tick(&moment(NOW + 60_000));
        assert!(
            out.iter()
                .any(|n| n.tag == CATCHUP && n.lines[0].contains("in 7 chats"))
        );
        // A minute later chat notifications show again.
        let t = NOW + 70_000;
        assert_eq!(
            n.incoming(&msg("late", "x", t), &s, &moment(t)).unwrap()[0].tag,
            tag("late")
        );
    }

    #[test]
    fn tags_are_short_and_stable() {
        let t = tag("120363012345678901@g.us");
        assert_eq!(t, tag("120363012345678901@g.us"));
        assert_ne!(t, tag("120363012345678902@g.us"));
        assert!(t.len() <= 64);
        assert_eq!(excerpt(&"word ".repeat(100)).chars().count(), PREVIEW_CHARS);
    }
}
