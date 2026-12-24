//! User settings for notifications, privacy, the app lock and the tray.
//! They persist in the encrypted archive as UI state under `settings.`.
//! Start with Windows lives in the registry instead, since Windows reads it.

use std::collections::BTreeSet;

pub const PREFIX: &str = "settings.";
/// A chat whose notifications are off: "Nothing".
const MUTE: &str = "settings.mute.";
/// A chat that notifies only for mentions and replies.
const MENTIONS: &str = "settings.notify.";
/// A chat whose notifications make no sound.
const SILENT: &str = "settings.sound.";

/// How much a notification shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preview {
    /// Sender and message text.
    #[default]
    Full,
    /// Chat or sender name and a count.
    Sender,
    /// "New message" and nothing else.
    Nothing,
}

impl Preview {
    fn encode(self) -> &'static str {
        match self {
            Preview::Full => "full",
            Preview::Sender => "sender",
            Preview::Nothing => "none",
        }
    }

    fn decode(s: &str) -> Self {
        match s {
            "sender" => Preview::Sender,
            "none" => Preview::Nothing,
            _ => Preview::Full,
        }
    }
}

/// Which messages in one chat notify.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    All,
    /// Messages that mention this account or reply to it.
    Mentions,
    Nothing,
}

/// Quiet hours as minutes after local midnight. `from == to` never applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quiet {
    pub on: bool,
    pub from: u16,
    pub to: u16,
}

impl Default for Quiet {
    fn default() -> Self {
        Self {
            on: false,
            from: 22 * 60,
            to: 7 * 60,
        }
    }
}

impl Quiet {
    /// Whether `minute` falls inside quiet hours. Ranges may cross midnight.
    pub fn covers(&self, minute: u16) -> bool {
        if !self.on || self.from == self.to {
            return false;
        }
        if self.from < self.to {
            (self.from..self.to).contains(&minute)
        } else {
            minute >= self.from || minute < self.to
        }
    }

    fn encode(&self) -> String {
        format!(
            "{} {}-{}",
            if self.on { "on" } else { "off" },
            clock(self.from),
            clock(self.to)
        )
    }

    fn decode(s: &str) -> Option<Self> {
        let (on, range) = s.split_once(' ')?;
        let (from, to) = range.split_once('-')?;
        Some(Self {
            on: on == "on",
            from: parse_clock(from)?,
            to: parse_clock(to)?,
        })
    }
}

/// "07:30" for 450.
pub fn clock(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60 % 24, minute % 60)
}

fn parse_clock(s: &str) -> Option<u16> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub notifications: bool,
    /// What notifications show.
    pub preview: Preview,
    pub quiet: Quiet,
    /// Do not disturb until this time in Unix milliseconds. 0 is off, -1
    /// lasts until turned off.
    pub dnd_until: i64,
    /// Hide previews, photos and avatars everywhere.
    pub privacy: bool,
    /// Closing the window keeps Sup in the tray.
    pub close_to_tray: bool,
    /// The passcode's salted hash. See [`crate::lock`].
    pub passcode: Option<String>,
    /// Lock after this many idle minutes. Zero turns it off.
    pub lock_after: u32,
    pub lock_with_windows: bool,
    pub hello: bool,
    /// Chats whose notifications are off.
    pub muted: BTreeSet<String>,
    /// Chats that notify only for mentions and replies.
    pub mentions: BTreeSet<String>,
    /// Chats whose notifications make no sound.
    pub silent: BTreeSet<String>,
    /// Send read receipts.
    pub receipts: bool,
    /// Show when contacts are typing or online. Subscribes to the person in
    /// an open one-to-one chat.
    pub presence: bool,
    /// Let contacts see when you are typing.
    pub send_typing: bool,
    /// Appear online while the Sup window has focus.
    pub appear_online: bool,
    /// The "still running in the tray" notice was shown once.
    pub tray_hinted: bool,
    /// Offer spelling suggestions in the composer menu.
    pub spellcheck: bool,
    /// Load link previews from this PC. Off by default: the site sees the
    /// user's IP address.
    pub link_previews: bool,
    /// Load previews for received links that came without one. Off by
    /// default for the same reason.
    pub received_previews: bool,
    /// When Sup saves power. See [`crate::perf::PowerMode`].
    pub power: crate::perf::PowerMode,
    /// A sideways swipe on a message replies; on yours, the other way
    /// opens message info.
    pub reply_swipe: bool,
    /// A double-click beside a message or on its edges replies.
    pub reply_double: bool,
    /// Let local assistants connect over MCP. See docs/mcp.md.
    pub mcp: bool,
    pub mcp_level: sup_mcp::Level,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            notifications: true,
            preview: Preview::Full,
            quiet: Quiet::default(),
            dnd_until: 0,
            privacy: false,
            close_to_tray: true,
            passcode: None,
            lock_after: 15,
            lock_with_windows: true,
            hello: false,
            muted: BTreeSet::new(),
            mentions: BTreeSet::new(),
            silent: BTreeSet::new(),
            receipts: true,
            presence: true,
            send_typing: false,
            appear_online: false,
            tray_hinted: false,
            spellcheck: false,
            link_previews: false,
            received_previews: false,
            power: crate::perf::PowerMode::Auto,
            reply_swipe: true,
            reply_double: true,
            mcp: false,
            mcp_level: sup_mcp::Level::Read,
        }
    }
}

