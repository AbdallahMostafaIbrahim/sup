//! Creating polls, contacts, locations and events from the + menu,
//! answering events and listing voters. Synthetic data and a recording
//! backend only.

use super::*;
use slint::Model;
use sup_core::rich::{Card, Poll, Rsvp};
use sup_core::{Extra, Rich, Vote};
use sup_engine::{Request, Update};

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
    fn open(&self, jid: &str) {
        let i = {
            let s = self.state.borrow();
            s.chats.iter().position(|c| c.borrow().jid == jid).unwrap()
        };
        self.state.borrow_mut().open(&self.app, i);
        self.requests();
    }

    fn act(&self, action: &str) {
        self.state.borrow_mut().act(&self.app, action, 0);
    }

    fn create(&self) -> Create<'_> {
        self.app.global::<Create>()
    }

    fn send(&self) {
        self.create().invoke_send();
    }

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    /// The rich content of the one `SendRich` sent since the last look.
    fn sent(&self) -> Option<(String, Rich)> {
        self.requests().into_iter().find_map(|r| match r {
            Request::SendRich { chat, rich, .. } => Some((chat, rich)),
            _ => None,
        })
    }
}

#[test]
fn the_plus_menu_opens_above_its_button_with_every_kind() {
    let s = setup();
    s.open(backend::MIRA);
    s.act("attach-menu");
    assert_eq!(s.app.get_modal(), "menu");
    assert!(s.app.get_menu_above(), "it opens above the + button");
    assert!(s.app.get_menu_letters(), "a typed letter picks an entry");
    let entries = s.app.get_menu_entries();
    let actions: Vec<String> = (0..entries.row_count())
        .map(|i| entries.row_data(i).unwrap().action.to_string())
        .collect();
    assert_eq!(
        actions,
        [
            "attach",
            "attach-document",
            "share-contact",
            "share-location",
            "new-poll",
            "new-event",
            "stickers"
        ]
    );
    assert!(
        (0..entries.row_count()).all(|i| !entries.row_data(i).unwrap().disabled),
        "a direct chat offers events too"
    );
    // The menu runs through the letters callbacks Rust serves.
    assert_eq!(s.app.invoke_menu_letter(-1, "e".into()), 5);
    assert!(s.app.invoke_menu_letter_only("e".into()));
    assert!(!s.app.invoke_menu_letter_only("p".into()));
    // Sticker opens the picker on its sticker tab.
    s.act("stickers");
    assert_eq!(s.app.get_modal(), "emoji");
    assert_eq!(s.app.global::<EmojiPane>().get_tab(), 10);
}

#[test]
fn arrows_walk_the_attach_grid() {
    use slint::platform::{Key, WindowEvent};
    let s = setup();
    s.open(backend::MIRA);
    let press = |key: Key| {
        let text: slint::SharedString = key.into();
        let w = s.app.window();
        w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        w.dispatch_event(WindowEvent::KeyReleased { text });
    };
    s.act("attach-menu");
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
    // The first tile, the tile under it, one to the right and back.
    for key in [
        Key::DownArrow,
        Key::DownArrow,
        Key::RightArrow,
        Key::LeftArrow,
        Key::Return,
    ] {
        press(key);
    }
    assert_eq!(s.app.get_modal(), "poll");
}

