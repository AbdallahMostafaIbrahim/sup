//! Pointer gestures over the message history: press and hold to select a
//! message, a press and drag up or down to select a run of messages, a
//! sideways drag to swipe a message into a reply, a double-click to reply,
//! a triple-click to select all its text, middle-button autoscroll (over
//! the history and over the details panel on the right), and
//! right-clicks that open a message's menu, text included, or replace an
//! open menu. In split view the second pane takes the same clicks: the
//! first press makes it the working pane, whose history then sits under
//! the pointer, and the press goes on there.
//!
//! Message text takes ordinary presses for text selection, so Slint items
//! never see a press that lands on it. These gestures watch the window's raw
//! pointer events instead (see [`install`]) and hand hit testing back to the
//! UI through `hold-at`, `probe` and `in-history`.
//!
//! A left press in the history is a [`Press`], a small state machine kept
//! free of Slint so it can be tested on its own. It asks the row under it
//! what the press landed on (`probe`): empty space beside the bubble, the
//! bubble, its text, or a control. Once the pointer moves past [`LOCK`] it
//! picks an axis and keeps it:
//!
//! - Up or down from anywhere but the text selects messages. From the text,
//!   the drag selects text until it leaves the bubble above or below, then
//!   it selects messages from the pressed one.
//! - Sideways from the bubble or the space beside it slides the message.
//!   Released past [`REACH`], a message slid right replies, incoming or
//!   yours; yours slid left opens message info. Sideways from the text
//!   selects text; from a control, the control keeps the drag.
//! - A press held still for [`HOLD`] selects its message. Moving up or down
//!   after that extends the selection from it and never removes it.
//! - A press on a photo, video or document that leaves the history drags
//!   the file out of Sup, unless it already selects messages or was held:
//!   [`Press::left`]. Most such presses leave sideways, over the chat list
//!   or past the window's edge, since up or down picks rows first. A swipe
//!   under way springs back.

use crate::App;
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

/// How long a press must stay still before it selects the message.
pub const HOLD: Duration = Duration::from_millis(450);
/// Movement, in logical pixels, that cancels a hold or turns a middle click
/// into a middle drag.
const SLOP: f32 = 6.0;
/// Movement past which a left press picks its axis: up and down select
/// messages, sideways swipes.
pub const LOCK: f32 = 8.0;
/// How far a message slides before its release acts. The bubble's icon
/// fills at the same distance (`swipe-reach` in bubble.slint).
pub const REACH: f32 = 64.0;
/// Past [`REACH`] the bubble follows the pointer at this rate, up to
/// [`MAX_SLIDE`], so the slide feels held back.
const PULL: f32 = 0.3;
pub const MAX_SLIDE: f32 = 110.0;
/// The longest a press waits for its row to say what lies under it. Past
/// that, it counts as a press beside the bubble that cannot swipe.
pub const PROBE_WAIT: Duration = Duration::from_millis(120);
/// A touchpad swipe ends when no sideways scroll arrives for this long.
const WHEEL_IDLE: Duration = Duration::from_millis(160);
/// Logical pixels per wheel line, for sideways scrolls that come in lines.
const LINE: f32 = 40.0;
/// Distance around the autoscroll anchor that does not scroll.
const DEAD: f32 = 12.0;
/// Scroll speed per pixel past the dead zone, in pixels per second. It
/// grows by `CURVE` per pixel squared, so far points scroll much faster.
const GAIN: f32 = 10.0;
const CURVE: f32 = 0.06;
pub const MAX_SPEED: f32 = 9000.0;
/// A middle press released sooner than this, without moving, keeps
/// scrolling until the next click. A longer press stops on release.
const TAP: Duration = Duration::from_millis(350);
const FRAME: Duration = Duration::from_millis(16);
/// How long the history takes to lay out the second pane's chat after a
/// click there makes it the working pane.
const SETTLE: Duration = Duration::from_millis(60);

/// Whether a swipe replies (and opens message info on yours), and whether
/// a double-click replies. Both are on by default; Settings turns them off.
static SWIPE_REPLIES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static DOUBLE_REPLIES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Choose which gestures reply. See Settings, Chats.
pub fn set_reply_gestures(swipe: bool, double: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    SWIPE_REPLIES.store(swipe, Relaxed);
    DOUBLE_REPLIES.store(double, Relaxed);
}

fn swipe_replies() -> bool {
    SWIPE_REPLIES.load(std::sync::atomic::Ordering::Relaxed)
}

fn double_replies() -> bool {
    DOUBLE_REPLIES.load(std::sync::atomic::Ordering::Relaxed)
}

/// The longest gap between the two clicks of a double-click: Windows'
/// setting, 500 ms by default.
fn double_click() -> Duration {
    #[cfg(windows)]
    {
        // SAFETY: GetDoubleClickTime takes no arguments and only reads a
        // system setting.
        let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
        if ms > 0 {
            return Duration::from_millis(ms.into());
        }
    }
    #[cfg(target_os = "macos")]
    return Duration::from_millis(crate::mac_window::double_click_ms().into());
    #[cfg(not(target_os = "macos"))]
    Duration::from_millis(500)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Other,
}

/// Autoscroll speed in pixels per second for a pointer `offset` pixels below
/// the anchor. Negative offsets scroll up.
pub fn speed(offset: f32) -> f32 {
    let past = offset.abs() - DEAD;
    if past <= 0.0 {
        return 0.0;
    }
    offset.signum() * (past * GAIN + past * past * CURVE).min(MAX_SPEED)
}

/// How far, in logical pixels, a press on a chat row may wander and still
/// open the chat. Measured as a straight line in window coordinates.
pub const ROW_SLOP: f32 = 8.0;

/// Whether a press on a chat row that has moved by (`dx`, `dy`) since it
/// went down is a drag. Only distance counts: holding still for any time
/// never starts a drag, and jitter within [`ROW_SLOP`] stays a click.
pub fn row_drag(dx: f32, dy: f32) -> bool {
    dx.hypot(dy) > ROW_SLOP
}

