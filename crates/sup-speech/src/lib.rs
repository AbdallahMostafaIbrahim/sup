//! Turns speech into text on this PC, in Arabic, English and twelve other
//! languages.
//!
//! [`Speech`] owns everything: the download the user asks for, the thread
//! that runs the model, and the model's place in memory. Without the model
//! on disk nothing here runs. [`Engine`] is what turns sound into words;
//! [`local`] is the only one, and tests bring their own. Nothing sends
//! sound or text anywhere. See docs/speech.md.

pub mod local;
pub mod model;
mod split;

pub use split::{PIECE, RATE};

use model::Model;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// The languages the model knows. It finds the language on its own when
/// none is named.
pub const LANGUAGES: [&str; 14] = [
    "ar", "en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi",
];

/// Free space to leave after the download.
const RESERVE: u64 = 500 << 20;
/// Progress is told at most this often.
const REPORT_GAP: Duration = Duration::from_millis(500);

/// Sound to words, one piece of at most [`PIECE`] at a time.
pub trait Engine: Send {
    /// `sound` is mono at [`RATE`]. `language` is one of [`LANGUAGES`].
    fn hear(&mut self, sound: &[f32], language: Option<&str>) -> Result<String, String>;
}

/// Opens an engine from the model's file.
pub type Loader = Arc<dyn Fn(&Path) -> Result<Box<dyn Engine>, String> + Send + Sync>;

/// Fetches the model into a data folder. Tests replace it.
pub type Download = Arc<
    dyn Fn(&Model, &Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> Result<(), sup_update::Error>
        + Send
        + Sync,
>;

/// What speech to text runs on. Tests replace every part.
#[derive(Clone)]
pub struct Setup {
    pub model: Model,
    pub load: Loader,
    pub download: Download,
    /// The model leaves memory after this long without work.
    pub idle: Duration,
    /// Why this PC cannot run the model, if it cannot.
    pub unsupported: Option<&'static str>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            model: model::pinned(),
            load: Arc::new(local::load),
            download: Arc::new(|model, root, stop, progress| {
                let client = sup_update::fetch::Client::plain();
                model.download(&client, root, stop, progress)
            }),
            idle: Duration::from_secs(2 * 60),
            unsupported: local::unsupported(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Not on this PC, or only in part.
    Missing,
    Downloading {
        got: u64,
        total: u64,
    },
    Ready,
    Removing,
    Failed(String),
    /// This PC cannot run it.
    Unsupported(&'static str),
}

/// The state for Settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub phase: Phase,
    /// Bytes on disk, an unfinished download included.
    pub stored: u64,
    /// Bytes the whole download takes.
    pub size: u64,
}

/// A part of a transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// Where it starts, in seconds.
    pub at: f64,
    pub text: String,
}

/// What a recording says. Empty without speech.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
    /// One per stretch of up to 35 seconds.
    pub pieces: Vec<Piece>,
}

impl Heard {
    pub fn text(&self) -> String {
        let all: Vec<&str> = self.pieces.iter().map(|p| p.text.as_str()).collect();
        all.join(" ")
    }
}

/// Why there is no transcript.
#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// The user has not downloaded the model.
    Missing,
    /// The model is on its way, this many percent.
    Downloading(u64),
    /// The caller stopped it.
    Stopped,
    Failed(String),
}

struct Job {
    sound: Vec<f32>,
    language: Option<String>,
    stop: Arc<AtomicBool>,
    done: mpsc::Sender<Result<Heard, Fault>>,
}

struct Worker {
    jobs: mpsc::Sender<Job>,
    thread: JoinHandle<()>,
}

struct State {
    phase: Phase,
    /// Counts downloads, so a stopped one changes nothing.
    run: u32,
    /// Stops the running download.
    stop: Arc<AtomicBool>,
    /// The thread that holds the model, while it is in memory.
    worker: Option<Worker>,
    /// The file's hash matched since Sup started.
    verified: bool,
}

struct Inner {
    root: PathBuf,
    setup: Setup,
    changed: Box<dyn Fn() + Send + Sync>,
    /// Ends the piece-by-piece work when the model goes.
    closing: AtomicBool,
    state: Mutex<State>,
}

/// Speech to text on this PC. Clones share one model.
#[derive(Clone)]
pub struct Speech(Arc<Inner>);

