//! Composer power features, batch operations and forwarding, driven
//! through the window with synthetic data. No network, no real speller.

use super::*;
use slint::{
    LogicalPosition, Model, SharedString,
    platform::{Key, PointerEventButton, WindowEvent},
};
use sup_engine::{Request, Update};

fn window() -> (App, Rc<RefCell<Inbox>>) {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::new(false));
    app.show().unwrap();
    app.invoke_type_here();
    (app, state)
}

fn key(app: &App, text: impl Into<SharedString>) {
    let text = text.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn with(app: &App, modifiers: &[Key], text: impl Into<SharedString>) {
    for m in modifiers {
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: (*m).into() });
    }
    key(app, text);
    for m in modifiers.iter().rev() {
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: (*m).into() });
    }
}

fn selection(app: &App) -> String {
    let (a, b) = (
        app.get_composer_anchor() as usize,
        app.get_composer_cursor() as usize,
    );
    app.get_draft()[a.min(b)..a.max(b)].to_string()
}

fn drag(app: &App, from: f32, to: f32, button: PointerEventButton) {
    let at = |x| LogicalPosition::new(app.get_composer_x() + x, app.get_composer_y() + 12.);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: at(from) });
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: at(from),
        button,
    });
    if from != to {
        app.window()
            .dispatch_event(WindowEvent::PointerMoved { position: at(to) });
    }
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: at(to),
        button,
    });
}

#[test]
fn drag_selects_text_and_shift_click_extends_it() {
    let (app, _) = window();
    key(&app, "hello world");
    drag(&app, 1., 320., PointerEventButton::Left);
    assert_eq!(selection(&app), "hello world");
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    drag(&app, 21., 21., PointerEventButton::Left);
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    assert!("hello".starts_with(&selection(&app)) && !selection(&app).is_empty());
}

#[test]
fn double_click_selects_word_and_triple_click_selects_paragraph() {
    let (app, _) = window();
    key(&app, "hello world");
    for _ in 0..2 {
        drag(&app, 14., 14., PointerEventButton::Left);
    }
    assert_eq!(selection(&app), "hello");
    drag(&app, 14., 14., PointerEventButton::Left);
    assert_eq!(selection(&app), "hello world");
}

#[test]
fn tab_then_space_or_enter_sends_once_on_release() {
    let (app, _) = window();
    for activate in [SharedString::from(" "), Key::Return.into()] {
        key(&app, "test");
        key(&app, Key::Tab);
        assert!(!app.get_composer_focused());
        let count = app.get_messages().row_count();
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: activate.clone(),
        });
        assert_eq!(app.get_messages().row_count(), count);
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: activate });
        assert_eq!(app.get_messages().row_count(), count + 1);
        assert!(app.get_composer_focused());
    }
}

#[test]
fn releasing_outside_an_icon_cancels_the_click() {
    let (app, _) = window();
    // The emoji button sits 66 logical pixels left of the text.
    drag(&app, -66., 30., PointerEventButton::Left);
    assert!(app.get_modal().is_empty());
    drag(&app, -66., -66., PointerEventButton::Left);
    assert_eq!(app.get_modal(), "emoji");
}

#[test]
fn search_selects_copies_and_pastes_via_the_test_clipboard() {
    let (app, _) = window();
    with(&app, &[Key::Control], "f");
    let query = "find مرحبا";
    key(&app, query);
    with(&app, &[Key::Control], "a");
    with(&app, &[Key::Control], "x");
    assert!(app.get_query().is_empty());
    with(&app, &[Key::Control], "v");
    assert_eq!(app.get_query(), query);
    key(&app, Key::Escape);
    assert!(app.get_composer_focused());
}

#[test]
fn paste_and_select_all_reach_the_composer_from_the_messages() {
    let (app, _) = window();
    app.on_paste_image(|| false);
    key(&app, "مرحبا hello");
    with(&app, &[Key::Control], "a");
    with(&app, &[Key::Control], "c");
    // Focus on the messages, as after a click on one.
    key(&app, Key::Escape);
    assert!(!app.get_composer_focused());
    with(&app, &[Key::Control], "a");
    assert!(app.get_composer_focused());
    assert_eq!(selection(&app), "مرحبا hello");
    key(&app, Key::Escape);
    with(&app, &[Key::Control], "v");
    assert!(app.get_composer_focused());
    assert_eq!(
        app.get_draft(),
        "مرحبا hello",
        "the paste replaced the text"
    );
}