#[test]
fn the_poll_dialog_checks_options_and_sends_a_poll() {
    let s = setup();
    s.open(backend::GROUP);
    s.act("new-poll");
    assert_eq!(s.app.get_modal(), "poll");
    assert_eq!(s.create().get_options().row_count(), 2);
    s.send();
    assert_eq!(s.create().get_error(), "Write a question");
    assert!(s.sent().is_none());

    s.create().set_question("Lunch? غداء؟".into());
    s.create().invoke_option_edited(0, "Pizza".into());
    s.create().invoke_option_edited(1, "Pizza".into());
    s.send();
    assert_eq!(s.create().get_error(), "Each option must be different");
    s.create().invoke_option_edited(1, "كشري".into());
    assert_eq!(s.create().get_error(), "", "an edit clears the note");

    // Add up to 12; the 13th is refused. Enter on a full row adds one.
    for _ in 0..10 {
        let last = s.create().get_options().row_count() as i32 - 1;
        s.create()
            .invoke_option_edited(last, format!("Option {last}").into());
        s.create().invoke_option_add();
    }
    assert_eq!(s.create().get_options().row_count(), 12);
    s.create().invoke_option_edited(11, "Twelve".into());
    s.create().invoke_option_add();
    assert_eq!(s.create().get_options().row_count(), 12);
    assert_eq!(s.create().get_error(), "A poll takes at most 12 options");

    // Remove down to three, then move the last one up.
    for _ in 0..9 {
        s.create().invoke_option_remove(2);
    }
    assert_eq!(s.create().get_options().row_count(), 3);
    s.create().invoke_option_remove(0);
    s.create().invoke_option_remove(0);
    assert_eq!(
        s.create().get_options().row_count(),
        2,
        "a poll keeps two option rows"
    );
    s.create().invoke_option_add();
    s.create().invoke_option_edited(2, "Salad".into());
    s.create().invoke_option_move(2, -1);
    let texts: Vec<String> = (0..3)
        .map(|i| {
            s.create()
                .get_options()
                .row_data(i)
                .unwrap()
                .text
                .to_string()
        })
        .collect();
    assert_eq!(texts[1], "Salad");
    assert_eq!(
        s.create().get_focus_row(),
        1,
        "the moved row keeps the focus"
    );

    s.create().set_multiple(true);
    s.send();
    let (chat, rich) = s.sent().expect("the poll went to the engine");
    assert_eq!(chat, backend::GROUP);
    let Rich::Poll(p) = rich else {
        panic!("expected a poll")
    };
    assert_eq!(p.question, "Lunch? غداء؟");
    assert_eq!(p.options.len(), 3);
    assert_eq!(p.options[1], "Salad");
    assert_eq!(p.selectable, 3);
    assert_eq!(s.app.get_modal(), "");
}

#[test]
fn the_contact_picker_searches_the_address_book_and_shares_cards() {
    let s = setup();
    s.open(backend::MIRA);
    s.act("share-contact");
    assert_eq!(s.app.get_modal(), "contacts");
    assert!(
        s.requests().contains(&Request::AddressBook),
        "the picker asks for the address book"
    );
    s.state.borrow_mut().apply(
        &s.app,
        Update::AddressBook(vec![
            ("15550100161@s.whatsapp.net".into(), "Mona منى".into()),
            ("15550100162@s.whatsapp.net".into(), "Youssef".into()),
        ]),
    );
    assert_eq!(s.create().get_people().row_count(), 2);
    s.send();
    assert_eq!(s.create().get_error(), "Pick a contact to share");
    s.create().set_people_query("منى".into());
    s.create().invoke_people_changed();
    assert_eq!(s.create().get_people().row_count(), 1);
    s.create().invoke_people_toggle(0);
    assert_eq!(s.create().get_picked(), 1);
    assert!(s.create().get_people().row_data(0).unwrap().picked);
    assert_eq!(
        s.create().get_people().row_data(0).unwrap().detail,
        "+1 555 010 0161"
    );
    s.create().set_people_query("0162".into());
    s.create().invoke_people_changed();
    s.create().invoke_people_toggle(0);
    s.send();
    let (chat, rich) = s.sent().unwrap();
    assert_eq!(chat, backend::MIRA);
    let Rich::Contacts(cards) = rich else {
        panic!("expected contacts")
    };
    let names: Vec<&str> = cards.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Mona منى", "Youssef"], "in the order picked");
    assert_eq!(cards[0].phones[0].wa, "15550100161");
}

#[test]
fn the_location_dialog_reads_coordinates_and_map_links() {
    let s = setup();
    s.open(backend::MIRA);
    s.act("share-location");
    assert_eq!(s.app.get_modal(), "location");
    s.send();
    assert_eq!(
        s.create().get_error(),
        "Use your current location or enter coordinates"
    );
    s.create().set_place_text("Cairo".into());
    s.create().invoke_place_edited();
    assert_eq!(s.create().get_place_found(), "");
    s.send();
    assert!(s.create().get_error().starts_with("Sup could not read"));
    s.create()
        .set_place_text("https://www.google.com/maps/@30.0459,31.2243,17z".into());
    s.create().invoke_place_edited();
    assert_eq!(s.create().get_place_found(), "30.04590° N, 31.22430° E");
    s.create().set_place_name(" Cairo Tower ".into());
    s.send();
    let (_, rich) = s.sent().unwrap();
    let Rich::Location(l) = rich else {
        panic!("expected a location")
    };
    assert_eq!(
        (l.lat, l.lon, l.name.as_str()),
        (30.0459, 31.2243, "Cairo Tower")
    );
    assert!(!l.live, "Sup shares static locations only");
}

