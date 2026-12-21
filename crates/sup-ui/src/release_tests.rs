//! Release checks in the UI: each chat's place survives a switch and a
//! restart, deleted and expired content leaves every in-memory copy, files
//! of disappearing messages stay in Sup, and the log keeps no secrets. All
//! data is synthetic; backends are recorders or the mock server.

use super::*;
use backend::{GROUP, MIRA};
use slint::Model;
use sup_core::Delivery;
use sup_engine::{Request, Status, Update};
use sup_store::StoredMessage;

struct Recorder(Rc<RefCell<Vec<Request>>>);

impl backend::Backend for Recorder {
    fn request(&self, r: Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

type Log = Rc<RefCell<Vec<Request>>>;

/// A mock-mode window with a recording engine, as after a fresh start.
fn synced() -> (App, Rc<RefCell<Inbox>>, Log) {
    // The test platform installs once per process; a restart reuses it.
    static PLATFORM: std::sync::Once = std::sync::Once::new();
    PLATFORM.call_once(i_slint_backend_testing::init_no_event_loop);
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log: Log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    (app, state, log)
}

fn stored(id: i64, chat: &str, remote: &str, text: &str, quote: Option<&str>) -> StoredMessage {
    StoredMessage {
        id,
        chat: chat.into(),
        remote_id: remote.into(),
        sender: chat.into(),
        sender_name: "Mira (mock)".into(),
        text: text.into(),
        ts: 1_765_000_000_000 + id,
        delivery: Delivery::None,
        quote: quote.map(Into::into),
        ..Default::default()
    }
}

fn history(n: i64) -> Vec<StoredMessage> {
    (1..=n)
        .map(|i| stored(i, MIRA, &format!("r{i}"), &format!("line {i}"), None))
        .collect()
}

/// The values a recorder saw saved, last one per key.
fn saved(log: &Log) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for r in log.borrow().iter() {
        if let Request::SaveState { key, value } = r {
            out.retain(|(k, _)| k != key);
            if let Some(v) = value {
                out.push((key.clone(), v.clone()));
            }
        }
    }
    out
}

fn value<'a>(values: &'a [(String, String)], key: &str) -> Option<&'a str> {
    values
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// A synthetic file to attach, in its own temporary folder.
fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sup-release-{}-{}",
        std::process::id(),
        name.replace('.', "-")
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn a_chats_place_is_saved_when_switching_and_comes_back_after_a_restart() {
    let notes = temp_file("notes.txt", b"synthetic notes");
    let (app, state, log) = synced();
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: history(30),
            older: false,
        },
    );
    // Draft, selection, reply and a waiting file in Mira's chat.
    app.set_draft("Cairo مرحبا later".into());
    let rows = app.get_messages();
    let target = (0..rows.row_count())
        .map(|n| rows.row_data(n).unwrap())
        .find(|r| r.body == "line 28")
        .unwrap();
    app.invoke_action("reply".into(), target.id);
    state.borrow_mut().attach_path(&app, &notes);
    assert_eq!(app.get_attachments().row_count(), 1);
    // Byte offsets: "Ca" and "Cairo م".
    app.invoke_composer_select(2, 8);
    app.invoke_open_chat(1);
    let values = saved(&log);
    assert_eq!(
        value(&values, &format!("draft:{MIRA}")),
        Some("Cairo مرحبا later")
    );
    assert_eq!(value(&values, &format!("compose:{MIRA}")), Some("2 8 28"));
    assert_eq!(
        value(&values, &format!("attach:{MIRA}")),
        Some(notes.to_string_lossy().as_ref())
    );
    // The reader was at the newest message, so no position is kept.
    assert_eq!(value(&values, &format!("pos:{MIRA}")), None);
    // Coming back in the same session restores the cursor too.
    app.invoke_open_chat(0);
    assert_eq!(app.get_draft(), "Cairo مرحبا later");
    assert_eq!(
        (app.get_composer_anchor(), app.get_composer_cursor()),
        (2, 8)
    );
    assert_eq!(app.get_context().kind, "reply");
    drop(state);

    // A restart: saved values arrive before the archive's messages.
    let (app, state, _log) = synced();
    let mut restored = values.clone();
    restored.push(("selected".into(), GROUP.into()));
    restored.push(("window".into(), "900 700 0".into()));
    state.borrow_mut().apply(&app, Update::State(restored));
    let size = app.window().size().to_logical(app.window().scale_factor());
    assert_eq!((size.width, size.height), (900.0, 700.0));
    assert_eq!(app.get_person().name, "Mock group", "the open chat returns");
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: history(30),
            older: false,
        },
    );
    app.invoke_open_chat(0);
    assert_eq!(app.get_draft(), "Cairo مرحبا later");
    assert_eq!(
        (app.get_composer_anchor(), app.get_composer_cursor()),
        (2, 8)
    );
    assert_eq!(
        app.get_context().kind,
        "reply",
        "the reply waits for its message"
    );
    assert_eq!(app.get_attachments().row_count(), 1, "the file comes back");
    assert_eq!(app.get_modal(), "", "a restored file opens no editor");
}

