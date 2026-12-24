//! A way for the MCP host to use the engine: read the archive on the
//! engine's thread, or run a request and learn what it did.
//!
//! Requests and updates are one-way for the UI. An assistant needs an
//! answer to each call instead. [`Remote`] sends a job through the same
//! bounded queue as every UI request, so jobs keep the engine's order,
//! pacing and send rules. A read never changes the archive and sends no
//! receipt.

use crate::{ProfileCard, Request, Update, Worker, account};
use std::{
    cell::RefCell,
    collections::HashSet,
    fmt,
    sync::{Arc, Mutex},
};
use sup_store::{Archive, Member, media::MediaCache};
use tokio::sync::{mpsc, oneshot};

/// What a read sees.
pub struct View<'a> {
    pub archive: &'a Archive,
    pub media: &'a MediaCache,
    /// Connected to WhatsApp.
    pub online: bool,
    /// This account's phone-number address. Empty before linking.
    pub account: String,
    /// The engine's clock, in Unix milliseconds.
    pub now: i64,
    /// Uploads the user paused, by archive ID.
    pub paused: &'a HashSet<i64>,
    /// Queued messages older than a day that wait for the user.
    pub held: &'a HashSet<i64>,
    people: &'a dyn People,
}

impl View<'_> {
    /// A person's profile from the archive, without a lookup.
    pub fn profile(&self, jid: &str) -> Option<ProfileCard> {
        self.people.profile(jid)
    }

    /// A group's members, with this account under its phone number.
    pub fn members(&self, chat: &str) -> Vec<Member> {
        self.people.members_of(chat)
    }
}

trait People {
    fn profile(&self, jid: &str) -> Option<ProfileCard>;
    fn members_of(&self, chat: &str) -> Vec<Member>;
}

impl<P: Fn(Update)> People for Worker<P> {
    fn profile(&self, jid: &str) -> Option<ProfileCard> {
        self.card(jid)
    }

    fn members_of(&self, chat: &str) -> Vec<Member> {
        self.members(chat).unwrap_or_default()
    }
}

type Read = Box<dyn FnOnce(&View) + Send>;

enum Job {
    Read(Read),
    Do(Box<Request>, oneshot::Sender<Vec<Update>>),
    Account(oneshot::Sender<account::Card>),
}

/// One job for the engine. It runs once; a clone shares it.
#[derive(Clone)]
pub struct Ask(Arc<Mutex<Option<Job>>>);

impl Ask {
    fn new(job: Job) -> Self {
        Self(Arc::new(Mutex::new(Some(job))))
    }

    fn take(&self) -> Option<Job> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

impl fmt::Debug for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ask")
    }
}

impl PartialEq for Ask {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Why the engine gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The request queue is full.
    Busy,
    /// The engine stopped.
    Stopped,
}

/// A handle for jobs. It does not keep the engine running: shutdown waits
/// for the one strong sender, which the UI owns.
#[derive(Clone)]
pub struct Remote(mpsc::WeakSender<Request>);

impl Remote {
    pub(crate) fn new(tx: &mpsc::Sender<Request>) -> Self {
        Self(tx.downgrade())
    }

    fn queue(&self, job: Job) -> Result<(), Refused> {
        let tx = self.0.upgrade().ok_or(Refused::Stopped)?;
        tx.try_send(Request::Ask(Ask::new(job)))
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => Refused::Busy,
                mpsc::error::TrySendError::Closed(_) => Refused::Stopped,
            })
    }

    /// Run `f` on the engine's thread and return its answer.
    pub async fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&View) -> T + Send + 'static,
    ) -> Result<T, Refused> {
        let (tx, rx) = oneshot::channel();
        self.queue(Job::Read(Box::new(move |view| {
            let _ = tx.send(f(view));
        })))?;
        rx.await.map_err(|_| Refused::Stopped)
    }

    /// Run a request and return the updates it published right away. An
    /// [`Update::Error`] among them reaches only the caller, not the UI.
    /// Answers from WhatsApp come later, as updates for everyone.
    pub async fn run(&self, request: Request) -> Result<Vec<Update>, Refused> {
        let (tx, rx) = oneshot::channel();
        self.queue(Job::Do(Box::new(request), tx))?;
        rx.await.map_err(|_| Refused::Stopped)
    }

    /// This account's card, as Settings shows it, without a lookup.
    pub async fn account(&self) -> Result<account::Card, Refused> {
        let (tx, rx) = oneshot::channel();
        self.queue(Job::Account(tx))?;
        rx.await.map_err(|_| Refused::Stopped)
    }
}

thread_local! {
    /// What the running job published. `None` outside a job.
    static HEARD: RefCell<Option<Vec<Update>>> = const { RefCell::new(None) };
}

/// Updates a caller can use. The rest are large or for the UI only.
fn worth(update: &Update) -> bool {
    matches!(
        update,
        Update::Message(_)
            | Update::Changed(_)
            | Update::Removed { .. }
            | Update::Forwarded(_)
            | Update::Lists { .. }
            | Update::QuickReplies { .. }
            | Update::InviteLink { .. }
            | Update::SendPaused { .. }
            | Update::AskedPhone { .. }
            | Update::ChatRemoved { .. }
            | Update::Cleared { .. }
            | Update::Cleaned { .. }
            | Update::DownloadFailed { .. }
            | Update::Error(_)
    )
}

/// Wrap the UI's callback so a running job hears its own updates.
pub(crate) fn tap(publish: impl Fn(Update) + Send + 'static) -> impl Fn(Update) + Send + 'static {
    move |update| {
        let private = HEARD.with(|h| {
            let mut heard = h.borrow_mut();
            let Some(list) = heard.as_mut() else {
                return false;
            };
            if worth(&update) {
                list.push(update.clone());
            }
            matches!(update, Update::Error(_))
        });
        if !private {
            publish(update);
        }
    }
}

impl<P: Fn(Update)> Worker<P> {
    pub(crate) async fn ask(&mut self, ask: Ask) {
        match ask.take() {
            None => {}
            Some(Job::Read(f)) => f(&View {
                archive: &self.store.archive,
                media: &self.store.media,
                online: self.online,
                account: self
                    .report(self.store.session.get("account"))
                    .flatten()
                    .and_then(|a| String::from_utf8(a).ok())
                    .unwrap_or_default(),
                now: self.now(),
                paused: &self.paused,
                held: &self.held,
                people: self,
            }),
            Some(Job::Account(tx)) => {
                let _ = tx.send(self.account_card());
            }
            Some(Job::Do(request, tx)) => {
                // These two stop the engine or nest a job. Neither belongs
                // to an assistant.
                if matches!(
                    *request,
                    Request::Ask(_) | Request::Shutdown | Request::EraseLocal
                ) {
                    return;
                }
                // The caller gave up while the job waited: do nothing, so
                // an abandoned call has no late effect.
                if tx.is_closed() {
                    return;
                }
                // What the user has open stays open.
                let (profile, info) = (self.profile_open.clone(), self.info_open);
                let section = self.account.open;
                HEARD.with(|h| *h.borrow_mut() = Some(vec![]));
                Box::pin(self.request(*request)).await;
                let heard = HEARD.with(|h| h.borrow_mut().take()).unwrap_or_default();
                self.profile_open = profile;
                self.info_open = info;
                self.account.open = section;
                let _ = tx.send(heard);
            }
        }
    }
}
