//! The updater's background thread. It owns the [`Scheduler`] and the
//! saved [`state`](crate::state), runs checks and downloads with blocking
//! HTTP, and reports through a callback. The UI talks to it with
//! [`Command`]s. Installing happens on the UI thread as Sup quits; see
//! [`crate::install`].

use crate::{
    Error, feed,
    fetch::Client,
    manifest::Manifest,
    schedule::{Next, Offer, Phase, Scheduler, Status},
    state::{Mode, Outcome, Saved},
    version::{self, Version},
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub struct Config {
    /// The release list URL. See [`crate::FEED`].
    pub feed: String,
    /// The running version.
    pub current: Version,
    /// The manifest entry to install. See [`crate::package`].
    pub package: String,
    /// Where downloads and `update.txt` go.
    pub dir: PathBuf,
    /// The release key's public half.
    pub key: [u8; 32],
    pub client: Client,
    /// How long after the start the first check runs.
    pub first: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Check now. The user asked, so it runs even when updates are off.
    Check,
    /// Download the available update.
    Download,
    SetMode(Mode),
    SetPrereleases(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The saved choice and install history, after loading or a change.
    Saved(Saved),
    Status(Status),
    /// What became of the install started at the last quit.
    Settled(Outcome),
}

/// Start the thread. Dropping every sender stops it after the current job.
pub fn spawn(config: Config, emit: impl Fn(Event) + Send + 'static) -> Sender<Command> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("sup-update".into())
        .spawn(move || run(config, rx, emit));
    tx
}

/// Look for a newer release for this build. `Ok(None)` when there is
/// none, the newest has nothing for `package`, or it is not newer.
pub fn check(
    client: &Client,
    feed_url: &str,
    current: &Version,
    prereleases: bool,
    package: &str,
    key: &[u8; 32],
) -> Result<Option<Offer>, Error> {
    let list = client.releases(feed_url)?;
    let Some(c) = feed::pick(&list, current, prereleases)? else {
        return Ok(None);
    };
    let bytes = client.get(&c.manifest_url, "application/octet-stream")?;
    let sig = client.get(&c.signature_url, "application/octet-stream")?;
    let sig = String::from_utf8(sig).map_err(|_| Error::Signature)?;
    let m = Manifest::verified(&bytes, &sig, key)?;
    let v = m.version();
    // A signed manifest from another release must not ride on this tag.
    if v.cmp_precedence(&c.version).is_ne() {
        return Err(Error::Invalid(
            "manifest version differs from its release".into(),
        ));
    }
    if !version::newer(&v, current) {
        return Ok(None);
    }
    let Some(installer) = m.installer(package) else {
        return Ok(None);
    };
    Ok(Some(Offer {
        version: m.version.clone(),
        notes: if m.notes.is_empty() {
            c.page
        } else {
            m.notes.clone()
        },
        installer: installer.clone(),
        manual: m.needs_manual(current),
    }))
}

/// Delete installers and partial downloads in `dir`, except `keep`. On a
/// Mac, also the old Sup.app an update left behind.
pub fn clean(dir: &Path, keep: Option<&Path>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let ours = [".exe", ".exe.part", ".zip", ".zip.part"]
            .iter()
            .any(|end| name.ends_with(end));
        if ours && keep.is_none_or(|k| k != path) {
            let _ = std::fs::remove_file(&path);
        }
    }
    #[cfg(target_os = "macos")]
    crate::replace::clean(dir);
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

struct Worker<F: Fn(Event)> {
    config: Config,
    saved: Saved,
    sched: Scheduler,
    emit: F,
}

fn run(config: Config, rx: Receiver<Command>, emit: impl Fn(Event)) {
    let saved = Saved::load(&config.dir);
    let mut sched = Scheduler::new(Instant::now());
    sched.delay(Instant::now() + config.first);
    let mut w = Worker {
        config,
        saved,
        sched,
        emit,
    };
    let mut settle_at = w.settle();
    (w.emit)(Event::Saved(w.saved.clone()));
    w.status();
    loop {
        let now = Instant::now();
        let mut timeout = w
            .sched
            .wait(now, w.saved.mode)
            .unwrap_or(Duration::from_secs(3600));
        if let Some(at) = settle_at {
            timeout = timeout.min(at.saturating_duration_since(now));
        }
        match rx.recv_timeout(timeout) {
            Ok(Command::Check) => w.check(true),
            Ok(Command::Download) => {
                if let Some(offer) = w.sched.begin_download() {
                    w.status();
                    w.download(offer);
                }
            }
            Ok(Command::SetMode(mode)) => {
                w.saved.mode = mode;
                w.save();
                // Switching to Automatic fetches what was only announced.
                if mode == Mode::Automatic
                    && let Some(offer) = w.sched.begin_download()
                {
                    w.status();
                    w.download(offer);
                }
            }
            Ok(Command::SetPrereleases(on)) => {
                w.saved.prereleases = on;
                w.save();
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if settle_at.is_some_and(|at| Instant::now() >= at) {
                    settle_at = w.settle();
                }
                if w.sched.due(Instant::now(), w.saved.mode) {
                    w.check(false);
                }
            }
        }
    }
}

impl<F: Fn(Event)> Worker<F> {
    fn status(&self) {
        (self.emit)(Event::Status(self.sched.status().clone()));
    }

    fn save(&self) {
        let _ = self.saved.save(&self.config.dir);
        (self.emit)(Event::Saved(self.saved.clone()));
    }

    /// Judge the last install. Returns when to try again if it is too soon.
    fn settle(&mut self) -> Option<Instant> {
        let outcome = self.saved.settle(&self.config.current, unix_now());
        match &outcome {
            Outcome::Nothing => return None,
            Outcome::TooSoon => {
                let wait = self.saved.pending.as_ref().map_or(0, |(_, at)| {
                    (at + crate::state::SETTLE_SECS).saturating_sub(unix_now())
                });
                return Some(Instant::now() + Duration::from_secs(wait.max(1)));
            }
            Outcome::Installed(_) => clean(&self.config.dir, None),
            Outcome::Failed(_) => {}
        }
        let _ = self.saved.save(&self.config.dir);
        (self.emit)(Event::Settled(outcome));
        None
    }

    fn check(&mut self, manual: bool) {
        if !self.sched.begin_check(manual) {
            return;
        }
        self.status();
        let c = &self.config;
        let result = check(
            &c.client,
            &c.feed,
            &c.current,
            self.saved.prereleases,
            &c.package,
            &c.key,
        );
        match result {
            Ok(offer) => {
                let next = self.sched.found(offer, self.saved.mode, Instant::now());
                self.status();
                if let Next::Download(offer) = next {
                    self.download(offer);
                }
            }
            Err(e) => {
                self.sched.failed(e.to_string(), Instant::now());
                self.status();
            }
        }
    }

    fn download(&mut self, offer: Offer) {
        let dir = self.config.dir.clone();
        let mut last = (Instant::now(), 0u64);
        let result = {
            let sched = &mut self.sched;
            let emit = &self.emit;
            self.config
                .client
                .download(&offer.installer, &dir, &mut |got, total| {
                    // About every percent or quarter second.
                    let step = (total / 100).max(1);
                    if got == total
                        || got >= last.1 + step && last.0.elapsed() >= Duration::from_millis(250)
                    {
                        last = (Instant::now(), got);
                        sched.progress(got);
                        emit(Event::Status(sched.status().clone()));
                    }
                })
        };
        match result {
            Ok(path) => {
                clean(&dir, Some(&path));
                self.sched.downloaded(path);
            }
            Err(e) => self.sched.failed(e.to_string(), Instant::now()),
        }
        self.status();
        debug_assert!(!matches!(self.sched.phase(), Phase::Downloading { .. }));
    }
}
