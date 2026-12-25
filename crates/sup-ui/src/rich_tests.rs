//! Structured messages in a synced chat: cards, system pills, albums,
//! their actions and the loading rows. Synthetic engine updates only.

use super::*;
use slint::Model;
use sup_core::rich::{
    Call, CallOutcome, ContactCard, Forward, Header, LinkPreview, Location, Notice, NoticeKind,
    Phone, Poll,
};
use sup_core::{Extra, MediaInfo, MediaKind, Rich, Vote};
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
    fn apply(&self, u: Update) {
        self.state.borrow_mut().apply(&self.app, u);
    }

    fn rows(&self) -> Vec<Row> {
        let rows = self.app.get_messages();
        (0..rows.row_count())
            .map(|i| rows.row_data(i).unwrap())
            .collect()
    }

    fn row_of(&self, store_id: i64) -> Row {
        let id = {
            let s = self.state.borrow();
            let c = s.chats[s.current].borrow();
            c.by_store_id(store_id).unwrap()
        };
        self.rows().into_iter().find(|r| r.id == id.ui()).unwrap()
    }

    fn act(&self, action: &str, store_id: i64) {
        let id = self.row_of(store_id).id;
        self.state.borrow_mut().act(&self.app, action, id);
    }

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
}

fn stored(id: i64, extra: Extra) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        id,
        chat: backend::MIRA.into(),
        remote_id: format!("r{id}"),
        sender: backend::MIRA.into(),
        sender_name: "Mira (mock)".into(),
        ts: 1_765_000_000_000 + id * 1000,
        extra,
        ..Default::default()
    }
}

fn rich(id: i64, rich: Rich) -> sup_store::StoredMessage {
    stored(
        id,
        Extra {
            rich: Some(rich),
            ..Default::default()
        },
    )
}

fn photo(id: i64) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        media: Some(MediaInfo {
            kind: MediaKind::Photo,
            width: 800,
            height: 600,
            size: 9_000_000,
            handle: "h".into(),
            ..Default::default()
        }),
        ..stored(id, Extra::default())
    }
}

fn history(s: &Setup, messages: Vec<sup_store::StoredMessage>) {
    s.apply(Update::History {
        chat: backend::MIRA.into(),
        messages,
        older: false,
    });
}

#[test]
fn structured_messages_draw_cards_pills_and_albums() {
    let s = setup();
    let mut poll = rich(
        2,
        Rich::Poll(Poll {
            question: "Lunch?".into(),
            options: vec!["Pizza".into(), "كشري".into()],
            selectable: 1,
        }),
    );
    poll.votes = vec![
        Vote {
            voter: "a@s".into(),
            options: vec!["Pizza".into()],
            ..Default::default()
        },
        Vote {
            voter: sup_core::ME.into(),
            options: vec!["كشري".into()],
            ..Default::default()
        },
    ];
    let mut notice = rich(
        3,
        Rich::Notice(Notice {
            kind: NoticeKind::Encrypted,
            ..Default::default()
        }),
    );
    notice.text = sup_core::rich::ENCRYPTED_TEXT.into();
    let mut call = rich(
        4,
        Rich::Call(Call {
            outcome: CallOutcome::Missed,
            ..Default::default()
        }),
    );
    call.text = "Missed voice call".into();
    let mut forwarded = stored(
        5,
        Extra {
            forward: Forward::MANY,
            header: Some(Header {
                channel: true,
                title: "Daily news".into(),
                text: String::new(),
            }),
            ..Default::default()
        },
    );
    forwarded.text = "Read this".into();
    let mut rows = vec![
        rich(
            1,
            Rich::Location(Location {
                lat: 30.0,
                lon: 31.0,
                name: "Cairo Tower".into(),
                ..Default::default()
            }),
        ),
        poll,
        notice,
        call,
        forwarded,
    ];
    // Five photos a second apart form one album.
    rows.extend((10..15).map(photo));
    history(&s, rows);

    let location = s.row_of(1);
    assert_eq!(location.card, "location");
    assert_eq!(location.card_title, "Cairo Tower");
    assert_eq!(location.card_footer, "30.00000° N, 31.00000° E");

    let poll = s.row_of(2);
    assert_eq!(poll.card, "poll");
    assert_eq!(poll.card_footer, "2 votes");
    let lines: Vec<_> = poll.card_lines.iter().collect();
    assert_eq!((lines[0].count, lines[0].mine), (1, false));
    assert_eq!((lines[1].count, lines[1].mine), (1, true));

    let notice = s.row_of(3);
    assert!(notice.system && !notice.system_alert);
    assert!(!notice.show_sender && !notice.show_avatar);
    let call = s.row_of(4);
    assert!(call.system && call.system_alert, "a missed call stands out");
    assert_eq!(call.body, "Missed voice call");

    let forwarded = s.row_of(5);
    assert_eq!(forwarded.forward, "Forwarded many times");
    assert_eq!(forwarded.header_title, "Daily news");
    assert!(forwarded.header_channel);
    assert!(!forwarded.grouped, "a row after a pill starts a new run");

    let lead = s.row_of(10);
    assert_eq!(lead.tiles.row_count(), 4);
    assert_eq!(lead.tiles.row_data(3).unwrap().more, 1);
    assert_eq!(lead.aspect, 800.0 / 600.0);
    assert!(!lead.hidden);
    assert!((11..15).all(|id| s.row_of(id).hidden));
}