fn flag(on: bool) -> String {
    if on { "on" } else { "off" }.into()
}

/// Idle minutes the lock can wait. Zero is "never".
pub const LOCK_STEPS: [u32; 7] = [0, 1, 5, 15, 30, 60, 240];

impl Settings {
    /// Read saved values. Unknown keys and other prefixes are ignored.
    pub fn load(values: &[(String, String)]) -> Self {
        let mut s = Self::default();
        let mut preview = None;
        let mut legacy_previews = None;
        for (key, value) in values {
            let lists = [
                (MUTE, &mut s.muted, "on"),
                (MENTIONS, &mut s.mentions, "mentions"),
                (SILENT, &mut s.silent, "off"),
            ];
            if let Some((jid, set, want)) = lists
                .into_iter()
                .find_map(|(p, set, want)| Some((key.strip_prefix(p)?, set, want)))
            {
                if value == want {
                    set.insert(jid.into());
                }
                continue;
            }
            let Some(name) = key.strip_prefix(PREFIX) else {
                continue;
            };
            let on = value == "on";
            match name {
                "notifications" => s.notifications = on,
                "preview" => preview = Some(Preview::decode(value)),
                // Before preview levels: off showed the chat name only.
                "previews" => legacy_previews = Some(on),
                "quiet" => s.quiet = Quiet::decode(value).unwrap_or_default(),
                "dnd" => s.dnd_until = value.parse().unwrap_or(0),
                "read-receipts" => s.receipts = on,
                "presence" => s.presence = on,
                "send-typing" => s.send_typing = on,
                "appear-online" => s.appear_online = on,
                "privacy" => s.privacy = on,
                "close-to-tray" => s.close_to_tray = on,
                "passcode" => s.passcode = (!value.is_empty()).then(|| value.clone()),
                "lock-after" => s.lock_after = value.parse().unwrap_or(15),
                "lock-with-windows" => s.lock_with_windows = on,
                "hello" => s.hello = on,
                "tray-hinted" => s.tray_hinted = on,
                "spellcheck" => s.spellcheck = on,
                "link-previews" => s.link_previews = on,
                "received-previews" => s.received_previews = on,
                "power" => s.power = crate::perf::PowerMode::decode(value),
                "reply-swipe" => s.reply_swipe = on,
                "reply-double" => s.reply_double = on,
                "mcp" => s.mcp = on,
                "mcp-level" => s.mcp_level = sup_mcp::Level::parse(value),
                _ => {}
            }
        }
        s.preview = preview.unwrap_or(match legacy_previews {
            Some(false) => Preview::Sender,
            _ => Preview::Full,
        });
        s
    }

