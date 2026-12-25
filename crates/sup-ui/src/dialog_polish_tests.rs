//! The event form's dates and times, the forward summary, opening hours,
//! the Block question and the viewer's tools. Synthetic data and a
//! recording backend only.

use super::*;
use chrono::{NaiveDate, NaiveTime};
use slint::Model;
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{ProfileCard, Request, Update};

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
    }

    fn apply(&self, u: Update) {
        self.state.borrow_mut().apply(&self.app, u);
    }

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    /// Two photos in Mira's chat, with previews and no files yet.
    fn photos(&self) {
        let photo = |id: i64| sup_store::StoredMessage {
            id,
            chat: backend::MIRA.into(),
            remote_id: format!("r{id}"),
            sender: backend::MIRA.into(),
            sender_name: "Mira (mock)".into(),
            ts: 1_765_000_000_000 + id,
            media: Some(MediaInfo {
                kind: MediaKind::Photo,
                mime: "image/png".into(),
                size: 2_400_000,
                width: 640,
                height: 400,
                thumbnail: attach::thumbnail_of(&attach::sample_png(640, 400, 0)),
                handle: "h".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.open(backend::MIRA);
        self.apply(Update::History {
            chat: backend::MIRA.into(),
            messages: vec![photo(1), photo(2)],
            older: false,
        });
        self.requests();
    }

    fn view(&self, store_id: i64) {
        let id = {
            let s = self.state.borrow();
            let c = s.chats[s.current].borrow();
            c.by_store_id(store_id).unwrap()
        };
        self.app.invoke_open_photo(id.ui(), 0.0, 0.0, 0.0, 0.0);
    }
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

#[test]
fn a_date_reads_the_way_people_write_it() {
    let today = day(2026, 12, 25);
    for text in [
        "Sat, 26 Dec",
        "26 Dec",
        "Dec 26",
        "26 December 2026",
        "2026-12-26",
        "26/12/2026",
        "26/12/26",
        "٢٦/١٢/٢٠٢٦",
        "26/12",
    ] {
        assert_eq!(
            when::read_date(text, today),
            Some(day(2026, 12, 26)),
            "{text}"
        );
    }
    // Without a year it is the next such day, never one that has passed.
    assert_eq!(when::read_date("3 Jan", today), Some(day(2027, 1, 3)));
    for text in ["", "soon", "31 Feb", "2026-13-01"] {
        assert_eq!(when::read_date(text, today), None, "{text}");
    }
}

#[test]
fn a_shown_date_reads_back_as_the_same_day() {
    let today = day(2026, 12, 25);
    assert_eq!(when::show_date(day(2026, 12, 26), today), "Sat, 26 Dec");
    assert_eq!(when::show_date(day(2027, 1, 3), today), "Sun, 3 Jan 2027");
    for n in 0..800 {
        let d = today - chrono::Days::new(20) + chrono::Days::new(n);
        assert_eq!(when::read_date(&when::show_date(d, today), today), Some(d));
    }
}

#[test]
fn a_time_reads_with_and_without_minutes() {
    let at = |h, m| NaiveTime::from_hms_opt(h, m, 0);
    for (text, want) in [
        ("19:30", at(19, 30)),
        ("19.30", at(19, 30)),
        ("7:30 pm", at(19, 30)),
        ("12 am", at(0, 0)),
        ("12 PM", at(12, 0)),
        ("19", at(19, 0)),
        ("١٩:٣٠", at(19, 30)),
        ("25:00", None),
        ("13 pm", None),
        ("", None),
    ] {
        assert_eq!(when::read_time(text), want, "{text}");
    }
}

#[test]
fn the_calendar_starts_on_monday_and_stops_at_the_first_day() {
    let today = day(2026, 12, 25);
    let mut cal = when::Calendar {
        cursor: today,
        picked: Some(day(2026, 12, 26)),
        first: today,
    };
    assert_eq!(cal.title(), "December 2026");
    let days = cal.days(today);
    assert_eq!(days.len(), 42);
    assert_eq!((days[0].label.as_str(), days[0].inside), ("30", false));
    let at = |label: &str| days.iter().find(|d| d.inside && d.label == label).unwrap();
    assert!(!at("24").enabled, "a day that has passed cannot be picked");
    assert!(at("25").today && at("25").cursor);
    assert!(at("26").picked);
    assert_eq!(at("26").spoken, "Saturday, 26 December 2026");
    cal.move_days(-7);
    assert_eq!(cal.cursor, today);
    cal.move_months(2);
    assert_eq!(cal.cursor, day(2027, 2, 25));
    cal.move_months(-5);
    assert_eq!(cal.cursor, today);
}

#[test]
fn an_end_time_says_how_long_the_event_takes() {
    let starts = when::choices(None);
    assert_eq!(starts.len(), 96);
    assert_eq!(
        (starts[0].1.time.as_str(), starts[0].1.note.as_str()),
        ("00:00", "")
    );
    let from = day(2026, 12, 26).and_hms_opt(23, 30, 0).unwrap();
    let ends = when::choices(Some(from));
    let shown = |i: usize| (ends[i].1.time.to_string(), ends[i].1.note.to_string());
    assert_eq!(shown(0), ("23:45".into(), "15 min".into()));
    assert_eq!(shown(5), ("01:00".into(), "1 h 30 min".into()));
    assert_eq!(
        ends[5].0.date(),
        day(2026, 12, 27),
        "past midnight is the next day"
    );
}

#[test]
fn the_end_of_an_event_moves_with_its_start() {
    let s = setup();
    s.open(backend::MIRA);
    s.state.borrow_mut().act(&s.app, "attach-event", 0);
    let g = s.app.global::<Create>();
    let first = chrono::Local::now().date_naive() + chrono::Days::new(30);
    let text = |d: NaiveDate| when::show_date(d, chrono::Local::now().date_naive());
    g.set_event_date(text(first).into());
    g.set_event_time("10:00".into());
    s.state.borrow_mut().event_edited(&s.app);
    g.set_event_ends(true);
    g.set_event_end_date(text(first).into());
    g.set_event_end_time("11:30".into());
    s.state.borrow_mut().event_edited(&s.app);
    // Pick another start in the time list.
    s.state.borrow_mut().event_open(&s.app, 2);
    assert_eq!(g.get_event_part(), 2);
    assert_eq!(
        g.get_time_index(),
        40,
        "the list opens at the time in the field"
    );
    s.state.borrow_mut().time_pick(&s.app, 23 * 4);
    assert_eq!(g.get_event_part(), 0, "a pick closes the list");
    assert_eq!(g.get_event_time(), "23:00");
    assert_eq!(g.get_event_end_time(), "00:30");
    assert_eq!(
        g.get_event_end_date(),
        text(first + chrono::Days::new(1)).as_str()
    );
    // A time typed by hand is written out when the focus leaves.
    g.set_event_time("7 pm".into());
    s.state.borrow_mut().event_tidy(&s.app, 2);
    assert_eq!(g.get_event_time(), "19:00");
    // What does not read stays as it was typed.
    g.set_event_time("later".into());
    s.state.borrow_mut().event_tidy(&s.app, 2);
    assert_eq!(g.get_event_time(), "later");
}

#[test]
fn a_forward_says_what_goes_once_per_kind() {
    let summary = inbox::forward_summary;
    assert_eq!(summary(&["image"]), "1 photo");
    assert_eq!(summary(&["image", "image", "image"]), "3 photos");
    assert_eq!(
        summary(&["image", "file-text", "image"]),
        "2 photos and 1 file"
    );
}

#[test]
fn opening_hours_split_into_day_and_time() {
    let lines = [
        "Mon  07:00–22:00".to_owned(),
        "Fri  Open 24 hours".to_owned(),
    ];
    let rows = inbox::open_hours(&lines, "Fri");
    assert_eq!(
        (rows[0].day.as_str(), rows[0].time.as_str(), rows[0].today),
        ("Monday", "07:00–22:00", false)
    );
    assert_eq!(
        (rows[1].day.as_str(), rows[1].time.as_str(), rows[1].today),
        ("Friday", "Open 24 hours", true)
    );
}

fn card(jid: &str) -> ProfileCard {
    ProfileCard {
        jid: jid.into(),
        chat: jid.into(),
        name: "Mira (mock)".into(),
        book: Some("Mira (mock)".into()),
        checked: sup_protocol::now_ms(),
        ..Default::default()
    }
}

#[test]
fn the_block_question_ends_with_the_panel_and_the_chat() {
    let s = setup();
    s.open(backend::MIRA);
    // The testing backend runs no change handlers, so the panel's own call
    // to Rust is made here.
    let toggle = || {
        s.app.invoke_toggle_info();
        s.app.invoke_details_changed();
    };
    toggle();
    s.apply(Update::Profile(card(backend::MIRA)));
    let ask = |when: &str| {
        s.app.invoke_action("details-block".into(), 0);
        assert!(s.app.get_details_confirm(), "{when}: Block asks first");
    };
    ask("the panel is open");
    toggle();
    toggle();
    assert!(!s.app.get_details_confirm(), "closing the panel cancels it");
    ask("the panel opened again");
    s.open(backend::GROUP);
    s.open(backend::MIRA);
    assert!(!s.app.get_details_confirm(), "so does another chat");
    assert!(
        !s.requests()
            .iter()
            .any(|r| matches!(r, Request::Block { .. })),
        "nothing was blocked"
    );
}

#[test]
fn a_person_who_shared_nothing_opens_on_info() {
    let s = setup();
    s.photos();
    s.app.invoke_toggle_info();
    s.app.invoke_details_search();
    assert!(!s.app.get_details_info_first(), "there are photos to show");
}

#[test]
fn a_photo_on_its_way_shows_its_preview_and_progress() {
    let s = setup();
    s.photos();
    s.view(1);
    assert!(
        s.requests()
            .contains(&Request::Download { id: 1, keep: false }),
        "opening a photo asks for its file"
    );
    assert!(
        s.app.get_shown().picture.size().width > 0,
        "the preview shows, though its row was never drawn"
    );
    assert_eq!(s.app.get_viewer_load(), "loading");
    assert!(
        s.app.get_viewer_fraction() < 0.0,
        "the size is not known yet"
    );
    s.apply(Update::DownloadProgress {
        chat: backend::MIRA.into(),
        id: 1,
        received: 600_000,
        total: 2_400_000,
    });
    assert!((s.app.get_viewer_fraction() - 0.25).abs() < 0.001);
    s.apply(Update::DownloadFailed {
        chat: backend::MIRA.into(),
        id: 1,
        reason: "The download was interrupted".into(),
        gone: false,
    });
    assert_eq!(s.app.get_viewer_load(), "failed");
    s.requests();
    // Retry in the viewer, then the file arrives.
    s.app.invoke_viewer_act("download".into());
    assert_eq!(s.app.get_modal(), "viewer");
    assert_eq!(s.app.get_viewer_load(), "loading");
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 1,
        bytes: attach::sample_png(640, 400, 0),
    });
    assert_eq!(s.app.get_viewer_load(), "");
    assert_eq!(s.app.get_shown().picture.size().width, 640);
}

#[test]
fn reply_and_forward_leave_the_viewer_for_one_photo() {
    let s = setup();
    s.photos();
    s.view(2);
    assert!(s.app.get_shown().message);
    s.app.invoke_viewer_act("reply".into());
    assert_eq!(s.app.get_modal(), "");
    {
        let st = s.state.borrow();
        let chat = st.chats[st.current].borrow();
        assert_eq!(chat.reply, chat.by_store_id(2));
    }
    s.view(2);
    s.app.invoke_viewer_act("forward".into());
    assert_eq!(s.app.get_modal(), "forward");
    assert_eq!(s.app.get_forward_items().row_count(), 1);
    assert_eq!(
        s.app.get_viewer_load(),
        "",
        "the viewer let go of the photo"
    );
}

#[test]
fn a_profile_photo_has_no_chat_tools() {
    let s = setup();
    s.open(backend::MIRA);
    s.app.invoke_action("chat-photo".into(), 0);
    if s.app.get_modal() == "viewer" {
        assert!(!s.app.get_shown().message);
    }
}
