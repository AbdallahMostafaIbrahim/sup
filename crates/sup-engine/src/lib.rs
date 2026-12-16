//! The background engine. It owns the account store and the connection on
//! its own thread with a Tokio runtime, so disk and network work never runs
//! on the UI thread. The UI sends [`Request`]s through a bounded queue and
//! receives [`Update`]s through a callback.
//!
//! Rules:
//! - Every incoming message is stored once before the UI hears about it.
//! - Sends are stored as pending first, then sent when online. After a
//!   reconnect or restart the same IDs are sent again, and the server
//!   recognizes ones it already has.
//! - Receipts only move a message forward.

use std::{
    path::PathBuf,
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use sup_core::Delivery;
use sup_protocol::{Command, Connector, Event, Link, Receipt, new_message_id, now_ms};
use sup_store::{AccountStore, ChatRecord, Inserted, NewMessage, Protector, StoredMessage};
use tokio::sync::mpsc;

/// Give up on a message after this many send attempts.
pub const MAX_ATTEMPTS: u32 = 5;

pub struct Config {
    pub root: PathBuf,
    pub account: String,
    pub protector: Arc<dyn Protector>,
    /// First reconnect delay. It doubles up to [`Config::max_backoff`].
    pub backoff: Duration,
    pub max_backoff: Duration,
    /// Messages loaded per chat at startup.
    pub page: usize,
}

impl Config {
    pub fn new(root: PathBuf, account: &str, protector: Arc<dyn Protector>) -> Self {
        Self {
            root,
            account: account.into(),
            protector,
            backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            page: 200,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    OpenChat {
        jid: String,
        name: String,
        group: bool,
    },
    Send {
        chat: String,
        text: String,
        quote: Option<String>,
    },
    Retry(i64),
    MarkRead(String),
    LoadOlder {
        chat: String,
        before: i64,
    },
    /// Drop the connection, as a network failure would. It reconnects.
    Disconnect,
    Connect,
    Logout,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Connecting,
    Pairing(String),
    Online { account: String, name: String },
    Offline,
    LoggedOut,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Chats(Vec<ChatRecord>),
    History {
        chat: String,
        messages: Vec<StoredMessage>,
        older: bool,
    },
    /// A message stored for the first time.
    Message(StoredMessage),
    /// A stored message changed, usually its delivery state.
    Changed(StoredMessage),
    Status(Status),
    Error(String),
}

pub struct Engine {
    tx: mpsc::Sender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(
        config: Config,
        connector: Arc<dyn Connector>,
        publish: impl Fn(Update) + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel(256);
        let thread = std::thread::Builder::new()
            .name("sup-engine".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("engine runtime");
                runtime.block_on(async move {
                    match AccountStore::open(
                        &config.root,
                        &config.account,
                        config.protector.as_ref(),
                    ) {
                        Ok(store) => Worker::new(config, store, connector, publish).run(rx).await,
                        Err(e) => {
                            publish(Update::Error(e.to_string()));
                            publish(Update::Status(Status::Offline));
                        }
                    }
                });
            })
            .expect("engine thread");
        Self {
            tx,
            thread: Some(thread),
        }
    }

    /// Queue a request. Returns false when the queue is full or the engine
    /// stopped.
    pub fn request(&self, request: Request) -> bool {
        self.tx.try_send(request).is_ok()
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = self.tx.try_send(Request::Shutdown);
            let _ = thread.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker<P> {
    config: Config,
    store: AccountStore,
    connector: Arc<dyn Connector>,
    publish: P,
    link: Option<Link>,
    online: bool,
    backoff: Duration,
    reconnect_at: Option<Instant>,
}

async fn next_event(link: &mut Option<Link>) -> Option<Event> {
    match link {
        Some(l) => l.events.recv().await,
        None => std::future::pending().await,
    }
}

async fn wait_until(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t.into()).await,
        None => std::future::pending().await,
    }
}

impl<P: Fn(Update)> Worker<P> {
    fn new(config: Config, store: AccountStore, connector: Arc<dyn Connector>, publish: P) -> Self {
        let backoff = config.backoff;
        Self {
            config,
            store,
            connector,
            publish,
            link: None,
            online: false,
            backoff,
            reconnect_at: Some(Instant::now()),
        }
    }

    fn report<T>(&self, result: sup_store::Result<T>) -> Option<T> {
        result
            .map_err(|e| (self.publish)(Update::Error(e.to_string())))
            .ok()
    }

    /// Cached chats go to the UI before any network work starts.
    fn publish_cache(&self) {
        let Some(chats) = self.report(self.store.archive.chats()) else {
            return;
        };
        for chat in &chats {
            if let Some(messages) = self.report(self.store.archive.messages(
                &chat.jid,
                None,
                self.config.page,
            )) {
                (self.publish)(Update::History {
                    chat: chat.jid.clone(),
                    messages,
                    older: false,
                });
            }
        }
        (self.publish)(Update::Chats(chats));
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Request>) {
        self.publish_cache();
        loop {
            if self.link.is_none() && self.reconnect_at.is_some_and(|t| t <= Instant::now()) {
                self.reconnect_at = None;
                let token = self
                    .store
                    .session
                    .get("token")
                    .ok()
                    .flatten()
                    .and_then(|t| String::from_utf8(t).ok());
                (self.publish)(Update::Status(Status::Connecting));
                self.link = Some(self.connector.connect(token));
            }
            tokio::select! {
                request = rx.recv() => match request {
                    None | Some(Request::Shutdown) => break,
                    Some(r) => self.request(r).await,
                },
                event = next_event(&mut self.link) => match event {
                    Some(e) => self.event(e).await,
                    None => self.dropped(),
                },
                _ = wait_until(self.reconnect_at), if self.link.is_none() => {}
            }
        }
    }

    fn dropped(&mut self) {
        self.link = None;
        self.online = false;
        (self.publish)(Update::Status(Status::Offline));
        self.reconnect_at = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(self.config.max_backoff);
    }

    async fn send(&mut self, m: &StoredMessage) {
        let Some(link) = &self.link else { return };
        if !self.online {
            return;
        }
        let attempts = self
            .report(self.store.archive.count_attempt(m.id))
            .unwrap_or(0);
        if attempts > MAX_ATTEMPTS {
            if let Some(Some(changed)) = self.report(
                self.store
                    .archive
                    .set_delivery(&m.remote_id, Delivery::Failed),
            ) {
                (self.publish)(Update::Changed(changed));
            }
            return;
        }
        let command = Command::Send {
            id: m.remote_id.clone(),
            to: m.chat.clone(),
            text: m.text.clone(),
            quote: m.quote.clone(),
        };
        if link.commands.send(command).await.is_err() {
            self.dropped();
        }
    }

    async fn flush(&mut self) {
        let Some(pending) = self.report(self.store.archive.pending()) else {
            return;
        };
        for m in pending {
            self.send(&m).await;
        }
    }

    async fn event(&mut self, event: Event) {
        match event {
            Event::Pairing { code } => (self.publish)(Update::Status(Status::Pairing(code))),
            Event::Connected {
                account,
                name,
                token,
            } => {
                self.report(self.store.session.set("token", token.as_bytes()));
                self.report(self.store.session.set("account", account.as_bytes()));
                self.online = true;
                self.backoff = self.config.backoff;
                (self.publish)(Update::Status(Status::Online { account, name }));
                self.flush().await;
            }
            Event::LoggedOut => {
                self.report(self.store.session.remove("token"));
                self.link = None;
                self.online = false;
                self.reconnect_at = None;
                (self.publish)(Update::Status(Status::LoggedOut));
            }
            Event::Message(m) => {
                let group = sup_protocol::is_group(&m.chat);
                self.report(self.store.archive.upsert_chat(&m.chat, &m.chat_name, group));
                let stored = self.report(self.store.archive.insert(&NewMessage {
                    chat: &m.chat,
                    remote_id: &m.id,
                    sender: &m.sender,
                    sender_name: &m.sender_name,
                    from_me: m.from_me,
                    text: &m.text,
                    ts: m.ts,
                    delivery: Delivery::None,
                    quote: m.quote.as_deref(),
                }));
                if let Some(Inserted::New(stored)) = stored {
                    (self.publish)(Update::Message(stored));
                }
            }
            Event::Ack { id } => self.advance(&id, Delivery::Sent),
            Event::Receipt { id, status } => self.advance(
                &id,
                match status {
                    Receipt::Delivered => Delivery::Delivered,
                    Receipt::Read => Delivery::Read,
                },
            ),
            Event::SendFailed { id, .. } => self.advance(&id, Delivery::Failed),
        }
    }

    fn advance(&self, id: &str, to: Delivery) {
        if let Some(Some(changed)) = self.report(self.store.archive.set_delivery(id, to)) {
            (self.publish)(Update::Changed(changed));
        }
    }

    async fn request(&mut self, request: Request) {
        match request {
            Request::OpenChat { jid, name, group } => {
                self.report(self.store.archive.upsert_chat(&jid, &name, group));
                if let Some(chats) = self.report(self.store.archive.chats()) {
                    (self.publish)(Update::Chats(chats));
                }
            }
            Request::Send { chat, text, quote } => {
                let group = sup_protocol::is_group(&chat);
                self.report(self.store.archive.upsert_chat(&chat, "", group));
                let id = new_message_id();
                let stored = self.report(self.store.archive.insert(&NewMessage {
                    chat: &chat,
                    remote_id: &id,
                    sender: "",
                    sender_name: sup_core::YOU,
                    from_me: true,
                    text: &text,
                    ts: now_ms(),
                    delivery: Delivery::Pending,
                    quote: quote.as_deref(),
                }));
                if let Some(Inserted::New(m)) = stored {
                    (self.publish)(Update::Message(m.clone()));
                    self.send(&m).await;
                }
            }
            Request::Retry(id) => {
                if let Some(Some(m)) = self.report(self.store.archive.retry(id)) {
                    (self.publish)(Update::Changed(m.clone()));
                    self.send(&m).await;
                }
            }
            Request::MarkRead(chat) => {
                let Some(unseen) = self.report(self.store.archive.mark_read(&chat)) else {
                    return;
                };
                if let (true, Some(link)) = (self.online && !unseen.is_empty(), &self.link) {
                    let ids = unseen
                        .into_iter()
                        .map(|m| (m.remote_id, m.sender))
                        .collect();
                    let _ = link.commands.send(Command::Read { chat, ids }).await;
                }
            }
            Request::LoadOlder { chat, before } => {
                if let Some(messages) = self.report(self.store.archive.messages(
                    &chat,
                    Some(before),
                    self.config.page,
                )) {
                    (self.publish)(Update::History {
                        chat,
                        messages,
                        older: true,
                    });
                }
            }
            Request::Disconnect => {
                if self.link.is_some() {
                    self.dropped();
                }
            }
            Request::Connect => {
                if self.link.is_none() {
                    self.reconnect_at = Some(Instant::now());
                }
            }
            Request::Logout => {
                if let Some(link) = &self.link {
                    let _ = link.commands.send(Command::Logout).await;
                }
            }
            Request::Shutdown => {}
        }
    }
}