/// What a left press in the history landed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    /// Empty space in the row: beside the bubble, a date pill or a system
    /// message.
    Row,
    /// The bubble outside its text and controls: its edges, the time,
    /// photos and cards.
    Bubble,
    /// The message text, which takes the press for text selection.
    Text,
    /// A control that keeps a drag or a click of its own: a voice note's
    /// waveform, the sender's name, chips, the avatar, the reaction button.
    Control,
    /// A photo, video or document in the bubble, or an album's tile. It
    /// acts as [`Spot::Bubble`], and a press on it can drag the file out.
    Media,
}

impl Spot {
    /// The spot a row reported, and for `media:<id>` the message whose
    /// file a drag carries.
    fn parse(spot: &str) -> (Self, i32) {
        match spot.split_once(':') {
            Some(("media", file)) => (Self::Media, file.parse().unwrap_or(-1)),
            _ => match spot {
                "bubble" => (Self::Bubble, -1),
                "text" => (Self::Text, -1),
                "control" => (Self::Control, -1),
                _ => (Self::Row, -1),
            },
        }
    }
}

/// The row under a press, as it reports itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub id: i32,
    /// The message is yours, on the right: it also swipes left, for
    /// message info.
    pub mine: bool,
    pub spot: Spot,
    /// A swipe can reply. Not while selecting, in filter results or on a
    /// system message.
    pub swipe: bool,
    /// The bubble's top and bottom, in window coordinates.
    pub top: f32,
    pub bottom: f32,
    /// The message whose file a drag out of Sup carries: this one, or an
    /// album tile's. -1 off a file.
    pub file: i32,
}

impl Target {
    /// A row that never answered: treat it as space beside a bubble.
    fn unknown() -> Self {
        Self {
            id: -1,
            mine: false,
            spot: Spot::Row,
            swipe: false,
            top: f32::MIN,
            bottom: f32::MAX,
            file: -1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// The press has not picked what it does yet.
    Still,
    /// Up or down: selecting messages.
    Rows,
    /// Sideways: the message slides toward a reply.
    Swipe,
    /// The text or a control under the press keeps the drag.
    Owned,
    /// The press left the history with a file: Windows runs the drag.
    Out,
    /// The press does nothing more, for example after Esc.
    Idle,
}

/// What a pointer move asks of the UI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Wait,
    StartRows,
    Rows,
    StartSwipe,
    Swipe,
    /// Drag the file under the press out of Sup.
    DragOut,
}

/// The bubble's slide for a sideways move of `dx`, slower past [`REACH`].
/// Incoming messages slide right only. Yours slide both ways.
pub fn slide(dx: f32, mine: bool) -> f32 {
    let d = if mine { dx } else { dx.max(0.0) };
    let far = d.abs();
    let far = if far <= REACH {
        far
    } else {
        (REACH + (far - REACH) * PULL).min(MAX_SLIDE)
    };
    far.copysign(d)
}

/// The UI action a release after a sideways move of `dx` sends, if it went
/// past [`REACH`]: any message slid right replies. Yours slid left opens
/// message info; an incoming message has none, so it never slides left.
pub fn swipe_action(dx: f32, mine: bool) -> Option<&'static str> {
    if dx.abs() < REACH {
        return None;
    }
    match (mine, dx > 0.0) {
        (_, true) => Some("reply"),
        (true, false) => Some("message-info"),
        (false, false) => None,
    }
}

/// A left press in the history. See the module docs for its rules.
#[derive(Clone, Copy, Debug)]
pub struct Press {
    /// Where the press started, in window coordinates.
    pub at: (f32, f32),
    pub pointer: (f32, f32),
    /// The probe the row's answer must carry, and when it was sent.
    request: i32,
    probed: Instant,
    pub target: Option<Target>,
    /// The press never moved past [`SLOP`], so a hold can still fire.
    still: bool,
    /// The press selected its message by holding still.
    pub held: bool,
    pub mode: Mode,
}

impl Press {
    pub fn new(x: f32, y: f32, request: i32, now: Instant) -> Self {
        Self {
            at: (x, y),
            pointer: (x, y),
            request,
            probed: now,
            target: None,
            still: true,
            held: false,
            mode: Mode::Still,
        }
    }

    /// The row under the press answered `request`.
    pub fn answer(&mut self, request: i32, target: Target) {
        if request == self.request {
            self.target = Some(target);
        }
    }

    /// Ask again, after the rows under the press changed.
    pub fn reprobe(&mut self, request: i32, now: Instant) {
        self.request = request;
        self.probed = now;
        self.target = None;
    }

    /// The hold timer fired. True when the press is still and selects its
    /// message.
    pub fn hold(&mut self) -> bool {
        if self.still && self.mode == Mode::Still {
            self.held = true;
        }
        self.held
    }

    pub fn still(&self) -> bool {
        self.still
    }

    pub fn moved(&mut self, x: f32, y: f32, now: Instant) -> Step {
        self.pointer = (x, y);
        let (dx, dy) = (x - self.at.0, y - self.at.1);
        let far = dx.hypot(dy);
        if far > SLOP {
            self.still = false;
        }
        match self.mode {
            Mode::Rows => Step::Rows,
            Mode::Swipe => Step::Swipe,
            Mode::Idle | Mode::Out => Step::Wait,
            // Text keeps the drag until it leaves the bubble up or down.
            Mode::Owned => match self.target {
                Some(t) if t.spot == Spot::Text && (y < t.top || y >= t.bottom) => {
                    self.start(Mode::Rows)
                }
                _ => Step::Wait,
            },
            // A held press already selected its message. Up or down extends
            // the selection from it. Sideways does nothing.
            Mode::Still if self.held => {
                if dy.abs() > LOCK {
                    self.start(Mode::Rows)
                } else {
                    Step::Wait
                }
            }
            Mode::Still => {
                if far <= LOCK {
                    return Step::Wait;
                }
                let target = match self.target {
                    Some(t) => t,
                    None if now.duration_since(self.probed) < PROBE_WAIT => return Step::Wait,
                    None => Target::unknown(),
                };
                let sideways = dx.abs() > dy.abs();
                match target.spot {
                    Spot::Text => {
                        self.mode = Mode::Owned;
                        self.moved(x, y, now)
                    }
                    Spot::Control if sideways => {
                        self.mode = Mode::Owned;
                        Step::Wait
                    }
                    _ if !sideways => self.start(Mode::Rows),
                    // A way the message can slide starts a swipe. The other
                    // way waits: only a move up or down can still start
                    // something.
                    _ if target.swipe && slide(dx, target.mine) != 0.0 => self.start(Mode::Swipe),
                    _ => Step::Wait,
                }
            }
        }
    }

