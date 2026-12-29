//! Sup in the background: the tray, notifications, privacy mode, the app
//! lock and their settings. Platform calls sit behind [`System`] and
//! [`Toaster`], so tests drive this code with a fake clock.
//!
//! Engine updates arrive through [`observe`] after the inbox applied them.
//! Tray, toast and Windows Hello events come from other threads or window
//! procedures, so they are queued onto the event loop first.

use crate::{
    App, Locker, Prefs,
    inbox::Inbox,
    lock::{self, Attempt, Lock},
    notify::{self, Incoming, Moment, Notice, Notifications, Reveal},
    privacy,
    settings::{self, LOCK_STEPS, Level, Preview, Settings},
};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use sup_engine::Update;
use sup_platform::{
    toast::Activation,
    tray::{MenuItem, Tray, TrayEvent},
};
use sup_store::StoredMessage;

/// Shows and withdraws notifications.
pub trait Toaster {
    fn show(&self, notice: &Notice);
    fn remove(&self, tag: &str);
    fn clear(&self);
}

/// Clock, idle time, startup and Windows Hello.
pub trait System {
    /// Unix milliseconds.
    fn now_ms(&self) -> i64;
    /// Minutes after local midnight.
    fn minute(&self) -> u16;
    /// Time since the last keyboard or mouse input.
    fn idle(&self) -> Duration;
    fn autostart(&self) -> bool;
    /// Calls `done` on the UI thread with whether Sup opens at login. macOS
    /// takes about 100 ms to answer, so this must not hold up the window.
    fn check_autostart(&self, done: Box<dyn FnOnce(bool) + Send>);
    /// Returns false when Windows refused the change.
    fn set_autostart(&self, on: bool) -> bool;
    /// Calls `done` on the UI thread with Windows Hello's availability.
    fn check_hello(&self, done: Box<dyn FnOnce(bool) + Send>);
    /// Calls `done` on the UI thread with the verification result.
    fn verify_hello(&self, app: &App, done: Box<dyn FnOnce(bool) + Send>);
    /// Show `count` unread chats on the taskbar button. Zero clears it.
    fn set_badge(&self, _app: &App, _count: usize) {}
}

const OPEN: u32 = 1;
const PRIVACY: u32 = 2;
const LOCK: u32 = 3;
const QUIT: u32 = 4;
const DND: u32 = 5;
const UPDATE: u32 = 6;
/// Do not disturb steps: hours, then until 08:00, then until turned off.
const DND_HOURS: [i64; 3] = [1, 3, 8];
const DND_STEPS: usize = DND_HOURS.len() + 2;
/// Where "until morning" ends, in minutes after midnight.
const MORNING: i64 = 8 * 60;
/// How often the idle lock checks the time since the last input.
const IDLE_CHECK: Duration = Duration::from_secs(15);
const HINT: &str = "tray-hint";

/// What the background needs from an engine update.
pub enum Seen {
    Message(Box<StoredMessage>),
    State(Vec<(String, String)>),
    /// Chats whose notifications go: nothing unread, perhaps read on the
    /// phone, or cleared or removed from the archive.
    Read(Vec<String>),
    /// A message was deleted or expired. Its notification goes too.
    Gone {
        chat: String,
        id: i64,
    },
    /// The connection came up. Messages sent before now are catch-up.
    Connected,
    /// The user deleted this account's history. Every notification goes.
    Erased,
}

impl Seen {
    pub fn of(update: &Update) -> Option<Self> {
        match update {
            Update::Message(m) if !m.from_me => Some(Self::Message(Box::new(m.clone()))),
            Update::State(values) => Some(Self::State(values.clone())),
            Update::Changed(m) if m.deleted => Some(Self::Gone {
                chat: m.chat.clone(),
                id: m.id,
            }),
            Update::Removed { chat, id, .. } => Some(Self::Gone {
                chat: chat.clone(),
                id: *id,
            }),
            Update::Status(sup_engine::Status::Online { .. }) => Some(Self::Connected),
            Update::Cleared { chat } | Update::ChatRemoved { chat } => {
                Some(Self::Read(vec![chat.clone()]))
            }
            Update::Erased => Some(Self::Erased),
            Update::Chats(list) => Some(Self::Read(
                list.iter()
                    .filter(|c| c.unread == 0)
                    .map(|c| c.jid.clone())
                    .collect(),
            )),
            _ => None,
        }
    }
}

pub struct Background {
    app: slint::Weak<App>,
    inbox: Rc<RefCell<Inbox>>,
    system: Box<dyn System>,
    toaster: Option<Box<dyn Toaster>>,
    tray: RefCell<Option<Tray>>,
    settings: RefCell<Settings>,
    notes: RefCell<Notifications>,
    lock: RefCell<Lock>,
    visible: Cell<bool>,
    hello_available: Cell<bool>,
    /// Whether Sup opens at login, as last read.
    autostart: Cell<bool>,
    /// Counts the reads above, so a slow one cannot undo a newer one.
    autostart_reads: Cell<u64>,
    /// A chat a notification asked for while locked.
    open_after_unlock: RefCell<Option<String>>,
    /// When the connection last came up, in Unix milliseconds.
    connected_at: Cell<i64>,
    /// The Do not disturb step the user picked. Unknown after a restart,
    /// since only the end is saved.
    dnd_step: Cell<Option<usize>>,
    /// The chat in the notification settings dialog.
    chat: RefCell<String>,
    /// The unread count on the taskbar button.
    badge: Cell<usize>,
    due: Timer,
    idle: Timer,
    /// The saved settings arrived from the archive.
    loaded: Cell<bool>,
}

thread_local! {
    static BG: RefCell<Option<Rc<Background>>> = const { RefCell::new(None) };
}

fn with(f: impl FnOnce(&Rc<Background>)) {
    if let Some(bg) = BG.with(|b| b.borrow().clone()) {
        f(&bg);
    }
}

/// Queue `f` onto the event loop, for callers on other threads or inside
/// window procedures.
fn later(f: impl FnOnce(&Rc<Background>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with(f));
}

/// An engine update was applied.
pub fn observe(seen: Option<Seen>) {
    if let Some(seen) = seen {
        with(|bg| bg.observe(seen));
    }
}

/// The user opened `jid`.
pub fn opened(jid: &str) {
    with(|bg| bg.opened(jid));
}

