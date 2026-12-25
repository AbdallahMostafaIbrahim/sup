//! Toasts: short notices over the conversation. Each one leaves after a
//! few seconds, and one that reports a problem stays longer. Hovering the stack pauses every timer. A toast
//! can carry one action, such as Undo.
//!
//! [`Toasts`] holds the order and the timers and takes the time as an
//! argument, so tests run without a clock. [`Stack`] mirrors it into a
//! Slint model and wakes itself when the next toast is due.

use crate::{App, ToastItem};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

/// How long a plain toast stays.
pub const PLAIN: Duration = Duration::from_millis(4000);
/// A toast with an action stays longer, so there is time to use it.
pub const WITH_ACTION: Duration = Duration::from_millis(6500);
/// Bad news stays longest: the reader has to understand it and act.
pub const PROBLEM: Duration = Duration::from_millis(8000);
/// How long a leaving toast keeps its row while it fades out.
pub const EXIT: Duration = Duration::from_millis(220);
/// Toasts on screen at once. A new one past this pushes the oldest out.
pub const MAX: usize = 3;

/// A button on a toast: its label and the inbox action it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub label: &'static str,
    pub run: &'static str,
}

/// Undo the last chat change. See `Inbox::undo_chats`.
pub const UNDO_CHATS: Action = Action {
    label: "Undo",
    run: "undo-chats",
};

/// Bring back the shortcuts that "Reset all" cleared.
pub const UNDO_KEYS: Action = Action {
    label: "Undo",
    run: "undo-keys",
};

/// Bring back the quick reply that was just deleted.
pub const UNDO_QUICK: Action = Action {
    label: "Undo",
    run: "undo-quick",
};

/// Whether a notice reports something that went wrong. Every notice of a
/// failure opens with one of these, or names what blocked it.
pub fn is_problem(text: &str) -> bool {
    [
        "Could not",
        "Sup could not",
        "Sup is busy",
        "WhatsApp stopped",
        "WhatsApp refused",
        "None of",
    ]
    .iter()
    .any(|s| text.starts_with(s))
        || [
            "blocked the",
            "is off for Sup",
            "could not be",
            "was not sent",
            "failed",
        ]
        .iter()
        .any(|s| text.contains(s))
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub id: u32,
    pub text: String,
    pub action: Option<Action>,
    /// Time left before it leaves, as of `since`.
    left: Duration,
    /// When the timer last started. `None` while paused.
    since: Option<Instant>,
    /// When it started to leave.
    leaving: Option<Instant>,
}

impl Toast {
    pub fn leaving(&self) -> bool {
        self.leaving.is_some()
    }

    fn due(&self) -> Option<Instant> {
        match self.leaving {
            Some(at) => Some(at + EXIT),
            None => self.since.map(|s| s + self.left),
        }
    }
}

#[derive(Debug, Default)]
pub struct Toasts {
    /// Oldest first.
    list: Vec<Toast>,
    next: u32,
    paused: bool,
}

impl Toasts {
    pub fn list(&self) -> &[Toast] {
        &self.list
    }

    /// Toasts still showing, newest first.
    pub fn showing(&self) -> impl Iterator<Item = &Toast> {
        self.list.iter().rev().filter(|t| !t.leaving())
    }