    fn start(&mut self, mode: Mode) -> Step {
        self.mode = mode;
        match mode {
            Mode::Rows => Step::StartRows,
            Mode::Swipe => Step::StartSwipe,
            _ => Step::Wait,
        }
    }

    /// The bubble's slide now.
    pub fn slide(&self) -> f32 {
        self.target
            .map_or(0.0, |t| slide(self.pointer.0 - self.at.0, t.mine))
    }

    /// The action a release now sends: "reply", "message-info" or none.
    pub fn action(&self) -> Option<&'static str> {
        let t = self.target.filter(|_| self.mode == Mode::Swipe)?;
        swipe_action(self.pointer.0 - self.at.0, t.mine)
    }

    /// The pointer is outside the history. A press on a file that neither
    /// selects messages nor was held drags the file out of Sup, once. A
    /// swipe under way gives way to the drag.
    pub fn left(&mut self) -> Step {
        let on_file = self
            .target
            .is_some_and(|t| t.spot == Spot::Media && t.file >= 0);
        if on_file && !self.held && matches!(self.mode, Mode::Still | Mode::Swipe) {
            self.mode = Mode::Out;
            return Step::DragOut;
        }
        Step::Wait
    }

    /// The file a drag out of Sup carries, once the press left with one.
    pub fn file(&self) -> Option<i32> {
        self.target
            .filter(|_| self.mode == Mode::Out)
            .map(|t| t.file)
    }

    /// Slint must not see the pointer move: the press already acted, so
    /// the text or control under it must not drag too.
    pub fn swallows(&self) -> bool {
        self.held || matches!(self.mode, Mode::Rows | Mode::Swipe | Mode::Out)
    }
}

/// A sideways scroll over a message, from a touchpad or a tilting wheel,
/// that slides it like a swipe.
struct Wheel {
    request: i32,
    target: Option<Target>,
    dx: f32,
}

struct Scroll {
    anchor: (f32, f32),
    /// Over the details panel, which scrolls by wheel steps at the anchor,
    /// instead of the history.
    side: bool,
    since: Instant,
    last: Instant,
    dragged: bool,
}

#[derive(Default)]
struct State {
    pointer: (f32, f32),
    /// The left press in the history, until its release.
    press: Option<Press>,
    wheel: Option<Wheel>,
    scroll: Option<Scroll>,
    /// A press this module consumed. Its release is consumed too.
    swallow: Option<Button>,
    /// The last left press, where it was and its count, for double- and
    /// triple-clicks.
    last_click: Option<(Instant, f32, f32, u8)>,
}

pub struct Gestures {
    app: slint::Weak<App>,
    state: Rc<RefCell<State>>,
    hold_timer: Timer,
    scroll_timer: Timer,
    wheel_timer: Timer,
}

impl Gestures {
    pub fn new(app: &App) -> Rc<Self> {
        let this = Rc::new(Self {
            app: app.as_weak(),
            state: Default::default(),
            hold_timer: Timer::default(),
            scroll_timer: Timer::default(),
            wheel_timer: Timer::default(),
        });
        let weak = Rc::downgrade(&this);
        app.on_probed(move |request, id, mine, spot, swipe, top, bottom| {
            if let Some(this) = weak.upgrade() {
                let (spot, file) = Spot::parse(&spot);
                this.probed(
                    request,
                    Target {
                        id,
                        mine,
                        spot,
                        swipe: swipe && swipe_replies(),
                        top,
                        bottom,
                        file,
                    },
                );
            }
        });
        this
    }

    pub fn pointer(&self) -> (f32, f32) {
        self.state.borrow().pointer
    }

    pub fn scrolling(&self) -> bool {
        self.state.borrow().scroll.is_some()
    }

    /// The left press under way, for tests.
    #[cfg(test)]
    pub fn press_state(&self) -> Option<Press> {
        self.state.borrow().press
    }