#[test]
fn incoming_only_content_draws_its_kind_and_labels() {
    let s = setup();
    let live = rich(
        1,
        Rich::Location(Location {
            lat: 30.0,
            lon: 31.0,
            live: true,
            ..Default::default()
        }),
    );
    let buttons = rich(
        2,
        Rich::Card(sup_core::rich::Card {
            kind: "Business message".into(),
            title: "Order 12".into(),
            body: "Pick one".into(),
            options: vec!["Yes".into(), "لا".into()],
            ..Default::default()
        }),
    );
    let other = rich(3, Rich::Unsupported("Invoice".into()));
    let mut status = stored(
        4,
        Extra {
            header: Some(Header {
                channel: false,
                title: "Status".into(),
                text: "Beach day".into(),
            }),
            ..Default::default()
        },
    );
    status.text = "Nice view".into();
    let once = sup_store::StoredMessage {
        view_once: true,
        text: sup_store::VIEW_ONCE_TEXT.into(),
        ..stored(5, Extra::default())
    };
    history(&s, vec![live, buttons, other, status, once]);

    let row = s.row_of(1);
    assert_eq!(
        (row.card.as_str(), row.card_kind.as_str()),
        ("location", "Live location")
    );
    assert_eq!(
        row.card_title, "Live location",
        "a live location without a name"
    );
    assert_eq!(row.card_note, "live");

    let row = s.row_of(2);
    assert_eq!(
        (row.card.as_str(), row.card_title.as_str()),
        ("card", "Order 12")
    );
    let lines: Vec<_> = row.card_lines.iter().collect();
    assert_eq!(
        lines.iter().map(|l| l.label.as_str()).collect::<Vec<_>>(),
        ["Yes", "لا"]
    );
    assert!(
        lines.iter().all(|l| l.action.is_empty()),
        "buttons are labels Sup cannot press"
    );

    let row = s.row_of(3);
    assert_eq!(
        (row.card.as_str(), row.card_kind.as_str()),
        ("unsupported", "Invoice")
    );
    assert_eq!(row.card_body, "Open on your phone to see this message");

    let row = s.row_of(4);
    assert!(!row.header_channel, "a status reply, not a channel");
    assert_eq!(
        (row.header_title.as_str(), row.header_text.as_str()),
        ("Status", "Beach day")
    );
    assert_eq!(row.body, "Nice view");

    let row = s.row_of(5);
    assert_eq!(row.body, sup_store::VIEW_ONCE_TEXT);
    assert_eq!(
        row.kind, "text",
        "a view-once message keeps only its notice"
    );
}