#[test]
fn a_saved_open_chat_waits_for_synced_chats_to_arrive() {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    // Live mode starts with one local chat; synced chats come later.
    let state = bind(&app, Inbox::with_chats(backend::live_chats()));
    let log: Log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    state.borrow_mut().apply(
        &app,
        Update::State(vec![
            ("selected".into(), MIRA.into()),
            (format!("draft:{MIRA}"), "unsent".into()),
        ]),
    );
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: history(3),
            older: false,
        },
    );
    state.borrow_mut().apply(
        &app,
        Update::Chats(vec![sup_store::ChatRecord {
            jid: MIRA.into(),
            name: "Mira (mock)".into(),
            ..Default::default()
        }]),
    );
    assert_eq!(app.get_person().name, "Mira (mock)");
    assert_eq!(app.get_draft(), "unsent");
}

/// A quote names the people its original mentions, as the original's own
/// bubble does, whether the original is loaded or only in the archive.
#[test]
fn quotes_name_mentions_like_bodies() {
    let (app, state, _) = synced();
    let mention = |digits: &str, name: &str, pn: &str| sup_store::Mention {
        digits: digits.into(),
        name: name.into(),
        jid: format!("{digits}@lid"),
        pn: pn.into(),
    };
    let text = "@900000000000123 شكرا thanks";
    let mut original = stored(1, MIRA, "r1", text, None);
    original.mentions = vec![mention(
        "900000000000123",
        "Mock Mazak",
        "201000000777@s.whatsapp.net",
    )];
    let reply = stored(2, MIRA, "r2", "you're welcome", Some("r1"));
    // Quotes a message above what is loaded, which mentions someone else.
    let mut old = stored(3, MIRA, "r3", "and this one", Some("r0"));
    old.quoted = Some(sup_store::QuotedPreview {
        sender: MIRA.into(),
        sender_name: "Mira (mock)".into(),
        from_me: false,
        excerpt: "ask @900000000000456".into(),
        mentions: vec![mention(
            "900000000000456",
            "Mock Nour",
            "201000000888@s.whatsapp.net",
        )],
    });
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: vec![original, reply, old],
            older: false,
        },
    );
    let row = |n: usize| app.get_messages().row_data(n).unwrap();
    assert_eq!(row(1).quote_text, "@Mock Mazak شكرا thanks");
    assert!(row(1).quote_rtl, "the Arabic word sets the direction");
    // The quote draws the mention as the original's bubble draws it.
    assert_eq!(row(1).quote_styled, row(0).styled);
    assert_ne!(
        row(1).quote_styled,
        slint::StyledText::from_plain_text(text)
    );
    assert_eq!(row(2).quote_text, "ask @Mock Nour");
    assert!(!row(2).quote_text.contains("900000000000456"));
}