    /// Returns true when the press is consumed and Slint must not see it.
    pub fn press(self: &Rc<Self>, button: Button, x: f32, y: f32) -> bool {
        let Some(app) = self.app.upgrade() else {
            return false;
        };
        self.state.borrow_mut().pointer = (x, y);
        if self.scrolling() {
            // Any click ends autoscroll and does nothing else.
            self.stop_scroll();
            self.state.borrow_mut().swallow = Some(button);
            return true;
        }
        match button {
            Button::Left => {
                // A press whose release never came ends here.
                self.finish(&app, false);
                // Clicks count up while each lands soon after the last, at
                // the same spot: 1, 2, 3, then 1 again.
                let now = Instant::now();
                let clicks = {
                    let mut s = self.state.borrow_mut();
                    let clicks = match s.last_click {
                        Some((at, px, py, n))
                            if now.duration_since(at) <= double_click()
                                && (x - px).abs() <= SLOP
                                && (y - py).abs() <= SLOP =>
                        {
                            n % 3 + 1
                        }
                        _ => 1,
                    };
                    s.last_click = Some((now, x, y, clicks));
                    clicks
                };
                // The second pane becomes the working pane on the first
                // press. Its history moves under the pointer, so the press
                // goes on there: it can hold, drag or swipe once the rows
                // settle. Further clicks land on its messages in the main
                // history, so double- and triple-clicks work as there.
                if app.invoke_split_target(x, y) {
                    app.invoke_split_activate();
                    self.state.borrow_mut().swallow = Some(Button::Left);
                    self.begin_press(&app, x, y);
                    let weak = Rc::downgrade(self);
                    Timer::single_shot(SETTLE, move || {
                        if let Some(this) = weak.upgrade() {
                            this.reprobe(x, y);
                        }
                    });
                    return true;
                }
                if clicks > 1 && app.invoke_hold_target(x, y) && app.get_counts().total == 0 {
                    if clicks == 2 {
                        // Outside the text this replies, unless Settings
                        // turned that off. On the text the press goes on,
                        // and the text selects a word.
                        if double_replies() {
                            app.invoke_reply_at(x, y);
                        }
                    } else {
                        // The whole message, not the paragraph the text
                        // would pick, so this press stops here.
                        app.invoke_select_text_at(x, y);
                        self.state.borrow_mut().swallow = Some(Button::Left);
                        return true;
                    }
                }
                if app.invoke_hold_target(x, y) {
                    self.begin_press(&app, x, y);
                }
                false
            }
            Button::Middle => {
                self.hold_timer.stop();
                let side = if app.invoke_in_history(x, y) {
                    false
                } else if app.invoke_in_side_panel(x, y) {
                    true
                } else {
                    return false;
                };
                self.start_scroll(&app, x, y, side);
                self.state.borrow_mut().swallow = Some(Button::Middle);
                true
            }
            Button::Right => {
                self.hold_timer.stop();
                // A right-click closes the open menu or picker, so the item
                // under it opens its own menu at once. The menu's
                // full-window backdrop never sees it.
                let modal = app.get_modal();
                if matches!(modal.as_str(), "menu" | "emoji" | "reactions") {
                    app.invoke_dismiss();
                }
                // Over the history, the message under the pointer opens its
                // menu. The press stops here: message text would take it,
                // and a selection in the text stays for Copy.
                if app.invoke_hold_target(x, y) {
                    app.invoke_menu_at(x, y);
                    self.state.borrow_mut().swallow = Some(Button::Right);
                    return true;
                }
                // Over the second pane, its chat becomes the working one,
                // then the message under the pointer opens its menu.
                if app.invoke_split_target(x, y) {
                    app.invoke_split_activate();
                    let weak = self.app.clone();
                    Timer::single_shot(SETTLE, move || {
                        if let Some(app) = weak.upgrade()
                            && app.invoke_hold_target(x, y)
                        {
                            app.invoke_menu_at(x, y);
                        }
                    });
                    self.state.borrow_mut().swallow = Some(Button::Right);
                    return true;
                }
                false
            }
            Button::Other => {
                self.hold_timer.stop();
                false
            }
        }
    }

    /// Start tracking a left press at (x, y): ask its row what lies there
    /// and start the hold timer.
    fn begin_press(self: &Rc<Self>, app: &App, x: f32, y: f32) {
        let request = app.invoke_probe(x, y);
        self.state.borrow_mut().press = Some(Press::new(x, y, request, Instant::now()));
        let this = Rc::downgrade(self);
        self.hold_timer.start(TimerMode::SingleShot, HOLD, move || {
            if let Some(this) = this.upgrade() {
                this.fire_hold();
            }
        });
    }