/// The window gained focus.
pub fn focused() {
    with(|bg| {
        if let Ok(jid) = bg.inbox.try_borrow().map(|i| i.shown_jid()) {
            bg.opened(&jid);
        }
        // The backlog summary has done its job once Sup is in front.
        if !bg.locked()
            && bg.notes.borrow_mut().read_catchup()
            && let Some(t) = &bg.toaster
        {
            t.remove(notify::CATCHUP);
        }
        // The user may be back from System Settings.
        #[cfg(target_os = "macos")]
        {
            bg.check_autostart();
            bg.sync_ui();
        }
    });
}

/// Fill in the notification settings dialog for a chat. `muted` says the
/// chat is muted, here or on the phone.
pub fn chat_notify(app: &App, jid: &str, name: &str, group: bool, muted: bool) {
    with(|bg| {
        *bg.chat.borrow_mut() = jid.into();
        let p = app.global::<Prefs>();
        p.set_chat_name(name.into());
        p.set_chat_group(group);
        p.set_chat_muted_phone(muted);
        bg.sync_chat();
    });
}

/// Do something an assistant asked for, on the UI thread.
pub fn assistant(action: sup_mcp::Ui) -> Result<serde_json::Value, String> {
    let mut out = Err("The Sup window is not ready".into());
    with(|bg| out = bg.assist(action));
    out
}

/// Screenshot stages that need the mock chats, run after `SUP_STAGE_DELAY`.
pub fn stage_late(name: &str) {
    with(|bg| bg.stage_late(name));
}

/// The step of Do not disturb that `until` matches best.
fn dnd_label(s: &Settings, now: i64, minute: u16) -> String {
    match s.dnd_until {
        -1 => "Until turned off".into(),
        until if until > now => {
            let left = (until - now + 59_999) / 60_000;
            format!(
                "Until {}",
                settings::clock(((minute as i64 + left) % (24 * 60)) as u16)
            )
        }
        _ => "Off".into(),
    }
}

/// When Do not disturb step `step` ends, from `now` at `minute` past
/// midnight.
fn dnd_until(step: usize, now: i64, minute: u16) -> i64 {
    let start = now - now.rem_euclid(60_000);
    match step {
        i if i < DND_HOURS.len() => now + DND_HOURS[i] * 3_600_000,
        i if i == DND_HOURS.len() => {
            let mut left = (MORNING - minute as i64).rem_euclid(24 * 60);
            if left == 0 {
                left = 24 * 60;
            }
            start + left * 60_000
        }
        _ => -1,
    }
}

/// Rebuild the tray menu, such as when an update becomes ready.
pub fn refresh_tray() {
    with(|bg| bg.refresh_tray());
}

/// Finish starting on macOS, once the event loop runs: answer the Dock and
/// a logout, and stay hidden when macOS opened Sup at login. Returns
/// whether to show the window.
#[cfg(target_os = "macos")]
pub fn launched() -> bool {
    let show = !sup_platform::startup::opened_at_login();
    with(|bg| {
        if let Some(tray) = &*bg.tray.borrow() {
            tray.handle_app_events();
        }
        if !show {
            bg.visible.set(false);
            crate::idle::in_tray(true);
        }
    });
    show
}

/// Bring the window back, for a menu entry chosen while it is closed.
#[cfg(target_os = "macos")]
pub fn show() {
    with(|bg| bg.show_window());
}

/// Quit Sup from the app menu.
#[cfg(target_os = "macos")]
pub fn quit() {
    with(|bg| bg.quit());
}

/// Remove the tray icon and toasts. Call after the event loop ends.
pub fn stop() {
    if let Some(bg) = BG.with(|b| b.borrow_mut().take()) {
        bg.tray.borrow_mut().take();
        if let Some(t) = &bg.toaster {
            t.clear();
        }
    }
}

/// Start the real thing: Windows toasts, the tray and the registry.
/// `background` is false for screenshots and measurements, which get no
/// tray or toasts. `instance` names the hidden tray window.
pub fn start(
    app: &App,
    inbox: Rc<RefCell<Inbox>>,
    background: bool,
    instance: &str,
    mode: &str,
    hidden: bool,
) -> Rc<Background> {
    let mut args: Vec<String> = vec![];
    if !mode.is_empty() {
        args.push(mode.into());
    }
    args.push("--tray".into());
    let toaster: Option<Box<dyn Toaster>> = if background {
        sup_platform::toast::Notifier::start("Sup.Desktop", "Sup", ICON_PNG, |a| {
            later(move |bg| bg.activated(a))
        })
        .ok()
        .map(|n| Box::new(WindowsToasts(n)) as Box<dyn Toaster>)
    } else {
        None
    };
    let bg = install(app, inbox, Box::new(Desktop { args }), toaster, !hidden);
    if background {
        let tray = Tray::new(instance, "Sup", ICON_PNG, true, |event| {
            later(move |bg| bg.tray_event(event))
        });
        *bg.tray.borrow_mut() = tray.ok();
        app.global::<Prefs>().set_tray(bg.tray.borrow().is_some());
        bg.refresh_tray();
    }
    if let Ok(stage) = std::env::var("SUP_STAGE") {
        for part in stage.split('+') {
            bg.stage(part);
        }
    }
    bg
}

/// Wire the background to `app`. Tests call this with fakes.
pub fn install(
    app: &App,
    inbox: Rc<RefCell<Inbox>>,
    system: Box<dyn System>,
    toaster: Option<Box<dyn Toaster>>,
    visible: bool,
) -> Rc<Background> {
    let bg = Rc::new(Background {
        app: app.as_weak(),
        inbox,
        system,
        toaster,
        tray: RefCell::new(None),
        settings: RefCell::new(Settings::default()),
        notes: RefCell::new(Notifications::default()),
        lock: RefCell::new(Lock::default()),
        visible: Cell::new(visible),
        hello_available: Cell::new(false),
        autostart: Cell::new(false),
        autostart_reads: Cell::new(0),
        open_after_unlock: RefCell::new(None),
        connected_at: Cell::new(0),
        dnd_step: Cell::new(None),
        chat: RefCell::new(String::new()),
        badge: Cell::new(0),
        due: Timer::default(),
        idle: Timer::default(),
        loaded: Cell::new(false),
    });
    BG.with(|b| *b.borrow_mut() = Some(bg.clone()));
    let prefs = app.global::<Prefs>();
    prefs.set_data_folder(sup_platform::data_dir().display().to_string().into());
    prefs.on_set(|key, value| with(|bg| bg.set(&key, &value)));
    prefs.on_set_passcode(|a, b| with(|bg| bg.set_passcode(&a, &b)));
    prefs.on_change_passcode(|now, a, b| with(|bg| bg.change_passcode(&now, &a, &b)));
    prefs.set_dnd_options(texts(dnd_options()));
    prefs.set_lock_options(texts(LOCK_STEPS.iter().map(|&m| lock_text(m)).collect()));
    prefs.set_clocks(texts(
        (0..CLOCKS)
            .map(|i| settings::clock(i as u16 * 30))
            .collect(),
    ));
    let locker = app.global::<Locker>();
    locker.on_unlock(|code| with(|bg| bg.unlock(&code)));
    locker.on_hello_unlock(|| with(|bg| bg.hello_unlock()));
    app.window().on_close_requested(|| {
        let mut response = CloseRequestResponse::HideWindow;
        with(|bg| response = bg.close_requested());
        response
    });
    bg.system.check_hello(Box::new(|ok| {
        with(|bg| {
            bg.hello_available.set(ok);
            bg.sync_ui();
        })
    }));
    bg.check_autostart();
    bg.sync_ui();
    bg
}