    /// The newest toast still showing.
    pub fn newest(&self) -> Option<&Toast> {
        self.showing().next()
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Add a toast and return its ID. The same text as a showing toast
    /// moves that toast to the front and restarts its timer instead.
    pub fn push(&mut self, text: &str, action: Option<Action>, now: Instant) -> u32 {
        let life = if is_problem(text) {
            PROBLEM
        } else if action.is_some() {
            WITH_ACTION
        } else {
            PLAIN
        };
        let since = (!self.paused).then_some(now);
        // One change can be undone at a time, the last. An older toast must
        // not offer to undo it under another change's name.
        if action.is_some() {
            for t in self.list.iter_mut().filter(|t| t.action == action) {
                t.action = None;
            }
        }
        if let Some(i) = self
            .list
            .iter()
            .position(|t| !t.leaving() && t.text == text)
        {
            let mut t = self.list.remove(i);
            t.action = action;
            t.left = life;
            t.since = since;
            let id = t.id;
            self.list.push(t);
            return id;
        }
        self.next += 1;
        self.list.push(Toast {
            id: self.next,
            text: text.to_string(),
            action,
            left: life,
            since,
            leaving: None,
        });
        // Past the cap, the oldest showing toasts leave.
        let extra = self.showing().count().saturating_sub(MAX);
        for t in self.list.iter_mut().filter(|t| !t.leaving()).take(extra) {
            t.leaving = Some(now);
        }
        self.next
    }

    /// Pause every timer while the pointer is over the stack, and resume
    /// with the time each toast had left.
    pub fn hover(&mut self, over: bool, now: Instant) {
        if over == self.paused {
            return;
        }
        self.paused = over;
        for t in self.list.iter_mut().filter(|t| !t.leaving()) {
            if over {
                if let Some(s) = t.since.take() {
                    t.left = t.left.saturating_sub(now - s);
                }
            } else {
                t.since = Some(now);
            }
        }
    }

    /// Start a toast leaving. Returns false when it was not showing.
    pub fn dismiss(&mut self, id: u32, now: Instant) -> bool {
        match self.list.iter_mut().find(|t| t.id == id && !t.leaving()) {
            Some(t) => {
                t.leaving = Some(now);
                true
            }
            None => false,
        }
    }

    /// Esc: the newest toast leaves. Returns its ID.
    pub fn dismiss_newest(&mut self, now: Instant) -> Option<u32> {
        let id = self.newest()?.id;
        self.dismiss(id, now);
        Some(id)
    }

    /// Every toast leaves at once, without the fade.
    pub fn clear(&mut self) {
        self.list.clear();
        self.paused = false;
    }

    /// Start due toasts leaving and drop those that finished. Returns true
    /// when anything changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let before = (self.list.len(), self.showing().count());
        for t in &mut self.list {
            if !t.leaving() && t.due().is_some_and(|d| d <= now) {
                t.leaving = Some(now);
            }
        }
        self.list
            .retain(|t| t.leaving.is_none_or(|at| now < at + EXIT));
        before != (self.list.len(), self.showing().count())
    }

    /// How long until the next toast is due, if any is.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.list
            .iter()
            .filter_map(Toast::due)
            .min()
            .map(|d| d.saturating_duration_since(now))
    }

    /// Rows for the UI, oldest first. `depth` counts from the newest
    /// showing toast, which is 0.
    pub fn items(&self) -> Vec<ToastItem> {
        let mut depth = self.showing().count() as i32;
        self.list
            .iter()
            .map(|t| {
                if !t.leaving() {
                    depth -= 1;
                }
                ToastItem {
                    id: t.id as i32,
                    text: t.text.as_str().into(),
                    action: t.action.as_ref().map(|a| a.label).unwrap_or("").into(),
                    depth: depth.max(0),
                    problem: is_problem(&t.text),
                    leaving: t.leaving(),
                }
            })
            .collect()
    }
}

/// The toast stack on screen.
pub struct Stack {
    toasts: RefCell<Toasts>,
    model: Rc<VecModel<ToastItem>>,
    timer: Timer,
    app: RefCell<Option<slint::Weak<App>>>,
    me: RefCell<Weak<Stack>>,
}

impl Stack {
    pub fn new() -> Rc<Self> {
        let stack = Rc::new(Self {
            toasts: RefCell::default(),
            model: Rc::new(VecModel::default()),
            timer: Timer::default(),
            app: RefCell::default(),
            me: RefCell::default(),
        });
        *stack.me.borrow_mut() = Rc::downgrade(&stack);
        stack
    }

    /// Show the stack in `app`.
    pub fn attach(&self, app: &App) {
        *self.app.borrow_mut() = Some(app.as_weak());
        app.set_toasts(self.model.clone().into());
        self.sync();
    }