impl Speech {
    /// `root` is the data folder. `changed` is called from any thread after
    /// the status changes.
    pub fn new(root: PathBuf, setup: Setup, changed: impl Fn() + Send + Sync + 'static) -> Self {
        let phase = match setup.unsupported {
            Some(why) => Phase::Unsupported(why),
            None if setup.model.present(&root) => Phase::Ready,
            None => Phase::Missing,
        };
        Self(Arc::new(Inner {
            root,
            setup,
            changed: Box::new(changed),
            closing: AtomicBool::new(false),
            state: Mutex::new(State {
                phase,
                run: 0,
                stop: Arc::default(),
                worker: None,
                verified: false,
            }),
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> Status {
        let phase = self.state().phase.clone();
        Status {
            phase,
            stored: self.0.setup.model.disk_bytes(&self.0.root),
            size: self.0.setup.model.file.size,
        }
    }

    /// The name of the model, for keeping transcripts apart.
    pub fn model(&self) -> &str {
        &self.0.setup.model.id
    }

    /// Download the model, or go on with a download that stopped.
    pub fn install(&self) {
        let (run, stop) = {
            let mut s = self.state();
            if !matches!(s.phase, Phase::Missing | Phase::Failed(_)) {
                return;
            }
            let model = &self.0.setup.model;
            let total = model.file.size;
            let need = total.saturating_sub(model.disk_bytes(&self.0.root));
            s.run += 1;
            if sup_platform::free_space(&self.0.root).is_some_and(|free| free < need + RESERVE) {
                s.phase = Phase::Failed("There is not enough free disk space for the model".into());
                drop(s);
                return (self.0.changed)();
            }
            s.stop = Arc::default();
            s.verified = false;
            s.phase = Phase::Downloading {
                got: total - need,
                total,
            };
            (s.run, s.stop.clone())
        };
        (self.0.changed)();
        let me = self.clone();
        let spawned = std::thread::Builder::new()
            .name("sup-speech-model".into())
            .spawn(move || me.fetch(run, &stop));
        if let Err(e) = spawned {
            self.finish(
                run,
                Phase::Failed(format!("Could not start the download: {e}")),
            );
        }
    }

    fn fetch(&self, run: u32, stop: &AtomicBool) {
        let mut last = Instant::now();
        let setup = &self.0.setup;
        let result = (setup.download)(&setup.model, &self.0.root, stop, &mut |got, total| {
            if last.elapsed() >= REPORT_GAP {
                last = Instant::now();
                self.finish(run, Phase::Downloading { got, total });
            }
        });
        match result {
            Ok(()) => self.finish(run, Phase::Ready),
            Err(sup_update::Error::Stopped) => {}
            Err(e) => self.finish(run, Phase::Failed(why(&e))),
        }
    }

    /// Set the phase unless another download or a removal came since.
    fn finish(&self, run: u32, phase: Phase) {
        {
            let mut s = self.state();
            if s.run != run || !matches!(s.phase, Phase::Downloading { .. }) {
                return;
            }
            s.phase = phase;
        }
        (self.0.changed)();
    }

    /// Stop the download and keep what arrived, for the next
    /// [`Speech::install`].
    pub fn pause(&self) {
        {
            let mut s = self.state();
            if !matches!(s.phase, Phase::Downloading { .. }) {
                return;
            }
            s.run += 1;
            s.stop.store(true, Ordering::Relaxed);
            s.phase = Phase::Missing;
        }
        (self.0.changed)();
    }

    /// Delete the model from memory and disk. The work happens on another
    /// thread, which this returns.
    pub fn remove(&self) -> Option<JoinHandle<()>> {
        let worker = {
            let mut s = self.state();
            if matches!(s.phase, Phase::Removing) {
                return None;
            }
            s.run += 1;
            s.stop.store(true, Ordering::Relaxed);
            s.verified = false;
            s.phase = Phase::Removing;
            self.0.closing.store(true, Ordering::Relaxed);
            s.worker.take()
        };
        (self.0.changed)();
        let me = self.clone();
        std::thread::Builder::new()
            .name("sup-speech-remove".into())
            .spawn(move || {
                // Windows keeps a file that is mapped into memory, so the
                // model leaves memory first.
                if let Some(Worker { jobs, thread }) = worker {
                    drop(jobs);
                    let _ = thread.join();
                }
                let result = me.remove_files();
                {
                    let mut s = me.state();
                    me.0.closing.store(false, Ordering::Relaxed);
                    s.phase = match (result, me.0.setup.unsupported) {
                        (Err(e), _) => Phase::Failed(format!("Could not delete the model: {e}")),
                        (_, Some(why)) => Phase::Unsupported(why),
                        _ => Phase::Missing,
                    };
                }
                (me.0.changed)();
            })
            .ok()
    }

    /// A stopped download closes its file within a moment.
    fn remove_files(&self) -> std::io::Result<()> {
        let mut tries = 20;
        loop {
            match self.0.setup.model.remove(&self.0.root) {
                Err(_) if tries > 0 => tries -= 1,
                other => return other,
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Write down what `sound` says. Blocks until it is done. `sound` is
    /// mono at [`RATE`]. Calls take turns. Setting `stop` ends one within
    /// the piece it is at.
    pub fn transcribe(
        &self,
        sound: Vec<f32>,
        language: Option<&str>,
        stop: Arc<AtomicBool>,
    ) -> Result<Heard, Fault> {
        let (done, answer) = mpsc::channel();
        let job = Job {
            sound,
            language: language.map(str::to_owned),
            stop,
            done,
        };
        {
            let mut s = self.state();
            match &s.phase {
                Phase::Ready => {}
                Phase::Missing | Phase::Removing => return Err(Fault::Missing),
                Phase::Downloading { got, total } => {
                    return Err(Fault::Downloading(got * 100 / (*total).max(1)));
                }
                Phase::Failed(why) => return Err(Fault::Failed(why.clone())),
                Phase::Unsupported(why) => return Err(Fault::Failed((*why).into())),
            }
            if s.worker.is_none() {
                s.worker = Some(self.worker()?);
            }
            // The thread only leaves under this lock, so it takes the job.
            if let Some(w) = &s.worker {
                let _ = w.jobs.send(job);
            }
        }
        answer.recv().unwrap_or(Err(Fault::Missing))
    }

    fn worker(&self) -> Result<Worker, Fault> {
        let (jobs, todo) = mpsc::channel();
        let me = self.clone();
        let thread = std::thread::Builder::new()
            .name("sup-speech".into())
            .spawn(move || me.work(todo))
            .map_err(|e| Fault::Failed(format!("Could not start: {e}")))?;
        Ok(Worker { jobs, thread })
    }

    fn work(&self, todo: mpsc::Receiver<Job>) {
        sup_platform::background_thread();
        let mut engine = None;
        loop {
            let job = match todo.recv_timeout(self.0.setup.idle) {
                Ok(job) => job,
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    let mut s = self.state();
                    match todo.try_recv() {
                        Ok(job) => job,
                        Err(_) => {
                            s.worker = None;
                            return;
                        }
                    }
                }
            };
            let result = self.hear(&mut engine, &job);
            let _ = job.done.send(result);
        }
    }

    fn hear(&self, engine: &mut Option<Box<dyn Engine>>, job: &Job) -> Result<Heard, Fault> {
        let stopped = || {
            if self.0.closing.load(Ordering::Relaxed) {
                Err(Fault::Missing)
            } else if job.stop.load(Ordering::Relaxed) {
                Err(Fault::Stopped)
            } else {
                Ok(())
            }
        };
        stopped()?;
        let engine = match engine {
            Some(e) => e,
            None => engine.insert(self.open()?),
        };
        let mut pieces = vec![];
        for part in split::pieces(&job.sound) {
            stopped()?;
            let sound = &job.sound[part.clone()];
            if split::silent(sound) {
                continue;
            }
            let mut say = |language| {
                let text = engine.hear(sound, language).map_err(Fault::Failed)?;
                Ok::<_, Fault>(split::unloop(&text))
            };
            let (mut text, looped) = say(job.language.as_deref())?;
            if looped && job.language.is_some() {
                // The model got stuck. Left to itself it often does not.
                let (other, again) = say(None)?;
                if !again {
                    text = other;
                }
            }
            if !text.is_empty() {
                pieces.push(Piece {
                    at: part.start as f64 / f64::from(RATE),
                    text,
                });
            }
        }
        Ok(Heard { pieces })
    }

    fn open(&self) -> Result<Box<dyn Engine>, Fault> {
        let model = &self.0.setup.model;
        let verified = self.state().verified;
        if !verified {
            if model.verify(&self.0.root).is_err() {
                // Missing or damaged. Only a new download helps.
                let why = "The speech model is damaged. Download it again in Settings, Assistants";
                self.state().phase = Phase::Failed(why.into());
                let _ = model.remove(&self.0.root);
                (self.0.changed)();
                return Err(Fault::Failed(why.into()));
            }
            self.state().verified = true;
        }
        (self.0.setup.load)(&model.path(&self.0.root))
            .map_err(|e| Fault::Failed(format!("The speech model did not open: {e}")))
    }
}

fn why(e: &sup_update::Error) -> String {
    use sup_update::Error;
    match e {
        Error::Network(_) => "The model server could not be reached. Check your connection".into(),
        Error::Status(code) => format!("The model server answered {code}. Try again later"),
        Error::Mismatch(_) => "The download did not match the expected file. Try again".into(),
        Error::Io(e) => format!("The model could not be saved ({e})"),
        Error::Invalid(_) | Error::Signature => "The model server gave a wrong answer".into(),
        Error::Stopped => "The download was stopped".into(),
    }
}

#[cfg(test)]
mod tests;