fn on(value: &str) -> bool {
    value == "on"
}

/// The index in "=3", a choice from a menu with `n` entries.
fn picked(value: &str, n: usize) -> usize {
    value
        .strip_prefix('=')
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(n - 1)
}

/// The half hours of a day.
const CLOCKS: usize = 48;

/// The pause menu: off, then every step of Do not disturb.
fn dnd_options() -> Vec<String> {
    let mut out = vec!["Off".to_string()];
    out.extend(DND_HOURS.iter().map(|h| match h {
        1 => "For 1 hour".into(),
        h => format!("For {h} hours"),
    }));
    out.push(format!("Until {}", settings::clock(MORNING as u16)));
    out.push("Until turned off".into());
    out
}

fn texts(items: Vec<String>) -> slint::ModelRc<slint::SharedString> {
    let items: Vec<slint::SharedString> = items.into_iter().map(Into::into).collect();
    slint::ModelRc::new(slint::VecModel::from(items))
}

/// Set a clock time from a menu, or move it 30 minutes forward or back.
fn step_clock(minute: u16, value: &str) -> u16 {
    if value.starts_with('=') {
        return picked(value, CLOCKS) as u16 * 30;
    }
    let day = 24 * 60;
    let next = if value == "+" {
        minute as i32 + 30
    } else {
        minute as i32 - 30
    };
    next.rem_euclid(day) as u16
}

fn lock_text(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        60 => "1 hour".into(),
        m if m % 60 == 0 => format!("{} hours", m / 60),
        m => format!("{m} min"),
    }
}

impl Background {
    fn app(&self) -> Option<App> {
        self.app.upgrade()
    }

    fn locked(&self) -> bool {
        self.lock.borrow().locked
    }

    fn moment(&self) -> Moment {
        let locked = self.locked();
        let s = self.settings.borrow();
        let (current, can_send) = self
            .inbox
            .try_borrow()
            .map(|i| (i.shown_jid(), i.can_send()))
            .unwrap_or_default();
        let focused = self.visible.get() && self.app().is_some_and(|a| a.get_window_active());
        Moment {
            now: self.system.now_ms(),
            minute: self.system.minute(),
            reading: (focused && !locked && !current.is_empty()).then_some(current),
            reveal: match (locked, s.preview, s.privacy) {
                (true, ..) | (_, Preview::Nothing, _) => Reveal::Hidden,
                (_, Preview::Sender, _) | (_, _, true) => Reveal::Private,
                _ => Reveal::Full,
            },
            can_reply: can_send && !locked,
            connected_at: self.connected_at.get(),
        }
    }

    fn show(&self, notices: Vec<Notice>) {
        if let Some(t) = &self.toaster {
            for n in &notices {
                t.show(n);
            }
        }
    }

    fn withdraw(&self, jid: &str) {
        let tag = self.notes.borrow_mut().read(jid);
        if let (Some(tag), Some(t)) = (tag, &self.toaster) {
            t.remove(&tag);
        }
    }

    fn schedule(&self, now: i64) {
        match self.notes.borrow().due() {
            Some(due) => self.due.start(
                TimerMode::SingleShot,
                Duration::from_millis((due - now).max(20) as u64),
                || with(|bg| bg.tick()),
            ),
            None => self.due.stop(),
        }
    }

    /// Flush coalesced notifications whose wait is over.
    pub fn tick(&self) {
        let at = self.moment();
        let out = self.notes.borrow_mut().tick(&at);
        self.show(out);
        self.schedule(at.now);
    }

    pub fn observe(&self, seen: Seen) {
        match seen {
            Seen::State(values) => {
                *self.settings.borrow_mut() = Settings::load(&values);
                self.apply_settings();
                // A saved passcode means Sup starts locked.
                self.lock_now();
                crate::mcp::restore(&values);
                self.sync_mcp();
                self.loaded.set(true);
            }
            Seen::Message(m) => {
                let (name, group) = self
                    .inbox
                    .try_borrow()
                    .ok()
                    .and_then(|i| i.chat_title(&m.chat))
                    .unwrap_or_else(|| (m.chat.clone(), sup_protocol::is_group(&m.chat)));
                let sender = if m.sender_name.is_empty() {
                    m.sender.clone()
                } else {
                    m.sender_name.clone()
                };
                let text = crate::history::plain(&notify_text(&m));
                // A call answered or declined on another device is history,
                // not news.
                if let Some(sup_core::Rich::Call(c)) = &m.extra.rich
                    && !c.missed(m.from_me)
                {
                    self.refresh_badge();
                    return;
                }
                let mentions_me = self
                    .inbox
                    .try_borrow()
                    .is_ok_and(|i| i.mentions_me(&m.chat, &m.text, m.quote.as_deref()));
                let incoming = Incoming {
                    chat: m.chat.clone(),
                    chat_name: name,
                    group,
                    sender,
                    text,
                    ts: m.ts,
                    from_me: m.from_me,
                    mentions_me,
                    message: m.id,
                };
                self.refresh_badge();
                let at = self.moment();
                // A muted chat, in Sup or on the phone, stays quiet.
                let muted = self
                    .inbox
                    .try_borrow()
                    .is_ok_and(|i| i.chat_muted(&m.chat, at.now));
                if muted {
                    return self.schedule(at.now);
                }
                let out = self
                    .notes
                    .borrow_mut()
                    .incoming(&incoming, &self.settings.borrow(), &at);
                if let Ok(out) = out {
                    self.show(out);
                }
                self.schedule(at.now);
            }
            Seen::Read(chats) => {
                for jid in chats {
                    self.withdraw(&jid);
                }
                self.refresh_badge();
            }
            Seen::Gone { chat, id } => {
                let tag = self.notes.borrow_mut().retract(&chat, id);
                if let (Some(tag), Some(t)) = (tag, &self.toaster) {
                    t.remove(&tag);
                }
                self.schedule(self.system.now_ms());
            }
            Seen::Connected => self.connected_at.set(self.system.now_ms()),
            Seen::Erased => {
                self.notes.borrow_mut().clear();
                if let Some(t) = &self.toaster {
                    t.clear();
                }
                // The passcode left with the archive it was saved in.
                {
                    let mut s = self.settings.borrow_mut();
                    s.passcode = None;
                    s.hello = false;
                }
                self.sync_ui();
                if self.locked() {
                    self.lock.borrow_mut().open();
                    self.unlocked();
                }
            }
        }
    }