#[test]
fn keyboard_selection_and_clipboard_use_the_native_editor() {
    let (app, _) = window();
    // Keep both clipboard directions on Slint's in-memory test backend.
    app.on_paste_image(|| false);
    key(&app, "hello");
    with(&app, &[Key::Shift], Key::LeftArrow);
    assert_eq!(selection(&app), "o");
    with(&app, &[Key::Control], "c");
    // Macs move the caret with Command and the arrows, not Home and End.
    if cfg!(target_os = "macos") {
        with(&app, &[Key::Control], Key::RightArrow);
    } else {
        key(&app, Key::End);
    }
    with(&app, &[Key::Control], "v");
    assert_eq!(app.get_draft(), "helloo");
    with(&app, &[Key::Control], "a");
    assert_eq!(selection(&app), "helloo");
    with(&app, &[Key::Control], "x");
    assert_eq!(app.get_draft(), "");
    with(&app, &[Key::Control, Key::Shift], "v");
    assert_eq!(app.get_draft(), "helloo");
}

#[test]
fn a_one_letter_cut_and_paste_each_have_their_own_undo_step() {
    let (app, _) = window();
    app.on_paste_image(|| false);
    key(&app, "cat");
    with(&app, &[Key::Shift], Key::LeftArrow);
    with(&app, &[Key::Control], "x");
    assert_eq!(app.get_draft(), "ca");
    with(&app, &[Key::Control], "z");
    assert_eq!(selection(&app), "t");
    with(&app, &[Key::Control], "y");
    with(&app, &[Key::Control], "v");
    key(&app, "s");
    assert_eq!(app.get_draft(), "cats");
    with(&app, &[Key::Control], "z");
    assert_eq!(app.get_draft(), "cat");
    with(&app, &[Key::Control], "z");
    assert_eq!(app.get_draft(), "ca");
}

#[test]
fn composer_menu_skips_unavailable_actions_in_both_directions() {
    let (app, state) = window();
    key(&app, "hello");
    state.borrow_mut().composer_menu(&app, 420., 520.);
    let entries = app.get_menu_entries();
    let action = |i| entries.row_data(i as usize).unwrap().action;
    let first = app.invoke_menu_step(-1, 1);
    assert_eq!(action(first), "composer-select-all");
    let last = app.invoke_menu_step(first, -1);
    assert_eq!(action(last), "composer-undo");
    assert_eq!(app.invoke_menu_step(last, 1), first);
}

#[test]
fn composer_menu_preserves_a_backwards_selection_and_cut_is_undoable() {
    let (app, _) = window();
    key(&app, "hello world");
    app.invoke_composer_select(11, 6);
    drag(&app, 56., 56., PointerEventButton::Right);
    slint::platform::update_timers_and_animations();
    assert_eq!(app.get_modal(), "menu");
    let disabled = |action: &str| {
        app.get_menu_entries()
            .iter()
            .find(|e| e.action == action)
            .unwrap()
            .disabled
    };
    assert!(!disabled("composer-cut"));
    assert!(!disabled("composer-copy"));
    assert!(disabled("composer-redo"));
    key(&app, Key::Escape);
    assert_eq!(app.get_composer_anchor(), 11);
    assert_eq!(app.get_composer_cursor(), 6);
    // The first menu fades out before the next one opens. A pointer event
    // stands in for a frame.
    let frame = || {
        app.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(1., 1.),
        });
    };
    frame();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(200));
    frame();
    with(&app, &[Key::Shift], Key::F10);
    slint::platform::update_timers_and_animations();
    assert_eq!(app.get_modal(), "menu");
    key(&app, Key::Return);
    assert_eq!(app.get_draft(), "hello ");
    with(&app, &[Key::Control], "z");
    assert_eq!(app.get_draft(), "hello world");
}