    fn reprobe(&self, x: f32, y: f32) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let pressed = self
            .state
            .borrow()
            .press
            .is_some_and(|p| p.at == (x, y) && p.mode == Mode::Still);
        if pressed {
            let request = app.invoke_probe(x, y);
            if let Some(p) = self.state.borrow_mut().press.as_mut() {
                p.reprobe(request, Instant::now());
            }
        }
    }

    /// A row answered a probe.
    fn probed(&self, request: i32, target: Target) {
        let mut s = self.state.borrow_mut();
        if let Some(p) = s.press.as_mut() {
            p.answer(request, target);
        }
        let Some(w) = s.wheel.as_mut() else { return };
        if w.request != request || w.target.is_some() {
            return;
        }
        w.target = Some(target);
        let dx = w.dx;
        drop(s);
        if target.swipe
            && let Some(app) = self.app.upgrade()
        {
            app.set_swipe_id(target.id);
            app.set_swipe_live(true);
            app.set_swipe_dx(slide(dx, target.mine));
        }
    }

    /// Returns true when the release is consumed.
    pub fn release(&self, button: Button) -> bool {
        if button == Button::Left
            && let Some(app) = self.app.upgrade()
        {
            self.finish(&app, true);
        }
        let mut s = self.state.borrow_mut();
        if s.swallow != Some(button) {
            return false;
        }
        s.swallow = None;
        let stop = s.scroll.as_ref().is_some_and(|sc| {
            button == Button::Middle && (sc.dragged || sc.since.elapsed() >= TAP)
        });
        drop(s);
        if stop {
            self.stop_scroll();
        }
        true
    }

    /// End the left press. `commit` lets a swipe reply; a press cut short
    /// only springs back.
    fn finish(&self, app: &App, commit: bool) {
        self.hold_timer.stop();
        let press = self.state.borrow_mut().press.take();
        if let Some(p) = press
            && p.mode == Mode::Swipe
        {
            self.end_swipe(app);
            if commit && let (Some(action), Some(t)) = (p.action(), p.target) {
                app.invoke_action(action.into(), t.id);
            }
        }
        if app.get_held() || app.get_dragging() {
            // Slint handles this release after we return. End the drag and
            // clear the flag afterwards, so the release does not toggle the
            // selection or click what lies under it.
            let weak = self.app.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(app) = weak.upgrade() {
                    app.invoke_drag_stop();
                    app.set_held(false);
                }
            });
        }
    }

    /// Returns true when Slint must not see the move.
    pub fn moved(&self, x: f32, y: f32) -> bool {
        // Outside the history, a press on a file may turn into a drag out
        // of Sup. Inside, it goes on as usual.
        let outside = self.state.borrow().press.is_some()
            && self
                .app
                .upgrade()
                .is_some_and(|app| !app.invoke_in_history(x, y));
        let (step, press) = {
            let mut s = self.state.borrow_mut();
            s.pointer = (x, y);
            let now = Instant::now();
            let step = s.press.as_mut().map(|p| {
                if outside && p.left() == Step::DragOut {
                    Step::DragOut
                } else {
                    p.moved(x, y, now)
                }
            });
            (step, s.press)
        };
        if let (Some(step), Some(p), Some(app)) = (step, press, self.app.upgrade()) {
            if !p.still() {
                self.hold_timer.stop();
            }
            match step {
                Step::DragOut => {
                    self.hold_timer.stop();
                    if app.get_swipe_live() {
                        self.end_swipe(&app);
                    }
                    app.set_held(false);
                    if let Some(file) = p.file() {
                        app.invoke_drag_file(file, x, y);
                    }
                }
                Step::StartRows => {
                    app.set_held(true);
                    app.invoke_drag_from(p.at.1, p.held);
                    app.invoke_drag_to(y);
                }
                Step::Rows if app.get_dragging() => app.invoke_drag_to(y),
                Step::Rows => {
                    // Esc ended the drag. The rest of the press does nothing.
                    if let Some(p) = self.state.borrow_mut().press.as_mut() {
                        p.mode = Mode::Idle;
                    }
                }
                Step::StartSwipe => {
                    if let Some(t) = p.target {
                        app.set_held(true);
                        app.set_swipe_id(t.id);
                        app.set_swipe_live(true);
                        app.set_swipe_dx(p.slide());
                    }
                }
                Step::Swipe => app.set_swipe_dx(p.slide()),
                Step::Wait => {}
            }
        }
        let mut s = self.state.borrow_mut();
        if let Some(sc) = &mut s.scroll {
            let offset = y - sc.anchor.1;
            if offset.abs() > SLOP || (x - sc.anchor.0).abs() > SLOP {
                sc.dragged = true;
            }
            let v = speed(offset);
            let dir = if v > 0.0 {
                1
            } else if v < 0.0 {
                -1
            } else {
                0
            };
            drop(s);
            if let Some(app) = self.app.upgrade() {
                app.set_autoscroll_dir(dir);
            }
        }
        press.is_some_and(|p| p.swallows())
    }

    /// A wheel or touchpad scroll of (dx, dy) logical pixels; positive dx
    /// moves content right. A sideways scroll over a message slides it like
    /// a swipe; it ends when the scroll stops, or at `done`. Returns true
    /// when Slint must not see the scroll.
    pub fn wheel(self: &Rc<Self>, dx: f32, dy: f32, done: bool) -> bool {
        let Some(app) = self.app.upgrade() else {
            return false;
        };
        let mut s = self.state.borrow_mut();
        if let Some(w) = s.wheel.as_mut() {
            if w.target.is_some_and(|t| !t.swipe) && dy.abs() > dx.abs() {
                // Nothing here slides: the scroll goes on as a scroll.
                s.wheel = None;
                drop(s);
                self.wheel_timer.stop();
                return false;
            }
            // The axis is locked: up and down wait for the swipe to end.
            w.dx += dx;
            let shown = w.target.filter(|t| t.swipe).map(|t| slide(w.dx, t.mine));
            drop(s);
            if let Some(px) = shown {
                app.set_swipe_dx(px);
            }
        } else {
            if dx.abs() <= dy.abs() || s.press.is_some() || s.scroll.is_some() {
                return false;
            }
            let (x, y) = s.pointer;
            drop(s);
            if !app.invoke_hold_target(x, y) || app.get_counts().total > 0 {
                return false;
            }
            let request = app.invoke_probe(x, y);
            self.state.borrow_mut().wheel = Some(Wheel {
                request,
                target: None,
                dx,
            });
        }
        if done {
            self.end_wheel(true);
        } else {
            let this = Rc::downgrade(self);
            self.wheel_timer
                .start(TimerMode::SingleShot, WHEEL_IDLE, move || {
                    if let Some(this) = this.upgrade() {
                        this.end_wheel(true);
                    }
                });
        }
        true
    }

    fn end_wheel(&self, commit: bool) {
        self.wheel_timer.stop();
        let Some(w) = self.state.borrow_mut().wheel.take() else {
            return;
        };
        let Some(app) = self.app.upgrade() else {
            return;
        };
        if let Some(t) = w.target.filter(|t| t.swipe) {
            self.end_swipe(&app);
            if commit && let Some(action) = swipe_action(w.dx, t.mine) {
                app.invoke_action(action.into(), t.id);
            }
        }
    }

    /// The sliding message springs back.
    fn end_swipe(&self, app: &App) {
        app.set_swipe_live(false);
        app.set_swipe_id(-1);
        app.set_swipe_dx(0.0);
    }

    /// Esc stops autoscroll and cancels a swipe. Returns true when it did.
    pub fn escape(&self) -> bool {
        let Some(app) = self.app.upgrade() else {
            return false;
        };
        if app.get_chat_dragging() {
            app.invoke_cancel_chat_drag();
            return true;
        }
        let swiping = {
            let mut s = self.state.borrow_mut();
            let pressed = s.press.as_mut().filter(|p| p.mode == Mode::Swipe);
            let swiping = pressed.is_some();
            if let Some(p) = pressed {
                p.mode = Mode::Idle;
            }
            swiping || s.wheel.as_ref().is_some_and(|w| w.target.is_some())
        };
        if swiping {
            self.end_wheel(false);
            self.end_swipe(&app);
            return true;
        }
        let scrolling = self.scrolling();
        if scrolling {
            self.stop_scroll();
        }
        scrolling
    }

    /// Stop everything, for example when the window loses focus.
    pub fn cancel(&self) {
        if let Some(app) = self.app.upgrade() {
            if app.get_chat_dragging() {
                app.invoke_cancel_chat_drag();
            }
            self.finish(&app, false);
        }
        self.end_wheel(false);
        self.stop_scroll();
        let mut s = self.state.borrow_mut();
        s.swallow = None;
        s.last_click = None;
    }

    fn fire_hold(&self) {
        let at = {
            let s = self.state.borrow();
            let Some(p) = s.press else { return };
            if !p.still() || p.mode != Mode::Still {
                return;
            }
            p.at
        };
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let (x, y) = at;
        if !app.invoke_hold_target(x, y) {
            return;
        }
        if let Some(p) = self.state.borrow_mut().press.as_mut() {
            p.hold();
        }
        app.set_held(true);
        app.invoke_hold_at(x, y);
    }

    fn start_scroll(self: &Rc<Self>, app: &App, x: f32, y: f32, side: bool) {
        let now = Instant::now();
        self.state.borrow_mut().scroll = Some(Scroll {
            anchor: (x, y),
            side,
            since: now,
            last: now,
            dragged: false,
        });
        app.set_autoscroll_x(x);
        app.set_autoscroll_y(y);
        app.set_autoscroll_dir(0);
        app.set_autoscroll(true);
        let this = Rc::downgrade(self);
        self.scroll_timer
            .start(TimerMode::Repeated, FRAME, move || {
                if let Some(this) = this.upgrade() {
                    this.tick();
                }
            });
    }

    fn tick(&self) {
        let (step, side, anchor) = {
            let mut s = self.state.borrow_mut();
            let pointer = s.pointer;
            let Some(sc) = &mut s.scroll else { return };
            let now = Instant::now();
            // Cap the step, so a stalled frame does not jump the history.
            let dt = (now - sc.last).min(FRAME * 4).as_secs_f32();
            sc.last = now;
            (speed(pointer.1 - sc.anchor.1) * dt, sc.side, sc.anchor)
        };
        if step == 0.0 {
            return;
        }
        let Some(app) = self.app.upgrade() else {
            return;
        };
        if side {
            // The panel's lists scroll as a wheel turned at the anchor would.
            app.window()
                .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(anchor.0, anchor.1),
                    delta_x: 0.0,
                    delta_y: -step,
                });
        } else {
            app.invoke_scroll_by(step);
        }
    }

    fn stop_scroll(&self) {
        self.scroll_timer.stop();
        if self.state.borrow_mut().scroll.take().is_some()
            && let Some(app) = self.app.upgrade()
        {
            app.set_autoscroll(false);
        }
    }
}