#[test]
fn poll_options_vote_through_the_engine_and_show_the_result() {
    let s = setup();
    let poll = |selectable: u32| {
        Rich::Poll(Poll {
            question: "Lunch?".into(),
            options: vec!["Pizza".into(), "كشري".into()],
            selectable,
        })
    };
    let mut multi = rich(2, poll(0));
    multi.votes = vec![Vote {
        voter: "a@s".into(),
        options: vec!["Pizza".into()],
        ..Default::default()
    }];
    history(&s, vec![rich(1, poll(1)), multi.clone()]);
    let row = s.row_of(1);
    assert_eq!(row.card_note, "Select one");
    let line = row.card_lines.row_data(1).unwrap();
    assert_eq!(line.action, "radio", "a single-choice poll draws radios");
    assert!(!line.mine);
    assert_eq!(s.row_of(2).card_note, "Select one or more");
    assert_eq!(s.row_of(2).card_lines.row_data(0).unwrap().action, "check");

    s.requests();
    s.act("vote:1", 1);
    s.act("vote:0", 2);
    s.act("vote:9", 2);
    assert_eq!(
        s.requests(),
        [
            Request::Vote {
                id: 1,
                option: "كشري".into()
            },
            Request::Vote {
                id: 2,
                option: "Pizza".into()
            },
        ],
        "an option outside the poll sends nothing"
    );

    // The engine publishes the poll with our vote; counts and bars follow.
    multi.votes.push(Vote {
        voter: sup_core::ME.into(),
        options: vec!["Pizza".into(), "كشري".into()],
        ..Default::default()
    });
    s.apply(Update::Changed(multi));
    let row = s.row_of(2);
    let pizza = row.card_lines.row_data(0).unwrap();
    let koshari = row.card_lines.row_data(1).unwrap();
    assert!(pizza.mine && koshari.mine);
    assert_eq!((pizza.count, koshari.count), (2, 1));
    assert_eq!((pizza.share, koshari.share), (1.0, 0.5));
    assert_eq!(row.card_footer, "2 votes");
}

#[test]
fn the_offline_demo_votes_in_place() {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    app.show().unwrap();
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: backend::MIRA.into(),
            messages: vec![rich(
                1,
                Rich::Poll(Poll {
                    question: "Lunch?".into(),
                    options: vec!["Pizza".into(), "كشري".into()],
                    selectable: 1,
                }),
            )],
            older: false,
        },
    );
    let id = {
        let s = state.borrow();
        let c = s.chats[s.current].borrow();
        c.by_store_id(1).unwrap()
    };
    let mine = |state: &Rc<RefCell<Inbox>>| {
        let s = state.borrow();
        let c = s.chats[s.current].borrow();
        c.get(id)
            .unwrap()
            .votes
            .iter()
            .find(|v| v.voter == sup_core::ME)
            .map(|v| v.options.clone())
    };
    state.borrow_mut().act(&app, "vote:0", id.ui());
    assert_eq!(mine(&state), Some(vec!["Pizza".to_string()]));
    state.borrow_mut().act(&app, "vote:1", id.ui());
    assert_eq!(mine(&state), Some(vec!["كشري".to_string()]));
    state.borrow_mut().act(&app, "vote:1", id.ui());
    assert_eq!(mine(&state), None, "a second tap withdraws");
}

#[test]
fn card_actions_open_maps_links_and_contacts() {
    let s = setup();
    history(
        &s,
        vec![
            rich(
                1,
                Rich::Location(Location {
                    lat: 30.5,
                    lon: -1.25,
                    url: "javascript:alert(1)".into(),
                    ..Default::default()
                }),
            ),
            rich(
                2,
                Rich::Link(LinkPreview {
                    url: "https://example.com/a".into(),
                    title: "Example".into(),
                    ..Default::default()
                }),
            ),
            rich(
                3,
                Rich::Link(LinkPreview {
                    url: "file:///C:/Windows/notepad.exe".into(),
                    title: "Not a web link".into(),
                    ..Default::default()
                }),
            ),
            rich(
                4,
                Rich::Contacts(vec![ContactCard {
                    name: "Karim".into(),
                    phones: vec![Phone {
                        number: "+20 100 555 0101".into(),
                        wa: "201005550101".into(),
                        ..Default::default()
                    }],
                }]),
            ),
        ],
    );
    media::OPENED.with(|o| o.borrow_mut().clear());
    s.act("open-maps", 1);
    s.act("open-link", 2);
    s.act("open-link", 3);
    let opened = media::OPENED.with(|o| o.borrow().clone());
    assert_eq!(
        opened,
        [
            "https://www.google.com/maps/search/?api=1&query=30.500000,-1.250000",
            "https://example.com/a",
        ],
        "the map link comes from the coordinates; other schemes never open"
    );
    // Enter on a card runs its main action.
    s.act("open", 2);
    assert_eq!(media::OPENED.with(|o| o.borrow().len()), 3);

    assert_eq!(
        s.row_of(4).card_lines.row_data(0).unwrap().action,
        "message"
    );
    s.requests();
    s.act("contact:0", 4);
    assert!(s.requests().contains(&Request::OpenChat {
        jid: "201005550101@s.whatsapp.net".into(),
        name: "Karim".into(),
        group: false,
    }));
    assert_eq!(s.app.get_person().name, "Karim");
}