    /// Show the unread chat count on the taskbar button and the tray tip.
    fn refresh_badge(&self) {
        let now = self.system.now_ms();
        let Ok(count) = self.inbox.try_borrow().map(|i| i.unread_chats(now)) else {
            return;
        };
        if count == self.badge.replace(count) {
            return;
        }
        if let Some(app) = self.app() {
            self.system.set_badge(&app, count);
        }
        if let Some(tray) = &*self.tray.borrow() {
            tray.set_tooltip(&match count {
                0 => "Sup".to_string(),
                1 => "Sup · 1 unread chat".to_string(),
                n => format!("Sup · {n} unread chats"),
            });
        }
    }

    pub fn opened(&self, jid: &str) {
        if self.locked() || jid.is_empty() {
            return;
        }
        self.withdraw(jid);
        if let Some(app) = self.app() {
            app.global::<Prefs>()
                .set_muted(self.settings.borrow().muted.contains(jid));
        }
    }

    fn show_window(&self) {
        let Some(app) = self.app() else { return };
        let _ = app.show();
        crate::frame::install(&app);
        self.visible.set(true);
        crate::idle::in_tray(false);
        use slint::winit_030::WinitWindowAccessor;
        app.window().with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
        });
    }

    fn quit(&self) {
        let _ = slint::quit_event_loop();
    }

    pub fn tray_event(&self, event: TrayEvent) {
        match event {
            TrayEvent::Open | TrayEvent::Activate | TrayEvent::Command(OPEN) => self.show_window(),
            TrayEvent::Command(PRIVACY) => {
                let next = if self.settings.borrow().privacy {
                    "off"
                } else {
                    "on"
                };
                self.set("privacy", next);
            }
            TrayEvent::Command(LOCK) => self.lock_now(),
            TrayEvent::Command(DND) => {
                let on = self.settings.borrow().dnd(self.system.now_ms());
                self.set("dnd", if on { "off" } else { "1h" });
            }
            TrayEvent::Command(QUIT) | TrayEvent::Quit => self.quit(),
            TrayEvent::Command(UPDATE) => crate::update::restart(),
            TrayEvent::SessionLocked if self.settings.borrow().lock_with_windows => {
                self.lock_now();
            }
            _ => {}
        }
    }

    fn refresh_tray(&self) {
        let s = self.settings.borrow();
        if let Some(tray) = &*self.tray.borrow() {
            let update = crate::update::ready_version()
                .map(|v| MenuItem::new(UPDATE, &format!("Restart to update to Sup {v}")));
            tray.set_menu(
                vec![
                    MenuItem {
                        default: true,
                        ..MenuItem::new(OPEN, "Open Sup")
                    },
                    MenuItem {
                        checked: s.privacy,
                        ..MenuItem::new(PRIVACY, "Privacy mode")
                    },
                    MenuItem {
                        checked: s.dnd(self.system.now_ms()),
                        ..MenuItem::new(DND, "Do not disturb for 1 hour")
                    },
                    MenuItem {
                        enabled: s.lock_enabled() && !self.locked(),
                        ..MenuItem::new(LOCK, "Lock Sup")
                    },
                    MenuItem::separator(),
                ]
                .into_iter()
                .chain(update)
                .chain([MenuItem::new(QUIT, "Quit Sup")])
                .collect(),
            );
        }
    }

    pub fn close_requested(&self) -> CloseRequestResponse {
        let keep = self.tray.borrow().is_some() && self.settings.borrow().close_to_tray;
        if !keep {
            self.quit();
            return CloseRequestResponse::HideWindow;
        }
        self.visible.set(false);
        crate::idle::in_tray(true);
        // A hidden window plays no video.
        crate::video::pause();
        // Once the window is gone, give its pages back while Sup waits in
        // the tray.
        slint::Timer::single_shot(std::time::Duration::from_secs(1), || {
            with(|bg| {
                if !bg.visible.get() {
                    if let Ok(mut inbox) = bg.inbox.try_borrow_mut() {
                        inbox.release_memory();
                    }
                    crate::storage::trim_memory();
                }
            })
        });
        if !self.settings.borrow().tray_hinted {
            if let Some(t) = &self.toaster {
                t.show(&Notice {
                    tag: HINT.into(),
                    chat: String::new(),
                    title: "Sup is still running".into(),
                    lines: vec![crate::os::text(
                        "Find it in the notification area. Quit from its menu.",
                    )],
                    reply: false,
                    mark_read: false,
                    silent: true,
                });
            }
            let old = self.settings.borrow().clone();
            let mut new = old.clone();
            new.tray_hinted = true;
            self.commit(old, new);
        }
        CloseRequestResponse::HideWindow
    }

    /// A click on a notification or one of its buttons.
    pub fn activated(&self, a: Activation) {
        let (verb, jid) = a.arguments.split_once(':').unwrap_or(("open", ""));
        let Some(app) = self.app() else { return };
        let locked = self.locked();
        match (verb, a.reply) {
            // Buttons do nothing while locked. Locked toasts have none.
            ("read" | "reply", _) if locked => {}
            ("read", _) => {
                if let Ok(mut inbox) = self.inbox.try_borrow_mut() {
                    inbox.mark_read(&app, jid);
                }
                self.withdraw(jid);
            }
            ("reply", Some(text)) => {
                let sent = match self.inbox.try_borrow_mut() {
                    Ok(mut inbox) => inbox.quick_reply(&app, jid, &text).inspect(|_| {
                        inbox.mark_read(&app, jid);
                    }),
                    Err(_) => Err("Sup is busy. Try again in a moment"),
                };
                match sent {
                    Ok(()) => self.withdraw(jid),
                    Err(e) => self.show(vec![Notice {
                        tag: notify::tag(jid),
                        chat: jid.into(),
                        title: "Reply not sent".into(),
                        lines: vec![e.into()],
                        reply: false,
                        mark_read: false,
                        silent: false,
                    }]),
                }
            }
            _ => {
                self.show_window();
                if locked {
                    *self.open_after_unlock.borrow_mut() = Some(jid.into());
                } else {
                    self.open_jid(&app, jid);
                }
            }
        }
    }

    fn open_jid(&self, app: &App, jid: &str) {
        if jid.is_empty() {
            return;
        }
        if let Ok(mut inbox) = self.inbox.try_borrow_mut() {
            inbox.open_jid(app, jid);
        }
        self.opened(jid);
    }

    /// Lock now, when a passcode is set.
    pub fn lock_now(&self) {
        if !self.lock.borrow_mut().lock(&self.settings.borrow()) {
            return;
        }
        self.sync_mcp();
        // Withdraw toasts that show names or text.
        self.notes.borrow_mut().clear();
        // Voice notes stop and the viewer forgets its photo. Nothing on
        // screen counts as read while locked.
        if let (Ok(mut inbox), Some(app)) = (self.inbox.try_borrow_mut(), self.app()) {
            inbox.media.stop();
            inbox.media.view(None);
            inbox.set_locked(&app, true);
        }
        if let Some(t) = &self.toaster {
            t.clear();
        }
        if let Some(app) = self.app() {
            // Onboarding waits under the lock; menus and dialogs close.
            app.set_modal("".into());
            let locker = app.global::<Locker>();
            locker.set_error("".into());
            locker.set_hello(self.settings.borrow().hello && self.hello_available.get());
            locker.set_locked(true);
        }
        self.refresh_tray();
    }

    fn unlocked(&self) {
        self.sync_mcp();
        let Some(app) = self.app() else { return };
        let locker = app.global::<Locker>();
        locker.set_locked(false);
        if let Ok(mut inbox) = self.inbox.try_borrow_mut() {
            inbox.set_locked(&app, false);
        }
        locker.set_error("".into());
        app.invoke_type_here();
        self.refresh_tray();
        if let Some(t) = &self.toaster {
            t.remove(notify::LOCKED);
        }
        match self.open_after_unlock.borrow_mut().take() {
            Some(jid) if !jid.is_empty() => self.open_jid(&app, &jid),
            _ => focused(),
        }
    }

    /// Check the passcode, on the lock screen or before a change in
    /// Settings. Wrong tries add up across both. Returns what to show when
    /// it does not match.
    fn check_passcode(&self, code: &str) -> Option<String> {
        if !self.settings.borrow().lock_enabled() {
            return None;
        }
        let now = self.system.now_ms();
        let wait = self.lock.borrow().waiting(now);
        let attempt = match wait {
            Some(w) => Attempt::Wait(w),
            None => {
                let ok = self
                    .settings
                    .borrow()
                    .passcode
                    .as_deref()
                    .is_some_and(|h| lock::verify(code, h));
                self.lock.borrow_mut().attempt(ok, now)
            }
        };
        Some(match attempt {
            Attempt::Unlocked => return None,
            Attempt::Wrong { wait: 0 } => "Wrong passcode".to_string(),
            Attempt::Wrong { wait } => {
                format!("Wrong passcode. Try again in {}", lock::wait_text(wait))
            }
            Attempt::Wait(wait) => {
                format!("Too many tries. Try again in {}", lock::wait_text(wait))
            }
        })
    }

    pub fn unlock(&self, code: &str) {
        let Some(app) = self.app() else { return };
        match self.check_passcode(code) {
            None => self.unlocked(),
            Some(error) => {
                let locker = app.global::<Locker>();
                locker.set_error(error.into());
                locker.set_misses(locker.get_misses() + 1);
            }
        }
    }

    pub fn hello_unlock(&self) {
        let Some(app) = self.app() else { return };
        if !self.settings.borrow().hello || !self.locked() {
            return;
        }
        app.global::<Locker>().set_error("".into());
        self.system.verify_hello(
            &app,
            Box::new(|ok| {
                with(|bg| {
                    if !ok {
                        if let Some(app) = bg.app() {
                            app.global::<Locker>().set_error(
                                crate::os::text("Windows Hello did not confirm it is you").into(),
                            );
                        }
                        return;
                    }
                    // Windows Hello is its own proof, so it skips any wait.
                    bg.lock.borrow_mut().open();
                    bg.unlocked();
                })
            }),
        );
    }

    fn check_idle(&self) {
        if !self.locked() && lock::idle_expired(&self.settings.borrow(), self.system.idle()) {
            self.lock_now();
        }
    }

    fn notify_user(&self, text: &str) {
        if let (Some(app), Ok(inbox)) = (self.app(), self.inbox.try_borrow()) {
            inbox.notify(&app, text);
        }
    }

    /// A control in the settings panel, a shortcut or the tray changed a
    /// setting.
    pub fn set(&self, key: &str, value: &str) {
        let old = self.settings.borrow().clone();
        let mut s = old.clone();
        match key {
            "notifications" => s.notifications = on(value),
            "preview" => {
                s.preview = match value {
                    "sender" => Preview::Sender,
                    "none" => Preview::Nothing,
                    _ => Preview::Full,
                }
            }
            "dnd" => {
                let (now, minute) = (self.system.now_ms(), self.system.minute());
                let active = s.dnd(now);
                let step = match (value, active) {
                    (v, _) if v.starts_with('=') => picked(v, DND_STEPS + 1).checked_sub(1),
                    ("off", _) => None,
                    ("1h", _) => Some(0),
                    ("+", false) => Some(0),
                    ("+", true) => Some((self.dnd_step.get().unwrap_or(0) + 1).min(DND_STEPS - 1)),
                    ("-", true) => self.dnd_step.get().unwrap_or(0).checked_sub(1),
                    _ => None,
                };
                self.dnd_step.set(step);
                s.dnd_until = step.map_or(0, |i| dnd_until(i, now, minute));
            }
            "read-receipts" => s.receipts = on(value),
            "presence" => {
                s.presence = on(value);
                if !s.presence
                    && let (Some(app), Ok(mut inbox)) = (self.app(), self.inbox.try_borrow_mut())
                {
                    inbox.clear_activity(&app);
                }
            }
            "send-typing" => s.send_typing = on(value),
            "appear-online" => s.appear_online = on(value),
            "chat-level" | "chat-sound" => {
                let jid = self.chat.borrow().clone();
                if jid.is_empty() {
                    return;
                }
                if key == "chat-sound" {
                    if on(value) {
                        s.silent.remove(&jid);
                    } else {
                        s.silent.insert(jid);
                    }
                } else {
                    let level = match value {
                        "mentions" => Level::Mentions,
                        "none" => Level::Nothing,
                        _ => Level::All,
                    };
                    s.set_level(&jid, level);
                }
            }
            "quiet" => s.quiet.on = on(value),
            "quiet-from" => s.quiet.from = step_clock(s.quiet.from, value),
            "quiet-to" => s.quiet.to = step_clock(s.quiet.to, value),
            "privacy" => s.privacy = on(value),
            "spellcheck" => s.spellcheck = on(value),
            "link-previews" => s.link_previews = on(value),
            "received-previews" => s.received_previews = on(value),
            "power" => s.power = crate::perf::PowerMode::decode(value),
            "reply-swipe" => s.reply_swipe = on(value),
            "reply-double" => s.reply_double = on(value),
            "mcp" => s.mcp = on(value),
            "mcp-level" => s.mcp_level = sup_mcp::Level::parse(value),
            "close-to-tray" => s.close_to_tray = on(value),
            "lock-with-windows" => s.lock_with_windows = on(value),
            "hello" => s.hello = on(value) && s.lock_enabled() && self.hello_available.get(),
            "lock-after" => {
                let i = LOCK_STEPS
                    .iter()
                    .position(|&m| m >= s.lock_after)
                    .unwrap_or(0);
                let i = match value {
                    "+" => (i + 1).min(LOCK_STEPS.len() - 1),
                    "-" => i.saturating_sub(1),
                    v => picked(v, LOCK_STEPS.len()),
                };
                s.lock_after = LOCK_STEPS[i];
            }
            "remove-passcode" => {
                let error = self.check_passcode(value);
                if let Some(app) = self.app() {
                    let text = error.clone().unwrap_or_default();
                    app.global::<Prefs>().set_passcode_error(text.into());
                }
                if error.is_some() {
                    return;
                }
                s.passcode = None;
                s.hello = false;
            }
            "mute" => {
                let jid = self
                    .inbox
                    .try_borrow()
                    .map(|i| i.shown_jid())
                    .unwrap_or_default();
                if jid.is_empty() {
                    return self.notify_user("This chat has no notifications");
                }
                if on(value) {
                    s.muted.insert(jid);
                } else {
                    s.muted.remove(&jid);
                }
            }
            "autostart" => {
                if !self.system.set_autostart(on(value)) {
                    self.notify_user("Windows did not allow the change");
                }
                self.next_autostart_read();
                self.autostart.set(self.system.autostart());
                return self.sync_ui();
            }
            "open-data" => {
                let dir = sup_platform::data_dir();
                if !dir.is_dir() || crate::media::open_path(&dir).is_err() {
                    self.notify_user("Could not open the data folder");
                }
                return;
            }
            "lock-now" => {
                if !old.lock_enabled() {
                    return self.notify_user("Set a passcode in Settings first");
                }
                return self.lock_now();
            }
            _ => return,
        }
        let privacy_on = s.privacy && !old.privacy;
        self.commit(old, s);
        if privacy_on {
            // Toasts already on screen may show text.
            self.notes.borrow_mut().clear();
            if let Some(t) = &self.toaster {
                t.clear();
            }
        }
    }

    /// Set the first passcode. Replacing one goes through
    /// [`Self::change_passcode`].
    pub fn set_passcode(&self, a: &str, b: &str) {
        self.change_passcode("", a, b);
    }

    /// `current` is the passcode in use, or anything when none is set.
    pub fn change_passcode(&self, current: &str, a: &str, b: &str) {
        let Some(app) = self.app() else { return };
        let prefs = app.global::<Prefs>();
        let error = if a.chars().count() < lock::MIN_LENGTH {
            format!("Use at least {} characters", lock::MIN_LENGTH)
        } else if a != b {
            "The passcodes do not match".to_string()
        } else if let Some(error) = self.check_passcode(current) {
            error
        } else {
            match lock::hash(a) {
                Some(hash) => {
                    let old = self.settings.borrow().clone();
                    let mut s = old.clone();
                    s.passcode = Some(hash);
                    self.commit(old, s);
                    self.notify_user("Passcode set. Press Ctrl+L to lock");
                    String::new()
                }
                None => "Could not save the passcode".to_string(),
            }
        };
        prefs.set_passcode_error(error.into());
    }

    /// Store `new`, save what changed and update everything that shows it.
    fn commit(&self, old: Settings, new: Settings) {
        let changes = new.changes(&old);
        *self.settings.borrow_mut() = new;
        if let Ok(inbox) = self.inbox.try_borrow() {
            for (key, value) in changes {
                inbox.save_state(&key, value);
            }
        }
        self.apply_settings();
        self.sync_mcp();
    }

    /// Tell the MCP server its settings and whether Sup is locked.
    fn sync_mcp(&self) {
        let s = self.settings.borrow();
        crate::mcp::sync(s.mcp, s.mcp_level, self.locked());
    }

    /// Something an assistant asks of the window.
    fn assist(&self, action: sup_mcp::Ui) -> Result<serde_json::Value, String> {
        use sup_mcp::Ui;
        let busy = || "The Sup window is busy. Try again".to_string();
        let app = self.app().ok_or_else(busy)?;
        if self.locked() {
            return Err("Sup is locked".into());
        }
        match action {
            Ui::Open { chat, message } => {
                self.show_window();
                if let Some(jid) = chat {
                    self.inbox
                        .try_borrow_mut()
                        .map_err(|_| busy())?
                        .show_message(&app, &jid, message)?;
                    self.opened(&jid);
                }
            }
            Ui::Draft { chat, text } => self
                .inbox
                .try_borrow_mut()
                .map_err(|_| busy())?
                .put_draft(&app, &chat, &text)?,
            Ui::Folder(change) => {
                return self
                    .inbox
                    .try_borrow_mut()
                    .map_err(|_| busy())?
                    .change_folder(&app, change);
            }
            Ui::Settings => return Ok(self.app_settings()),
            Ui::Set { key, value } => {
                let value = match (key.as_str(), value.as_str()) {
                    ("preview", "full" | "sender" | "none") => value.as_str(),
                    ("power", "on") => "save",
                    ("power", "off") => "full",
                    ("power", "auto") => "auto",
                    ("preview" | "power", _) | (_, "full" | "sender" | "none" | "auto") => {
                        return Err(format!("{key} does not take {value}"));
                    }
                    // Until the user turns it off again.
                    ("dnd", "on") => {
                        let old = self.settings.borrow().clone();
                        let new = Settings {
                            dnd_until: -1,
                            ..old.clone()
                        };
                        self.dnd_step.set(Some(DND_STEPS - 1));
                        self.commit(old, new);
                        return Ok(self.app_settings());
                    }
                    (k, v) if sup_mcp::catalog::APP_SETTINGS.contains(&k) => v,
                    _ => return Err("Assistants cannot change this setting".into()),
                };
                self.set(&key, value);
                return Ok(self.app_settings());
            }
        }
        Ok(serde_json::Value::Null)
    }

    /// The settings assistants may read and change. Never the app lock.
    fn app_settings(&self) -> serde_json::Value {
        let s = self.settings.borrow();
        serde_json::json!({
            "notifications": s.notifications,
            "preview": match s.preview {
                Preview::Full => "full",
                Preview::Sender => "sender",
                Preview::Nothing => "none",
            },
            "dnd": s.dnd(self.system.now_ms()),
            "quiet": s.quiet.on,
            "read-receipts": s.receipts,
            "presence": s.presence,
            "send-typing": s.send_typing,
            "appear-online": s.appear_online,
            "privacy": s.privacy,
            "spellcheck": s.spellcheck,
            "link-previews": s.link_previews,
            "received-previews": s.received_previews,
            "reply-swipe": s.reply_swipe,
            "reply-double": s.reply_double,
            "power": match s.power.encode() {
                "save" => "on",
                "full" => "off",
                other => other,
            },
        })
    }

    fn apply_settings(&self) {
        let privacy = self.settings.borrow().privacy;
        if privacy::set(privacy)
            && let (Some(app), Ok(inbox)) = (self.app(), self.inbox.try_borrow())
        {
            inbox.refresh_pictures(&app);
        }
        self.sync_ui();
        if let (Some(app), Ok(inbox)) = (self.app(), self.inbox.try_borrow()) {
            inbox.want_received_previews(&app);
        }
        self.refresh_tray();
        if let Some(app) = self.app() {
            crate::perf::set_power_mode(&app, self.settings.borrow().power);
        }
        {
            let s = self.settings.borrow();
            crate::gesture::set_reply_gestures(s.reply_swipe, s.reply_double);
        }
        let s = self.settings.borrow();
        if s.lock_enabled() && s.lock_after > 0 {
            if !self.idle.running() {
                self.idle.start(TimerMode::Repeated, IDLE_CHECK, || {
                    with(|bg| bg.check_idle())
                });
            }
        } else {
            self.idle.stop();
        }
    }

    /// Number a new read. Answers to earlier ones no longer count.
    fn next_autostart_read(&self) -> u64 {
        let read = self.autostart_reads.get() + 1;
        self.autostart_reads.set(read);
        read
    }

    /// Read whether Sup opens at login without waiting for the answer.
    fn check_autostart(&self) {
        let read = self.next_autostart_read();
        self.system.check_autostart(Box::new(move |on| {
            with(|bg| {
                if bg.autostart_reads.get() == read && bg.autostart.replace(on) != on {
                    bg.sync_ui();
                }
            })
        }));
    }

    fn sync_ui(&self) {
        let Some(app) = self.app() else { return };
        let s = self.settings.borrow();
        let p = app.global::<Prefs>();
        p.set_notifications(s.notifications);
        p.set_preview(match s.preview {
            Preview::Full => 0,
            Preview::Sender => 1,
            Preview::Nothing => 2,
        });
        let (now, minute) = (self.system.now_ms(), self.system.minute());
        let dnd = dnd_label(&s, now, minute);
        p.set_dnd_on(s.dnd(now));
        p.set_dnd_note(
            match s.dnd_until {
                -1 => "Sup shows no notifications until you turn this off.".to_string(),
                _ => format!(
                    "Sup shows no notifications {}.",
                    dnd.replacen("Until", "until", 1)
                ),
            }
            .into(),
        );
        p.set_dnd(dnd.into());
        p.set_dnd_at(match self.dnd_step.get() {
            _ if !s.dnd(now) => 0,
            Some(step) => step as i32 + 1,
            None if s.dnd_until == -1 => DND_STEPS as i32,
            None => -1,
        });
        p.set_receipts(s.receipts);
        p.set_presence(s.presence);
        p.set_send_typing(s.send_typing);
        p.set_appear_online(s.appear_online);
        p.set_quiet_on(s.quiet.on);
        p.set_quiet_from(settings::clock(s.quiet.from).into());
        p.set_quiet_to(settings::clock(s.quiet.to).into());
        let half = |m: u16| {
            if m.is_multiple_of(30) {
                m as i32 / 30
            } else {
                -1
            }
        };
        p.set_quiet_from_at(half(s.quiet.from));
        p.set_quiet_to_at(half(s.quiet.to));
        p.set_privacy(s.privacy);
        p.set_spellcheck(s.spellcheck);
        p.set_link_previews(s.link_previews);
        p.set_received_previews(s.received_previews);
        p.set_power(s.power as i32);
        p.set_reply_swipe(s.reply_swipe);
        p.set_reply_double(s.reply_double);
        let a = app.global::<crate::Assistants>();
        a.set_on(s.mcp);
        a.set_level(s.mcp_level as i32);
        p.set_close_to_tray(s.close_to_tray);
        p.set_autostart(self.autostart.get());
        #[cfg(target_os = "macos")]
        {
            p.set_can_autostart(sup_platform::startup::available());
            p.set_notify_problem(crate::mac_window::notify_problem(self.toaster.is_some()).into());
        }
        p.set_tray(self.tray.borrow().is_some());
        p.set_passcode_set(s.lock_enabled());
        p.set_lock_after(lock_text(s.lock_after).into());
        let at = LOCK_STEPS.iter().position(|&m| m == s.lock_after);
        p.set_lock_at(at.map_or(-1, |i| i as i32));
        p.set_lock_with_windows(s.lock_with_windows);
        p.set_hello(s.hello);
        p.set_hello_available(self.hello_available.get());
        if let Ok(inbox) = self.inbox.try_borrow() {
            p.set_persists(inbox.persists());
            p.set_muted(s.muted.contains(&inbox.shown_jid()));
        }
        drop(s);
        self.sync_chat();
    }

    /// The notification settings dialog's values for its chat.
    fn sync_chat(&self) {
        let Some(app) = self.app() else { return };
        let jid = self.chat.borrow().clone();
        let s = self.settings.borrow();
        let p = app.global::<Prefs>();
        p.set_chat_level(match s.level(&jid) {
            Level::All => 0,
            Level::Mentions => 1,
            Level::Nothing => 2,
        });
        p.set_chat_sound(!s.silent.contains(&jid));
    }

    /// Stages that need the mock chats loaded.
    fn stage_late(&self, name: &str) {
        let Some(app) = self.app() else { return };
        match name {
            "typing" | "presence" => {
                if let Ok(mut inbox) = self.inbox.try_borrow_mut() {
                    inbox.stage_activity(&app, name == "typing");
                }
            }
            "chat-notify" => {
                let group = self.inbox.try_borrow().ok().and_then(|i| i.first_group());
                if let (Some(i), Ok(mut inbox)) = (group, self.inbox.try_borrow_mut()) {
                    inbox.open_chat_notify(&app, i);
                }
            }
            "notify-settings" | "quiet" => {
                if name == "quiet" {
                    self.set("quiet", "on");
                    self.set("dnd", "+");
                }
                app.set_settings_section(1);
                app.set_modal("settings".into());
            }
            "veiled" => self.set("privacy", "on"),
            // `mcp-read`, `mcp-write` and `mcp-full` turn the MCP server on,
            // with the mock server only. Tests start Sup this way.
            _ if name.starts_with("mcp-") && crate::mcp::mock() => {
                if !self.loaded.get() {
                    // The saved settings would replace it.
                    let name = name.to_owned();
                    Timer::single_shot(Duration::from_millis(100), move || stage_late(&name));
                    return;
                }
                // `mcp-off` only starts Sup hidden, to test that.
                self.set("mcp-level", &name[4..]);
                self.set("mcp", if name == "mcp-off" { "off" } else { "on" });
            }
            "assistants" => {
                app.set_settings_section(10);
                app.set_modal("settings".into());
            }
            // The setup text for Claude Code, Claude Desktop or Codex.
            "setup-0" | "setup-1" | "setup-2" => app
                .global::<crate::Assistants>()
                .set_setup(name[6..].parse().unwrap_or(0)),
            // Scroll the open page: `scroll-600` moves it 600 px.
            _ if name.starts_with("scroll-") => {
                let size = app.window().size().to_logical(app.window().scale_factor());
                let by = name[7..].parse().unwrap_or(0.0);
                app.window()
                    .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                        position: slint::LogicalPosition::new(size.width * 0.6, size.height * 0.5),
                        delta_x: 0.0,
                        delta_y: -by,
                    });
            }
            "activity-settings" => {
                app.set_settings_section(2);
                app.set_modal("settings".into());
            }
            _ => {}
        }
    }

    /// Screenshot stages: settings, lock and privacy.
    fn stage(&self, name: &str) {
        let Some(app) = self.app() else { return };
        match name {
            "settings" => app.set_modal("settings".into()),
            "privacy" | "header-narrow" => self.set("privacy", "on"),
            "lock" => {
                let old = self.settings.borrow().clone();
                let mut s = old.clone();
                s.passcode = lock::hash("0000");
                self.commit(old, s);
                self.lock_now();
            }
            _ => {}
        }
    }
}

