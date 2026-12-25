//! Search by meaning in the search panel and in Settings. Synthetic engine
//! updates only: no model runs here.

use super::*;
use slint::{
    Model,
    platform::{Key, WindowEvent},
};
use std::time::Duration;
use sup_core::query::SearchFilter;
use sup_engine::{
    Request, Update,
    meaning::{Ask, Coverage, Hit, Phase, Status},
};
use sup_store::StoredMessage;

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

fn setup(on: bool) -> Setup {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state.borrow_mut().set_backend(Box::new(Log(log.clone())));
    app.window()
        .set_size(slint::LogicalSize::new(1200.0, 760.0));
    app.show().unwrap();
    let s = Setup { app, state, log };
    if on {
        s.status(Phase::Ready);
    }
    s.log.borrow_mut().clear();
    s
}

fn stored(id: i64, text: &str) -> StoredMessage {
    StoredMessage {
        id,
        chat: backend::MIRA.into(),
        remote_id: format!("r{id}"),
        sender: backend::MIRA.into(),
        sender_name: "Mira (mock)".into(),
        text: text.into(),
        ts: 1_765_000_000_000 + id,
        ..Default::default()
    }
}

impl Setup {
    fn apply(&self, u: Update) {
        self.state.borrow_mut().apply(&self.app, u);
    }

    fn status(&self, phase: Phase) {
        self.apply(Update::Meaning(Status {
            phase,
            done: 30,
            total: 120,
            index_bytes: 3 << 20,
            model_bytes: 200 << 20,
            download_bytes: 200 << 20,
        }));
    }

    fn key(&self, text: impl Into<slint::SharedString>) {
        let (text, window) = (text.into(), self.app.window());
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    /// Type a query and let it rest. Returns the filter of the word search
    /// and that of the search by meaning.
    fn search(&self, query: &str) -> (Option<SearchFilter>, Option<SearchFilter>) {
        self.app.set_search_query(query.into());
        self.app.invoke_search_changed();
        self.rest()
    }

    fn rest(&self) -> (Option<SearchFilter>, Option<SearchFilter>) {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(400));
        let (mut words, mut meaning) = (None, None);
        for r in self.requests() {
            match r {
                Request::Search { filter, .. } => words = Some(filter),
                Request::SearchMeaning { filter, .. } => {
                    assert!(meaning.is_none(), "one search by meaning per query");
                    meaning = Some(filter);
                }
                _ => {}
            }
        }
        (words, meaning)
    }

    fn words(&self, filter: &SearchFilter, before: Option<i64>, found: &[(i64, &str)]) {
        self.apply(Update::Results {
            filter: filter.clone(),
            before,
            messages: found.iter().map(|(id, t)| stored(*id, t)).collect(),
        });
    }

    fn meaning(&self, filter: &SearchFilter, found: &[(i64, &str)], coverage: Coverage) {
        self.apply(Update::MeaningResults {
            filter: filter.clone(),
            limit: 20,
            hits: found
                .iter()
                .map(|(id, t)| Hit {
                    message: stored(*id, t),
                    score: 0.6,
                })
                .collect(),
            coverage,
        });
    }

    /// Text, kind and heading of every row.
    fn rows(&self) -> Vec<(String, String, String)> {
        let hits = self.app.get_search_hits();
        (0..hits.row_count())
            .map(|i| hits.row_data(i).unwrap())
            .map(|h| {
                (
                    format!("{}{}{}", h.pre, h.hit, h.post),
                    h.kind.to_string(),
                    h.head.to_string(),
                )
            })
            .collect()
    }

    fn chip(&self) -> Option<bool> {
        let chips = self.app.get_search_extra();
        (0..chips.row_count())
            .map(|i| chips.row_data(i).unwrap())
            .find(|c| c.key == "meaning")
            .map(|c| c.active)
    }
}

fn row(text: &str, kind: &str, head: &str) -> (String, String, String) {
    (text.into(), kind.into(), head.into())
}

const HEAD: &str = "Similar meaning";

#[test]
fn while_off_only_words_are_searched() {
    let s = setup(false);
    let (words, meaning) = s.search("dinner place");
    assert!(words.is_some() && meaning.is_none());
    assert_eq!(s.chip(), None);
}

#[test]
fn matches_by_meaning_follow_the_words_under_one_heading() {
    let s = setup(true);
    let (words, meaning) = s.search("dinner place");
    let filter = words.unwrap();
    assert_eq!(meaning.as_ref(), Some(&filter), "the same filter");
    // The model answers first. Its matches wait for the words.
    s.meaning(
        &filter,
        &[
            (9, "dinner place on the corner"),
            (5, "that restaurant"),
            (4, "المطعم اللي قلتلك عليه"),
        ],
        Coverage::Full,
    );
    assert!(s.rows().is_empty());
    s.words(&filter, None, &[(9, "dinner place on the corner")]);
    assert_eq!(
        s.rows(),
        [
            row("dinner place on the corner", "", ""),
            row("that restaurant", "meaning", HEAD),
            row("المطعم اللي قلتلك عليه", "meaning", ""),
        ],
        "no message twice, and one heading"
    );
    assert_eq!(s.app.get_search_count(), "3 results, 2 by meaning");
    // Deleting the first of them moves the heading on.
    s.apply(Update::Removed {
        chat: backend::MIRA.into(),
        id: 5,
        remote_id: "r5".into(),
    });
    assert_eq!(s.rows()[1], row("المطعم اللي قلتلك عليه", "meaning", HEAD));
}

