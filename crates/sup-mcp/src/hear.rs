//! Voice notes, audio files and the sound of videos as text, for assistants
//! that cannot hear. The app turns sound into words with a model on this PC.
//! The archive keeps each transcript next to its message.
//!
//! A long recording takes longer than some clients let a call run. So the
//! work goes on when a call ends, and the next call for that message picks
//! it up. It stops when the server does.

use crate::{
    Fail, Outcome,
    catalog::{Args, TEXT_MAX},
    host::{Ctx, Done, lock},
    read,
    render::{NOTICE, Shown},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use sup_core::{MediaInfo, MediaKind};
use sup_engine::ask::View;
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

/// The languages a call may name. The app's model knows the same ones.
pub const LANGUAGES: [&str; 14] = [
    "ar", "en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi",
];
/// How long view_media waits for the words of a recording.
pub(crate) const VIEW_WAIT: Duration = Duration::from_secs(50);
/// Messages in work at once, for every program together.
const JOBS_MAX: usize = 60;
/// Recordings held in memory at once: one being heard, one on its way.
pub(crate) const TURNS: usize = 2;
/// Recent messages that tell a chat's language.
const RECENT: usize = 80;
/// Fewer messages with words than this do not tell. Then as many from each
/// of the newest other chats count too.
const FEW: usize = 10;
const OTHERS: usize = 20;

/// Whether the app can turn speech into text right now.
#[derive(Clone, Debug, PartialEq)]
pub enum Speech {
    Ready,
    /// The user has not downloaded the model.
    Missing,
    /// The model is on its way, this many percent.
    Downloading(u64),
    /// Why it does not work.
    Broken(String),
}

/// What a recording says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    /// Text and where it starts in seconds. Empty without speech.
    pub pieces: Vec<(f64, String)>,
    /// The model that wrote it.
    pub model: String,
}

impl Transcript {
    /// A short recording as plain text. A long one has a line for each
    /// piece, with its time.
    fn text(&self) -> String {
        if let [(_, one)] = &self.pieces[..] {
            return one.clone();
        }
        let mut out = String::new();
        for (at, text) in &self.pieces {
            let s = *at as u64;
            let gap = if out.is_empty() { "" } else { "\n" };
            let _ = write!(out, "{gap}[{}:{:02}] {text}", s / 60, s % 60);
        }
        out
    }
}

/// Work in progress by message ID. A failure stays until a call reports it.
pub(crate) type Jobs = Mutex<HashMap<i64, watch::Receiver<Option<Outcome<()>>>>>;

/// Stops the app's work when the server stops.
struct Halt(Arc<AtomicBool>);

impl Drop for Halt {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn audible(info: &MediaInfo) -> bool {
    let mime = info.mime.to_lowercase();
    matches!(info.kind, MediaKind::Voice | MediaKind::Audio)
        || mime.starts_with("audio/")
        || (!info.gif && (info.kind == MediaKind::Video || mime.starts_with("video/")))
}

/// The kept transcript of a message that may have one.
fn kept(v: &View, id: i64) -> Outcome<Option<String>> {
    let m = read::content(v, id)?;
    if !m.media.as_ref().is_some_and(audible) {
        return Err(Fail::new("no_sound", "This message has no sound."));
    }
    read::archive(v.archive.transcript(id))
}

/// Arabic when a fifth of what the chat writes is Arabic, since many mix it
/// with English. Without the hint the model takes some short Arabic notes
/// for Japanese or Italian. With it, English still comes out right. A chat
/// with few words follows the account's other recent chats.
fn language(v: &View, chat: &str) -> Outcome<Option<String>> {
    let (mut written, mut arabic) = (0, 0);
    let mut count = |chat: &str, recent| -> Outcome<usize> {
        for m in read::archive(v.archive.messages(chat, None, recent))? {
            let has = |f: fn(char) -> bool| usize::from(!m.deleted && m.text.chars().any(f));
            written += has(char::is_alphabetic);
            arabic += has(|c| matches!(c, '\u{600}'..='\u{6ff}') && c.is_alphabetic());
        }
        Ok(written)
    };
    if count(chat, RECENT)? < FEW {
        let mut chats = read::archive(v.archive.chats())?;
        chats.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
        for c in chats.iter().filter(|c| c.jid != chat).take(OTHERS) {
            count(&c.jid, FEW)?;
        }
    }
    Ok((arabic > 0 && arabic * 5 >= written).then(|| "ar".to_owned()))
}

/// `None` when the model is ready.
fn unready(speech: Speech) -> Option<Fail> {
    Some(match speech {
        Speech::Ready => return None,
        Speech::Missing => Fail::new(
            "no_speech_model",
            "Speech to text is not installed. The user can download it in Sup under Settings, Assistants. It runs on their computer. Without it, save_media with `as` set to wav gives a file other programs read.",
        ),
        Speech::Downloading(percent) => Fail::new(
            "not_ready",
            format!(
                "The speech model is downloading: {percent}%. Try again when get_status says it is ready."
            ),
        ),
        Speech::Broken(why) => Fail::new("speech_failed", why),
    })
}

/// Download, hear and keep one message.
async fn hear(ctx: &Ctx, id: i64, named: Option<String>) -> Outcome<()> {
    let _turn = ctx.shared.turns.acquire().await;
    let (m, _, bytes) = read::file(ctx, id, read::VIEW_MAX).await?;
    let hint = match named {
        Some(l) => Some(l),
        None => ctx.read(move |v| language(v, &m.chat)).await?,
    };
    let halt = Halt(Arc::default());
    let stop = halt.0.clone();
    let app = ctx.shared.app.clone();
    let heard = tokio::task::spawn_blocking(move || app.transcribe(&bytes, hint.as_deref(), stop))
        .await
        .map_err(|_| Fail::new("speech_failed", "Speech to text stopped. Try again."))?;
    let heard = heard.map_err(|why| {
        // The model may have gone while this waited.
        unready(ctx.shared.app.speech()).unwrap_or_else(|| Fail::new("speech_failed", why))
    })?;
    let (text, model) = (heard.text(), heard.model);
    let fits = ctx
        .read(move |v| read::archive(v.archive.set_transcript(id, &text, &model)))
        .await?;
    if fits {
        Ok(())
    } else {
        Err(Fail::new("not_available", "This message was deleted."))
    }
}

/// The running job for a message, or a new one.
fn job(ctx: &Ctx, id: i64, named: Option<String>) -> Outcome<watch::Receiver<Option<Outcome<()>>>> {
    let mut jobs = lock(&ctx.shared.jobs);
    if let Some(j) = jobs.get(&id) {
        return Ok(j.clone());
    }
    if jobs.len() >= JOBS_MAX {
        // Failures nobody asked about again.
        jobs.retain(|_, j| j.borrow().is_none() && j.has_changed().is_ok());
    }
    if jobs.len() >= JOBS_MAX {
        return Err(Fail::new(
            "busy",
            "Many recordings are being transcribed. Try again when some are done.",
        ));
    }
    let (tx, rx) = watch::channel(None);
    jobs.insert(id, rx.clone());
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let result = hear(&ctx, id, named).await;
        if result.is_ok() {
            lock(&ctx.shared.jobs).remove(&id);
        }
        let _ = tx.send(Some(result));
    });
    Ok(rx)
}

