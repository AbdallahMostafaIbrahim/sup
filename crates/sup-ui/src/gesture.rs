//! Pointer gestures over the message history: press and hold to select a
//! message, a double-click beside it to reply, a triple-click to select all
//! its text, middle-button autoscroll, and right-clicks that open a
//! message's menu, text included, or replace an open menu. In split view
//! the second pane takes the same clicks: the first press makes it the
//! working pane, whose history then sits under the pointer.
//!
//! Message text takes ordinary presses for text selection, so Slint items
//! never see a press that lands on it. These gestures watch the window's raw
//! pointer events instead (see [`install`]) and hand hit testing back to the
//! UI through `hold-at` and `in-history`.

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
/// right-click there makes it the working pane.
const SETTLE: Duration = Duration::from_millis(60);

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

struct Scroll {
    anchor: (f32, f32),
    since: Instant,
    last: Instant,
    dragged: bool,
}

#[derive(Default)]
struct State {
    pointer: (f32, f32),
    /// Where a pending hold started.
    hold: Option<(f32, f32)>,
    /// The current press already selected a message.
    held: bool,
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
}

impl Gestures {
    pub fn new(app: &App) -> Rc<Self> {
        Rc::new(Self {
            app: app.as_weak(),
            state: Default::default(),
            hold_timer: Timer::default(),
            scroll_timer: Timer::default(),
        })
    }

    pub fn pointer(&self) -> (f32, f32) {
        self.state.borrow().pointer
    }

    pub fn scrolling(&self) -> bool {
        self.state.borrow().scroll.is_some()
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
                self.cancel_hold();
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
                // press. Further clicks land on its messages in the main
                // history, so double- and triple-clicks work as there.
                if app.invoke_split_target(x, y) {
                    app.invoke_split_activate();
                    self.state.borrow_mut().swallow = Some(Button::Left);
                    return true;
                }
                if clicks > 1 && app.invoke_hold_target(x, y) && app.get_counts().total == 0 {
                    if clicks == 2 {
                        // Beside the bubble this replies. On the text the
                        // press goes on, and the text selects a word.
                        app.invoke_reply_at(x, y);
                    } else {
                        // The whole message, not the paragraph the text
                        // would pick, so this press stops here.
                        app.invoke_select_text_at(x, y);
                        self.state.borrow_mut().swallow = Some(Button::Left);
                        return true;
                    }
                }
                if app.invoke_hold_target(x, y) {
                    self.state.borrow_mut().hold = Some((x, y));
                    let this = Rc::downgrade(self);
                    self.hold_timer.start(TimerMode::SingleShot, HOLD, move || {
                        if let Some(this) = this.upgrade() {
                            this.fire_hold();
                        }
                    });
                }
                false
            }
            Button::Middle => {
                self.cancel_hold();
                if !app.invoke_in_history(x, y) {
                    return false;
                }
                self.start_scroll(&app, x, y);
                self.state.borrow_mut().swallow = Some(Button::Middle);
                true
            }
            Button::Right => {
                self.cancel_hold();
                // A right-click closes the open menu or picker, so the item
                // under it opens its own menu at once. The menu's
                // full-window backdrop never sees it.
                let modal = app.get_modal();
                if modal == "menu" || modal == "emoji" {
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
                self.cancel_hold();
                false
            }
        }
    }

    /// Returns true when the release is consumed.
    pub fn release(&self, button: Button) -> bool {
        if button == Button::Left {
            self.cancel_hold();
            let held = std::mem::take(&mut self.state.borrow_mut().held);
            if held {
                // Slint handles this release after we return. Clear the flag
                // afterwards, so the release does not toggle the selection.
                let app = self.app.clone();
                Timer::single_shot(Duration::ZERO, move || {
                    if let Some(app) = app.upgrade() {
                        app.set_held(false);
                    }
                });
            }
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

    pub fn moved(&self, x: f32, y: f32) {
        let mut s = self.state.borrow_mut();
        s.pointer = (x, y);
        if let Some((hx, hy)) = s.hold
            && ((x - hx).powi(2) + (y - hy).powi(2)).sqrt() > SLOP
        {
            s.hold = None;
            self.hold_timer.stop();
        }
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
    }

    /// Esc stops autoscroll. Returns true when it did.
    pub fn escape(&self) -> bool {
        if let Some(app) = self.app.upgrade()
            && app.get_chat_dragging()
        {
            app.invoke_cancel_chat_drag();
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
        if let Some(app) = self.app.upgrade()
            && app.get_chat_dragging()
        {
            app.invoke_cancel_chat_drag();
        }
        self.cancel_hold();
        self.stop_scroll();
        let mut s = self.state.borrow_mut();
        s.swallow = None;
        s.last_click = None;
    }

    fn cancel_hold(&self) {
        self.state.borrow_mut().hold = None;
        self.hold_timer.stop();
    }

    fn fire_hold(&self) {
        let Some((x, y)) = self.state.borrow_mut().hold.take() else {
            return;
        };
        let Some(app) = self.app.upgrade() else {
            return;
        };
        if !app.invoke_hold_target(x, y) {
            return;
        }
        self.state.borrow_mut().held = true;
        app.set_held(true);
        app.invoke_hold_at(x, y);
    }

    fn start_scroll(self: &Rc<Self>, app: &App, x: f32, y: f32) {
        let now = Instant::now();
        self.state.borrow_mut().scroll = Some(Scroll {
            anchor: (x, y),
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
        let step = {
            let mut s = self.state.borrow_mut();
            let pointer = s.pointer;
            let Some(sc) = &mut s.scroll else { return };
            let now = Instant::now();
            // Cap the step, so a stalled frame does not jump the history.
            let dt = (now - sc.last).min(FRAME * 4).as_secs_f32();
            sc.last = now;
            speed(pointer.1 - sc.anchor.1) * dt
        };
        if step != 0.0
            && let Some(app) = self.app.upgrade()
        {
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

/// Feed the window's raw pointer events to `gestures`. Events that start or
/// stop autoscroll do not reach Slint. Everything else passes through.
///
/// `on_focus` hears when the window gains or loses focus.
pub fn install(app: &App, gestures: Rc<Gestures>, on_focus: impl Fn(bool) + 'static) {
    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            event::{ElementState, MouseButton, TouchPhase, WindowEvent},
            keyboard::{Key, NamedKey},
        },
    };
    app.window().on_winit_window_event(move |window, event| {
        let scale = window.scale_factor() as f64;
        let consumed = match event {
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(scale);
                gestures.moved(p.x, p.y);
                false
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
                    TouchPhase::Moved => {
                        gestures.moved(p.x, p.y);
                        false
                    }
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