/// Whether a winit event is a key going down.
pub fn key_down(event: &slint::winit_030::winit::event::WindowEvent) -> bool {
    use slint::winit_030::winit::event::{ElementState, WindowEvent};
    matches!(event, WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed)
}

/// Slint drops every key while nothing has the focus. That happens when the
/// item with the focus goes away, such as a clicked message that scrolls out
/// of the list. `restore` then finds it a new place. Call before each key.
pub fn keep_focus(window: &slint::Window, restore: impl FnOnce()) {
    use slint::private_unstable_api::re_exports::WindowInner;
    let focused = WindowInner::from_pub(window).focus_item.borrow().upgrade();
    if focused.is_none() {
        restore();
    }
}

/// [`keep_focus`] for the main window. Dialogs and the lock screen keep
/// their own focus.
pub fn keep_app_focus(app: &App) {
    let free = app.get_modal().is_empty()
        && app.get_onboarding().is_empty()
        && !app.global::<crate::Locker>().get_locked();
    if free {
        keep_focus(app.window(), || app.invoke_restore_focus());
    }
}

/// Feed the window's raw pointer events to `gestures`. Events that start or
/// stop autoscroll do not reach Slint. Everything else passes through.
///
/// `on_focus` hears when the window gains or loses focus.
pub fn install(app: &App, gestures: Rc<Gestures>, on_focus: impl Fn(bool) + 'static) {
    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
            keyboard::{Key, NamedKey},
        },
    };
    let weak = app.as_weak();
    app.window().on_winit_window_event(move |window, event| {
        if key_down(event)
            && let Some(app) = weak.upgrade()
        {
            keep_app_focus(&app);
        }
        #[cfg(target_os = "macos")]
        if crate::mac_window::translate(window, event) {
            return EventResult::PreventDefault;
        }
        let scale = window.scale_factor() as f64;
        let consumed = match event {
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(scale);
                gestures.moved(p.x, p.y)
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * LINE, y * LINE),
                    MouseScrollDelta::PixelDelta(p) => {
                        let p = p.to_logical::<f32>(scale);
                        (p.x, p.y)
                    }
                };
                gestures.wheel(dx, dy, *phase == TouchPhase::Ended)
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    MouseButton::Right => Button::Right,
                    _ => Button::Other,
                };
                match state {
                    ElementState::Pressed => {
                        let (x, y) = gestures.pointer();
                        gestures.press(button, x, y)
                    }
                    ElementState::Released => gestures.release(button),
                }
            }
            WindowEvent::Touch(touch) => {
                let p = touch.location.to_logical::<f32>(scale);
                match touch.phase {
                    TouchPhase::Started => gestures.press(Button::Left, p.x, p.y),
                    TouchPhase::Moved => gestures.moved(p.x, p.y),
                    TouchPhase::Ended | TouchPhase::Cancelled => gestures.release(Button::Left),
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                gestures.escape()
            }
            WindowEvent::DroppedFile(path) => {
                crate::media::dropped(path.clone());
                false
            }
            // Minimizing resizes the window to nothing. See src/idle.rs.
            WindowEvent::Resized(_) => {
                crate::idle::minimized(window.is_minimized());
                false
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    gestures.cancel();
                }
                on_focus(*focused);
                false
            }
            _ => false,
        };
        if consumed {
            EventResult::PreventDefault
        } else {
            EventResult::Propagate
        }
    });
}

#[cfg(test)]
mod press_tests {
    use super::*;

    #[test]
    fn a_chat_row_press_with_jitter_stays_a_click() {
        assert!(!row_drag(0.0, 0.0), "a still press is a click");
        assert!(!row_drag(3.0, -2.0), "hand jitter is a click");
        assert!(!row_drag(5.0, 5.0), "7 px on a diagonal is a click");
        assert!(!row_drag(-8.0, 0.0), "the slop itself is a click");
        assert!(!row_drag(0.0, 8.0));
    }