#[test]
fn long_draft_scrolls_with_the_caret_and_the_wheel() {
    let (app, _) = window();
    app.global::<Motion>().set_reduce(true);
    let text = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\neleven\ntwelve";
    key(&app, text);
    let bottom = app.get_composer_scroll();
    assert!(bottom > 0.);
    app.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(app.get_composer_x() + 30., app.get_composer_y() + 12.),
        delta_x: 0.,
        delta_y: 40.,
    });
    assert!(app.get_composer_scroll() < bottom);
    let (start, end) = if cfg!(target_os = "macos") {
        (Key::UpArrow, Key::DownArrow)
    } else {
        (Key::Home, Key::End)
    };
    with(&app, &[Key::Control], start);
    assert_eq!(app.get_composer_cursor(), 0);
    assert_eq!(app.get_composer_scroll(), 0.);
    with(&app, &[Key::Control, Key::Shift], end);
    assert_eq!(selection(&app), text);
    assert!(app.get_composer_scroll() > 0.);
}

struct Recorder(Rc<RefCell<Vec<Request>>>);

impl backend::Backend for Recorder {
    fn request(&self, r: Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

/// The mock chats with a group whose members have addresses.
type Log = Rc<RefCell<Vec<Request>>>;

fn synced() -> (App, Rc<RefCell<Inbox>>, Log) {
    use backend::GROUP;
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let members = [
        ("201000000001@s.whatsapp.net", "Nadia Saleh"),
        ("100000000000077@lid", "~ Omar"),
        ("15550009999@s.whatsapp.net", "You"),
    ]
    .iter()
    .map(|(jid, name)| sup_store::Member {
        jid: (*jid).into(),
        name: (*name).into(),
        role: "member".into(),
        saved: true,
    })
    .collect();
    state.borrow_mut().apply(
        &app,
        Update::Members {
            chat: GROUP.into(),
            members,
        },
    );
    (app, state, log)
}

fn stored(id: i64, chat: &str, sender: &str, text: &str) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        id,
        chat: chat.into(),
        remote_id: format!("r{id}"),
        sender: sender.into(),
        sender_name: "Nadia Saleh".into(),
        text: text.into(),
        ts: 1_765_000_000_000 + id,
        ..Default::default()
    }
}

#[test]
fn undo_and_redo_step_through_words_and_formatting() {
    let (app, _) = window();
    key(&app, "hi");
    key(&app, " ");
    key(&app, "there");
    assert_eq!(app.get_draft(), "hi there");
    with(&app, &[Key::Control], "z");
    assert_eq!(app.get_draft(), "hi ");
    with(&app, &[Key::Control], "z");
    assert_eq!(app.get_draft(), "");
    with(&app, &[Key::Control], "y");
    assert_eq!(app.get_draft(), "hi ");
    with(&app, &[Key::Control, Key::Shift], "z");
    assert_eq!(app.get_draft(), "hi there");
    // Formatting is one step, though Rust sets the text.
    app.invoke_composer_select(3, 8);
    with(&app, &[Key::Control], "b");
    assert_eq!(app.get_draft(), "hi *there*");
    with(&app, &[Key::Control], "z");
    assert_eq!(app.get_draft(), "hi there");
}

#[test]
fn picker_inserts_at_the_selection_and_undo_restores_it() {
    let (app, _) = window();
    key(&app, "hello world");
    app.invoke_composer_select(0, 5);
    app.invoke_action("emoji".into(), -1);
    app.invoke_pick_emoji("👋".into());
    assert_eq!(app.get_draft(), "👋 world");
    with(&app, &[Key::Control], "z");
    assert_eq!(selection(&app), "hello");
}

#[test]
fn emoji_suggestions_complete_a_colon_word() {
    let (app, _) = window();
    key(&app, "nice :smi");
    let hints = app.get_emoji_hints();
    assert!(hints.row_count() > 0, "suggestions show");
    assert!(
        (0..hints.row_count()).all(|i| hints.row_data(i).unwrap().code.contains("smi")
            || !hints.row_data(i).unwrap().emoji.is_empty())
    );
    let first = hints.row_data(0).unwrap().emoji;
    key(&app, Key::Tab);
    assert_eq!(app.get_draft(), format!("nice {first}"));
    assert_eq!(app.get_emoji_hints().row_count(), 0);
    // Esc closes the list and keeps the text.
    key(&app, " :hea");
    assert!(app.get_emoji_hints().row_count() > 0);
    key(&app, Key::Escape);
    assert_eq!(app.get_emoji_hints().row_count(), 0);
    assert!(app.get_draft().ends_with(":hea"));
}