    fn pairs(&self) -> Vec<(String, String)> {
        let mut v = vec![
            ("notifications", flag(self.notifications)),
            ("preview", self.preview.encode().into()),
            ("quiet", self.quiet.encode()),
            ("dnd", self.dnd_until.to_string()),
            ("read-receipts", flag(self.receipts)),
            ("presence", flag(self.presence)),
            ("send-typing", flag(self.send_typing)),
            ("appear-online", flag(self.appear_online)),
            ("privacy", flag(self.privacy)),
            ("close-to-tray", flag(self.close_to_tray)),
            ("passcode", self.passcode.clone().unwrap_or_default()),
            ("lock-after", self.lock_after.to_string()),
            ("lock-with-windows", flag(self.lock_with_windows)),
            ("hello", flag(self.hello)),
            ("tray-hinted", flag(self.tray_hinted)),
            ("spellcheck", flag(self.spellcheck)),
            ("link-previews", flag(self.link_previews)),
            ("received-previews", flag(self.received_previews)),
            ("power", self.power.encode().into()),
            ("reply-swipe", flag(self.reply_swipe)),
            ("reply-double", flag(self.reply_double)),
            ("mcp", flag(self.mcp)),
            ("mcp-level", self.mcp_level.as_str().into()),
        ]
        .into_iter()
        .map(|(k, v)| (format!("{PREFIX}{k}"), v))
        .collect::<Vec<_>>();
        v.extend(
            self.muted
                .iter()
                .map(|j| (format!("{MUTE}{j}"), "on".into())),
        );
        v.extend(
            self.mentions
                .iter()
                .map(|j| (format!("{MENTIONS}{j}"), "mentions".into())),
        );
        v.extend(
            self.silent
                .iter()
                .map(|j| (format!("{SILENT}{j}"), "off".into())),
        );
        v
    }

    /// Which messages in `chat` notify.
    pub fn level(&self, chat: &str) -> Level {
        if self.muted.contains(chat) {
            Level::Nothing
        } else if self.mentions.contains(chat) {
            Level::Mentions
        } else {
            Level::All
        }
    }

    pub fn set_level(&mut self, chat: &str, level: Level) {
        self.muted.remove(chat);
        self.mentions.remove(chat);
        match level {
            Level::All => {}
            Level::Mentions => {
                self.mentions.insert(chat.into());
            }
            Level::Nothing => {
                self.muted.insert(chat.into());
            }
        }
    }

    /// Whether Do not disturb holds at `now`.
    pub fn dnd(&self, now: i64) -> bool {
        self.dnd_until == -1 || self.dnd_until > now
    }

    /// The saves that turn `old` into `self`. None clears a key.
    pub fn changes(&self, old: &Settings) -> Vec<(String, Option<String>)> {
        let before = old.pairs();
        let after = self.pairs();
        let mut out: Vec<(String, Option<String>)> = after
            .iter()
            .filter(|p| !before.contains(p))
            .map(|(k, v)| (k.clone(), (!v.is_empty()).then(|| v.clone())))
            .collect();
        out.extend(
            before
                .iter()
                .filter(|(k, _)| !after.iter().any(|(a, _)| a == k))
                .map(|(k, _)| (k.clone(), None)),
        );
        out
    }