    #[test]
    fn a_chat_row_press_past_the_slop_drags() {
        assert!(row_drag(8.5, 0.0));
        assert!(row_drag(0.0, -9.0));
        assert!(row_drag(6.0, 6.0), "8.5 px on a diagonal drags");
    }

    fn target(spot: Spot, mine: bool) -> Target {
        Target {
            id: 7,
            mine,
            spot,
            swipe: true,
            top: 100.0,
            bottom: 160.0,
            file: if spot == Spot::Media { 7 } else { -1 },
        }
    }

    /// A press at (500, 130) whose row answered with `target`.
    fn press(target: Target) -> (Press, Instant) {
        let now = Instant::now();
        let mut p = Press::new(500.0, 130.0, 1, now);
        p.answer(1, target);
        (p, now)
    }

    #[test]
    fn a_move_past_the_lock_picks_an_axis() {
        let (mut p, now) = press(target(Spot::Bubble, false));
        assert_eq!(p.moved(503.0, 135.0, now), Step::Wait, "inside the lock");
        assert_eq!(p.mode, Mode::Still);
        assert!(!p.swallows());
        assert_eq!(p.moved(502.0, 140.0, now), Step::StartRows);
        assert_eq!(p.moved(520.0, 150.0, now), Step::Rows);
        assert_eq!(
            p.moved(700.0, 140.0, now),
            Step::Rows,
            "sideways later stays a row drag"
        );
        assert!(p.swallows());

        let (mut p, now) = press(target(Spot::Row, false));
        assert_eq!(p.moved(510.0, 133.0, now), Step::StartSwipe);
        assert_eq!(
            p.moved(520.0, 260.0, now),
            Step::Swipe,
            "up and down stay a swipe"
        );
        assert_eq!(p.slide(), 20.0);
    }

    #[test]
    fn holding_still_selects_and_a_drag_extends_from_it() {
        let (mut p, now) = press(target(Spot::Bubble, false));
        assert_eq!(p.moved(502.0, 128.0, now), Step::Wait);
        assert!(p.hold(), "a small wobble still holds");
        assert!(p.held && p.swallows());
        // Sideways after a hold neither swipes nor drags.
        assert_eq!(p.moved(560.0, 131.0, now), Step::Wait);
        assert_eq!(p.mode, Mode::Still);
        assert_eq!(p.moved(560.0, 100.0, now), Step::StartRows);
        assert!(p.held, "the drag knows the press already selected its row");

        let (mut p, now) = press(target(Spot::Bubble, false));
        p.moved(500.0, 140.0, now);
        assert!(!p.hold(), "a press that moved never holds");
    }

    #[test]
    fn a_hold_on_text_drags_messages_at_once() {
        let (mut p, now) = press(target(Spot::Text, false));
        assert!(p.hold());
        assert_eq!(p.moved(500.0, 145.0, now), Step::StartRows);
    }

    #[test]
    fn text_keeps_the_drag_until_it_leaves_the_bubble() {
        let (mut p, now) = press(target(Spot::Text, false));
        assert_eq!(
            p.moved(540.0, 132.0, now),
            Step::Wait,
            "sideways selects text"
        );
        assert_eq!(p.mode, Mode::Owned);
        assert!(!p.swallows());
        assert_eq!(p.moved(420.0, 159.0, now), Step::Wait, "still inside");
        assert_eq!(
            p.moved(420.0, 160.0, now),
            Step::StartRows,
            "below the bubble"
        );
        assert_eq!(p.moved(420.0, 300.0, now), Step::Rows);

        let (mut p, now) = press(target(Spot::Text, true));
        assert_eq!(p.moved(500.0, 110.0, now), Step::Wait);
        assert_eq!(
            p.moved(500.0, 99.0, now),
            Step::StartRows,
            "above the bubble"
        );
    }

    #[test]
    fn controls_keep_sideways_drags() {
        let (mut p, now) = press(target(Spot::Control, false));
        assert_eq!(p.moved(520.0, 131.0, now), Step::Wait);
        assert_eq!(p.mode, Mode::Owned);
        assert_eq!(
            p.moved(520.0, 400.0, now),
            Step::Wait,
            "a seek drag stays a seek"
        );

        let (mut p, now) = press(target(Spot::Control, false));
        assert_eq!(p.moved(500.0, 150.0, now), Step::StartRows);
    }

    #[test]
    fn swipes_go_toward_the_reply_only() {
        // Incoming messages slide right.
        let (mut p, now) = press(target(Spot::Bubble, false));
        assert_eq!(p.moved(490.0, 131.0, now), Step::Wait, "left does nothing");
        assert_eq!(p.mode, Mode::Still);
        assert_eq!(
            p.moved(480.0, 160.0, now),
            Step::StartRows,
            "a later vertical move still drags"
        );

        // Yours slide right to reply and left for message info.
        let (mut p, now) = press(target(Spot::Bubble, true));
        assert_eq!(p.moved(470.0, 131.0, now), Step::StartSwipe);
        assert_eq!(p.slide(), -30.0);
        assert_eq!(p.action(), None, "short of the reach");
        p.moved(500.0 - REACH, 131.0, now);
        assert_eq!(p.action(), Some("message-info"));
        p.moved(530.0, 131.0, now);
        assert_eq!(p.slide(), 30.0, "back past the start, to the right");
        assert_eq!(p.action(), None);
        p.moved(500.0 + REACH, 131.0, now);
        assert_eq!(p.action(), Some("reply"));
        let (mut p, now) = press(target(Spot::Bubble, true));
        assert_eq!(p.moved(510.0, 131.0, now), Step::StartSwipe);

        // An incoming message has no message info.
        let (mut p, now) = press(target(Spot::Bubble, false));
        p.moved(500.0 + REACH, 131.0, now);
        assert_eq!(p.action(), Some("reply"));
        p.moved(500.0 - REACH, 131.0, now);
        assert_eq!(p.slide(), 0.0);
        assert_eq!(p.action(), None);

        // No swipe while selecting: only up and down start something.
        let mut quiet = target(Spot::Bubble, false);
        quiet.swipe = false;
        let (mut p, now) = press(quiet);
        assert_eq!(p.moved(560.0, 131.0, now), Step::Wait);
        assert_eq!(p.mode, Mode::Still);
    }

