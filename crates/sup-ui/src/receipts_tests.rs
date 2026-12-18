//! Message info and played voice notes in the UI, with synthetic engine
//! updates. No network and no speaker.

use super::*;
use slint::Model;
use sup_core::{Delivery, MediaInfo, MediaKind};
use sup_engine::{Request, Update};
use sup_store::{StoredMessage, StoredReceipt};

struct Log(Rc<RefCell<Vec<Request>>>);

impl backend::Backend for Log {
    fn request(&self, r: Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

struct Setup {
    app: App,
    state: Rc<RefCell<Inbox>>,
    log: Rc<RefCell<Vec<Request>>>,
}

fn setup() -> Setup {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state.borrow_mut().set_backend(Box::new(Log(log.clone())));
    app.show().unwrap();
    Setup { app, state, log }
}

impl Setup {
    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn apply(&self, u: Update) {
        self.state.borrow_mut().apply(&self.app, u);
    }

    fn act(&self, action: &str, raw: i32) {
        self.state.borrow_mut().act(&self.app, action, raw);
    }

    fn open(&self, chat: &str) {
        let i = self
            .state
            .borrow()
            .chats
            .iter()
            .position(|c| c.borrow().jid == chat)
            .unwrap();
        self.state.borrow_mut().open(&self.app, i);
    }

    fn history(&self, chat: &str, messages: Vec<StoredMessage>) {
        self.apply(Update::History {
            chat: chat.into(),
            messages,
            older: false,
        });
    }

    /// The UI ID of the loaded row for archive ID `store_id`.
    fn row(&self, store_id: i64) -> Row {
        let s = self.state.borrow();
        let id = s.chats[s.current].borrow().by_store_id(store_id).unwrap();
        let rows = self.app.get_messages();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.id == id.ui())
            .unwrap()
    }
}

const NOW: i64 = 1_765_000_000_000;

fn mine(id: i64, chat: &str, text: &str) -> StoredMessage {
    StoredMessage {
        id,
        chat: chat.into(),
        remote_id: format!("r{id}"),
        sender_name: "You".into(),
        from_me: true,
        text: text.into(),
        ts: NOW + id,
        delivery: Delivery::Delivered,
        ..Default::default()
    }
}

fn voice() -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Voice,
        mime: "audio/ogg; codecs=opus".into(),
        duration: 4,
        handle: "h".into(),
        ..Default::default()
    }
}

fn heard(id: i64, from_me: bool, played: bool) -> StoredMessage {
    StoredMessage {
        id,
        chat: backend::MIRA.into(),
        remote_id: format!("r{id}"),
        sender: if from_me { "" } else { backend::MIRA }.into(),
        sender_name: if from_me { "You" } else { "Mira (mock)" }.into(),
        from_me,
        ts: NOW + id,
        media: Some(voice()),
        played,
        delivery: if from_me {
            Delivery::Read
        } else {
            Delivery::None
        },
        ..Default::default()
    }
}

fn person(jid: &str, name: &str, delivered: i64, read: i64, played: i64) -> StoredReceipt {
    StoredReceipt {
        jid: jid.into(),
        name: name.into(),
        delivered,
        read,
        played,
    }
}

#[test]
fn message_info_lists_who_read_and_got_a_group_message() {
    let s = setup();
    s.open(backend::GROUP);
    s.history(
        backend::GROUP,
        vec![mine(1, backend::GROUP, "Ride at 7? نتقابل عند الكوبري")],
    );
    s.requests();
    let row = s.row(1);
    assert!(!s.app.get_details_open());
    s.act("message-info", row.id);
    assert!(s.app.get_info_open() && s.app.get_details_open());
    assert!(s.requests().contains(&Request::MessageInfo(Some(1))));
    assert!(
        s.app.get_info_loading(),
        "Checking until the engine answers"
    );
    assert!(s.app.get_info_group());
    let preview = s.app.get_info_preview();
    assert_eq!(preview.body, "Ride at 7? نتقابل عند الكوبري");
    assert!(preview.mine && preview.day.is_empty() && !preview.focused);
    assert_eq!(preview.delivery, "delivered");

    s.apply(Update::MessageInfo {
        id: 1,
        receipts: vec![
            person(backend::LAYLA, "Layla Mansour", NOW, NOW + 60_000, 0),
            person(backend::KARIM, "~ Karim Haddad", NOW, 0, 0),
            person(backend::OMAR, "+1 555-010-0177", 0, 0, 0),
        ],
    });
    assert!(!s.app.get_info_loading());
    assert_eq!(
        Inbox::info_text(&s.app),
        [
            "Read by: Layla Mansour (2 remaining)",
            "Delivered to: ~ Karim Haddad (1 remaining)",
        ]
    );
    let read = s.app.get_info_sections().row_data(0).unwrap();
    let layla = read.people.row_data(0).unwrap();
    assert_eq!(layla.initials, "LM");
    assert!(!layla.time.is_empty());

    // The ticks in the preview follow the message.
    s.apply(Update::Changed(StoredMessage {
        delivery: Delivery::Read,
        ..mine(1, backend::GROUP, "Ride at 7? نتقابل عند الكوبري")
    }));
    assert_eq!(s.app.get_info_preview().delivery, "read");

    // Closing puts focus back on the message and closes the details
    // panel it opened.
    s.act("info-close", -1);
    assert!(!s.app.get_info_open() && !s.app.get_details_open());
    assert!(s.requests().contains(&Request::MessageInfo(None)));
    assert_eq!(
        s.state.borrow().history.focused().map(|m| m.ui()),
        Some(row.id)
    );
    assert!(s.app.get_history_focus());
}

