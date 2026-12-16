//! Connects the UI to the engine. `--mock` runs the engine against Sup's
//! in-process mock server with two scripted contacts. Nothing leaves the
//! machine and no WhatsApp account is involved.

use crate::{App, inbox::Inbox};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};
use sup_core::Chat;
use sup_engine::{Config, Engine, Request, Update};
use sup_protocol::mock::{MockServer, spawn_bot};

/// Where UI requests go. The engine in the app, a recorder in tests.
pub trait Backend {
    fn request(&self, request: Request) -> bool;
}

impl Backend for Engine {
    fn request(&self, request: Request) -> bool {
        Engine::request(self, request)
    }
}

pub const ME: &str = "mock-you@s.whatsapp.net";
pub const MIRA: &str = "mock-mira@s.whatsapp.net";
pub const SAM: &str = "mock-sam@s.whatsapp.net";
pub const GROUP: &str = "mock-group@g.us";

/// The chats mock mode starts with, before the archive loads.
pub fn mock_chats() -> Vec<Chat> {
    let mut mira = Chat::new("Mira (mock)", "", &[]);
    mira.jid = MIRA.into();
    let mut group = Chat::new("Mock group", "", &[]);
    group.jid = GROUP.into();
    group.group = true;
    vec![mira, group]
}

type Handle = (slint::Weak<App>, Rc<RefCell<Inbox>>);

thread_local! {
    static UI: RefCell<Option<Handle>> = const { RefCell::new(None) };
}

/// Apply an engine update on the UI thread.
fn deliver(update: Update) {
    let _ = slint::invoke_from_event_loop(move || {
        UI.with(|ui| {
            if let Some((weak, state)) = &*ui.borrow()
                && let Some(app) = weak.upgrade()
            {
                state.borrow_mut().apply(&app, update);
            }
        });
    });
}

/// Start the mock server, its contacts and the engine.
pub fn start_mock(app: &App, state: &Rc<RefCell<Inbox>>) {
    UI.with(|ui| *ui.borrow_mut() = Some((app.as_weak(), state.clone())));
    let server = MockServer::new();
    server.register(ME, "You");
    server.register(MIRA, "Mira (mock)");
    server.register(SAM, "Sam (mock)");
    server.group(GROUP, "Mock group", &[ME, MIRA, SAM]);
    server.set_auto_pair(Some(ME));
    let bots = server.clone();
    std::thread::Builder::new()
        .name("sup-mock-contacts".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("mock runtime");
            runtime.block_on(async move {
                spawn_bot(
                    &bots,
                    MIRA,
                    |t| format!("Got it: {t}"),
                    Duration::from_millis(700),
                );
                spawn_bot(
                    &bots,
                    SAM,
                    |_| "Sam here 👋 هنا".into(),
                    Duration::from_millis(900),
                );
                std::future::pending::<()>().await;
            });
        })
        .expect("mock contacts thread");
    let root = sup_platform::data_dir().join("mock");
    let config = Config::new(root, "mock-you", Arc::new(sup_store::WindowsUser));
    let engine = Engine::start(config, Arc::new(server), deliver);
    engine.request(Request::OpenChat {
        jid: MIRA.into(),
        name: "Mira (mock)".into(),
        group: false,
    });
    engine.request(Request::OpenChat {
        jid: GROUP.into(),
        name: "Mock group".into(),
        group: true,
    });
    state.borrow_mut().set_backend(Box::new(engine));
}
