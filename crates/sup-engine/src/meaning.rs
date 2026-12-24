//! Search by meaning. Off until the user turns it on in Settings.
//!
//! While off there is no thread, no model and no index. While on, one
//! thread owns the index and the model. It sleeps until the archive
//! changes or a search arrives, and it drops the model and the codes from
//! memory after [`Setup::idle`] without work.
//!
//! - The model downloads only after [`Ask::On`]. Its files are checked
//!   against fixed hashes before they are used.
//! - Vectors of deleted, expired and edited messages go within
//!   [`Setup::sweep`], on battery too, and always before a search answers.
//! - New vectors are made in small batches with a pause after each. The
//!   first pass and new messages wait while [`Setup::pause`] says so, which
//!   the app sets to "on battery".
//! - Nothing here writes to the archive but the queue the archive's
//!   triggers fill. See [`sup_store::MeaningStore`].
//!
//! [`crate::Request::SearchMeaning`] always gets one
//! [`crate::Update::MeaningResults`] back, whatever the state.

use crate::{Engine, Update, Worker};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use sup_core::query::SearchFilter;
use sup_embed::{Embedder, Loader, model::Model};
use sup_store::{
    Batch, Cutoff, MeaningFiles, MeaningHit, MeaningStore, Scope, StoreError, StoredMessage,
};
use tokio::sync::mpsc as async_mpsc;

/// The saved state key that says the feature is on.
pub const ON_KEY: &str = "meaning.on";
/// Messages per batch.
const BATCH: usize = 16;
/// Characters per run of the model, so a stop or a search waits for a
/// fraction of a second at most.
const RUN_CHARS: usize = 2048;
/// This many waiting messages are embedded without waiting any longer, and
/// at most this many right before a search answers.
const ENOUGH: u64 = 64;
/// Progress goes to the UI at most this often.
const REPORT_GAP: Duration = Duration::from_millis(500);
/// A database held by another program is tried again after this long.
const LOCKED_WAIT: Duration = Duration::from_secs(5);
/// Free space to leave after the download.
const RESERVE: u64 = 500 << 20;

/// Fetches a model's files into a data folder. Tests replace it.
pub type Download = Arc<
    dyn Fn(&Model, &Path, &AtomicBool, &mut dyn FnMut(u64, u64)) -> Result<(), sup_update::Error>
        + Send
        + Sync,
>;

/// What the feature runs on. Tests replace every part.
#[derive(Clone)]
pub struct Setup {
    pub model: Model,
    pub load: Loader,
    pub download: Download,
    /// Whether indexing waits, as on battery.
    pub pause: Arc<dyn Fn() -> bool + Send + Sync>,
    /// How often a paused index looks again.
    pub pause_check: Duration,
    /// Vectors of changed messages go this long after the change.
    pub sweep: Duration,
    /// New messages wait this long, so one model load covers many.
    pub settle: Duration,
    /// The shortest rest after a batch. A slow batch rests as long as it
    /// took.
    pub rest: Duration,
    /// The model leaves memory after this long without work.
    pub idle: Duration,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            model: sup_embed::model::pinned(),
            load: Arc::new(sup_embed::local::load),
            download: Arc::new(|model, root, stop, progress| {
                let client = sup_update::fetch::Client::plain();
                model.download(&client, root, stop, progress)
            }),
            pause: Arc::new(|| false),
            pause_check: Duration::from_secs(60),
            sweep: Duration::from_secs(2),
            settle: Duration::from_secs(5 * 60),
            rest: Duration::from_millis(50),
            idle: Duration::from_secs(2 * 60),
        }
    }
}

/// What the user can do with the feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Report the state as [`Update::Meaning`].
    Status,
    /// Download the model if needed and build the index.
    On,
    /// Stop and delete the index. The model stays for next time.
    Off,
    /// Stop, and delete the index and the model, unfinished downloads
    /// included.
    Remove,
    /// Try again after [`Phase::Failed`].
    Retry,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Off,
    Downloading {
        got: u64,
        total: u64,
    },
    /// Making the first pass over the archive, or catching up.
    Indexing,
    /// Indexing waits for mains power.
    Paused,
    Ready,
    Failed(String),
}