#[test]
fn more_pages_of_words_come_before_meaning() {
    let s = setup(true);
    let filter = s.search("dinner place").0.unwrap();
    let page: Vec<(i64, &str)> = (0..40).map(|i| (100 - i, "dinner place")).collect();
    s.words(&filter, None, &page);
    s.meaning(&filter, &[(5, "that restaurant")], Coverage::Full);
    assert_eq!(s.rows().len(), 40);
    assert_eq!(s.app.get_search_count(), "40+ results");
    s.state.borrow_mut().search_more(&s.app);
    s.words(&filter, Some(61), &[(60, "dinner place")]);
    let rows = s.rows();
    assert_eq!(rows.len(), 42);
    assert_eq!(rows[41], row("that restaurant", "meaning", HEAD));
}

#[test]
fn late_answers_and_empty_queries_are_ignored() {
    let s = setup(true);
    let old = s.search("dinner place").0.unwrap();
    let new = s.search("doctor visit").0.unwrap();
    s.words(&new, None, &[]);
    s.meaning(&old, &[(5, "that restaurant")], Coverage::Full);
    assert!(s.rows().is_empty());
    s.meaning(&new, &[(6, "موعد الدكتور")], Coverage::Full);
    // The same answer twice changes nothing.
    s.meaning(&new, &[(6, "موعد الدكتور")], Coverage::Full);
    assert_eq!(s.rows(), [row("موعد الدكتور", "meaning", HEAD)]);
    // Two letters, file names and filters alone have no meaning to match.
    for query in ["ok", "file:rent contract", "from:mira"] {
        assert_eq!(s.search(query).1, None, "{query}");
    }
    assert_eq!(
        s.search("from:mira dinner place").1.unwrap().text,
        "dinner place"
    );
}

#[test]
fn the_chip_shows_only_matches_by_meaning() {
    let s = setup(true);
    s.search("dinner place");
    assert_eq!(s.chip(), Some(false));
    s.app.invoke_search_chip("meaning".into());
    let (words, meaning) = s.rest();
    assert_eq!(s.chip(), Some(true));
    assert!(words.is_none());
    let filter = meaning.unwrap();
    assert_eq!(s.app.get_search_status(), "Searching by meaning…");
    let half = Coverage::Partial {
        done: 30,
        total: 120,
    };
    s.meaning(&filter, &[], half);
    assert!(s.app.get_search_status().contains("at 25%"));
    // Turning the feature off brings the words back.
    s.status(Phase::Off);
    let (words, meaning) = s.rest();
    assert!(words.is_some() && meaning.is_none());
    assert_eq!(s.chip(), None);
}

#[test]
fn an_unfinished_index_says_so() {
    let s = setup(true);
    let filter = s.search("dinner place").0.unwrap();
    s.words(&filter, None, &[]);
    s.meaning(
        &filter,
        &[(5, "that restaurant")],
        Coverage::Partial {
            done: 30,
            total: 120,
        },
    );
    assert_eq!(
        s.app.get_search_count(),
        "1 result, 1 by meaning (index at 25%)"
    );
}

#[test]
fn settings_show_the_state_and_send_the_choices() {
    let s = setup(false);
    let ui = s.app.global::<Meaning>();
    s.app.global::<Prefs>().set_persists(true);
    s.app.set_settings_section(2);
    s.app.set_modal("settings".into());
    // Events lay out the panel, as frames do in the app.
    s.key(Key::DownArrow);
    assert_eq!(s.app.get_settings_section(), 12, "Chats, below Privacy");
    s.key(Key::Shift);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    assert!(
        s.requests()
            .iter()
            .any(|r| matches!(r, Request::Meaning(Ask::Status))),
        "opening the page asks for the state"
    );
    s.apply(Update::Meaning(Status {
        download_bytes: 200 << 20,
        ..Default::default()
    }));
    assert!(!ui.get_on() && !ui.get_stored());
    assert_eq!(ui.get_note(), "Downloads a 200.0 MB model once");
    // Tab goes from the sections past both reply gestures, quick replies
    // and spelling to the switch, and Space turns it on.
    for _ in 0..5 {
        s.key(Key::Tab);
    }
    s.key(" ");
    assert!(matches!(s.requests()[..], [Request::Meaning(Ask::On)]));
    s.status(Phase::Downloading {
        got: 50 << 20,
        total: 200 << 20,
    });
    assert!(ui.get_on() && ui.get_downloading());
    assert_eq!(ui.get_progress(), 0.25);
    assert_eq!(
        ui.get_status(),
        "Downloading the model: 50.0 MB of 200.0 MB"
    );
    s.status(Phase::Indexing);
    assert_eq!(ui.get_status(), "Indexing messages: 25%. New ones first");
    s.status(Phase::Failed("No connection".into()));
    assert!(ui.get_failed() && ui.get_on() && !ui.get_downloading());
    assert_eq!(ui.get_status(), "No connection");
    s.status(Phase::Ready);
    assert_eq!(ui.get_index_size(), "3.0 MB");
    s.requests();
    let asks = [
        ("on", Ask::On),
        ("off", Ask::Off),
        ("retry", Ask::Retry),
        ("remove", Ask::Remove),
        ("status", Ask::Status),
    ];
    for (action, ask) in asks {
        s.state.borrow_mut().meaning_act(&s.app, action);
        assert!(
            matches!(s.requests()[..], [Request::Meaning(a)] if a == ask),
            "{action}"
        );
    }
}
