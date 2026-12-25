//! Updates in the app: Settings, About, the card in the chat list, the
//! tray item and the install as Sup quits. The work happens on
//! [`sup_update::worker`]'s thread; this module mirrors its state on the
//! UI thread.
//!
//! Nothing runs at startup. A timer starts the worker a few seconds in,
//! and the worker waits two minutes before its first check. Screenshots,
//! measurements and tests start no worker. A build without a release key
//! makes no update requests at all.
//!
//! Restart saves state through the usual quit path and starts the
//! installer with `/RELAUNCH`. Quitting with an update ready installs it
//! without relaunching. Closing the window to the tray is not quitting.
//!
//! On a Mac there is no installer. Sup replaces its own app as it quits,
//! after the same checks. See [`sup_update::replace`].

use crate::{App, Updater};
use slint::{ComponentHandle, Timer};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    time::Duration,
};
use sup_update::{
    install,
    schedule::{Offer, Phase, Status},
    state::{Mode, Outcome, Saved},
    worker::{self, Command, Event},
};

/// When the worker starts. Its first check waits [`sup_update::schedule::FIRST`].
const WORKER_DELAY: Duration = Duration::from_secs(5);

type Spawn = Box<dyn FnOnce() -> Sender<Command>>;

#[derive(Default)]
struct Ui {
    app: Option<slint::Weak<App>>,
    tx: Option<Sender<Command>>,
    spawn: Option<Spawn>,
    configured: bool,
    /// Why this copy cannot update itself, as a sentence. Only on a Mac.
    blocked: Option<&'static str>,
    status: Status,
    saved: Saved,
    /// Restart was clicked: install, then start Sup again.
    restart: bool,
    /// The card the user hid, by kind and version, for this run.
    hidden: Option<String>,
    /// A version whose install failed at the last quit.
    failed: Option<String>,
    /// The mode flag Sup runs with, such as `--mock`, for the relaunch.
    mode_flag: String,
    dir: PathBuf,
    /// Commands sent, for tests.
    #[cfg(test)]
    sent: Vec<Command>,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::default();
}

fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The folder for downloads and `update.txt`.
pub fn dir() -> PathBuf {
    sup_platform::data_dir().join("updates")
}

/// Wire the Updater global. Tests call this through `bind`; it starts
/// nothing.
pub fn bind(app: &App) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        u.app = Some(app.as_weak());
        if u.dir.as_os_str().is_empty() {
            u.dir = dir();
        }
    });
    app.global::<Updater>()
        .on_act(|action, value| act(&action, &value));
    render();
}

/// Start updates for a real run. `mode_flag` is `--live`, `--mock` or
/// empty. Does no disk or network work now.
pub fn start(resident: bool, mode_flag: &str) {
    let blocked = blocked();
    let key = sup_update::key::release_key().filter(|_| blocked.is_none());
    let feed = std::env::var("SUP_UPDATE_FEED").unwrap_or_else(|_| sup_update::FEED.into());
    UI.with(|u| {
        let mut u = u.borrow_mut();
        u.mode_flag = mode_flag.into();
        u.configured = resident && key.is_some();
        u.blocked = blocked;
        let Some(key) = key.filter(|_| resident) else {
            return;
        };
        let dir = u.dir.clone();
        u.spawn = Some(Box::new(move || {
            let config = worker::Config {
                feed,
                current: sup_update::version::parse(current())
                    .unwrap_or_else(|| sup_update::version::Version::new(0, 0, 0)),
                package: sup_update::package(cfg!(feature = "live")),
                dir,
                key,
                client: sup_update::fetch::Client::new(current()),
                first: sup_update::schedule::FIRST.saturating_sub(WORKER_DELAY),
            };
            worker::spawn(config, |event| {
                let _ = slint::invoke_from_event_loop(move || apply(event));
            })
        }));
    });
    render();
    if key.is_some() && resident {
        Timer::single_shot(WORKER_DELAY, ensure_worker);
    }
}

/// Why this copy of Sup cannot replace itself, on a Mac.
#[cfg(target_os = "macos")]
fn blocked() -> Option<&'static str> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| sup_update::replace::blocked(&exe))
}

#[cfg(not(target_os = "macos"))]
fn blocked() -> Option<&'static str> {
    None
}

fn ensure_worker() {
    let spawn = UI.with(|u| {
        let mut u = u.borrow_mut();
        if u.tx.is_some() { None } else { u.spawn.take() }
    });
    if let Some(spawn) = spawn {
        let tx = spawn();
        UI.with(|u| u.borrow_mut().tx = Some(tx));
    }
}

