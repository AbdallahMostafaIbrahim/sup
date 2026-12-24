//! Search by meaning: Settings → Search and the engine's status. The
//! results are in `search.rs`.

use super::Inbox;
use crate::{App, Meaning};
use slint::ComponentHandle;
use sup_core::file_size;
use sup_engine::{
    Request,
    meaning::{Ask, Phase, Status},
};

fn percent(part: u64, whole: u64) -> u64 {
    part.min(whole) * 100 / whole.max(1)
}

/// The status line and the bar's fill for a phase.
fn words(s: &Status) -> (String, f32) {
    let done = percent(s.done, s.total);
    match &s.phase {
        Phase::Off => (String::new(), -1.0),
        Phase::Downloading { got, total } => (
            format!(
                "Downloading the model: {} of {}",
                file_size(*got),
                file_size(*total)
            ),
            *got as f32 / (*total).max(1) as f32,
        ),
        Phase::Indexing => (
            format!("Indexing messages: {done}%. New ones first"),
            done as f32 / 100.0,
        ),
        Phase::Paused => (
            format!("Indexing waits until the PC is plugged in: {done}%"),
            done as f32 / 100.0,
        ),
        Phase::Ready => ("Ready. New messages join on their own".into(), -1.0),
        Phase::Failed(why) => (why.clone(), -1.0),
    }
}

impl Inbox {
    /// A button or the switch in Settings → Search.
    pub fn meaning_act(&mut self, app: &App, action: &str) {
        let ask = match action {
            "on" => Ask::On,
            "off" => Ask::Off,
            "retry" => Ask::Retry,
            "remove" => Ask::Remove,
            _ => Ask::Status,
        };
        if self.backend.is_some() {
            self.ask(app, Request::Meaning(ask));
        } else {
            let ui = app.global::<Meaning>();
            ui.set_note("The offline demo has no archive to search".into());
        }
    }

    pub(super) fn meaning_status(&mut self, app: &App, s: Status) {
        let (status, progress) = words(&s);
        let on = s.phase != Phase::Off;
        let ui = app.global::<Meaning>();
        ui.set_on(on);
        ui.set_note(
            if on {
                "Turning it off deletes the index".into()
            } else if s.model_bytes >= s.download_bytes {
                "The model is already on this PC".into()
            } else {
                format!("Downloads a {} model once", file_size(s.download_bytes))
            }
            .into(),
        );
        ui.set_status(status.into());
        ui.set_progress(progress);
        ui.set_downloading(matches!(s.phase, Phase::Downloading { .. }));
        ui.set_failed(matches!(s.phase, Phase::Failed(_)));
        ui.set_index_size(file_size(s.index_bytes).into());
        ui.set_model_size(file_size(s.model_bytes).into());
        ui.set_stored(s.index_bytes + s.model_bytes > 0);
        self.meaning_ready(
            app,
            matches!(s.phase, Phase::Indexing | Phase::Paused | Phase::Ready),
        );
    }
}