#[test]
fn spelling_suggestions_require_opt_in_and_a_context_menu() {
    let (app, state) = window();
    inbox::SPELL.set(inbox::Speller {
        check: |words| {
            words
                .iter()
                .map(|(w, _)| w == "teh" || w == "مرحبه")
                .collect()
        },
        suggest: |_, _| vec!["the".into(), "tea".into()],
        add: |_, _| {},
    });
    app.set_draft("teh cat مرحبه".into());
    assert!(!app.global::<Prefs>().get_spellcheck());
    app.invoke_composer_select(1, 1);
    state.borrow_mut().composer_menu(&app, 200.0, 200.0);
    assert!(
        app.get_menu_entries()
            .iter()
            .all(|e| !e.action.starts_with("spell-"))
    );
    app.invoke_dismiss();
    app.global::<Prefs>().set_spellcheck(true);
    // A fix from the menu replaces the word under the cursor.
    app.invoke_composer_select(1, 1);
    state.borrow_mut().composer_menu(&app, -100.0, -100.0);
    let entries = app.get_menu_entries();
    assert_eq!(entries.row_data(0).unwrap().label, "the");
    assert!((0..entries.row_count()).any(|i| entries.row_data(i).unwrap().action == "spell-add"));
    app.invoke_action("spell-fix:0".into(), -2);
    assert_eq!(app.get_draft(), "the cat مرحبه");
}