#[test]
fn deleted_and_expired_messages_leave_quotes_replies_and_search() {
    let (app, state, log) = synced();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    let mut quoted = vec![
        stored(1, MIRA, "r1", "QUOTED-SECRET", None),
        stored(2, MIRA, "r2", "answer", Some("r1")),
        // Quotes a message above what is loaded.
        stored(3, MIRA, "r3", "answer to an old one", Some("r0")),
    ];
    quoted[2].quoted = Some(sup_store::QuotedPreview {
        sender: MIRA.into(),
        sender_name: "Mira (mock)".into(),
        from_me: false,
        excerpt: "OLD-SECRET".into(),
        ..Default::default()
    });
    apply(Update::History {
        chat: MIRA.into(),
        messages: quoted,
        older: false,
    });
    let quote_of = |n: usize| {
        app.get_messages()
            .row_data(n)
            .unwrap()
            .quote_text
            .to_string()
    };
    assert_eq!(quote_of(1), "QUOTED-SECRET");
    assert_eq!(quote_of(2), "OLD-SECRET");
    // Reply to the message that will be revoked.
    let first = app.get_messages().row_data(0).unwrap();
    app.invoke_action("reply".into(), first.id);
    assert_eq!(app.get_context().kind, "reply");
    // Search finds it.
    app.set_search_query("secret".into());
    state.borrow_mut().search_changed(&app);
    let filter = log
        .borrow()
        .iter()
        .rev()
        .find_map(|r| match r {
            Request::Search { filter, .. } => Some(filter.clone()),
            _ => None,
        })
        .unwrap();
    apply(Update::Results {
        filter,
        before: None,
        messages: vec![stored(1, MIRA, "r1", "QUOTED-SECRET", None)],
    });
    assert_eq!(app.get_search_hits().row_count(), 1);

    let mut revoked = stored(1, MIRA, "r1", "", None);
    revoked.deleted = true;
    apply(Update::Changed(revoked));
    assert_eq!(quote_of(1), "This message was deleted");
    assert_eq!(app.get_context().kind, "", "the reply to it is gone");
    assert_eq!(app.get_search_hits().row_count(), 0);
    // The old message expires without ever being loaded.
    apply(Update::Removed {
        chat: MIRA.into(),
        id: 99,
        remote_id: "r0".into(),
    });
    let row = app.get_messages().row_data(2).unwrap();
    assert!(!row.quote_text.contains("OLD-SECRET"), "{}", row.quote_text);
    for n in 0..app.get_messages().row_count() {
        let r = app.get_messages().row_data(n).unwrap();
        assert!(!r.body.contains("SECRET") && !r.quote_text.contains("SECRET"));
    }
}

#[test]
fn deleted_files_leave_the_downloads_list_and_opened_copies() {
    let (app, state, log) = synced();
    let mut doc = stored(7, MIRA, "r7", "", None);
    doc.media = Some(sup_core::MediaInfo {
        kind: sup_core::MediaKind::Document,
        mime: "text/plain".into(),
        size: 12,
        file_name: "SECRET-NAME.txt".into(),
        handle: "h7".into(),
        ..Default::default()
    });
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: vec![doc.clone()],
            older: false,
        },
    );
    let media = state.borrow().media.clone();
    media.fetch(7, true, Some(media::After::Open));
    assert!(
        log.borrow()
            .contains(&Request::Download { id: 7, keep: true })
    );
    assert!(media.transfers.borrow().list().iter().any(|t| t.id == 7));
    media::OPENED.with(|o| o.borrow_mut().clear());
    media.downloaded(7, b"synthetic doc".to_vec());
    let opened = media::OPENED.with(|o| o.borrow().last().cloned()).unwrap();
    let opened = std::path::PathBuf::from(opened);
    assert!(opened.is_file(), "a decrypted copy for another app");
    let mut revoked = doc.clone();
    revoked.deleted = true;
    revoked.media = None;
    state.borrow_mut().apply(&app, Update::Changed(revoked));
    assert!(!opened.exists(), "the copy went with the message");
    assert!(
        !media.transfers.borrow().list().iter().any(|t| t.id == 7),
        "its name left the downloads list"
    );
    let list = saved(&log);
    let downloads = value(&list, crate::downloads::KEY).unwrap_or_default();
    assert!(!downloads.contains("SECRET-NAME"), "{downloads}");
}

/// A synthetic document in `chat`, opened in another app: it has a
/// downloads entry and a decrypted copy in %TEMP%.
fn opened_document(
    app: &App,
    state: &Rc<RefCell<Inbox>>,
    id: i64,
    chat: &str,
    name: &str,
) -> std::path::PathBuf {
    let mut doc = stored(id, chat, &format!("r{id}"), "", None);
    doc.media = Some(sup_core::MediaInfo {
        kind: sup_core::MediaKind::Document,
        mime: "text/plain".into(),
        size: 12,
        file_name: name.into(),
        handle: format!("h{id}"),
        ..Default::default()
    });
    state.borrow_mut().apply(
        app,
        Update::History {
            chat: chat.into(),
            messages: vec![doc],
            older: false,
        },
    );
    let media = state.borrow().media.clone();
    media.fetch(id, true, Some(media::After::Open));
    media::OPENED.with(|o| o.borrow_mut().clear());
    media.downloaded(id, b"synthetic doc".to_vec());
    let opened = media::OPENED.with(|o| o.borrow().last().cloned()).unwrap();
    let opened = std::path::PathBuf::from(opened);
    assert!(opened.is_file(), "a decrypted copy for another app");
    assert!(media.transfers.borrow().list().iter().any(|t| t.id == id));
    opened
}

