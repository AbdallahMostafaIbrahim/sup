//! Speech to text's place in the app: one [`Speech`] for the whole process,
//! which assistants reach through [`crate::mcp`], and its row in Settings →
//! Assistants. See docs/speech.md.
//!
//! Without a mock or live engine nothing is installed. Without the model on
//! disk this costs one look at a file.

use crate::{App, Speech as Row, look};
use slint::{ComponentHandle, Timer};
use std::{
    cell::RefCell,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use sup_core::file_size;
use sup_mcp::Transcript;
use sup_speech::{Fault, Phase, Setup, Speech, Status};

static SPEECH: OnceLock<Speech> = OnceLock::new();
/// A refresh waits on the event loop.
static WAITING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static UI: RefCell<Option<slint::Weak<App>>> = const { RefCell::new(None) };
}

/// Prepare speech to text for `mode`, `--mock` or `--live`.
pub fn install(app: &App, mode: &str) {
    if !matches!(mode, "--mock" | "--live") {
        return;
    }
    UI.with(|u| *u.borrow_mut() = Some(app.as_weak()));
    let root = sup_platform::data_dir().join(mode.trim_start_matches('-'));
    SPEECH.get_or_init(|| Speech::new(root, Setup::default(), changed));
    app.global::<Row>().on_act(|action| {
        let action = action.to_string();
        // The panel calls this while it builds its rows.
        Timer::single_shot(Duration::ZERO, move || act(&action));
    });
}

fn act(action: &str) {
    let Some(speech) = SPEECH.get() else { return };
    match action {
        "install" => speech.install(),
        "pause" => speech.pause(),
        "remove" => drop(speech.remove()),
        _ => refresh(),
    }
}

/// The account's data is gone, so the model goes too.
pub fn forget() {
    if let Some(s) = SPEECH.get() {
        s.remove();
    }
}

/// The status changed, on any thread.
fn changed() {
    if !WAITING.swap(true, Ordering::AcqRel) && slint::invoke_from_event_loop(refresh).is_err() {
        WAITING.store(false, Ordering::Release);
    }
}

fn refresh() {
    WAITING.store(false, Ordering::Release);
    let app = UI.with(|u| u.borrow().as_ref().and_then(slint::Weak::upgrade));
    if let (Some(app), Some(s)) = (app, SPEECH.get()) {
        show(&app, &s.status());
    }
}

pub(crate) fn show(app: &App, s: &Status) {
    let row = app.global::<Row>();
    let (phase, status) = match &s.phase {
        Phase::Missing if s.stored > 0 => (
            "missing",
            format!("Paused: {} of {}", file_size(s.stored), file_size(s.size)),
        ),
        Phase::Missing => (
            "missing",
            format!("Downloads a {} model once", file_size(s.size)),
        ),
        Phase::Downloading { got, total } => (
            "downloading",
            format!("Downloading: {} of {}", file_size(*got), file_size(*total)),
        ),
        Phase::Ready => ("ready", format!("Ready. Uses {}", file_size(s.stored))),
        Phase::Removing => ("removing", "Deleting the model".into()),
        Phase::Failed(why) => ("failed", why.clone()),
        Phase::Unsupported(why) => ("unsupported", (*why).into()),
    };
    if let Phase::Downloading { got, total } = s.phase {
        row.set_progress(got as f32 / total.max(1) as f32);
    }
    row.set_phase(phase.into());
    row.set_status(crate::os::text(&status).into());
    row.set_started(s.stored > 0);
}

/// A made-up state for screenshots.
pub fn pretend(app: &App, state: &str) {
    let size = 1400 << 20;
    let (phase, stored) = match state {
        "paused" => (Phase::Missing, size / 3),
        "downloading" => {
            let got = size / 3;
            (Phase::Downloading { got, total: size }, got)
        }
        "ready" => (Phase::Ready, size),
        "failed" => {
            let why = "The model server could not be reached. Check your connection";
            (Phase::Failed(why.into()), size / 3)
        }
        _ => (Phase::Missing, 0),
    };
    show(
        app,
        &Status {
            phase,
            stored,
            size,
        },
    );
}

/// Whether assistants can use it now.
pub fn state() -> sup_mcp::Speech {
    match SPEECH.get().map(|s| s.status().phase) {
        Some(Phase::Ready) => sup_mcp::Speech::Ready,
        Some(Phase::Downloading { got, total }) => {
            sup_mcp::Speech::Downloading(got * 100 / total.max(1))
        }
        Some(Phase::Failed(why)) => sup_mcp::Speech::Broken(why),
        Some(Phase::Unsupported(why)) => sup_mcp::Speech::Broken(why.into()),
        Some(Phase::Missing | Phase::Removing) | None => sup_mcp::Speech::Missing,
    }
}

/// What a file says. Blocking.
pub fn transcribe(
    bytes: &[u8],
    language: Option<&str>,
    stop: Arc<AtomicBool>,
) -> Result<Transcript, String> {
    let speech = SPEECH.get().ok_or("Speech to text is not available")?;
    let sound = look::sound(bytes)?;
    match speech.transcribe(sound, language, stop) {
        Ok(heard) => Ok(Transcript {
            pieces: heard.pieces.into_iter().map(|p| (p.at, p.text)).collect(),
            model: speech.model().into(),
        }),
        Err(Fault::Failed(why)) => Err(why),
        Err(Fault::Stopped) => Err("Speech to text was stopped".into()),
        Err(Fault::Missing | Fault::Downloading(_)) => {
            Err("The speech model is not on this PC".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::{Key, WindowEvent};
    use std::rc::Rc;

    #[test]
    fn settings_show_the_state_and_send_the_choices() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().unwrap();
        app.show().unwrap();
        let row = app.global::<Row>();
        let asked = Rc::new(RefCell::new(vec![]));
        let log = asked.clone();
        row.on_act(move |a| log.borrow_mut().push(a.to_string()));
        let key = |text: slint::SharedString| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        let press = || {
            key(" ".into());
            key(Key::Shift.into());
            asked.take()
        };
        // Tab goes from the sections to the assistants' switch, then here:
        // the levels rest while it is off.
        app.global::<crate::Assistants>().set_available(true);
        app.set_settings_section(10);
        app.set_modal("settings".into());
        key(Key::Shift.into());
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
        key(Key::Tab.into());
        key(Key::Tab.into());
        assert_eq!(asked.take(), ["status"], "opening the page asks");

        pretend(&app, "missing");
        assert_eq!(row.get_status(), "Downloads a 1.4 GB model once");
        assert_eq!(press(), ["install"]);
        // The focus stays on the button while its words change.
        pretend(&app, "downloading");
        assert!(row.get_progress() > 0.3 && row.get_progress() < 0.4);
        assert_eq!(press(), ["pause"]);
        pretend(&app, "paused");
        assert!(row.get_status().starts_with("Paused: "));
        assert_eq!(press(), ["install"]);
        pretend(&app, "failed");
        assert_eq!(press(), ["install"]);
        // What arrived can go too. Deleting asks once more.
        key(Key::Tab.into());
        assert!(press().is_empty());
        assert_eq!(press(), ["remove"]);
    }

    #[test]
    fn assistants_can_name_every_language_the_model_knows() {
        assert_eq!(sup_mcp::LANGUAGES, sup_speech::LANGUAGES);
    }
}