/// What became of the messages a call asked for. The rest are kept now.
pub(crate) struct Gathered {
    pub working: Vec<i64>,
    pub failed: Vec<(i64, Fail)>,
}

/// See that every message has its transcript, waiting up to `wait`.
/// `again` writes new ones.
pub(crate) async fn gather(
    ctx: &Ctx,
    ids: &[i64],
    named: Option<String>,
    again: bool,
    wait: Duration,
) -> Outcome<Gathered> {
    let until = Instant::now() + wait;
    let ask = ids.to_vec();
    let found = ctx
        .read(move |v| Ok(ask.iter().map(|id| (*id, kept(v, *id))).collect::<Vec<_>>()))
        .await?;
    let mut failed = vec![];
    let mut jobs = vec![];
    for (id, kept) in found {
        let running = lock(&ctx.shared.jobs).contains_key(&id);
        let started = match kept {
            Err(e) => Err(e),
            Ok(Some(_)) if !again && !running => continue,
            Ok(_) => match unready(ctx.shared.app.speech()) {
                Some(e) if !running => Err(e),
                _ => job(ctx, id, named.clone()),
            },
        };
        match started {
            Ok(rx) => jobs.push((id, rx)),
            Err(e) => failed.push((id, e)),
        }
    }
    let mut working = vec![];
    for (id, mut rx) in jobs {
        let done = timeout_at(until, rx.wait_for(Option::is_some)).await;
        let why = match done {
            Err(_) => {
                working.push(id);
                continue;
            }
            Ok(Ok(result)) => match result.as_ref() {
                Some(Err(e)) => e.clone(),
                _ => continue,
            },
            // The job ended without a word.
            Ok(Err(_)) => Fail::new("speech_failed", "Speech to text stopped. Try again."),
        };
        lock(&ctx.shared.jobs).remove(&id);
        failed.push((id, why));
    }
    Ok(Gathered { working, failed })
}

pub(crate) async fn transcribe(ctx: &Ctx, a: &Args) -> Outcome<Done> {
    let mut ids = vec![];
    for id in a.ints("message_ids") {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let named = a
        .word("language")
        .filter(|l| *l != "auto")
        .map(str::to_owned);
    let wait = Duration::from_secs(a.size("timeout_seconds", 50) as u64);
    let mut left = gather(ctx, &ids, named, a.on("again"), wait).await?;
    if left.failed.len() == ids.len() {
        // Nothing to show, so the call says why.
        return Err(left.failed.swap_remove(0).1);
    }
    ids.retain(|id| !left.working.contains(id) && !left.failed.iter().any(|(f, _)| f == id));
    let mut out = ctx
        .read(move |v| {
            let names = read::archive(v.archive.names())?;
            let mut rows = vec![];
            for id in &ids {
                rows.push(read::content(v, *id)?);
            }
            let shown = Shown {
                view: v,
                names: &names,
                text: TEXT_MAX as usize,
            };
            let (list, taken) = shown.page(&rows, false);
            let mut out = json!({"notice": NOTICE, "messages": list});
            if taken < rows.len() {
                out["not_shown"] = ids[taken..].into();
                out["note"] = "Some did not fit. Ask for them in another call.".into();
            }
            Ok(out)
        })
        .await?;
    if !left.failed.is_empty() {
        out["failed"] = left
            .failed
            .iter()
            .map(|(id, e)| json!({"message_id": id, "code": e.code, "message": e.message}))
            .collect();
    }
    if !left.working.is_empty() {
        out["working"] = left.working.into();
        out["note"] = Value::from(
            "Sup goes on with the messages in `working`. Call transcribe for them again, without `again`, to get them.",
        );
    }
    Ok(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_recordings_name_the_time_of_each_piece() {
        let mut t = Transcript {
            pieces: vec![(1.2, "أهلا".into())],
            model: "m".into(),
        };
        assert_eq!(t.text(), "أهلا");
        t.pieces.push((65.9, "hello".into()));
        assert_eq!(t.text(), "[0:01] أهلا\n[1:05] hello");
        t.pieces.clear();
        assert_eq!(t.text(), "");
    }
}
