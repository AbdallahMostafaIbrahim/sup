//! The local engine: transcribe.cpp on the processor, or the GPU of a Mac.

use crate::Engine;
use std::path::Path;
use transcribe_cpp::{
    Error, Model, RunOptions, Session, SessionOptions, TimestampKind, TranscriptStyle,
};

pub struct Local {
    session: Session,
}

/// The [`crate::Loader`] for the pinned model.
pub fn load(path: &Path) -> Result<Box<dyn Engine>, String> {
    // Off, or it writes to stderr.
    transcribe_cpp::disable_logging();
    let model = Model::load(path).map_err(|e| e.to_string())?;
    let options = SessionOptions {
        n_threads: threads(),
        ..Default::default()
    };
    let session = model.session_with(&options).map_err(|e| e.to_string())?;
    Ok(Box::new(Local { session }))
}

/// Half the processor's threads, so the PC stays usable.
fn threads() -> i32 {
    let all = std::thread::available_parallelism().map_or(4, |n| n.get());
    (all / 2).clamp(2, 8) as i32
}

/// The engine is built for processors with AVX2, from 2013 on. See
/// .cargo/config.toml.
pub fn unsupported() -> Option<&'static str> {
    #[cfg(target_arch = "x86_64")]
    if !(is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("f16c")
        && is_x86_feature_detected!("bmi2"))
    {
        return Some("This PC's processor is too old for speech to text");
    }
    None
}

impl Engine for Local {
    fn hear(&mut self, sound: &[f32], language: Option<&str>) -> Result<String, String> {
        let options = RunOptions {
            language: language.map(str::to_owned),
            timestamps: TimestampKind::None,
            // Every word as spoken.
            transcript_style: TranscriptStyle::Verbatim,
            ..Default::default()
        };
        match self.session.run(sound, &options) {
            Ok(said) => Ok(said.text),
            // Too many words for one piece, or the same words over and
            // over. What came before that still counts.
            Err(
                Error::OutputTruncated { partial, .. } | Error::OutputRepetition { partial, .. },
            ) => Ok(partial.map(|t| t.text).unwrap_or_default()),
            Err(e) => Err(e.to_string()),
        }
    }
}