#[test]
fn the_event_dialog_needs_a_name_and_a_future_start_in_any_chat() {
    let s = setup();
    // A direct chat takes events, as WhatsApp now allows.
    s.open(backend::MIRA);
    s.act("new-event");
    assert_eq!(s.app.get_modal(), "event");
    s.create().set_event_name("Coffee ☕ قهوة".into());
    s.send();
    let (chat, rich) = s.sent().unwrap();
    assert_eq!(chat, backend::MIRA);
    assert!(matches!(rich, Rich::Card(c) if c.is_event()));
    s.open(backend::GROUP);
    s.act("new-event");
    assert_eq!(s.app.get_modal(), "event");
    assert!(
        s.create().get_event_when_ok(),
        "it starts tomorrow by default"
    );
    s.send();
    assert_eq!(s.create().get_error(), "Name the event");
    s.create().set_event_name("Iftar · إفطار".into());
    s.create().set_event_date("2020-01-01".into());
    s.create().invoke_event_edited();
    s.send();
    assert_eq!(s.create().get_error(), "The start is in the past");
    s.create().set_event_date("2099-03-01".into());
    s.create().set_event_time("7:30 pm".into());
    s.create().set_event_ends(true);
    s.create().set_event_end_date("2099-03-01".into());
    s.create().set_event_end_time("soon".into());
    s.create().invoke_event_edited();
    assert!(!s.create().get_event_when_ok());
    s.send();
    assert!(s.create().get_error().starts_with("Use an end date"));
    s.create().set_event_end_time("21:00".into());
    s.create().invoke_event_edited();
    assert!(s.create().get_event_when_ok());
    assert!(s.create().get_event_when().contains("19:30 – 21:00"));
    s.create().set_event_place("Home".into());
    s.send();
    let (chat, rich) = s.sent().unwrap();
    assert_eq!(chat, backend::GROUP);
    let Rich::Card(c) = rich else {
        panic!("expected an event")
    };
    assert!(c.is_event());
    assert_eq!(
        (c.title.as_str(), c.footer.as_str()),
        ("Iftar · إفطار", "Home")
    );
    assert_eq!(c.end - c.time, 90 * 60 * 1000);
}

#[test]
fn event_cards_show_answers_and_send_ours() {
    let s = setup();
    s.open(backend::GROUP);
    let mut event = sup_store::StoredMessage {
        id: 7,
        chat: backend::GROUP.into(),
        remote_id: "ev7".into(),
        sender: backend::LAYLA.into(),
        sender_name: "Layla".into(),
        ts: 1_765_000_000_000,
        extra: Extra {
            rich: Some(Rich::Card(Card {
                kind: Card::EVENT.into(),
                title: "Ride".into(),
                time: 1_765_100_000_000,
                ..Default::default()
            })),
            ..Default::default()
        },
        ..Default::default()
    };
    event.votes = vec![
        Vote {
            voter: backend::OMAR.into(),
            options: vec!["going".into()],
            ..Default::default()
        },
        Vote {
            voter: sup_core::ME.into(),
            options: vec!["maybe".into()],
            ..Default::default()
        },
    ];
    let poll = sup_store::StoredMessage {
        id: 8,
        remote_id: "p8".into(),
        extra: Extra {
            rich: Some(Rich::Poll(Poll {
                question: "Q".into(),
                options: vec!["A".into(), "B".into()],
                selectable: 1,
            })),
            ..Default::default()
        },
        ..event.clone()
    };
    s.state.borrow_mut().apply(
        &s.app,
        Update::History {
            chat: backend::GROUP.into(),
            messages: vec![event, poll],
            older: false,
        },
    );
    let rows = s.app.get_messages();
    let row = (0..rows.row_count())
        .map(|i| rows.row_data(i).unwrap())
        .find(|r| r.card_title == "Ride")
        .unwrap();
    let lines: Vec<(String, i32, bool, String)> = (0..row.card_lines.row_count())
        .map(|i| {
            let l = row.card_lines.row_data(i).unwrap();
            (l.label.into(), l.count, l.mine, l.action.into())
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("Going".into(), 1, false, "rsvp".into()),
            ("Maybe".into(), 1, true, "rsvp".into()),
            ("Can't go".into(), 0, false, "rsvp".into()),
        ]
    );
    s.requests();
    s.state.borrow_mut().act(&s.app, "rsvp:0", row.id);
    assert_eq!(
        s.requests(),
        [Request::Respond {
            id: 7,
            response: Rsvp::Going,
        }]
    );
}