/// The logo for toasts and the tray fallback, rendered at build time.
#[cfg(windows)]
const ICON_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sup-256.png"));
/// A black template image, which macOS tints for the menu bar.
#[cfg(target_os = "macos")]
const ICON_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/menu-bar.png"));
#[cfg(not(any(windows, target_os = "macos")))]
const ICON_PNG: &[u8] = &[];

/// What a notification says about a message: its text, a media label, or
/// for structured content its label, such as "Missed voice call" or
/// "Poll: Lunch?". Notices keep the generic text, since their label names
/// people by address.
pub fn notify_text(m: &sup_store::StoredMessage) -> String {
    match &m.extra.rich {
        Some(rich)
            if m.text.trim().is_empty()
                && m.media.is_none()
                && !matches!(rich, sup_core::Rich::Notice(_)) =>
        {
            rich.label(m.from_me, &|jid: &str| jid.to_owned())
        }
        _ => notify::preview_text(&m.text, m.media.as_ref()),
    }
}

struct WindowsToasts(sup_platform::toast::Notifier);

impl Toaster for WindowsToasts {
    fn show(&self, n: &Notice) {
        self.0.show(sup_platform::toast::Toast {
            tag: n.tag.clone(),
            title: n.title.clone(),
            lines: n.lines.clone(),
            launch: format!("open:{}", n.chat),
            reply: n.reply.then(|| format!("reply:{}", n.chat)),
            buttons: if n.mark_read {
                vec![("Mark as read".into(), format!("read:{}", n.chat))]
            } else {
                vec![]
            },
            silent: n.silent,
        });
    }
    fn remove(&self, tag: &str) {
        self.0.remove(tag);
    }
    fn clear(&self) {
        self.0.clear();
    }
}