fn send(cmd: Command) {
    ensure_worker();
    UI.with(|u| {
        #[cfg(test)]
        u.borrow_mut().sent.push(cmd.clone());
        if let Some(tx) = &u.borrow().tx {
            let _ = tx.send(cmd);
        }
    });
}

/// A worker event, on the UI thread.
pub fn apply(event: Event) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        match event {
            Event::Saved(saved) => u.saved = saved,
            Event::Status(status) => u.status = status,
            Event::Settled(Outcome::Failed(v)) => u.failed = Some(v),
            Event::Settled(Outcome::Installed(_)) => installed(),
            Event::Settled(_) => {}
        }
    });
    render();
    crate::background::refresh_tray();
}

/// Sup now runs the version the last update brought.
fn installed() {
    #[cfg(all(target_os = "macos", not(test)))]
    let _ = std::thread::Builder::new()
        .name("sup-old-keys".into())
        .spawn(sup_platform::mac::keys::forget_older);
}

/// A control in Settings or on the card.
pub fn act(action: &str, value: &str) {
    let configured = UI.with(|u| u.borrow().configured);
    match action {
        "check" if configured => send(Command::Check),
        "download" if configured => send(Command::Download),
        "restart" => restart(),
        "notes" => {
            let url = UI.with(|u| notes_url(&u.borrow()));
            if let Some(url) = url {
                let _ = crate::media::open_url(&url);
            }
        }
        // A Mac app that cannot replace itself links to the releases page.
        "latest" => {
            let url = format!("https://github.com/{}/releases/latest", sup_update::REPO);
            let _ = crate::media::open_url(&url);
        }
        "dismiss" => {
            UI.with(|u| {
                let mut u = u.borrow_mut();
                if card(&u).0 == "failed" {
                    u.failed = None;
                } else {
                    u.hidden = Some(card_key(&u));
                }
            });
            render();
        }
        "mode" if configured => {
            let mode = Mode::from_index(value.parse().unwrap_or(0));
            UI.with(|u| u.borrow_mut().saved.mode = mode);
            send(Command::SetMode(mode));
            render();
        }
        "prereleases" if configured => {
            let on = value == "on";
            UI.with(|u| u.borrow_mut().saved.prereleases = on);
            send(Command::SetPrereleases(on));
            render();
        }
        _ => {}
    }
}

/// Restart to update: quit through the usual path, which saves drafts,
/// tabs and the window, then [`finish`] starts the installer.
pub fn restart() {
    let ready = UI.with(|u| {
        let mut u = u.borrow_mut();
        let ready = matches!(u.status.phase, Phase::Ready { .. });
        u.restart = ready;
        ready
    });
    if ready {
        #[cfg(not(test))]
        let _ = slint::quit_event_loop();
    }
}

/// The version a ready update brings, for the tray.
pub fn ready_version() -> Option<String> {
    UI.with(|u| match &u.borrow().status.phase {
        Phase::Ready { offer, .. } => Some(offer.version.clone()),
        _ => None,
    })
}

/// What Sup runs at exit, after it saved everything: the installer and
/// its arguments, or `None` when nothing should install.
pub fn exit_plan() -> Option<(PathBuf, Vec<String>)> {
    UI.with(|u| {
        let u = u.borrow();
        let Phase::Ready { offer, path } = &u.status.phase else {
            return None;
        };
        if !(u.restart || u.saved.may_install_on_quit(&offer.version)) {
            return None;
        }
        let relaunch = u.restart.then(|| install::relaunch_mode(&u.mode_flag));
        Some((
            path.clone(),
            install::arguments(&u.dir.join(install::LOG), relaunch),
        ))
    })
}

/// Call after the event loop ends and state is saved. Starts a ready
/// update's installer, if quitting or Restart should install it. The
/// installer is checked against the manifest once more first.
pub fn finish() {
    let Some((path, args)) = exit_plan() else {
        return;
    };
    let (offer, dir, mut saved) = UI.with(|u| {
        let u = u.borrow();
        (
            u.status.phase.offer().cloned(),
            u.dir.clone(),
            u.saved.clone(),
        )
    });
    let Some(offer) = offer else { return };
    if sup_update::fetch::verify_file(&path, &offer.installer).is_err() {
        log::warn!("The downloaded update no longer matches its release. Skipping the install.");
        #[cfg(target_os = "macos")]
        reopen();
        return;
    }
    saved.pending = Some((offer.version.clone(), unix_now()));
    saved.reason = None;
    let _ = saved.save(&dir);
    run_install(&path, &args, &offer.version, &dir, saved);
}