    pub fn toasts(&self) -> std::cell::Ref<'_, Toasts> {
        self.toasts.borrow()
    }

    pub fn push(&self, text: &str, action: Option<Action>) {
        self.toasts
            .borrow_mut()
            .push(&crate::os::text(text), action, Instant::now());
        self.sync();
    }

    pub fn hover(&self, over: bool) {
        self.toasts.borrow_mut().hover(over, Instant::now());
        self.sync();
    }

    pub fn dismiss(&self, id: u32) {
        if self.toasts.borrow_mut().dismiss(id, Instant::now()) {
            self.sync();
        }
    }

    /// Returns true when a toast left.
    pub fn dismiss_newest(&self) -> bool {
        let left = self
            .toasts
            .borrow_mut()
            .dismiss_newest(Instant::now())
            .is_some();
        if left {
            self.sync();
        }
        left
    }

    pub fn clear(&self) {
        self.toasts.borrow_mut().clear();
        self.sync();
    }

    /// The action of a showing toast.
    pub fn action(&self, id: u32) -> Option<Action> {
        self.toasts
            .borrow()
            .showing()
            .find(|t| t.id == id)
            .and_then(|t| t.action.clone())
    }

    /// Bring the model and the timer up to date.
    fn sync(&self) {
        let now = Instant::now();
        self.toasts.borrow_mut().tick(now);
        let items = self.toasts.borrow().items();
        // Update rows in place, so the toasts already on screen keep
        // their elements and animate to their new depth.
        let mut i = 0;
        while i < self.model.row_count() {
            let id = self.model.row_data(i).map(|r| r.id);
            match items.iter().find(|t| Some(t.id) == id) {
                Some(t) => {
                    if self.model.row_data(i).as_ref() != Some(t) {
                        self.model.set_row_data(i, t.clone());
                    }
                    i += 1;
                }
                None => {
                    self.model.remove(i);
                }
            }
        }
        for t in &items {
            if !(0..self.model.row_count())
                .any(|r| self.model.row_data(r).map(|x| x.id) == Some(t.id))
            {
                self.model.push(t.clone());
            }
        }
        let app = self.app.borrow().as_ref().and_then(|w| w.upgrade());
        if let Some(app) = &app {
            let toasts = self.toasts.borrow();
            let newest = toasts.newest();
            app.set_notice(newest.map(|t| t.text.as_str()).unwrap_or("").into());
        }
        match self.toasts.borrow().wait(now) {
            Some(wait) => {
                let me = self.me.borrow().clone();
                self.timer.start(
                    TimerMode::SingleShot,
                    wait + Duration::from_millis(1),
                    move || {
                        if let Some(stack) = me.upgrade() {
                            stack.sync();
                        }
                    },
                );
            }
            None => self.timer.stop(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(t: &Toasts) -> Vec<&str> {
        t.showing().map(|t| t.text.as_str()).collect()
    }

    #[test]
    fn stacks_newest_first_and_caps_at_three() {
        let now = Instant::now();
        let mut t = Toasts::default();
        for text in ["one", "two", "three", "four"] {
            t.push(text, None, now);
        }
        assert_eq!(texts(&t), ["four", "three", "two"]);
        // The pushed-out toast fades before its row goes.
        assert_eq!(t.list().len(), 4);
        assert!(t.list()[0].leaving());
        t.tick(now + EXIT);
        assert_eq!(t.list().len(), 3);
        let depths: Vec<i32> = t.items().iter().map(|i| i.depth).collect();
        assert_eq!(depths, [2, 1, 0]);
    }

    #[test]
    fn the_same_text_moves_to_the_front() {
        let now = Instant::now();
        let mut t = Toasts::default();
        let a = t.push("busy", None, now);
        t.push("other", None, now);
        let again = t.push("busy", None, now + Duration::from_secs(3));
        assert_eq!(a, again);
        assert_eq!(texts(&t), ["busy", "other"]);
        // Its timer restarted: it outlives the other toast.
        t.tick(now + PLAIN);
        assert_eq!(texts(&t), ["busy"]);
    }

    #[test]
    fn toasts_expire_and_leave() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push("plain", None, now);
        t.push("undo", Some(UNDO_CHATS), now);
        assert_eq!(t.wait(now), Some(PLAIN));
        assert!(!t.tick(now + PLAIN - Duration::from_millis(1)));
        assert!(t.tick(now + PLAIN));
        assert_eq!(texts(&t), ["undo"]);
        assert!(t.tick(now + PLAIN + EXIT));
        assert_eq!(t.list().len(), 1);
        t.tick(now + WITH_ACTION);
        t.tick(now + WITH_ACTION + EXIT);
        assert!(t.list().is_empty());
        assert_eq!(t.wait(now), None);
    }

    #[test]
    fn hovering_pauses_every_timer() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push("a", None, now);
        let s = Duration::from_secs(1);
        t.hover(true, now + s);
        // Paused toasts never come due.
        assert_eq!(t.wait(now + s), None);
        t.tick(now + PLAIN * 5);
        assert_eq!(texts(&t), ["a"]);
        // A toast added while paused waits too.
        t.push("b", None, now + 2 * s);
        t.hover(false, now + 10 * s);
        // "a" had 3 s left; "b" its full time.
        assert!(!t.tick(now + 13 * s - Duration::from_millis(1)));
        t.tick(now + 13 * s);
        assert_eq!(texts(&t), ["b"]);
        t.tick(now + 10 * s + PLAIN);
        assert!(texts(&t).is_empty());
    }

    #[test]
    fn dismissing_starts_the_fade() {
        let now = Instant::now();
        let mut t = Toasts::default();
        let a = t.push("a", None, now);
        t.push("b", Some(UNDO_CHATS), now);
        assert_eq!(t.dismiss_newest(now).map(|id| id > a), Some(true));
        assert_eq!(texts(&t), ["a"]);
        assert!(t.dismiss(a, now));
        assert!(!t.dismiss(a, now), "already leaving");
        assert_eq!(t.dismiss_newest(now), None);
        let rows = t.items();
        assert!(rows.iter().all(|r| r.leaving));
        t.tick(now + EXIT);
        assert!(t.list().is_empty());
    }
}