#[test]
fn removed_chats_and_deleted_history_leave_the_downloads_list_and_opened_copies() {
    let (app, state, log) = synced();
    let media = state.borrow().media.clone();
    let mira = opened_document(&app, &state, 21, MIRA, "MIRA-SECRET.txt");
    let group = opened_document(&app, &state, 22, GROUP, "GROUP-SECRET.txt");

    // Deleting Mira's chat takes her file and only hers.
    state
        .borrow_mut()
        .apply(&app, Update::ChatRemoved { chat: MIRA.into() });
    assert!(!mira.exists(), "the copy went with the chat");
    assert!(group.is_file(), "other chats keep theirs");
    let ids: Vec<i64> = media
        .transfers
        .borrow()
        .list()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, vec![22]);
    let downloads = value(&saved(&log), crate::downloads::KEY)
        .unwrap_or_default()
        .to_owned();
    assert!(!downloads.contains("MIRA-SECRET"), "{downloads}");

    // Deleting the history takes everything left.
    state.borrow_mut().apply(&app, Update::Erased);
    assert!(!group.exists(), "no decrypted copy outlives the history");
    assert!(media.transfers.borrow().list().is_empty());
}

#[test]
fn files_of_disappearing_messages_cannot_be_saved() {
    let (app, state, log) = synced();
    let mut timed = stored(8, MIRA, "r8", "", None);
    timed.expires_at = Some(sup_protocol::now_ms() + 60_000);
    timed.media = Some(sup_core::MediaInfo {
        kind: sup_core::MediaKind::Document,
        mime: "application/pdf".into(),
        size: 100,
        file_name: "timed.pdf".into(),
        handle: "h8".into(),
        ..Default::default()
    });
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: vec![timed],
            older: false,
        },
    );
    let media = state.borrow().media.clone();
    log.borrow_mut().clear();
    let target = std::env::temp_dir().join("sup-release-never-written.pdf");
    media.fetch(8, true, Some(media::After::Save(target.clone())));
    media.fetch(8, true, Some(media::After::Reveal));
    assert!(log.borrow().is_empty(), "nothing was fetched to save");
    assert!(!target.exists());
    // Opening it inside Sup still works.
    media.fetch(8, false, Some(media::After::View));
    assert_eq!(log.borrow().len(), 1);
}

#[test]
fn an_archive_that_does_not_open_explains_and_offers_the_folder() {
    let (app, state, log) = synced();
    let folder = std::path::PathBuf::from(r"C:\Synthetic\accounts\mock");
    state.borrow_mut().apply(
        &app,
        Update::StoreFailed {
            reason: "the key file history.key is missing".into(),
            advice: "Put the key file back from a backup.".into(),
            folder: folder.clone(),
        },
    );
    assert_eq!(app.get_modal(), "confirm");
    assert!(app.get_confirm_text().contains("Sup changed nothing"));
    assert!(
        app.get_confirm_text()
            .contains(r"C:\Synthetic\accounts\mock")
    );
    assert_eq!(app.get_confirm_label(), "Open folder");
    assert!(!app.get_confirm_danger());
    media::OPENED.with(|o| o.borrow_mut().clear());
    app.invoke_action("confirm".into(), 0);
    let opened = media::OPENED.with(|o| o.borrow().clone());
    assert_eq!(opened, vec![folder.display().to_string()]);
    assert!(
        !log.borrow()
            .iter()
            .any(|r| matches!(r, Request::EraseLocal)),
        "nothing is deleted"
    );
}