    #[test]
    fn the_slide_holds_back_past_the_reach() {
        assert_eq!(slide(30.0, false), 30.0);
        assert_eq!(slide(-30.0, false), 0.0);
        assert_eq!(slide(-30.0, true), -30.0);
        assert_eq!(slide(30.0, true), 30.0);
        assert_eq!(slide(REACH, false), REACH);
        let past = slide(REACH + 50.0, false);
        assert!(past > REACH && past < REACH + 50.0);
        assert_eq!(slide(1000.0, false), MAX_SLIDE);
        assert_eq!(slide(-1000.0, true), -MAX_SLIDE);
        assert_eq!(slide(1000.0, true), MAX_SLIDE);
        assert_eq!(swipe_action(REACH, false), Some("reply"));
        assert_eq!(swipe_action(REACH, true), Some("reply"));
        assert_eq!(swipe_action(-REACH, true), Some("message-info"));
        assert_eq!(swipe_action(-REACH, false), None);
        assert_eq!(swipe_action(REACH - 1.0, false), None);
        assert_eq!(swipe_action(1.0 - REACH, true), None);
    }

    #[test]
    fn a_press_waits_for_its_row_then_treats_it_as_empty_space() {
        let now = Instant::now();
        let mut p = Press::new(500.0, 130.0, 1, now);
        assert_eq!(p.moved(520.0, 131.0, now), Step::Wait, "no answer yet");
        p.answer(2, target(Spot::Bubble, false));
        assert_eq!(p.target, None, "an old probe's answer is ignored");
        let later = now + PROBE_WAIT;
        assert_eq!(
            p.moved(530.0, 131.0, later),
            Step::Wait,
            "no swipe without a row"
        );
        assert_eq!(p.moved(530.0, 170.0, later), Step::StartRows);

        let mut p = Press::new(500.0, 130.0, 1, now);
        p.reprobe(3, later);
        assert_eq!(
            p.moved(500.0, 150.0, later),
            Step::Wait,
            "a new probe waits again"
        );
        p.answer(3, target(Spot::Bubble, false));
        assert_eq!(p.moved(500.0, 151.0, later), Step::StartRows);
    }

    #[test]
    fn a_row_reports_a_file_with_the_message_that_holds_it() {
        assert_eq!(Spot::parse("media:42"), (Spot::Media, 42));
        assert_eq!(Spot::parse("media:"), (Spot::Media, -1));
        assert_eq!(Spot::parse("bubble"), (Spot::Bubble, -1));
        assert_eq!(Spot::parse("text"), (Spot::Text, -1));
        assert_eq!(Spot::parse("anything"), (Spot::Row, -1));
    }

    #[test]
    fn a_file_acts_as_the_bubble_inside_the_history() {
        // Up or down selects messages.
        let (mut p, now) = press(target(Spot::Media, false));
        assert_eq!(p.moved(502.0, 140.0, now), Step::StartRows);
        // Sideways the way it slides swipes to reply.
        let (mut p, now) = press(target(Spot::Media, false));
        assert_eq!(p.moved(512.0, 132.0, now), Step::StartSwipe);
        assert_eq!(p.action(), None);
        p.moved(500.0 + REACH, 132.0, now);
        assert_eq!(p.action(), Some("reply"));
        // A hold still selects it.
        let (mut p, _) = press(target(Spot::Media, false));
        assert!(p.hold());
    }

    #[test]
    fn a_press_on_a_file_that_leaves_the_history_drags_it_out_once() {
        // An incoming photo pulled left, over the chat list: it cannot
        // slide that way, so the press is still free when it leaves.
        let (mut p, now) = press(target(Spot::Media, false));
        assert_eq!(p.moved(470.0, 132.0, now), Step::Wait);
        assert_eq!(p.left(), Step::DragOut);
        assert_eq!((p.mode, p.file()), (Mode::Out, Some(7)));
        assert!(p.swallows(), "Slint must not see the drag");
        assert_eq!(p.left(), Step::Wait, "once per press");
        assert_eq!(p.moved(300.0, 140.0, now), Step::Wait);
        assert_eq!(p.action(), None, "the release does nothing");

        // Your photo swiped right past the window's edge: the swipe gives
        // way to the drag and never acts.
        let (mut p, now) = press(target(Spot::Media, true));
        assert_eq!(p.moved(520.0, 131.0, now), Step::StartSwipe);
        p.moved(900.0, 131.0, now);
        assert_eq!(p.left(), Step::DragOut);
        assert_eq!(p.action(), None, "no message info after a drag");
    }

    #[test]
    fn leaving_the_history_while_selecting_text_rows_or_after_a_hold_stays_put() {
        // Rows picked first: edge scrolling keeps the drag.
        let (mut p, now) = press(target(Spot::Media, false));
        p.moved(500.0, 150.0, now);
        assert_eq!(p.left(), Step::Wait);
        assert_eq!(p.mode, Mode::Rows);
        // A held press selected its message; leaving does not drag.
        let (mut p, _) = press(target(Spot::Media, false));
        p.hold();
        assert_eq!(p.left(), Step::Wait);
        // Off a file, leaving never drags.
        for spot in [Spot::Bubble, Spot::Row, Spot::Text, Spot::Control] {
            let (mut p, now) = press(target(spot, false));
            p.moved(470.0, 131.0, now);
            assert_eq!(p.left(), Step::Wait, "{spot:?}");
        }
        // Before the row answers, the press cannot know it is on a file.
        let now = Instant::now();
        let mut p = Press::new(500.0, 130.0, 1, now);
        assert_eq!(p.left(), Step::Wait);
        // Esc ended the press.
        let (mut p, now) = press(target(Spot::Media, true));
        p.moved(520.0, 131.0, now);
        p.mode = Mode::Idle;
        assert_eq!(p.left(), Step::Wait);
    }
}
