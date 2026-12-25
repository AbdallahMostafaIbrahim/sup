//! What the updater keeps on disk, in `updates\update.txt` beside the
//! downloads: the user's choice and the last install attempt. The file is
//! plain `key=value` lines and holds nothing about the account.
//!
//! Updates apply to every mode and account, so this lives outside the
//! encrypted archives.

use crate::version::{self, Version};
use std::{fs, io, path::Path};

pub const FILE: &str = "update.txt";
/// An installer gets this long to finish before the next start judges it.
pub const SETTLE_SECS: u64 = 180;
/// After this many failed installs of one version, Sup stops installing it
/// on quit and waits for a Restart click.
pub const MAX_QUIET_TRIES: u32 = 2;

/// What Sup does with updates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Check, download, then install on restart or quit.
    #[default]
    Automatic,
    /// Check and say so. Download only when asked.
    Notify,
    /// No checks unless the user asks for one.
    Off,
}

impl Mode {
    pub fn encode(self) -> &'static str {
        match self {
            Mode::Automatic => "automatic",
            Mode::Notify => "notify",
            Mode::Off => "off",
        }
    }

    pub fn decode(s: &str) -> Self {
        match s {
            "notify" => Mode::Notify,
            "off" => Mode::Off,
            _ => Mode::Automatic,
        }
    }

    /// The position in Settings: Automatic, Notify only, Off.
    pub fn index(self) -> i32 {
        match self {
            Mode::Automatic => 0,
            Mode::Notify => 1,
            Mode::Off => 2,
        }
    }

    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Mode::Notify,
            2 => Mode::Off,
            _ => Mode::Automatic,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub mode: Mode,
    /// Offer pre-releases. On while Sup is in alpha.
    pub prereleases: bool,
    /// The install Sup started when it last quit: the version and the time
    /// in Unix seconds.
    pub pending: Option<(String, u64)>,
    /// A version that did not install, and how many times it failed.
    pub failed: Option<(String, u32)>,
    /// Why it did not install, as a sentence for the user. Only a Mac knows:
    /// there Sup replaces itself instead of starting an installer.
    pub reason: Option<String>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            mode: Mode::Automatic,
            prereleases: true,
            pending: None,
            failed: None,
            reason: None,
        }
    }
}

/// What became of the install started at the last quit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No install was started.
    Nothing,
    /// Sup now runs that version or a newer one.
    Installed(String),
    /// Sup still runs an older version.
    Failed(String),
    /// The installer may still be running. Judge later.
    TooSoon,
}

impl Saved {
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "mode" => s.mode = Mode::decode(value),
                "prereleases" => s.prereleases = value != "off",
                "pending" => {
                    s.pending = value
                        .split_once(' ')
                        .and_then(|(v, at)| Some((valid(v)?, at.parse().ok()?)));
                }
                "failed" => {
                    s.failed = value
                        .split_once(' ')
                        .and_then(|(v, n)| Some((valid(v)?, n.parse().ok()?)));
                }
                "reason" => {
                    let text: String = value.chars().filter(|c| !c.is_control()).collect();
                    s.reason = Some(text).filter(|t| !t.is_empty());
                }
                _ => {}
            }
        }
        s
    }

    pub fn render(&self) -> String {
        let mut out = format!(
            "mode={}\nprereleases={}\n",
            self.mode.encode(),
            if self.prereleases { "on" } else { "off" }
        );
        if let Some((v, at)) = &self.pending {
            out.push_str(&format!("pending={v} {at}\n"));
        }
        if let Some((v, n)) = &self.failed {
            out.push_str(&format!("failed={v} {n}\n"));
        }
        if let Some(why) = &self.reason {
            out.push_str(&format!("reason={}\n", why.replace(['\r', '\n'], " ")));
        }
        out
    }

    /// Read `dir\update.txt`. A missing or damaged file gives the defaults.
    pub fn load(dir: &Path) -> Self {
        fs::read_to_string(dir.join(FILE))
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    /// Write `dir\update.txt` through a temporary file, so a crash never
    /// leaves half of it.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{FILE}.tmp"));
        fs::write(&tmp, self.render())?;
        fs::rename(tmp, dir.join(FILE))
    }

    /// Judge the install started at the last quit, now that Sup runs
    /// `current`. Clears what it settles.
    pub fn settle(&mut self, current: &Version, now: u64) -> Outcome {
        let Some((v, at)) = self.pending.clone() else {
            return Outcome::Nothing;
        };
        let Some(target) = version::parse(&v) else {
            self.pending = None;
            return Outcome::Nothing;
        };
        if !version::newer(&target, current) {
            self.pending = None;
            if self.failed.as_ref().is_some_and(|(f, _)| {
                version::parse(f).is_none_or(|f| !version::newer(&f, current))
            }) {
                self.failed = None;
            }
            self.reason = None;
            return Outcome::Installed(v);
        }
        if now < at + SETTLE_SECS {
            return Outcome::TooSoon;
        }
        self.pending = None;
        let tries = match &self.failed {
            Some((f, n)) if *f == v => n + 1,
            _ => 1,
        };
        self.failed = Some((v.clone(), tries));
        Outcome::Failed(v)
    }

    /// Note an install that failed while Sup was still running. The next
    /// start reports it at once, with no wait for an installer.
    pub fn refused(&mut self, version: &str, why: &str) {
        self.pending = Some((version.into(), 0));
        self.reason = Some(why.into());
    }

    /// Whether quitting Sup may install `version` without a click.
    pub fn may_install_on_quit(&self, version: &str) -> bool {
        self.mode != Mode::Off
            && !self
                .failed
                .as_ref()
                .is_some_and(|(v, n)| v == version && *n >= MAX_QUIET_TRIES)
    }
}