/// The feature's state for Settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub phase: Phase,
    /// Messages the first pass covered, and all of them.
    pub done: u64,
    pub total: u64,
    /// Bytes on disk.
    pub index_bytes: u64,
    pub model_bytes: u64,
    /// Bytes the model's download takes.
    pub download_bytes: u64,
}

/// How far a search by meaning could look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    /// Every message.
    Full,
    /// The index is still being built, newest messages first.
    Partial { done: u64, total: u64 },
    /// The model is not ready: it is downloading or it failed.
    Unavailable,
    /// The feature is off.
    Off,
}

/// One message found by meaning.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub message: StoredMessage,
    /// Cosine of query and message, up to 1. Comparable within one model.
    pub score: f32,
}

/// Something from the thread, with the number of its run.
type Told = (u32, Out);

struct Query {
    filter: SearchFilter,
    limit: usize,
    scope: Scope,
}

enum Msg {
    /// The archive changed.
    Changed,
    Search(Box<Query>),
    Downloaded(Result<(), sup_update::Error>),
    Progress(u64, u64),
    Stop,
}

/// What the thread tells the engine.
pub(crate) enum Out {
    Status(Phase, u64, u64),
    Found {
        filter: SearchFilter,
        limit: usize,
        hits: Vec<MeaningHit>,
        coverage: Coverage,
    },
}

/// The engine's side: the thread while the feature is on, and the last
/// state it told.
pub(crate) struct Control {
    thread: Option<Thread>,
    status: Status,
    /// [`sup_store::Archive::changes`] when the thread last heard of one.
    changes: u64,
    pub out: (
        async_mpsc::UnboundedSender<Told>,
        async_mpsc::UnboundedReceiver<Told>,
    ),
    /// Counts threads, so late words from a stopped one are ignored.
    run: u32,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            thread: None,
            status: Status::default(),
            changes: 0,
            out: async_mpsc::unbounded_channel(),
            run: 0,
        }
    }
}

struct Thread {
    tx: mpsc::Sender<Msg>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Msg::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Engine {
    /// Ask for messages that mean `filter.text`, inside the filter's chat,
    /// sender and dates. The answer is one [`Update::MeaningResults`] with
    /// the same filter and limit.
    pub fn search_meaning(&self, filter: SearchFilter, limit: usize) -> bool {
        self.request(crate::Request::SearchMeaning { filter, limit })
    }
}

impl<P: Fn(Update)> Worker<P> {
    /// Start the thread at startup when the user left the feature on.
    pub(crate) fn meaning_resume(&mut self) {
        let on = self
            .report(self.store.archive.states())
            .unwrap_or_default()
            .iter()
            .any(|(k, v)| k == ON_KEY && v == "1");
        if on {
            self.meaning_start();
            return;
        }
        if self.meaning_files().disk_bytes() > 0 {
            // Turning it off did not finish last time.
            self.meaning_clear(false);
        }
        // Settings can name the download's size from its first frame.
        self.meaning_report();
    }

    fn meaning_files(&self) -> MeaningFiles {
        self.store.meaning_files(self.config.protector.clone())
    }

    fn meaning_start(&mut self) {
        self.meaning.thread = None;
        self.meaning.run += 1;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let indexer = Indexer {
            setup: self.config.meaning.clone(),
            root: self.config.root.clone(),
            files: self.meaning_files(),
            tx: tx.clone(),
            out: self.meaning.out.0.clone(),
            run: self.meaning.run,
            stop: stop.clone(),
            clock: self.config.clock.clone(),
            store: None,
            embedder: None,
            verified: false,
            used: Instant::now(),
            changed: None,
            pending: 0,
            pending_since: None,
            next: Instant::now(),
            paused: false,
            phase: Phase::Indexing,
            told: None,
        };
        self.meaning.changes = self.store.archive.changes();
        let handle = std::thread::Builder::new()
            .name("sup-meaning".into())
            .spawn(move || indexer.run(rx));
        match handle {
            Ok(handle) => {
                self.meaning.thread = Some(Thread {
                    tx,
                    stop,
                    handle: Some(handle),
                });
            }
            Err(e) => {
                self.meaning.status.phase = Phase::Failed(format!("Could not start: {e}"));
                self.meaning_report();
            }
        }
    }

