//! User settings for notifications, privacy, the app lock and the tray.
//! They persist in the encrypted archive as UI state under `settings.`.
//! Start with Windows lives in the registry instead, since Windows reads it.

use std::collections::BTreeSet;

pub const PREFIX: &str = "settings.";
const MUTE: &str = "settings.mute.";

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
    /// Show message text in notifications.
    pub previews: bool,
    pub quiet: Quiet,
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
    /// The "still running in the tray" notice was shown once.
    pub tray_hinted: bool,
    /// Underline misspelled words in the composer.
    pub spellcheck: bool,
    /// Load link previews from this PC. Off by default: the site sees the
    /// user's IP address.
    pub link_previews: bool,
    /// Load previews for received links that came without one. Off by
    /// default for the same reason.
    pub received_previews: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            notifications: true,
            previews: true,
            quiet: Quiet::default(),
            privacy: false,
            close_to_tray: true,
            passcode: None,
            lock_after: 15,
            lock_with_windows: true,
            hello: false,
            muted: BTreeSet::new(),
            tray_hinted: false,
            spellcheck: true,
            link_previews: false,
            received_previews: false,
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
        for (key, value) in values {
            if let Some(jid) = key.strip_prefix(MUTE) {
                if value == "on" {
                    s.muted.insert(jid.into());
                }
                continue;
            }
            let Some(name) = key.strip_prefix(PREFIX) else {
                continue;
            };
            let on = value == "on";
            match name {
                "notifications" => s.notifications = on,
                "previews" => s.previews = on,
                "quiet" => s.quiet = Quiet::decode(value).unwrap_or_default(),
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
                _ => {}
            }
        }
        s
    }

    fn pairs(&self) -> Vec<(String, String)> {
        let mut v = vec![
            ("notifications", flag(self.notifications)),
            ("previews", flag(self.previews)),
            ("quiet", self.quiet.encode()),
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
        ]
        .into_iter()
        .map(|(k, v)| (format!("{PREFIX}{k}"), v))
        .collect::<Vec<_>>();
        v.extend(
            self.muted
                .iter()
                .map(|j| (format!("{MUTE}{j}"), "on".into())),
        );
        v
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
            previews: false,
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
    fn bad_values_fall_back_to_defaults() {
        let s = Settings::load(&[
            ("settings.quiet".into(), "on 25:00-07:00".into()),
            ("settings.lock-after".into(), "soon".into()),
            ("draft:a@g.us".into(), "hello".into()),
        ]);
        assert_eq!(s, Settings::default());
    }
}