fn valid(v: &str) -> Option<String> {
    version::parse(v).map(|_| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        version::parse(s).unwrap()
    }

    #[test]
    fn settings_round_trip_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Saved::load(dir.path()), Saved::default());
        let s = Saved {
            mode: Mode::Notify,
            prereleases: false,
            pending: Some(("0.2.0-alpha.1".into(), 1_766_000_000)),
            failed: Some(("0.1.9".into(), 2)),
            reason: Some("Free some space first.".into()),
        };
        s.save(dir.path()).unwrap();
        assert_eq!(Saved::load(dir.path()), s);
        assert!(!dir.path().join("update.txt.tmp").exists());
        for m in [Mode::Automatic, Mode::Notify, Mode::Off] {
            assert_eq!(Mode::decode(m.encode()), m);
            assert_eq!(Mode::from_index(m.index()), m);
        }
    }

    #[test]
    fn damaged_lines_fall_back_to_defaults() {
        let s =
            Saved::parse("mode=sideways\nprereleases\npending=soon 5\nfailed=0.2.0 x\n# note\n");
        assert_eq!(s, Saved::default());
        assert!(Saved::default().prereleases, "pre-releases start on");
        assert_eq!(Saved::default().mode, Mode::Automatic);
    }

    #[test]
    fn a_refused_install_is_reported_at_the_next_start() {
        let mut s = Saved::default();
        s.refused("0.2.0", "Two\nlines = one.");
        let mut s = Saved::parse(&s.render());
        assert_eq!(s.reason.as_deref(), Some("Two lines = one."));
        let now = 1_766_000_000;
        assert_eq!(s.settle(&v("0.1.0"), now), Outcome::Failed("0.2.0".into()));
        assert_eq!(s.failed, Some(("0.2.0".into(), 1)));
        assert!(s.reason.is_some(), "kept for the card");
        s.pending = Some(("0.2.0".into(), now));
        s.settle(&v("0.2.0"), now + 1);
        assert_eq!(s.reason, None);
    }

    #[test]
    fn the_next_start_judges_the_last_install() {
        let mut s = Saved {
            pending: Some(("0.2.0".into(), 1000)),
            ..Default::default()
        };
        // Too early: the installer may still run.
        assert_eq!(s.settle(&v("0.1.0"), 1000 + 10), Outcome::TooSoon);
        assert!(s.pending.is_some());
        // Still old after the wait: one failure.
        assert_eq!(
            s.settle(&v("0.1.0"), 1000 + SETTLE_SECS),
            Outcome::Failed("0.2.0".into())
        );
        assert_eq!(s.failed, Some(("0.2.0".into(), 1)));
        assert!(s.may_install_on_quit("0.2.0"));
        s.pending = Some(("0.2.0".into(), 5000));
        assert_eq!(s.settle(&v("0.1.0"), 9000), Outcome::Failed("0.2.0".into()));
        assert_eq!(s.failed, Some(("0.2.0".into(), 2)));
        // Two failures: no more installs on quit for that version.
        assert!(!s.may_install_on_quit("0.2.0"));
        assert!(s.may_install_on_quit("0.2.1"));
        // Then it works.
        s.pending = Some(("0.2.0".into(), 9000));
        assert_eq!(
            s.settle(&v("0.2.0"), 9001),
            Outcome::Installed("0.2.0".into())
        );
        assert_eq!((s.pending.clone(), s.failed.clone()), (None, None));
        assert_eq!(s.settle(&v("0.2.0"), 9002), Outcome::Nothing);
        let off = Saved {
            mode: Mode::Off,
            ..Default::default()
        };
        assert!(!off.may_install_on_quit("0.2.0"));
    }
}