#[test]
fn message_info_for_a_direct_voice_note_shows_each_time() {
    let s = setup();
    s.open(backend::MIRA);
    s.history(backend::MIRA, vec![heard(2, true, true)]);
    s.act("message-info", s.row(2).id);
    s.apply(Update::MessageInfo {
        id: 2,
        receipts: vec![person(backend::MIRA, "Mira (mock)", NOW, NOW + 1, NOW + 2)],
    });
    assert!(!s.app.get_info_group());
    let text = Inbox::info_text(&s.app);
    assert_eq!(text.len(), 3);
    for (line, title) in text.iter().zip(["Played: ", "Read: ", "Delivered: "]) {
        assert!(
            line.starts_with(title) && line.len() > title.len(),
            "{line}"
        );
    }
    // A step that has not happened shows no time.
    s.apply(Update::MessageInfo {
        id: 2,
        receipts: vec![person(backend::MIRA, "Mira (mock)", NOW, 0, 0)],
    });
    let text = Inbox::info_text(&s.app);
    assert_eq!(&text[..2], ["Played:", "Read:"]);
}

#[test]
fn message_info_opens_for_our_messages_and_closes_when_they_go() {
    let s = setup();
    s.open(backend::MIRA);
    s.history(
        backend::MIRA,
        vec![heard(3, false, false), mine(4, backend::MIRA, "Hi")],
    );
    s.act("message-info", s.row(3).id);
    assert!(!s.app.get_info_open(), "not for incoming messages");
    // Only our own messages offer it in the menu, first, as in WhatsApp.
    let menu = |id: i32| -> Vec<String> {
        s.app.invoke_open_menu(id, 100.0, 100.0, false);
        let entries = s.app.get_menu_entries();
        let labels = (0..entries.row_count())
            .map(|i| entries.row_data(i).unwrap().label.to_string())
            .collect();
        s.app.set_modal("".into());
        labels
    };
    assert_eq!(commands::action("message-info").unwrap().keys, "I");
    assert!(!menu(s.row(3).id).contains(&"Message info".to_string()));
    assert_eq!(
        menu(s.row(4).id).first().map(String::as_str),
        Some("Message info")
    );

    s.act("message-info", s.row(4).id);
    assert!(s.app.get_info_open());
    s.apply(Update::Removed {
        chat: backend::MIRA.into(),
        id: 4,
        remote_id: "r4".into(),
    });
    assert!(!s.app.get_info_open(), "a deleted message closes its info");

    s.history(backend::MIRA, vec![mine(5, backend::MIRA, "Again")]);
    s.act("message-info", s.row(5).id);
    assert!(s.app.get_info_open());
    s.open(backend::GROUP);
    assert!(!s.app.get_info_open(), "another chat closes it");
}

#[test]
fn voice_notes_show_who_played_them() {
    let s = setup();
    s.open(backend::MIRA);
    s.history(
        backend::MIRA,
        vec![
            heard(6, true, false),
            heard(7, true, true),
            heard(8, false, false),
            heard(9, false, true),
        ],
    );
    let played = |id| (s.row(id).mine, s.row(id).played);
    assert_eq!(played(6), (true, false), "ours, not played yet: grey");
    assert_eq!(played(7), (true, true), "ours, played: blue");
    assert_eq!(played(8), (false, false), "incoming, new: the accent");
    assert_eq!(played(9), (false, true), "incoming, played: grey");
    s.apply(Update::Changed(heard(6, true, true)));
    assert!(s.row(6).played, "ours turns blue when the receipt comes");
}

#[test]
fn playing_a_voice_note_sends_one_played_receipt_from_a_focused_unlocked_window() {
    let s = setup();
    s.open(backend::MIRA);
    s.history(
        backend::MIRA,
        vec![
            heard(10, false, false),
            heard(11, false, false),
            heard(12, false, false),
            heard(13, true, false),
        ],
    );
    s.requests();
    let played = |s: &Setup| -> Vec<i64> {
        s.requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::Played(id) => Some(id),
                _ => None,
            })
            .collect()
    };
    s.app.set_window_active(true);
    s.state.borrow_mut().voice_started(&s.app, 10);
    assert!(s.row(10).played, "the accent turns grey at once");
    assert_eq!(played(&s), [10]);
    s.state.borrow_mut().voice_started(&s.app, 10);
    assert!(played(&s).is_empty(), "once per note");

    // Locked, the receipt waits for the unlock.
    s.state.borrow_mut().set_locked(&s.app, true);
    s.state.borrow_mut().voice_started(&s.app, 11);
    assert!(s.row(11).played);
    assert!(played(&s).is_empty());
    s.state.borrow_mut().set_locked(&s.app, false);
    assert_eq!(played(&s), [11]);

    // With the window away, it waits for focus.
    s.app.set_window_active(false);
    s.state.borrow_mut().voice_started(&s.app, 12);
    assert!(played(&s).is_empty());
    s.app.set_window_active(true);
    s.state.borrow_mut().window_focused(&s.app);
    assert_eq!(played(&s), [12]);

    // Our own voice notes send nothing.
    s.state.borrow_mut().voice_started(&s.app, 13);
    assert!(played(&s).is_empty());
}