    pub fn lock_enabled(&self) -> bool {
        self.passcode.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_cross_midnight() {
        let q = Quiet {
            on: true,
            from: 22 * 60,
            to: 7 * 60,
        };
        assert!(q.covers(23 * 60));
        assert!(q.covers(0));
        assert!(q.covers(6 * 60 + 59));
        assert!(!q.covers(7 * 60));
        assert!(!q.covers(12 * 60));
        let day = Quiet {
            on: true,
            from: 9 * 60,
            to: 17 * 60,
        };
        assert!(day.covers(9 * 60) && !day.covers(17 * 60) && !day.covers(8 * 60));
        assert!(!Quiet { on: false, ..q }.covers(23 * 60));
        assert!(
            !Quiet {
                on: true,
                from: 60,
                to: 60
            }
            .covers(60)
        );
    }

    #[test]
    fn settings_round_trip_through_saved_values() {
        let mut s = Settings {
            preview: Preview::Nothing,
            dnd_until: -1,
            receipts: false,
            send_typing: true,
            quiet: Quiet {
                on: true,
                from: 23 * 60 + 30,
                to: 6 * 60,
            },
            passcode: Some("argon2id$x".into()),
            lock_after: 5,
            spellcheck: false,
            link_previews: true,
            received_previews: true,
            ..Default::default()
        };
        s.muted.insert("a@g.us".into());
        s.set_level("b@g.us", Level::Mentions);
        s.silent.insert("c@s.whatsapp.net".into());
        let saved: Vec<(String, String)> = s
            .changes(&Settings::default())
            .into_iter()
            .filter_map(|(k, v)| Some((k, v?)))
            .collect();
        assert!(saved.iter().all(|(k, _)| k.starts_with(PREFIX)));
        assert_eq!(Settings::load(&saved), s);
        // Unmuting clears the key instead of storing "off".
        let mut unmuted = s.clone();
        unmuted.muted.clear();
        assert_eq!(
            unmuted.changes(&s),
            vec![("settings.mute.a@g.us".to_string(), None)]
        );
        // Removing the passcode clears it.
        let mut open = s.clone();
        open.passcode = None;
        assert_eq!(
            open.changes(&s),
            vec![("settings.passcode".to_string(), None)]
        );
        assert!(Settings::default().changes(&Settings::default()).is_empty());
    }

    #[test]
    fn levels_replace_each_other_and_old_previews_still_load() {
        let mut s = Settings::default();
        s.set_level("g", Level::Mentions);
        assert_eq!(s.level("g"), Level::Mentions);
        s.set_level("g", Level::Nothing);
        assert_eq!(
            (s.level("g"), s.mentions.is_empty()),
            (Level::Nothing, true)
        );
        s.set_level("g", Level::All);
        assert_eq!(s.level("g"), Level::All);
        let old = Settings::load(&[("settings.previews".into(), "off".into())]);
        assert_eq!(old.preview, Preview::Sender);
        let both = Settings::load(&[
            ("settings.preview".into(), "none".into()),
            ("settings.previews".into(), "on".into()),
        ]);
        assert_eq!(both.preview, Preview::Nothing);
        let dnd = Settings {
            dnd_until: 100,
            ..Default::default()
        };
        assert!(dnd.dnd(99) && !dnd.dnd(100));
        assert!(!Settings::default().dnd(0));
    }

    #[test]
    fn engine_switches_share_their_keys() {
        use sup_engine::keys;
        let s = Settings {
            receipts: false,
            presence: false,
            send_typing: true,
            appear_online: true,
            ..Default::default()
        };
        let saved: Vec<String> = s
            .changes(&Settings::default())
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        for key in [
            keys::READ_RECEIPTS,
            keys::PRESENCE,
            keys::SEND_TYPING,
            keys::APPEAR_ONLINE,
        ] {
            assert!(saved.iter().any(|k| k == key), "{key}");
        }
    }

    #[test]
    fn reply_gestures_and_power_round_trip() {
        let s = Settings {
            reply_swipe: false,
            reply_double: false,
            power: crate::perf::PowerMode::Save,
            ..Default::default()
        };
        let back = Settings::load(&s.pairs());
        assert!(!back.reply_swipe && !back.reply_double);
        assert_eq!(back.power, crate::perf::PowerMode::Save);
        let fresh = Settings::load(&[]);
        assert!(
            fresh.reply_swipe && fresh.reply_double,
            "both reply gestures start on"
        );
    }

    #[test]
    fn bad_values_fall_back_to_defaults() {
        let s = Settings::load(&[
            ("settings.quiet".into(), "on 25:00-07:00".into()),
            ("settings.lock-after".into(), "soon".into()),
            ("draft:a@g.us".into(), "hello".into()),
        ]);
        assert_eq!(s, Settings::default());
    }
}