#[test]
fn picked_mentions_send_as_numbers() {
    use backend::GROUP;
    let (app, state, log) = synced();
    let group = state.borrow().index_of(GROUP).unwrap();
    app.invoke_open_chat(group as i32);
    app.invoke_type_here();
    key(&app, "@Na");
    assert_eq!(app.get_mentions().row_count(), 1);
    key(&app, Key::Return);
    key(&app, "and @Om");
    key(&app, Key::Tab);
    key(&app, "hi");
    assert_eq!(app.get_draft(), "@Nadia Saleh and @Omar hi");
    key(&app, Key::Return);
    let sent = log.borrow().iter().rev().find_map(|r| match r {
        Request::Send { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(
        sent.as_deref(),
        Some("@201000000001 and @100000000000077 hi")
    );
    // Incoming mentions open the profile.
    app.invoke_action("link:sup-mention:201000000001@s.whatsapp.net".into(), -1);
    assert!(app.get_profile_open());
}

#[test]
fn forwarding_in_the_demo_copies_with_the_label() {
    let (app, state) = window();
    app.invoke_open_chat(4);
    let rows = app.get_messages();
    let first = rows.row_data(0).unwrap().id;
    let second = rows.row_data(1).unwrap().id;
    app.invoke_action("select".into(), first);
    app.invoke_action("select".into(), second);
    app.invoke_action("forward-selection".into(), 0);
    assert_eq!(app.get_modal(), "forward");
    assert_eq!(app.get_forward_title(), "Forward 2 messages");
    assert_eq!(app.get_forward_items().row_count(), 2);
    // Search narrows the list; Enter picks.
    let target_name = state.borrow().chats[1].borrow().name.clone();
    app.set_forward_query(target_name.split(' ').next().unwrap().into());
    app.invoke_forward_changed();
    assert!(app.get_forward_chats().row_count() >= 1);
    app.invoke_forward_toggle(0);
    assert_eq!(app.get_forward_picked(), 1);
    // The limit is five chats.
    app.set_forward_query("".into());
    app.invoke_forward_changed();
    for i in 1..8 {
        app.invoke_forward_toggle(i);
    }
    assert_eq!(app.get_forward_picked(), 5);
    assert_eq!(
        app.get_forward_note(),
        "WhatsApp forwards to 5 chats at a time"
    );
    let picked: Vec<usize> = {
        let s = state.borrow();
        let chats = app.get_forward_chats();
        (0..chats.row_count())
            .filter(|&i| chats.row_data(i).unwrap().picked)
            .map(|i| {
                s.chats
                    .iter()
                    .position(|c| c.borrow().name == chats.row_data(i).unwrap().name.as_str())
                    .unwrap()
            })
            .collect()
    };
    let before: Vec<usize> = picked
        .iter()
        .map(|&c| state.borrow().chats[c].borrow().len())
        .collect();
    app.invoke_forward_send();
    assert_eq!(app.get_modal(), "");
    assert_eq!(app.get_counts().total, 0, "the selection clears");
    for (c, n) in picked.iter().zip(before) {
        let s = state.borrow();
        let chat = s.chats[*c].borrow();
        assert_eq!(chat.len(), n + 2);
        assert_eq!(chat.messages()[n].extra.forward, sup_core::Forward::ONCE);
    }
}

#[test]
fn forwarding_a_synced_selection_asks_the_engine() {
    use backend::{GROUP, MIRA};
    let (app, state, log) = synced();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![
            stored(1, MIRA, MIRA, "one https://example.com/x"),
            stored(2, MIRA, MIRA, "two"),
        ],
        older: false,
    });
    let mira = state.borrow().index_of(MIRA).unwrap();
    app.invoke_open_chat(mira as i32);
    let rows = app.get_messages();
    for i in 0..2 {
        app.invoke_action("select".into(), rows.row_data(i).unwrap().id);
    }
    app.invoke_action("forward-selection".into(), 0);
    let group_row = {
        let chats = app.get_forward_chats();
        (0..chats.row_count())
            .find(|&i| chats.row_data(i).unwrap().name == "Mock group")
            .unwrap()
    };
    app.invoke_forward_toggle(-1);
    app.invoke_forward_toggle(group_row as i32);
    state.borrow_mut().set_backend(Box::new(Busy));
    app.invoke_forward_send();
    assert_eq!(app.get_modal(), "forward");
    assert_eq!(app.get_counts().total, 2);
    assert!(app.get_notice().contains("busy"));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.invoke_forward_send();
    let forwarded = log.borrow().iter().find_map(|r| match r {
        Request::Forward { ids, to } => Some((ids.clone(), to.clone())),
        _ => None,
    });
    assert_eq!(forwarded, Some((vec![1, 2], vec![GROUP.to_string()])));
    apply(Update::Forwarded(vec![
        (GROUP.into(), Ok(2)),
        (
            "x@s.whatsapp.net".into(),
            Err("A file is not on this PC".into()),
        ),
    ]));
    assert!(app.get_notice().contains("Forwarded to Mock group"));
    assert!(app.get_notice().contains("A file is not on this PC"));
}

#[test]
fn selection_filters_and_inverts() {
    let (app, _) = window();
    app.invoke_open_chat(4);
    for i in 0..6 {
        app.invoke_action("select".into(), app.get_messages().row_data(i).unwrap().id);
    }
    assert_eq!(app.get_counts().total, 6);
    app.invoke_action("select-media".into(), -1);
    let c = app.get_counts();
    assert_eq!((c.total, c.files), (4, 4));
    let all = app.get_messages().row_count() as i32;
    app.invoke_action("select-invert".into(), -1);
    assert_eq!(app.get_counts().total, all - 4);
    app.invoke_action("select-invert".into(), -1);
    let c = app.get_counts();
    assert_eq!((c.total, c.files), (4, 4), "inverting twice comes back");
}

#[test]
fn received_links_get_previews_only_when_turned_on() {
    use backend::MIRA;
    let (app, state, log) = synced();
    let mira = state.borrow().index_of(MIRA).unwrap();
    app.invoke_open_chat(mira as i32);
    let asked = |log: &Rc<RefCell<Vec<Request>>>| {
        log.borrow()
            .iter()
            .filter_map(|r| match r {
                Request::FetchPreviews(urls) => Some(urls.clone()),
                _ => None,
            })
            .flatten()
            .collect::<Vec<_>>()
    };
    state.borrow_mut().apply(
        &app,
        Update::Message(stored(1, MIRA, MIRA, "look https://example.com/trail")),
    );
    assert!(asked(&log).is_empty(), "off by default");
    app.global::<Prefs>().set_received_previews(true);
    state.borrow_mut().apply(
        &app,
        Update::Message(stored(2, MIRA, MIRA, "and https://example.com/lake")),
    );
    assert_eq!(
        asked(&log),
        ["https://example.com/lake", "https://example.com/trail"]
    );
    state.borrow_mut().apply(
        &app,
        Update::Preview {
            url: "https://example.com/lake".into(),
            preview: Some(sup_core::rich::LinkPreview {
                url: "https://example.com/lake".into(),
                title: "Lake loop".into(),
                ..Default::default()
            }),
        },
    );
    let rows = app.get_messages();
    let lake = (0..rows.row_count())
        .map(|i| rows.row_data(i).unwrap())
        .find(|r| r.body.contains("lake"))
        .unwrap();
    assert_eq!(lake.card, "link");
    assert_eq!(lake.card_title, "Lake loop");
}

struct Busy;
impl backend::Backend for Busy {
    fn request(&self, _: Request) -> bool {
        false
    }
}

#[test]
fn a_full_queue_keeps_the_reply_and_text_for_retry() {
    let (app, state, log) = synced();
    let chat = backend::MIRA;
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: chat.into(),
            messages: vec![stored(1, chat, chat, "test")],
            older: false,
        },
    );
    let index = state.borrow().index_of(chat).unwrap();
    app.invoke_open_chat(index as i32);
    app.invoke_action("reply".into(), app.get_messages().row_data(0).unwrap().id);
    state.borrow_mut().set_backend(Box::new(Busy));
    key(&app, "Cairo \u{645}\u{635}\u{631}");
    key(&app, Key::Return);
    assert_eq!(app.get_context().kind, "reply");
    assert_eq!(app.get_draft(), "Cairo \u{645}\u{635}\u{631}");
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    key(&app, Key::Return);
    assert!(app.get_draft().is_empty());
    assert_eq!(
        log.borrow()
            .iter()
            .filter(|r| matches!(r, Request::Send { quote: Some(_), .. }))
            .count(),
        1
    );
}

