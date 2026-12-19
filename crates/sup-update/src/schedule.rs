//! When to check and what the updater is doing. Pure: callers pass the
//! time, so tests run without a clock.
//!
//! ```text
//! Idle ─check─▶ Checking ─newer, Automatic─▶ Downloading ─verified─▶ Ready ─restart or quit─▶ Installing
//!                  │  └─newer, otherwise─▶ Available ─Download─┘
//!                  ├─needs a manual install─▶ Manual
//!                  └─nothing newer─▶ Idle
//! ```
//!
//! A failed check or download waits 10 minutes, then 30, then 2 hours,
//! then the usual 6 hours. A failed check keeps what was there before, so
//! a ready update stays ready.

use crate::{manifest::Installer, state::Mode};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// The first check after Sup starts.
pub const FIRST: Duration = Duration::from_secs(2 * 60);
/// Checks while Sup runs.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Waits after the first, second and third failure in a row.
pub const BACKOFF: [Duration; 3] = [
    Duration::from_secs(10 * 60),
    Duration::from_secs(30 * 60),
    Duration::from_secs(2 * 60 * 60),
];

/// A newer release for this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    /// The release page with its notes.
    pub notes: String,
    pub installer: Installer,
    /// This build is older than the release's minimum version, so the user
    /// installs it from the release page.
    pub manual: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Checking {
        /// The user asked for this check.
        manual: bool,
    },
    /// Found, not downloaded: Notify only, Off, or a download that failed.
    Available(Offer),
    Downloading {
        offer: Offer,
        got: u64,
    },
    /// Downloaded and verified.
    Ready {
        offer: Offer,
        path: PathBuf,
    },
    /// Too old to install it alone.
    Manual(Offer),
    Installing {
        offer: Offer,
    },
}

impl Phase {
    pub fn offer(&self) -> Option<&Offer> {
        match self {
            Phase::Available(o) | Phase::Manual(o) => Some(o),
            Phase::Downloading { offer, .. }
            | Phase::Ready { offer, .. }
            | Phase::Installing { offer } => Some(offer),
            Phase::Idle | Phase::Checking { .. } => None,
        }
    }

    pub fn busy(&self) -> bool {
        matches!(
            self,
            Phase::Checking { .. } | Phase::Downloading { .. } | Phase::Installing { .. }
        )
    }
}

/// What the updater shows: its phase, the last error and whether any
/// check has finished since Sup started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub phase: Phase,
    pub error: Option<String>,
    pub checked: bool,
}

/// What to do after a check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    Download(Offer),
}

pub struct Scheduler {
    status: Status,
    /// The phase a check started from, kept if the check fails.
    before: Phase,
    next: Instant,
    failures: u32,
}

impl Scheduler {
    pub fn new(now: Instant) -> Self {
        Self {
            status: Status::default(),
            before: Phase::Idle,
            next: now + FIRST,
            failures: 0,
        }
    }