#[test]
fn downloads_show_a_ring_cancel_and_go_back_to_waiting() {
    let s = setup();
    history(&s, vec![photo(1)]);
    assert_eq!(s.row_of(1).media_state, "remote");
    s.requests();
    s.act("download", 1);
    assert!(
        s.requests()
            .contains(&Request::Download { id: 1, keep: false })
    );
    let row = s.row_of(1);
    assert_eq!(row.media_state, "loading");
    assert!(
        row.asked,
        "the ring shows for a download the user asked for"
    );
    s.act("cancel-download", 1);
    assert!(s.requests().contains(&Request::CancelDownload(1)));
    let row = s.row_of(1);
    assert_eq!(row.media_state, "remote");
    assert!(!row.asked);
    // The engine's answer changes nothing more.
    s.apply(Update::DownloadCancelled {
        chat: backend::MIRA.into(),
        id: 1,
    });
    assert_eq!(s.row_of(1).media_state, "remote");
}

#[test]
fn a_failed_page_can_be_requested_again_at_the_same_row() {
    struct Busy;
    impl backend::Backend for Busy {
        fn request(&self, _: Request) -> bool {
            false
        }
    }

    let s = setup();
    history(&s, vec![stored(100, Extra::default())]);
    let top = s.row_of(100).id;
    s.state.borrow_mut().set_backend(Box::new(Busy));
    s.app.invoke_top_changed(top);
    assert!(!s.app.get_loading_older());

    s.state
        .borrow_mut()
        .set_backend(Box::new(Log(s.log.clone())));
    s.app.invoke_top_changed(top);
    assert!(s.app.get_loading_older());
    s.apply(Update::OlderFailed {
        chat: backend::MIRA.into(),
    });
    assert!(!s.app.get_loading_older());
    s.app.invoke_top_changed(top);
    assert!(s.app.get_loading_older());
    assert_eq!(
        s.requests()
            .iter()
            .filter(|r| matches!(r, Request::LoadOlder { before: 100, .. }))
            .count(),
        2
    );
}

#[test]
fn pins_older_pages_and_sync_progress_show_their_rows() {
    let s = setup();
    let messages: Vec<_> = (100..160)
        .map(|i| {
            let mut m = stored(i, Extra::default());
            m.text = format!("message {i}");
            m
        })
        .collect();
    history(&s, messages);
    assert_eq!(s.app.get_pinned_id(), -1);
    let mut pinned = stored(120, Extra::default());
    pinned.text = "Pinned: meet at 9".into();
    pinned.pinned_at = 5;
    s.apply(Update::Changed(pinned));
    assert_eq!(s.app.get_pinned_id(), s.row_of(120).id);
    assert_eq!(s.app.get_pinned_text(), "Pinned: meet at 9");
    assert!(s.row_of(120).pinned);

    // Scrolling near the top asks for older history and shows the row
    // until the page arrives.
    s.app.invoke_top_changed(s.rows()[3].id);
    assert!(s.app.get_loading_older());
    s.apply(Update::History {
        chat: backend::MIRA.into(),
        messages: vec![],
        older: true,
    });
    assert!(!s.app.get_loading_older(), "an empty page ends it too");

    s.apply(Update::AskedPhone {
        chat: backend::MIRA.into(),
    });
    assert!(s.app.get_loading_older());
    s.apply(Update::History {
        chat: backend::GROUP.into(),
        messages: vec![],
        older: true,
    });
    assert!(
        s.app.get_loading_older(),
        "another chat cannot end the wait"
    );
    s.apply(Update::History {
        chat: backend::MIRA.into(),
        messages: vec![],
        older: true,
    });
    assert!(!s.app.get_loading_older(), "the phone has no more messages");

    s.apply(Update::Syncing {
        chats: 12,
        percent: Some(40),
        done: false,
    });
    assert!(s.app.get_syncing());
    assert_eq!(s.app.get_sync_text(), "Syncing chats… 12 chats");
    assert_eq!(s.app.get_sync_progress(), 0.4);
    s.apply(Update::Syncing {
        chats: 30,
        percent: Some(100),
        done: true,
    });
    assert!(!s.app.get_syncing());

    // An older archive converting shows in the same banner.
    s.apply(Update::Upgrading {
        percent: None,
        done: false,
    });
    assert!(s.app.get_syncing() && s.app.get_upgrading());
    assert_eq!(s.app.get_sync_text(), "Updating the archive…");
    assert_eq!(s.app.get_sync_progress(), -1.0);
    s.apply(Update::Upgrading {
        percent: Some(42),
        done: false,
    });
    assert_eq!(s.app.get_sync_text(), "Updating search… 42%");
    assert_eq!(s.app.get_sync_progress(), 0.42);
    s.apply(Update::Upgrading {
        percent: Some(100),
        done: true,
    });
    assert!(!s.app.get_syncing() && !s.app.get_upgrading());
}