    /// Stop the thread and delete the index, and the model too when
    /// `model` says so.
    fn meaning_clear(&mut self, model: bool) {
        let ran = self.meaning.thread.take().is_some();
        self.meaning.run += 1;
        let files = self.meaning_files();
        // Without an index there is nothing to clear, and opening the
        // archive again to look would be work for nothing.
        if ran || files.disk_bytes() > 0 {
            self.report(files.remove());
        }
        if model && let Err(e) = self.config.meaning.model.remove(&self.config.root) {
            (self.publish)(Update::Error(format!(
                "Could not delete the search model: {e}"
            )));
        }
        self.meaning.status = Status::default();
    }

    /// Delete everything on the way to erasing the account.
    pub(crate) fn meaning_erase(&mut self) {
        self.meaning.thread = None;
        let _ = self.config.meaning.model.remove(&self.config.root);
    }

    /// WhatsApp unlinked this PC: the index goes and the feature turns off.
    pub(crate) fn meaning_logged_out(&mut self) {
        let on = self.meaning.thread.is_some();
        if on || self.meaning_files().disk_bytes() > 0 {
            self.report(self.store.archive.set_state(ON_KEY, None));
            self.meaning_clear(false);
            self.meaning_report();
        }
    }

    pub(crate) fn meaning_ask(&mut self, ask: Ask) {
        let on = self.meaning.thread.is_some();
        match ask {
            Ask::Status => {}
            Ask::On if on => {}
            Ask::Retry if !matches!(self.meaning.status.phase, Phase::Failed(_)) => {}
            Ask::On | Ask::Retry => {
                self.report(self.store.archive.set_state(ON_KEY, Some("1")));
                self.meaning.status.phase = Phase::Indexing;
                self.meaning_start();
            }
            Ask::Off | Ask::Remove => {
                self.report(self.store.archive.set_state(ON_KEY, None));
                self.meaning_clear(ask == Ask::Remove);
            }
        }
        self.meaning_report();
    }

    fn meaning_report(&mut self) {
        let model = &self.config.meaning.model;
        let index_bytes = self.meaning_files().disk_bytes();
        let status = &mut self.meaning.status;
        status.index_bytes = index_bytes;
        status.model_bytes = model.disk_bytes(&self.config.root);
        status.download_bytes = model.size();
        (self.publish)(Update::Meaning(self.meaning.status.clone()));
    }

    /// Tell the thread when the archive changed since the last look.
    pub(crate) fn meaning_poke(&mut self) {
        let Some(thread) = &self.meaning.thread else {
            return;
        };
        let changes = self.store.archive.changes();
        if changes != self.meaning.changes {
            self.meaning.changes = changes;
            let _ = thread.tx.send(Msg::Changed);
        }
    }

    pub(crate) fn meaning_search(&mut self, filter: SearchFilter, limit: usize) {
        let empty = |coverage| Update::MeaningResults {
            filter: filter.clone(),
            limit,
            hits: vec![],
            coverage,
        };
        let Some(thread) = &self.meaning.thread else {
            return (self.publish)(empty(Coverage::Off));
        };
        // `file:` and `link:` ask for exact words, which meaning ignores.
        let exact = !filter.file_words().is_empty() || !filter.link_words().is_empty();
        let scope = if exact || filter.words().is_empty() {
            None
        } else {
            self.report(self.store.archive.scope(&filter)).flatten()
        };
        let Some(scope) = scope else {
            return (self.publish)(empty(Coverage::Full));
        };
        let query = Query {
            filter: filter.clone(),
            limit,
            scope,
        };
        if thread.tx.send(Msg::Search(Box::new(query))).is_err() {
            (self.publish)(empty(Coverage::Unavailable));
        }
    }