#[test]
fn an_unlink_offers_to_keep_or_delete_history() {
    let (app, state, log) = synced();
    // The user unlinks from the command menu.
    state.borrow_mut().run_action(&app, "unlink", None);
    assert_eq!(app.get_confirm_title(), "Unlink this PC?");
    app.invoke_action("confirm".into(), 0);
    assert_eq!(log.borrow().last(), Some(&Request::Logout));
    // WhatsApp confirms. Keep history is the safe choice and the default.
    state
        .borrow_mut()
        .apply(&app, Update::Status(Status::LoggedOut));
    assert_eq!(app.get_confirm_title(), "This PC was unlinked");
    assert_eq!(app.get_confirm_cancel_label(), "Keep history");
    assert!(app.get_confirm_enter_cancels());
    app.invoke_action("confirm-cancel".into(), 0);
    assert!(!log.borrow().contains(&Request::EraseLocal));
    assert_eq!(
        app.get_confirm_cancel_label(),
        "Cancel",
        "the dialog resets"
    );
    // Asked again, the user deletes it.
    state
        .borrow_mut()
        .apply(&app, Update::Status(Status::LoggedOut));
    app.invoke_action("confirm".into(), 0);
    assert_eq!(log.borrow().last(), Some(&Request::EraseLocal));
    state
        .borrow_mut()
        .apply(&app, Update::ChatRemoved { chat: MIRA.into() });
    state.borrow_mut().apply(&app, Update::Erased);
    assert!(app.get_connection().contains("history deleted"));
}

#[test]
fn the_diagnostics_log_keeps_no_secrets_from_a_mock_session() {
    use std::{sync::Arc, time::Duration};
    use sup_engine::{Config, Engine};
    use sup_protocol::mock::MockServer;
    use sup_store::Unprotected;
    const TEXT: &str = "PLANTED-TEXT-8841 سر";
    const NAME: &str = "Planted Person Zed";
    const PHONE: &str = "15550100999";
    let jid = format!("{PHONE}@s.whatsapp.net");
    let root = std::env::temp_dir().join(format!("sup-log-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let log_path = root.join("sup.log");
    assert!(diagnostics::start(&log_path));

    // A mock session: pair, receive a planted message, send one back.
    let server = MockServer::new();
    server.register("mock-me@s.whatsapp.net", "Me Mock");
    server.register(&jid, NAME);
    let (tx, rx) = std::sync::mpsc::channel();
    let config = Config::new(root.clone(), "scan", Arc::new(Unprotected));
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    let wait = |what: &str, pick: &dyn Fn(&Update) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let u = rx
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            // The UI would log engine errors and status changes like this.
            log::info!(target: "sup", "engine update: {u:?}");
            if pick(&u) {
                return u;
            }
        }
    };
    let code = match wait("pairing", &|u| {
        matches!(u, Update::Status(Status::Pairing(_)))
    }) {
        Update::Status(Status::Pairing(c)) => c,
        _ => unreachable!(),
    };
    assert!(server.scan(&code, "mock-me@s.whatsapp.net"));
    wait("online", &|u| {
        matches!(u, Update::Status(Status::Online { .. }))
    });
    server.push(
        "mock-me@s.whatsapp.net",
        sup_protocol::Event::Message(sup_protocol::Incoming {
            id: "planted-1".into(),
            chat: jid.clone(),
            chat_name: NAME.into(),
            sender: jid.clone(),
            sender_name: NAME.into(),
            text: TEXT.into(),
            ts: sup_protocol::now_ms(),
            ..Default::default()
        }),
    );
    wait(
        "the planted message",
        &|u| matches!(u, Update::Message(m) if m.text == TEXT),
    );
    // Libraries log protocol details the same way whatsapp-rust does.
    log::info!(target: "whatsapp_rust::client", "Received message from {jid} push name {NAME:?}");
    log::warn!(target: "whatsapp_rust::send", "Failed to send to {jid}: {:?}", TEXT);
    log::info!(target: "whatsapp_rust::keepalive", "Keepalive ok for {PHONE}");
    engine.shutdown();
    // A crash logs where, never what.
    let crash = std::thread::spawn(move || {
        std::panic::panic_any(format!("crash while showing {TEXT} from {NAME}"))
    });
    assert!(crash.join().is_err());
    log::logger().flush();

    let written = std::fs::read_to_string(&log_path).unwrap();
    assert!(written.contains("started"), "{written}");
    assert!(written.contains("Crashed at"), "{written}");
    let key = sup_store::KeyFiles::new(&root.join("accounts").join("scan"), &Unprotected)
        .load_or_create("history")
        .unwrap()
        .hex();
    for secret in [
        "PLANTED-TEXT",
        "سر",
        NAME,
        "Planted Person",
        PHONE,
        key.as_str(),
        &key[..16],
    ] {
        assert!(
            !written.contains(secret),
            "{secret:?} leaked into:\n{written}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}