struct Desktop {
    /// Arguments for the startup command, such as `--mock --tray`.
    args: Vec<String>,
}

fn hwnd(app: &App) -> Option<isize> {
    use slint::winit_030::{
        WinitWindowAccessor,
        winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
    };
    app.window()
        .with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            // The Dock badge and Touch ID need no window handle.
            RawWindowHandle::AppKit(_) => Some(0),
            _ => None,
        })
        .flatten()
}

impl System for Desktop {
    fn now_ms(&self) -> i64 {
        sup_protocol::now_ms()
    }
    fn minute(&self) -> u16 {
        use chrono::Timelike;
        let t = chrono::Local::now();
        (t.hour() * 60 + t.minute()) as u16
    }
    fn idle(&self) -> Duration {
        sup_platform::startup::idle_time()
    }
    fn autostart(&self) -> bool {
        sup_platform::startup::autostart()
    }
    fn check_autostart(&self, done: Box<dyn FnOnce(bool) + Send>) {
        std::thread::spawn(move || {
            let on = sup_platform::startup::autostart();
            let _ = slint::invoke_from_event_loop(move || done(on));
        });
    }
    fn set_autostart(&self, on: bool) -> bool {
        use sup_platform::startup::{launch_command, set_autostart};
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let command = if on { launch_command(&args).ok() } else { None };
        if on && command.is_none() {
            return false;
        }
        set_autostart(command.as_deref()).is_ok()
    }
    fn check_hello(&self, done: Box<dyn FnOnce(bool) + Send>) {
        std::thread::spawn(move || {
            let ok = sup_platform::hello::available();
            let _ = slint::invoke_from_event_loop(move || done(ok));
        });
    }
    fn set_badge(&self, app: &App, count: usize) {
        if let Some(hwnd) = hwnd(app) {
            sup_platform::taskbar::set_badge(hwnd, count);
        }
    }
    fn verify_hello(&self, app: &App, done: Box<dyn FnOnce(bool) + Send>) {
        let Some(hwnd) = hwnd(app) else {
            return done(false);
        };
        std::thread::spawn(move || {
            let ok = sup_platform::hello::verify(hwnd, "Unlock Sup");
            let _ = slint::invoke_from_event_loop(move || done(ok));
        });
    }
}

#[cfg(test)]
#[path = "background_tests.rs"]
mod tests;