/// Start the installer. It outlives Sup.
#[cfg(not(target_os = "macos"))]
fn run_install(path: &Path, args: &[String], version: &str, dir: &Path, mut saved: Saved) {
    // Bridges that assistants started hold the executable open.
    sup_platform::ipc::signal(&sup_mcp::wire::exit_event());
    match install::launch(path, args) {
        Ok(()) => log::info!("Started the installer for Sup {version}"),
        Err(e) => {
            log::warn!("Could not start the update installer: {}", e.kind());
            saved.pending = None;
            let _ = saved.save(dir);
        }
    }
}

/// Replace Sup.app now. Bridges that assistants started keep the old
/// version, which stays in memory until they end.
#[cfg(target_os = "macos")]
fn run_install(path: &Path, _args: &[String], version: &str, dir: &Path, mut saved: Saved) {
    match replace(path, dir, version) {
        Ok(()) => log::info!("Sup {version} is in place"),
        Err(why) => {
            log::warn!("Sup {version} did not install: {why}");
            saved.refused(version, &why);
            let _ = saved.save(dir);
        }
    }
    reopen();
}

/// The flag that makes a new version answer instead of opening. The old one
/// runs it before it lets it take its place, so every later version must
/// keep it.
#[cfg(target_os = "macos")]
const TRIAL: &str = "--update-trial";

/// Run by the version this one replaces: store the database key it passes,
/// if any, and answer with the version. `None` for a normal start.
#[cfg(target_os = "macos")]
pub fn answer_trial() -> Option<std::io::Result<()>> {
    use std::io::{Read, Write};
    if std::env::args().nth(1)? != TRIAL {
        return None;
    }
    let mut key = String::new();
    let _ = std::io::stdin().take(256).read_to_string(&mut key);
    if !key.is_empty() {
        // Without its own copy, the next start asks for the login password.
        let _ = sup_platform::mac::keys::adopt(key.trim());
    }
    Some(writeln!(std::io::stdout(), "{}", trial_answer(current())))
}

#[cfg(target_os = "macos")]
fn trial_answer(version: &str) -> String {
    format!("Sup {version}")
}

/// Put the downloaded app in place of this one. The old version keeps
/// running from memory until it exits.
#[cfg(target_os = "macos")]
fn replace(package: &Path, dir: &Path, version: &str) -> Result<(), String> {
    use sup_update::replace;
    let app = std::env::current_exe()
        .ok()
        .and_then(|exe| replace::bundle(&exe))
        .ok_or("Only Sup.app updates itself.")?;
    replace::replace(package, &app, dir, version, |new| {
        let key = sup_platform::mac::keys::handover().unwrap_or_default();
        replace::trial(new, TRIAL, &key, &trial_answer(version))
    })
}