#[test]
fn filtered_rows_follow_the_same_message_across_history_changes() {
    let s = setup();
    let message = |id, body: &str| sup_store::StoredMessage {
        text: body.into(),
        ..stored(id, Extra::default())
    };
    history(
        &s,
        vec![
            message(2, "before"),
            message(3, "match"),
            message(4, "after"),
        ],
    );
    s.app.set_find_only(true);
    s.app.set_query("match".into());
    s.app.invoke_refresh();
    let id = s.rows()[0].id;
    s.apply(Update::History {
        chat: backend::MIRA.into(),
        older: true,
        messages: vec![message(1, "older")],
    });
    assert_eq!(s.rows()[0].id, id);
    s.apply(Update::Removed {
        chat: backend::MIRA.into(),
        id: 2,
        remote_id: String::new(),
    });
    assert_eq!(s.rows()[0].id, id);
    s.apply(Update::Changed(message(3, "edited")));
    assert!(s.rows().is_empty());
    s.apply(Update::Message(message(5, "new match")));
    assert_eq!(s.rows()[0].body, "new match");
}

#[test]
fn pinned_bar_cycles_by_pin_time_and_loads_an_older_target() {
    let s = setup();
    let mut recent = stored(100, Extra::default());
    recent.text = "First pin".into();
    recent.pinned_at = 10;
    history(&s, vec![recent]);
    let mut old = stored(20, Extra::default());
    old.text = "Latest pin".into();
    old.pinned_at = 20;
    s.apply(Update::Changed(old.clone()));
    assert_eq!(s.app.get_pinned_count(), 2);
    assert_eq!(s.app.get_pinned_text(), "Latest pin");
    assert_eq!(s.rows().len(), 1);
    let click = || {
        s.app
            .invoke_action("pinned-jump".into(), s.app.get_pinned_id())
    };
    click();
    assert!(s.requests().contains(&Request::LoadRange {
        chat: backend::MIRA.into(),
        from: 20,
        before: Some(100)
    }));
    s.apply(Update::History {
        chat: backend::MIRA.into(),
        messages: vec![old.clone()],
        older: true,
    });
    assert_eq!(s.app.get_flash_id(), s.row_of(20).id);
    assert_eq!(s.app.get_pinned_text(), "First pin");
    click();
    assert_eq!(s.app.get_flash_id(), s.row_of(100).id);
    assert_eq!(s.app.get_pinned_text(), "Latest pin");
    old.pinned_at = 0;
    s.apply(Update::Changed(old));
    assert_eq!(s.app.get_pinned_count(), 1);
    assert!(!s.row_of(20).pinned);
}

#[test]
fn search_mode_is_saved_and_restored_from_ui_state() {
    let s = setup();
    s.apply(Update::State(vec![(
        "search.mode".into(),
        "messages".into(),
    )]));
    assert!(s.app.get_search_open());
    let flush = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
    flush();
    s.app.invoke_search_mode(false);
    flush();
    assert!(s.requests().contains(&Request::SaveState {
        key: "search.mode".into(),
        value: None
    }));
    s.app.invoke_search_mode(true);
    flush();
    assert!(s.requests().contains(&Request::SaveState {
        key: "search.mode".into(),
        value: Some("messages".into())
    }));
}

#[test]
fn split_pin_opens_its_chat_and_clears_when_removed() {
    let s = setup();
    let mut m = stored(10, Extra::default());
    m.pinned_at = 1;
    m.text = "Meeting time".into();
    history(&s, vec![m]);
    s.app.invoke_open_chat(1);
    s.app.invoke_drag_chat(0, 850., 300., true);
    assert_eq!(s.app.get_split_pin_count(), 1);
    assert_eq!(s.app.get_split_pin_text(), "Meeting time");
    s.app.invoke_action("split-pin".into(), -1);
    assert_eq!(s.app.get_person().id, 0);
    assert_eq!(s.app.get_flash_id(), s.row_of(10).id);
    s.apply(Update::Removed {
        chat: backend::MIRA.into(),
        id: 10,
        remote_id: String::new(),
    });
    assert_eq!(s.app.get_pinned_count(), 0);
}