#[test]
fn the_votes_panel_names_each_voter_under_their_choice() {
    let s = setup();
    s.open(backend::GROUP);
    let poll = sup_store::StoredMessage {
        id: 9,
        chat: backend::GROUP.into(),
        remote_id: "p9".into(),
        sender: "100000000000009@lid".into(),
        sender_name: "Layla Mock".into(),
        ts: 1_765_000_000_000,
        extra: Extra {
            rich: Some(Rich::Poll(Poll {
                question: "Where? وين؟".into(),
                options: vec!["The bridge · الكوبري".into(), "Café".into()],
                selectable: 0,
            })),
            ..Default::default()
        },
        votes: vec![
            // A LID voter the archive named, a voter it could not, and us.
            Vote {
                voter: "100000000000009@lid".into(),
                options: vec!["The bridge · الكوبري".into(), "Café".into()],
                name: "Layla Mock".into(),
            },
            Vote {
                voter: "100000000000010@lid".into(),
                options: vec!["Café".into()],
                ..Default::default()
            },
            Vote {
                voter: sup_core::ME.into(),
                options: vec!["Café".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    s.state.borrow_mut().apply(
        &s.app,
        Update::History {
            chat: backend::GROUP.into(),
            messages: vec![poll],
            older: false,
        },
    );
    let rows = s.app.get_messages();
    let row = (0..rows.row_count())
        .map(|i| rows.row_data(i).unwrap())
        .find(|r| r.card_title == "Where? وين؟")
        .unwrap();
    assert_eq!(row.card_note, "Select one or more");
    // Anyone's poll offers View votes in its menu.
    let id = sup_core::MessageId::from_ui(row.id).unwrap();
    s.state
        .borrow_mut()
        .open_menu(&s.app, id, 10.0, 10.0, false);
    let entries = s.app.get_menu_entries();
    assert!((0..entries.row_count()).any(|i| entries.row_data(i).unwrap().action == "view-votes"));
    s.state.borrow_mut().act(&s.app, "view-votes", row.id);
    assert!(s.app.get_info_open());
    assert_eq!(s.app.get_info_title(), "Votes");
    assert_eq!(
        Inbox::info_text(&s.app),
        [
            "The bridge · الكوبري · 1 vote: Layla Mock",
            "Café · 3 votes: You Layla Mock Unknown contact",
        ]
    );
    // A new name reaches the open poll's voters.
    s.state.borrow_mut().apply(
        &s.app,
        Update::Renamed(vec![sup_engine::Rename {
            jid: "100000000000010@lid".into(),
            name: "Omar Mock".into(),
            weak: false,
        }]),
    );
    let names: Vec<String> = {
        let inbox = s.state.borrow();
        let chat = inbox.chats[inbox.current].borrow();
        chat.messages()
            .iter()
            .flat_map(|m| m.votes.iter().map(|v| v.name.clone()))
            .collect()
    };
    assert!(names.contains(&"Omar Mock".to_string()));
}

#[test]
fn missed_calls_notify_by_name_and_calls_elsewhere_stay_quiet() {
    use sup_core::rich::{Call, CallOutcome};
    let call = |outcome| sup_store::StoredMessage {
        extra: Extra {
            rich: Some(Rich::Call(Call {
                outcome,
                ..Default::default()
            })),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        background::notify_text(&call(CallOutcome::Missed)),
        "Missed voice call"
    );
    let poll = sup_store::StoredMessage {
        extra: Extra {
            rich: Some(Rich::Poll(Poll {
                question: "Lunch?".into(),
                ..Default::default()
            })),
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(background::notify_text(&poll), "Poll: Lunch?");
    assert_eq!(
        background::notify_text(&sup_store::StoredMessage {
            text: "hi".into(),
            ..Default::default()
        }),
        "hi"
    );
}