fn emoji_rows(app: &App) -> Vec<crate::EmojiCell> {
    let rows = app.global::<EmojiPane>().get_rows();
    (0..rows.row_count())
        .filter_map(|r| rows.row_data(r))
        .flat_map(|r| {
            (0..r.cells.row_count())
                .filter_map(|c| r.cells.row_data(c))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn skin_tones_follow_the_default_and_each_emoji_s_choice() {
    let (app, state) = window();
    app.invoke_action("emoji".into(), -1);
    let pane = app.global::<EmojiPane>();
    pane.set_tab(2);
    pane.invoke_changed();
    // The tone strip for the first emoji with tones.
    let first = emoji_rows(&app).into_iter().find(|c| c.tones).unwrap();
    pane.invoke_tones(first.index);
    assert_eq!(pane.get_tone_for(), first.index);
    let cells = pane.get_tone_cells();
    assert_eq!(cells.row_count(), 6);
    let dark = cells.row_data(5).unwrap().emoji.to_string();
    assert_ne!(dark, first.emoji.to_string());
    // Picking a variant inserts it and makes it that emoji's tone.
    app.invoke_pick_emoji(dark.as_str().into());
    assert!(app.get_draft().ends_with(dark.as_str()));
    app.invoke_action("emoji".into(), -1);
    pane.set_tab(2);
    pane.invoke_changed();
    let shown = emoji_rows(&app)[first.index as usize].emoji.to_string();
    assert_eq!(shown, dark, "the choice stays");
    // Recent leads with the exact variant.
    pane.set_tab(0);
    pane.invoke_changed();
    assert_eq!(emoji_rows(&app)[0].emoji.to_string(), dark);
    // A default tone: hands, the reaction strip and suggestions follow.
    pane.invoke_tones(-1);
    assert_eq!(pane.get_tone_for(), -1);
    pane.invoke_set_tone(3);
    assert_eq!(pane.get_tone(), 3);
    assert_eq!(pane.get_tone_hand(), "✋🏽");
    let quick = app.global::<crate::Quick>().get_reactions();
    assert_eq!(quick.row_data(0).unwrap(), "👍🏽");
    assert_eq!(quick.row_data(1).unwrap(), "❤️");
    assert_eq!(
        state.borrow().emoji_display(&first.emoji),
        crate::emoji::toned(&first.emoji, 3),
        "choices give way to a new default"
    );
    app.set_modal("".into());
    app.set_draft("".into());
    app.invoke_type_here();
    key(&app, "ok :thumbsup");
    let hints = app.get_emoji_hints();
    assert!(hints.row_count() > 0);
    assert_eq!(hints.row_data(0).unwrap().emoji, "👍🏽");
    assert_eq!(
        hints.row_data(0).unwrap().code,
        ":thumbsup:",
        "the typed code"
    );
}