    /// Something from the thread.
    pub(crate) fn meaning_out(&mut self, run: u32, out: Out) {
        let current = run == self.meaning.run;
        match out {
            Out::Status(..) if !current => {}
            Out::Status(phase, done, total) => {
                self.meaning.status.phase = phase;
                self.meaning.status.done = done;
                self.meaning.status.total = total;
                self.meaning_report();
            }
            Out::Found {
                filter,
                limit,
                hits,
                coverage,
            } => {
                let now = self.now();
                let hits = if current { hits } else { vec![] };
                let hits = hits
                    .into_iter()
                    .filter_map(|h| {
                        let m = self.report(self.store.archive.get(h.id)).flatten()?;
                        // The row may have gone, or its number may belong
                        // to another message by now.
                        let same = m.ts == h.ts && !m.deleted && !m.view_once;
                        let alive = m.expires_at.is_none_or(|t| t > now);
                        (same && alive).then_some(Hit {
                            message: m,
                            score: h.score,
                        })
                    })
                    .collect();
                (self.publish)(Update::MeaningResults {
                    filter,
                    limit,
                    hits,
                    coverage: if current { coverage } else { Coverage::Off },
                });
            }
        }
    }
}

/// The thread's state.
struct Indexer {
    setup: Setup,
    root: PathBuf,
    files: MeaningFiles,
    tx: mpsc::Sender<Msg>,
    out: async_mpsc::UnboundedSender<Told>,
    run: u32,
    stop: Arc<AtomicBool>,
    clock: crate::Clock,
    /// Open once the model is there.
    store: Option<MeaningStore>,
    embedder: Option<Box<dyn Embedder>>,
    /// The model's hashes matched during this run.
    verified: bool,
    /// When the model or the codes last did something.
    used: Instant,
    /// The archive changed then, and the index has not looked yet.
    changed: Option<Instant>,
    /// Messages in the queue, and since when.
    pending: u64,
    pending_since: Option<Instant>,
    /// No batch or retry before this.
    next: Instant,
    paused: bool,
    phase: Phase,
    told: Option<(Phase, Instant)>,
}

/// Why a step did not finish.
enum Fault {
    /// Another program holds a database. Try again soon.
    Locked,
    Failed(String),
}

impl From<StoreError> for Fault {
    fn from(e: StoreError) -> Self {
        if e.busy() {
            Fault::Locked
        } else {
            Fault::Failed(e.to_string())
        }
    }
}

impl Indexer {
    fn run(mut self, rx: mpsc::Receiver<Msg>) {
        sup_platform::background_thread();
        self.open();
        while !self.stopped() {
            let wait = self
                .due()
                .map(|t| t.saturating_duration_since(Instant::now()));
            let msg = match wait {
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(wait) => rx.recv_timeout(wait),
            };
            match msg {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Msg::Changed) => {
                    self.changed.get_or_insert_with(Instant::now);
                }
                Ok(Msg::Search(q)) => self.search(*q),
                Ok(Msg::Progress(got, total)) => self.phase(Phase::Downloading { got, total }),
                Ok(Msg::Downloaded(Ok(()))) => self.open_index(),
                Ok(Msg::Downloaded(Err(e))) => self.phase(Phase::Failed(why(&e))),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if let Err(fault) = self.step() {
                self.fault(fault);
            }
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn fault(&mut self, fault: Fault) {
        match fault {
            Fault::Locked => {
                self.next = Instant::now() + LOCKED_WAIT;
                self.changed = Some(self.next);
            }
            Fault::Failed(why) => {
                self.store = None;
                self.embedder = None;
                self.phase(Phase::Failed(why));
            }
        }
    }

    /// Tell the engine a new phase at once, and progress now and then.
    fn phase(&mut self, phase: Phase) {
        self.phase = phase.clone();
        let same = |p: &Phase| std::mem::discriminant(p) == std::mem::discriminant(&phase);
        if let Some((last, at)) = &self.told
            && same(last)
            && (*last == phase && !matches!(phase, Phase::Indexing) || at.elapsed() < REPORT_GAP)
        {
            return;
        }
        self.told = Some((phase.clone(), Instant::now()));
        let (done, total) = self.progress();
        let _ = self.out.send((self.run, Out::Status(phase, done, total)));
    }

    /// Messages covered, and all of them with those in the queue.
    fn progress(&self) -> (u64, u64) {
        let (done, total) = self.store.as_ref().map_or((0, 0), |s| s.progress());
        (done, total + self.pending)
    }

    /// Use the model that is there, or fetch it on a helper thread.
    fn open(&mut self) {
        let (model, root) = (self.setup.model.clone(), self.root.clone());
        if model.present(&root) {
            return self.open_index();
        }
        let total = model.size();
        let need = total.saturating_sub(model.disk_bytes(&root));
        if sup_store::media::free_space_at(&root).is_some_and(|free| free < need + RESERVE) {
            return self.phase(Phase::Failed(
                "There is not enough free disk space for the model".into(),
            ));
        }
        self.phase(Phase::Downloading { got: 0, total });
        let (tx, stop) = (self.tx.clone(), self.stop.clone());
        let download = self.setup.download.clone();
        // Not joined: after a stop it ends on its own once the server
        // answers or the connection times out.
        let spawned = std::thread::Builder::new()
            .name("sup-model".into())
            .spawn(move || {
                let mut last = Instant::now();
                let result = download(&model, &root, &stop, &mut |got, total| {
                    if last.elapsed() >= REPORT_GAP {
                        last = Instant::now();
                        let _ = tx.send(Msg::Progress(got, total));
                    }
                });
                let _ = tx.send(Msg::Downloaded(result));
            });
        if let Err(e) = spawned {
            self.phase(Phase::Failed(format!("Could not start the download: {e}")));
        }
    }

    fn open_index(&mut self) {
        match MeaningStore::open(&self.files, &self.setup.model.id) {
            Ok(store) => {
                self.store = Some(store);
                self.phase = Phase::Indexing;
                // Changes from the last run may wait in the queue.
                self.changed = Some(Instant::now());
                self.next = Instant::now();
            }
            Err(e) => match e.into() {
                Fault::Locked => self.phase(Phase::Failed(
                    "Another program is using the index. Try again".into(),
                )),
                fault => self.fault(fault),
            },
        }
    }

    /// Whether a batch should run, and from when.
    fn work_due(&self) -> Option<Instant> {
        let store = self.store.as_ref()?;
        if !store.complete() || self.pending >= ENOUGH {
            Some(self.next)
        } else {
            let since = self.pending_since?;
            Some(self.next.max(since + self.setup.settle))
        }
    }

    /// When to wake without a message. `None` sleeps until one comes.
    fn due(&self) -> Option<Instant> {
        self.store.as_ref()?;
        let sweep = self.changed.map(|t| t + self.setup.sweep);
        let loaded = self.embedder.is_some() || self.store.as_ref().is_some_and(|s| s.loaded());
        let unload = loaded.then(|| self.used + self.setup.idle);
        [sweep, self.work_due(), unload].into_iter().flatten().min()
    }

    fn step(&mut self) -> Result<(), Fault> {
        let now = Instant::now();
        if self.store.is_none() {
            return Ok(());
        }
        if self.changed.is_some_and(|t| t + self.setup.sweep <= now) {
            self.sweep()?;
        }
        let mut worked = false;
        if self.work_due().is_some_and(|t| t <= now) {
            if (self.setup.pause)() {
                self.paused = true;
                self.next = now + self.setup.pause_check;
                self.phase(Phase::Paused);
            } else {
                self.paused = false;
                self.batch()?;
                worked = true;
                self.next = Instant::now() + now.elapsed().max(self.setup.rest);
            }
        }
        if self.used.elapsed() >= self.setup.idle && !worked {
            self.embedder = None;
            if let Some(store) = self.store.as_mut().filter(|s| s.loaded()) {
                store.rest()?;
            }
        }
        if !self.paused {
            let settled =
                self.store.as_ref().is_some_and(|s| s.complete()) && self.pending < ENOUGH;
            self.phase(if settled {
                Phase::Ready
            } else {
                Phase::Indexing
            });
        }
        Ok(())
    }

    fn sweep(&mut self) -> Result<(), Fault> {
        if let Some(store) = &mut self.store {
            let pending = store.sweep()?;
            self.changed = None;
            self.note_pending(pending);
        }
        Ok(())
    }

    fn note_pending(&mut self, pending: u64) {
        self.pending = pending;
        if pending == 0 {
            self.pending_since = None;
            // Nothing waits for mains power any more.
            self.paused &= self.store.as_ref().is_some_and(|s| !s.complete());
        } else {
            self.pending_since.get_or_insert_with(Instant::now);
        }
    }

    /// Embed and store one batch. Returns whether there was one.
    fn batch(&mut self) -> Result<bool, Fault> {
        let now = (self.clock)();
        let Some(store) = &mut self.store else {
            return Ok(false);
        };
        let Some(batch) = store.next_batch(BATCH, now)? else {
            let pending = store.sweep()?;
            self.note_pending(pending);
            return Ok(false);
        };
        let Some(vectors) = self.embed(&batch)? else {
            return Ok(false);
        };
        if let Some(store) = &mut self.store {
            store.store(&batch, &vectors)?;
            if self.pending > 0 {
                let pending = store.sweep()?;
                self.note_pending(pending);
            }
        }
        Ok(true)
    }

    /// The batch's vectors, or nothing when a stop came in between.
    fn embed(&mut self, batch: &Batch) -> Result<Option<Vec<Vec<f32>>>, Fault> {
        let mut vectors = Vec::with_capacity(batch.items.len());
        let texts: Vec<&str> = batch.items.iter().map(|(_, t)| t.as_str()).collect();
        let mut from = 0;
        while from < texts.len() {
            if self.stopped() {
                return Ok(None);
            }
            let mut chars = 0;
            let count = texts[from..]
                .iter()
                .take_while(|t| {
                    chars += t.len().min(RUN_CHARS);
                    chars <= RUN_CHARS
                })
                .count()
                .max(1);
            vectors.extend(self.vectors(&texts[from..from + count])?);
            from += count;
        }
        Ok(Some(vectors))
    }

    fn vectors(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, Fault> {
        let embedder = match &mut self.embedder {
            Some(e) => e,
            None => {
                if !self.verified {
                    if self.setup.model.verify(&self.root).is_err() {
                        let _ = self.setup.model.remove(&self.root);
                        return Err(Fault::Failed(
                            "The model file was damaged. Try again to download it".into(),
                        ));
                    }
                    self.verified = true;
                }
                let model = (self.setup.load)(&self.setup.model.dir(&self.root))
                    .map_err(|e| Fault::Failed(format!("The model did not load: {e}")))?;
                if model.dims() != sup_store::DIMS {
                    return Err(Fault::Failed("The model has the wrong size".into()));
                }
                self.embedder.insert(model)
            }
        };
        let vectors = embedder
            .embed(texts)
            .map_err(|e| Fault::Failed(format!("The model stopped: {e}")))?;
        self.used = Instant::now();
        Ok(vectors)
    }

    fn search(&mut self, q: Query) {
        let (hits, coverage) = match self.find(&q) {
            Ok(found) => found,
            Err(fault) => {
                self.fault(fault);
                (vec![], Coverage::Unavailable)
            }
        };
        let _ = self.out.send((
            self.run,
            Out::Found {
                filter: q.filter,
                limit: q.limit,
                hits,
                coverage,
            },
        ));
    }

    fn find(&mut self, q: &Query) -> Result<(Vec<MeaningHit>, Coverage), Fault> {
        if self.store.is_none() {
            return Ok((vec![], Coverage::Unavailable));
        }
        self.sweep()?;
        // A few new messages join the index first, so a search right after
        // one arrives finds it. The model is needed for the query anyway.
        while self.pending > 0 && self.pending <= ENOUGH && self.batch()? {}
        let texts = sup_embed::query_texts(&q.filter.text);
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let queries = self.vectors(&texts)?;
        let now = (self.clock)();
        let model = &self.setup.model;
        let cutoff = Cutoff {
            floor: model.min_score,
            margin: model.margin,
        };
        let Some(store) = &mut self.store else {
            return Ok((vec![], Coverage::Unavailable));
        };
        let hits = store.search(&queries, &q.scope, q.limit, cutoff, now)?;
        self.used = Instant::now();
        let coverage = if store.complete() && self.pending == 0 {
            Coverage::Full
        } else {
            let (done, total) = self.progress();
            Coverage::Partial { done, total }
        };
        Ok((hits, coverage))
    }
}

/// A failed download in words for the user.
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
