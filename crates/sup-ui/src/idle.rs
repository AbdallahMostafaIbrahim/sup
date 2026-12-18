//! Stop drawing what nobody can see.
//!
//! - Animated stickers play only while their row is on screen. bubble.slint
//!   checks the row against the history's visible height, so a row the list
//!   keeps just outside the viewport stops too, and the viewer stops them.
//! - A minimized window or one closed to the tray sets `Motion.hidden`.
//!   Stickers stop and a GIF in the viewer pauses until the window returns.
//!
//! `SUP_IDLE=<file>` measures it with an animated sticker on screen,
//! scrolled away, under the viewer and while minimized: whether a frame
//! animates, frames drawn and CPU time. Run it with `--mock`. The report is
//! a Markdown table.

use crate::{App, Motion, inbox::Inbox};
use slint::{ComponentHandle, Timer};
use std::{
    cell::{Cell, RefCell},
    fmt::Write,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

thread_local! {
    static APP: RefCell<slint::Weak<App>> = RefCell::new(Default::default());
    static MINIMIZED: Cell<bool> = const { Cell::new(false) };
    static TRAY: Cell<bool> = const { Cell::new(false) };
    /// Frames drawn since the window opened, for `SUP_IDLE`.
    static FRAMES: Cell<u64> = const { Cell::new(0) };
}

/// Remember the window. `in_tray` is true when Sup starts in the tray.
pub fn install(app: &App, in_tray: bool) {
    APP.with(|a| *a.borrow_mut() = app.as_weak());
    TRAY.with(|t| t.set(in_tray));
    apply();
}

/// The window was minimized or restored.
pub fn minimized(on: bool) {
    if MINIMIZED.with(|m| m.replace(on)) != on {
        apply();
    }
}

/// The window closed to the tray or came back from it.
pub fn in_tray(on: bool) {
    if TRAY.with(|t| t.replace(on)) != on {
        apply();
    }
}

/// Whether nobody can see the window.
pub fn hidden() -> bool {
    MINIMIZED.with(Cell::get) || TRAY.with(Cell::get)
}

fn apply() {
    let hidden = hidden();
    if let Some(app) = APP.with(|a| a.borrow().upgrade()) {
        app.global::<Motion>().set_hidden(hidden);
    }
    crate::video::set_hidden(hidden);
}

/// One measured stretch of the `SUP_IDLE` script.
struct Phase {
    name: &'static str,
    /// Frames the window drew. Zero where no desktop shows the window.
    frames: u64,
    /// Whether a fresh frame used an animation, so the window would ask
    /// for the next one at once.
    animating: bool,
    hidden: bool,
    cpu_ms: f64,
    seconds: f64,
}

/// How long each phase measures.
const PHASE: Duration = Duration::from_secs(3);
/// Time for a change to settle before its phase starts.
const SETTLE: Duration = Duration::from_millis(700);

/// Run the `SUP_IDLE` script after `delay`, then write `file` and quit.
pub fn schedule(app: &App, state: Rc<RefCell<Inbox>>, delay: Duration, file: PathBuf) {
    let weak = app.as_weak();
    Timer::single_shot(delay, move || {
        let Some(app) = weak.upgrade() else { return };
        // Nothing else sets a notifier.
        if let Err(e) = app.window().set_rendering_notifier(|s, _| {
            if matches!(s, slint::RenderingState::AfterRendering) {
                FRAMES.with(|f| f.set(f.get() + 1));
            }
        }) {
            eprintln!("SUP_IDLE: no frame count: {e}");
        }
        // Mira's mock chat ends with an animated sticker.
        let sticker = {
            let mut s = state.borrow_mut();
            sticker_row(&app, &mut s)
        };
        let Some(sticker) = sticker else {
            let _ = std::fs::write(&file, "No animated sticker in the mock chat.\n");
            let _ = slint::quit_event_loop();
            return;
        };
        let steps: Vec<Step> = vec![
            (
                "Sticker on screen",
                Box::new(move |app, _| app.invoke_reveal(sticker)),
            ),
            (
                "Sticker scrolled away",
                Box::new(|app, _| app.invoke_reveal(0)),
            ),
            ("Viewer open, sticker scrolled away", Box::new(open_viewer)),
            ("Viewer closed", Box::new(close_viewer)),
            (
                "Back on screen",
                Box::new(move |app, _| app.invoke_reveal(sticker)),
            ),
            ("Viewer over the sticker", Box::new(open_viewer)),
            (
                "Window minimized",
                Box::new(|app, s| {
                    close_viewer(app, s);
                    app.window().set_minimized(true);
                }),
            ),
            (
                "Window restored",
                Box::new(|app, _| app.window().set_minimized(false)),
            ),
        ];
        run(app.as_weak(), state, steps.into(), vec![], file);
    });
}

type Step = (&'static str, Box<dyn Fn(&App, &mut Inbox)>);

/// Open the viewer on the chat's first photo.
fn open_viewer(app: &App, s: &mut Inbox) {
    use slint::Model;
    let rows = app.get_messages();
    let photo = (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .find(|r| r.kind == "photo" && r.media_state != "gone")
        .map(|r| r.id);
    if let Some(id) = photo {
        s.open_photo(app, sup_core::MessageId(id as u32), None);
    }
}

fn close_viewer(app: &App, s: &mut Inbox) {
    app.set_modal("".into());
    s.viewer_closed(app);
}

fn run(
    weak: slint::Weak<App>,
    state: Rc<RefCell<Inbox>>,
    mut steps: std::collections::VecDeque<Step>,
    mut done: Vec<Phase>,
    file: PathBuf,
) {
    let Some(app) = weak.upgrade() else { return };
    let Some((name, step)) = steps.pop_front() else {
        let _ = std::fs::write(&file, report(&done));
        let _ = slint::quit_event_loop();
        return;
    };
    step(&app, &mut state.borrow_mut());
    Timer::single_shot(SETTLE, move || {
        // Without a desktop nothing draws, so a transition such as the
        // viewer's opening would start only at the check below. Draw once
        // here so it has finished by then.
        if let Some(app) = weak.upgrade() {
            let _ = app.window().take_snapshot();
        }
        let frames = FRAMES.with(Cell::get);
        let cpu = crate::measure::process::cpu();
        let start = Instant::now();
        Timer::single_shot(PHASE, move || {
            let Some(app) = weak.upgrade() else { return };
            let seconds = start.elapsed().as_secs_f64();
            let cpu_ms = (crate::measure::process::cpu() - cpu).as_secs_f64() * 1000.0;
            let frames = FRAMES.with(Cell::get) - frames;
            // Draw one frame off screen: the window then knows whether
            // anything in it animates.
            let _ = app.window().take_snapshot();
            done.push(Phase {
                name,
                frames,
                animating: app.window().has_active_animations(),
                hidden: hidden(),
                cpu_ms,
                seconds,
            });
            run(weak, state, steps, done, file);
        });
    });
}

/// Open Mira's mock chat and find the row of its animated sticker.
fn sticker_row(app: &App, s: &mut Inbox) -> Option<i32> {
    use slint::Model;
    if let Some(chat) = s
        .chats
        .iter()
        .position(|c| c.borrow().jid == crate::backend::MIRA)
    {
        s.open(app, chat);
    }
    let rows = app.get_messages();
    (0..rows.row_count())
        .rev()
        .find(|&i| rows.row_data(i).is_some_and(|r| r.kind == "sticker"))
        .map(|i| i as i32)
}

fn report(phases: &[Phase]) -> String {
    let mut out = String::from(
        "| Phase | Animating | Window hidden | Frames per second | CPU ms per second |\n\
         |---|---|---|---|---|\n",
    );
    let yes = |b: bool| if b { "Yes" } else { "No" };
    for p in phases {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {:.1} | {:.1} |",
            p.name,
            yes(p.animating),
            yes(p.hidden),
            p.frames as f64 / p.seconds,
            p.cpu_ms / p.seconds
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimizing_or_the_tray_hides_and_both_must_clear() {
        assert!(!hidden());
        minimized(true);
        assert!(hidden());
        in_tray(true);
        minimized(false);
        assert!(hidden(), "still in the tray");
        in_tray(false);
        assert!(!hidden());
    }
}