    /// Move the next automatic check to `at`.
    pub fn delay(&mut self, at: Instant) {
        self.next = at;
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn phase(&self) -> &Phase {
        &self.status.phase
    }

    /// Failures in a row.
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// When the next automatic check is due.
    pub fn next(&self) -> Instant {
        self.next
    }

    /// Whether an automatic check should start now.
    pub fn due(&self, now: Instant, mode: Mode) -> bool {
        mode != Mode::Off && !self.status.phase.busy() && now >= self.next
    }

    /// How long until the next automatic check. `None` when no check is
    /// coming: updates are off or work is under way.
    pub fn wait(&self, now: Instant, mode: Mode) -> Option<Duration> {
        (mode != Mode::Off && !self.status.phase.busy())
            .then(|| self.next.saturating_duration_since(now))
    }

    /// Start a check. Returns false while another one, a download or an
    /// install is under way.
    pub fn begin_check(&mut self, manual: bool) -> bool {
        if self.status.phase.busy() {
            return false;
        }
        self.before = std::mem::replace(&mut self.status.phase, Phase::Checking { manual });
        true
    }

    /// A check finished. `offer` is the newer release, if any.
    pub fn found(&mut self, offer: Option<Offer>, mode: Mode, now: Instant) -> Next {
        let Phase::Checking { manual } = self.status.phase else {
            return Next::Nothing;
        };
        self.failures = 0;
        self.next = now + EVERY;
        self.status.error = None;
        self.status.checked = true;
        let before = std::mem::take(&mut self.before);
        let Some(offer) = offer else {
            self.status.phase = Phase::Idle;
            return Next::Nothing;
        };
        if offer.manual {
            self.status.phase = Phase::Manual(offer);
            return Next::Nothing;
        }
        if let Phase::Ready { offer: ready, .. } = &before
            && ready.version == offer.version
        {
            self.status.phase = before;
            return Next::Nothing;
        }
        // A manual check under Notify only or Off still asks first.
        if mode == Mode::Automatic {
            self.status.phase = Phase::Downloading {
                offer: offer.clone(),
                got: 0,
            };
            return Next::Download(offer);
        }
        let _ = manual;
        self.status.phase = Phase::Available(offer);
        Next::Nothing
    }

    /// The user asked to download an available update.
    pub fn begin_download(&mut self) -> Option<Offer> {
        let Phase::Available(offer) = &self.status.phase else {
            return None;
        };
        let offer = offer.clone();
        self.status.phase = Phase::Downloading {
            offer: offer.clone(),
            got: 0,
        };
        self.status.error = None;
        Some(offer)
    }

    pub fn progress(&mut self, bytes: u64) {
        if let Phase::Downloading { got, .. } = &mut self.status.phase {
            *got = bytes;
        }
    }

    /// The download finished and matched the manifest.
    pub fn downloaded(&mut self, path: PathBuf) {
        if let Phase::Downloading { offer, .. } = &self.status.phase {
            self.status.phase = Phase::Ready {
                offer: offer.clone(),
                path,
            };
            self.failures = 0;
            self.status.error = None;
        }
    }

    /// A check or download failed. The next check waits longer each time.
    pub fn failed(&mut self, error: String, now: Instant) {
        self.status.phase = match std::mem::take(&mut self.status.phase) {
            Phase::Checking { .. } => std::mem::take(&mut self.before),
            Phase::Downloading { offer, .. } => Phase::Available(offer),
            other => other,
        };
        self.failures += 1;
        let i = (self.failures as usize - 1).min(BACKOFF.len());
        self.next = now + BACKOFF.get(i).copied().unwrap_or(EVERY);
        self.status.error = Some(error);
    }

    /// Start installing the ready update. Returns it and its file.
    pub fn install(&mut self) -> Option<(Offer, PathBuf)> {
        let Phase::Ready { offer, path } = &self.status.phase else {
            return None;
        };
        let out = (offer.clone(), path.clone());
        self.status.phase = Phase::Installing {
            offer: out.0.clone(),
        };
        Some(out)
    }

    /// The installer did not start. The update stays ready.
    pub fn install_failed(&mut self, path: PathBuf, error: String) {
        if let Phase::Installing { offer } = &self.status.phase {
            self.status.phase = Phase::Ready {
                offer: offer.clone(),
                path,
            };
            self.status.error = Some(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(version: &str) -> Offer {
        Offer {
            version: version.into(),
            notes: format!("https://x/{version}"),
            installer: Installer {
                file: format!("Sup-{version}-offline-setup.exe"),
                size: 10,
                sha256: "0".repeat(64),
                url: "https://x/e".into(),
            },
            manual: false,
        }
    }

    #[test]
    fn checks_start_two_minutes_in_and_repeat_every_six_hours() {
        let t0 = Instant::now();
        let mut s = Scheduler::new(t0);
        assert!(!s.due(t0, Mode::Automatic));
        assert_eq!(s.wait(t0, Mode::Automatic), Some(FIRST));
        assert!(s.due(t0 + FIRST, Mode::Automatic));
        assert!(!s.due(t0 + FIRST, Mode::Off), "Off never checks on its own");
        assert_eq!(s.wait(t0, Mode::Off), None);
        assert!(s.begin_check(false));
        assert!(!s.begin_check(true), "one check at a time");
        assert_eq!(s.wait(t0, Mode::Automatic), None);
        let t1 = t0 + FIRST;
        assert_eq!(s.found(None, Mode::Automatic, t1), Next::Nothing);
        assert_eq!(s.phase(), &Phase::Idle);
        assert!(s.status().checked);
        assert_eq!(s.next(), t1 + EVERY);
    }

    #[test]
    fn automatic_downloads_then_installs() {
        let t0 = Instant::now();
        let mut s = Scheduler::new(t0);
        s.begin_check(false);
        let next = s.found(Some(offer("0.2.0")), Mode::Automatic, t0);
        assert_eq!(next, Next::Download(offer("0.2.0")));
        s.progress(4);
        assert!(matches!(s.phase(), Phase::Downloading { got: 4, .. }));
        assert!(s.phase().busy());
        s.downloaded("C:/u/a.exe".into());
        assert!(matches!(s.phase(), Phase::Ready { .. }));
        // A later check that finds the same release keeps it ready.
        s.begin_check(false);
        assert_eq!(
            s.found(Some(offer("0.2.0")), Mode::Automatic, t0),
            Next::Nothing
        );
        assert!(matches!(s.phase(), Phase::Ready { .. }));
        // A newer one replaces it.
        s.begin_check(false);
        assert_eq!(
            s.found(Some(offer("0.2.1")), Mode::Automatic, t0),
            Next::Download(offer("0.2.1"))
        );
        s.downloaded("C:/u/b.exe".into());
        let (o, path) = s.install().unwrap();
        assert_eq!((o.version.as_str(), path), ("0.2.1", "C:/u/b.exe".into()));
        assert!(matches!(s.phase(), Phase::Installing { .. }));
        assert!(s.install().is_none());
        s.install_failed("C:/u/b.exe".into(), "could not start".into());
        assert!(matches!(s.phase(), Phase::Ready { .. }));
        assert_eq!(s.status().error.as_deref(), Some("could not start"));
    }

    #[test]
    fn notify_only_waits_for_a_click() {
        let t0 = Instant::now();
        let mut s = Scheduler::new(t0);
        s.begin_check(true);
        assert_eq!(
            s.found(Some(offer("0.2.0")), Mode::Notify, t0),
            Next::Nothing
        );
        assert_eq!(s.phase(), &Phase::Available(offer("0.2.0")));
        assert_eq!(s.begin_download(), Some(offer("0.2.0")));
        assert!(s.begin_download().is_none());
        s.downloaded("C:/u/a.exe".into());
        assert!(matches!(s.phase(), Phase::Ready { .. }));
    }

    #[test]
    fn a_manual_install_is_offered_when_the_build_is_too_old() {
        let t0 = Instant::now();
        let mut s = Scheduler::new(t0);
        s.begin_check(false);
        let o = Offer {
            manual: true,
            ..offer("1.0.0")
        };
        assert_eq!(s.found(Some(o.clone()), Mode::Automatic, t0), Next::Nothing);
        assert_eq!(s.phase(), &Phase::Manual(o));
    }

    #[test]
    fn failures_back_off_and_keep_what_was_ready() {
        let t0 = Instant::now();
        let mut s = Scheduler::new(t0);
        let mut now = t0 + FIRST;
        for wait in BACKOFF.into_iter().chain([EVERY, EVERY]) {
            assert!(s.begin_check(false));
            s.failed("Could not reach GitHub".into(), now);
            assert_eq!(s.phase(), &Phase::Idle);
            assert_eq!(s.next(), now + wait);
            assert!(!s.due(now + wait - Duration::from_secs(1), Mode::Automatic));
            now += wait;
            assert!(s.due(now, Mode::Automatic));
        }
        assert_eq!(s.failures(), 5);
        // Success resets the count and the error.
        s.begin_check(false);
        s.found(Some(offer("0.2.0")), Mode::Automatic, now);
        assert_eq!((s.failures(), s.status().error.clone()), (0, None));
        // A bad download falls back to Available and waits 10 minutes.
        s.failed(
            "The download did not match the release (SHA-256)".into(),
            now,
        );
        assert_eq!(s.phase(), &Phase::Available(offer("0.2.0")));
        assert_eq!(s.next(), now + BACKOFF[0]);
        s.begin_download();
        s.downloaded("C:/u/a.exe".into());
        // A failed check later keeps the ready update.
        s.begin_check(false);
        s.failed("GitHub answered 500".into(), now);
        assert!(matches!(s.phase(), Phase::Ready { .. }));
        assert_eq!(s.status().error.as_deref(), Some("GitHub answered 500"));
    }
}