/// After Restart, open Sup again once this process is gone: the new version,
/// or this one if the update did not install.
#[cfg(target_os = "macos")]
fn reopen() {
    let (restart, flag) = UI.with(|u| {
        let u = u.borrow();
        (u.restart, u.mode_flag.clone())
    });
    let app = std::env::current_exe()
        .ok()
        .and_then(|exe| sup_update::replace::bundle(&exe));
    let Some(app) = app.filter(|_| restart) else {
        return;
    };
    let keep = ["SUP_DATA_DIR", "SUP_KEYCHAIN", "SUP_UPDATE_FEED"];
    if let Err(e) = sup_update::replace::reopen(&app, &flag, &keep) {
        log::warn!("Could not open Sup again: {}", e.kind());
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn notes_url(u: &Ui) -> Option<String> {
    if let Some(o) = u.status.phase.offer() {
        return Some(o.notes.clone()).filter(|n| !n.is_empty());
    }
    u.failed
        .as_ref()
        .map(|v| format!("https://github.com/{}/releases/tag/v{v}", sup_update::REPO))
}

/// The card's kind and offer.
fn card(u: &Ui) -> (&'static str, Option<&Offer>) {
    if !u.configured {
        return ("", None);
    }
    match &u.status.phase {
        Phase::Ready { offer, .. } => ("ready", Some(offer)),
        Phase::Manual(offer) => ("manual", Some(offer)),
        // Automatic downloads on its own; a card waits until it is ready.
        Phase::Available(offer) if u.saved.mode != Mode::Automatic => ("available", Some(offer)),
        _ if u.failed.is_some() => ("failed", None),
        _ => ("", None),
    }
}

fn card_key(u: &Ui) -> String {
    let (kind, offer) = card(u);
    format!("{kind} {}", offer.map_or("", |o| o.version.as_str()))
}

/// The status line in Settings, About.
fn status_text(u: &Ui) -> String {
    if let Some(why) = u.blocked {
        return why.into();
    }
    if !u.configured {
        return "Updates are not set up in this build.".into();
    }
    let s = &u.status;
    let line = match &s.phase {
        Phase::Idle if s.error.is_some() => String::new(),
        Phase::Idle if s.checked => format!("Sup {} is up to date.", current()),
        Phase::Idle if u.saved.mode == Mode::Off => {
            "Sup checks for updates only when you ask.".into()
        }
        Phase::Idle => "Sup checks for updates in the background.".into(),
        Phase::Checking { .. } => "Checking for updates".into(),
        Phase::Available(o) => format!("Sup {} is available.", o.version),
        Phase::Downloading { offer, got } => {
            let pct = (got * 100)
                .checked_div(offer.installer.size)
                .unwrap_or(0)
                .min(100);
            format!("Downloading Sup {} · {pct}%", offer.version)
        }
        Phase::Ready { offer, .. } => {
            format!("Sup {} is ready. Restart to update.", offer.version)
        }
        Phase::Manual(o) => format!(
            "Sup {} needs a manual install. This version is too old to update itself.",
            o.version
        ),
        Phase::Installing { offer } => format!("Installing Sup {}", offer.version),
    };
    match (&s.error, line.is_empty()) {
        (Some(e), true) => format!("{e}. Sup tries again later."),
        (Some(e), false) => format!("{line} {e}."),
        (None, _) => line,
    }
}

fn phase_name(p: &Phase) -> &'static str {
    match p {
        Phase::Idle => "idle",
        Phase::Checking { .. } => "checking",
        Phase::Available(_) => "available",
        Phase::Downloading { .. } => "downloading",
        Phase::Ready { .. } => "ready",
        Phase::Manual(_) => "manual",
        Phase::Installing { .. } => "installing",
    }
}

fn render() {
    UI.with(|u| {
        let u = u.borrow();
        let Some(app) = u.app.as_ref().and_then(|w| w.upgrade()) else {
            return;
        };
        let g = app.global::<Updater>();
        g.set_configured(u.configured);
        g.set_mode(u.saved.mode.index());
        g.set_prereleases(u.saved.prereleases);
        g.set_phase(phase_name(&u.status.phase).into());
        g.set_status(status_text(&u).into());
        g.set_has_notes(notes_url(&u).is_some());
        let (kind, offer) = card(&u);
        let shown = if u.hidden.as_deref() == Some(card_key(&u).as_str()) {
            ""
        } else {
            kind
        };
        let v = offer.map_or_else(
            || u.failed.clone().unwrap_or_default(),
            |o| o.version.clone(),
        );
        let (title, note) = match shown {
            "ready" => (
                format!("Sup {v} is ready"),
                "Restart to update, or Sup updates when you quit. Your chats and drafts stay."
                    .into(),
            ),
            "available" => (
                format!("Sup {v} is available"),
                "Download it now and restart when it suits you.".into(),
            ),
            "manual" => (
                format!("Sup {v} needs a manual install"),
                "This version is too old to update itself.".into(),
            ),
            "failed" => (
                format!("Sup {v} did not install"),
                match &u.saved.reason {
                    Some(why) => format!("You still have {}. {why}", current()),
                    None => format!("You still have {}. Sup tries again later.", current()),
                },
            ),
            _ => (String::new(), String::new()),
        };
        g.set_card(shown.into());
        g.set_card_title(title.into());
        g.set_card_note(note.into());
    });
}

/// Point the updater at a test folder and pretend a key is built in.
#[cfg(test)]
pub fn test_setup(app: &App, dir: &Path, mode_flag: &str) {
    UI.with(|u| {
        *u.borrow_mut() = Ui {
            dir: dir.to_path_buf(),
            configured: true,
            mode_flag: mode_flag.into(),
            ..Default::default()
        }
    });
    bind(app);
}

/// Commands sent since the last call, for tests.
#[cfg(test)]
pub fn test_sent() -> Vec<Command> {
    UI.with(|u| std::mem::take(&mut u.borrow_mut().sent))
}

/// Whether Restart was clicked, for tests.
#[cfg(test)]
pub fn test_restart() -> bool {
    UI.with(|u| u.borrow().restart)
}
