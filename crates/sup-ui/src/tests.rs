use super::*;
use slint::{
    Model, SharedString,
    platform::{Key, WindowEvent},
};

fn window(stress: bool) -> (App, Rc<RefCell<Inbox>>) {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::new(stress));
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

fn with(app: &App, modifier: Key, text: impl Into<SharedString>) {
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: modifier.into(),
    });
    key(app, text);
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: modifier.into(),
    });
}

fn with_two(app: &App, first: Key, second: Key, text: impl Into<SharedString>) {
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: first.into() });
    with(app, second, text);
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: first.into() });
}

fn row(app: &App, index: usize) -> Row {
    app.get_messages().row_data(index).expect("row")
}

fn find(app: &App, test: impl Fn(&Row) -> bool) -> (usize, Row) {
    let rows = app.get_messages();
    (0..rows.row_count())
        .map(|i| (i, rows.row_data(i).unwrap()))
        .find(|(_, r)| test(r))
        .expect("matching row")
}

#[test]
fn compose_switch_reply_and_edit() {
    let (app, _) = window(false);
    let name = app.get_person().name;
    app.set_draft("saved".into());
    app.invoke_open_chat(2);
    assert_eq!(app.get_person().unread, 0);
    assert!(app.get_draft().is_empty());
    let count = app.get_messages().row_count();
    let last = row(&app, count - 1);
    app.invoke_action("reply".into(), last.id);
    assert_eq!(app.get_context().kind, "reply");
    assert_eq!(app.get_context().title, "Replying to Youssef Ali");
    key(&app, "مرحبا");
    key(&app, Key::Return);
    assert_eq!(app.get_messages().row_count(), count + 1);
    let sent = row(&app, count);
    assert_eq!(sent.body, "مرحبا");
    assert_eq!(sent.quote_text, sup_core::demo::MIXED);
    assert_eq!(sent.quote_id, last.id);
    assert_eq!(app.get_context().kind, "");
    app.set_draft("half typed".into());
    app.invoke_action("edit".into(), sent.id);
    assert_eq!(app.get_draft(), "مرحبا");
    app.set_draft("updated".into());
    app.invoke_send();
    assert_eq!(row(&app, count).body, "updated");
    assert!(row(&app, count).edited);
    assert_eq!(app.get_draft(), "half typed", "draft returns after editing");
    app.invoke_open_chat(0);
    assert_eq!(app.get_person().name, name);
    assert_eq!(app.get_draft(), "saved");
}

#[test]
fn multiline_emoji_and_shortcuts() {
    let (app, _) = window(false);
    key(&app, "أهلا");
    key(&app, "👍");
    key(&app, Key::Backspace);
    assert_eq!(app.get_draft(), "أهلا");
    key(&app, "👩‍👩‍👧");
    key(&app, Key::Backspace);
    assert_eq!(
        app.get_draft(),
        "أهلا",
        "a family emoji deletes as one character"
    );
    key(&app, "🇪🇬");
    key(&app, Key::Backspace);
    assert_eq!(app.get_draft(), "أهلا", "a flag deletes as one character");
    with(&app, Key::Shift, Key::Return);
    key(&app, "Cairo");
    assert_eq!(app.get_draft(), "أهلا\nCairo");
    with(&app, Key::Control, "f");
    assert!(app.get_is_search());
    key(&app, Key::Escape);
    assert!(!app.get_is_search());
}

#[test]
fn mixed_direction_cursor_and_selection() {
    let (app, _) = window(false);
    let text = "abc مرحبا def";
    key(&app, text);
    assert_eq!(app.get_composer_cursor() as usize, text.len());
    // Macs move the caret with Command and the arrows, not Home and End.
    if cfg!(target_os = "macos") {
        with(&app, Key::Control, Key::LeftArrow);
    } else {
        key(&app, Key::Home);
    }
    assert_eq!(app.get_composer_cursor(), 0);
    for _ in 0..5 {
        key(&app, Key::RightArrow);
    }
    // Arrow keys move through the text in logical order, one character at
    // a time, across the change of direction.
    assert_eq!(app.get_composer_cursor() as usize, "abc م".len());
    if cfg!(target_os = "macos") {
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Shift.into(),
        });
        with(&app, Key::Control, Key::RightArrow);
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Shift.into(),
        });
    } else {
        with(&app, Key::Shift, Key::End);
    }
    key(&app, "ر");
    assert_eq!(app.get_draft(), "abc مر", "typing replaces the selection");
    key(&app, Key::Backspace);
    assert_eq!(
        app.get_draft(),
        "abc م",
        "Backspace removes one Arabic letter"
    );
    key(&app, "ُ");
    key(&app, Key::Backspace);
    assert_eq!(
        app.get_draft(),
        "abc م",
        "Backspace removes a diacritic alone"
    );
    with(&app, Key::Control, "a");
    key(&app, Key::Backspace);
    assert_eq!(app.get_draft(), "");
}

#[test]
fn search_selects_only_visible_rows() {
    let (app, _) = window(false);
    app.set_filter_query("Youssef".into());
    app.invoke_refresh();
    assert_eq!(app.get_chats().row_count(), 1);
    app.set_filter_query("".into());
    app.invoke_refresh();
    app.invoke_open_chat(1);
    app.set_find_only(true);
    app.set_query("map".into());
    app.invoke_refresh();
    let rows = app.get_messages();
    assert!(rows.row_count() >= 2);
    let (first, last) = (row(&app, 0).id, row(&app, rows.row_count() - 1).id);
    app.invoke_action("select".into(), first);
    app.invoke_action("range".into(), last);
    assert_eq!(
        app.get_counts().total as usize,
        rows.row_count(),
        "hidden rows stay unselected"
    );
    app.invoke_action("clear".into(), 0);
    app.set_query("".into());
    app.invoke_refresh();
    assert!(app.get_messages().row_count() > 200);
}

#[test]
fn stress_model_reads_both_ends() {
    let (app, _) = window(true);
    let rows = app.get_messages();
    assert_eq!(rows.row_count(), 100_000);
    assert!(row(&app, 0).body.starts_with(sup_core::demo::MIXED));
    assert!(row(&app, 99_999).body.contains("camera"));
    assert!(rows.row_data(100_000).is_none());
}

#[test]
fn identity_survives_history_loading() {
    let (app, state) = window(false);
    let (index, photo) = find(&app, |r| r.kind == "photo");
    app.invoke_react(photo.id, "🔥".into());
    app.invoke_action("select".into(), photo.id);
    {
        let s = state.borrow();
        s.chats[0]
            .borrow_mut()
            .prepend(300, |i, id| sup_core::demo::history_row(id, i));
        s.history.prepended(300);
    }
    let moved = row(&app, index + 300);
    assert_eq!(moved.id, photo.id);
    assert!(moved.selected);
    let chips = moved.reactions;
    assert!((0..chips.row_count()).any(|i| chips.row_data(i).unwrap().emoji == "🔥"));
}

#[test]
fn mixed_selection_counts_and_save_report() {
    let (app, state) = window(false);
    app.invoke_open_chat(4);
    for i in 0..6 {
        app.invoke_action("select".into(), row(&app, i).id);
    }
    let c = app.get_counts();
    assert_eq!((c.total, c.files, c.text, c.forward), (6, 4, 2, 6));
    let dir = std::env::temp_dir().join(format!(
        "sup-save-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    std::fs::create_dir(&dir).unwrap();
    let report = {
        let s = state.borrow();
        let chat = s.chats[4].borrow();
        let rows: Vec<_> = chat.selection().into_iter().cloned().collect();
        inbox::save_files(&dir, &rows, &s.photos)
    };
    assert_eq!(report, "Saved 3 files. Print proofs.pdf is not downloaded");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
    assert_eq!(app.get_counts().total, 6, "selection stays after saving");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reactions_add_replace_remove_from_menu() {
    let (app, _) = window(false);
    let (index, target) = find(&app, |r| r.kind == "text" && !r.mine);
    app.invoke_open_menu(target.id, 100.0, 100.0, false);
    assert_eq!(app.get_modal(), "menu");
    assert!(app.get_menu_strip());
    let labels: Vec<_> = (0..app.get_menu_entries().row_count())
        .map(|i| {
            app.get_menu_entries()
                .row_data(i)
                .unwrap()
                .label
                .to_string()
        })
        .collect();
    assert_eq!(
        labels,
        ["Reply", "Copy", "Forward", "Star", "Select", "Delete"]
    );
    app.global::<Motion>().set_reduce(false);
    let chips = |app: &App| -> Vec<(String, bool, bool)> {
        row(app, index)
            .reactions
            .iter()
            .map(|c| (c.emoji.to_string(), c.fresh, c.leaving))
            .collect()
    };
    let settle = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(400));
    app.invoke_pick_emoji("👍".into());
    assert!(app.get_modal().is_empty());
    assert_eq!(
        chips(&app),
        [("👍".into(), true, false)],
        "a new chip grows in"
    );
    assert!(row(&app, index).reactions.row_data(0).unwrap().mine);
    settle();
    assert_eq!(chips(&app), [("👍".into(), false, false)]);
    app.invoke_open_menu(target.id, 0.0, 0.0, true);
    assert_eq!(app.get_menu_reaction(), "👍");
    app.invoke_action("more-reactions".into(), -2);
    assert_eq!(app.get_modal(), "emoji");
    app.invoke_pick_emoji("🎉".into());
    assert_eq!(
        chips(&app),
        [("👍".into(), false, true), ("🎉".into(), true, false)],
        "the old chip shrinks in place while the new one grows"
    );
    settle();
    assert_eq!(chips(&app), [("🎉".into(), false, false)]);
    app.invoke_react(target.id, "🎉".into());
    assert_eq!(chips(&app), [("🎉".into(), false, true)]);
    settle();
    assert_eq!(row(&app, index).reactions.row_count(), 0);
    app.global::<Motion>().set_reduce(true);
    app.invoke_react(target.id, "👍".into());
    app.invoke_react(target.id, "👍".into());
    assert_eq!(
        row(&app, index).reactions.row_count(),
        0,
        "reduced motion removes chips at once"
    );
}

fn sized_window() -> (App, Rc<RefCell<Inbox>>, Rc<gesture::Gestures>) {
    let (app, state) = window(false);
    app.window()
        .set_size(slint::LogicalSize::new(1120.0, 760.0));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    let gestures = gesture::Gestures::new(&app);
    (app, state, gestures)
}

#[test]
fn press_and_hold_selects_a_message() {
    use gesture::Button::Left;
    let (app, _, g) = sized_window();
    let wait = |ms| i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
    let (x, y) = (760.0, 600.0);
    assert!(app.invoke_in_history(x, y));
    assert!(!app.invoke_in_history(100.0, y), "the chat list is outside");

    g.press(Left, x, y);
    wait(300);
    g.release(Left);
    wait(300);
    assert_eq!(app.get_hold_request(), 0, "an early release is a click");

    g.press(Left, x, y);
    g.moved(x + 4.0, y + 12.0);
    wait(500);
    g.release(Left);
    assert_eq!(app.get_hold_request(), 0, "moving selects text instead");

    g.press(Left, 100.0, 300.0);
    wait(500);
    g.release(Left);
    assert_eq!(
        app.get_hold_request(),
        0,
        "holds outside the history do nothing"
    );

    g.press(Left, x, y);
    g.moved(x + 2.0, y - 2.0);
    wait(460);
    assert_eq!(app.get_hold_request(), 1);
    assert_eq!((app.get_hold_x(), app.get_hold_y()), (x, y));
    assert!(app.get_held(), "the release must not toggle the message");
    assert_eq!(
        app.get_counts().total,
        1,
        "the row under the pointer is selected"
    );
    g.release(Left);
    wait(1);
    assert!(!app.get_held());
}

#[test]
fn hold_adds_to_the_selection_and_never_removes() {
    let (app, _) = window(false);
    let (a, b) = (row(&app, 1).id, row(&app, 2).id);
    app.invoke_action("hold".into(), a);
    app.invoke_action("hold".into(), a);
    assert!(row(&app, 1).selected, "a second hold keeps it selected");
    app.invoke_action("hold".into(), b);
    assert_eq!(app.get_counts().total, 2);
    app.invoke_action("select".into(), b);
    assert_eq!(app.get_counts().total, 1, "a click still toggles");
}

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

/// Press each point and let its row answer the probe, until a target
/// passes `want`. Returns the point and the target. Each press is released
/// at once, and the click count is reset after.
fn find_spot(
    g: &Rc<gesture::Gestures>,
    xs: &[f32],
    want: impl Fn(&gesture::Target) -> bool,
) -> (f32, f32, gesture::Target) {
    use gesture::Button::Left;
    for y in (360..700).rev().step_by(8) {
        for &x in xs {
            let y = y as f32;
            g.press(Left, x, y);
            wait(1);
            let target = g.press_state().and_then(|p| p.target);
            g.release(Left);
            wait(1);
            // Points 2 px apart would count as a double-click and reply.
            g.cancel();
            if let Some(t) = target
                && want(&t)
            {
                return (x, y, t);
            }
        }
    }
    panic!("no row answered as wanted");
}

fn selected_ids(app: &App) -> Vec<i32> {
    let rows = app.get_messages();
    (0..rows.row_count())
        .map(|i| rows.row_data(i).unwrap())
        .filter(|r| r.selected)
        .map(|r| r.id)
        .collect()
}

/// Slide the pointer from (x, y) by (dx, dy) in small steps. Returns
/// whether Slint saw the last move.
fn glide(g: &Rc<gesture::Gestures>, (x, y): (f32, f32), (dx, dy): (f32, f32)) -> bool {
    let mut swallowed = false;
    for i in 1..=10 {
        let t = i as f32 / 10.0;
        swallowed = g.moved(x + dx * t, y + dy * t);
        wait(1);
    }
    swallowed
}

const PADDING: [f32; 4] = [1080.0, 1078.0, 378.0, 380.0];

#[test]
fn dragging_from_a_bubble_selects_messages() {
    use gesture::{Button::Left, Spot};
    let (app, _, g) = sized_window();
    let (x, y, t) = find_spot(&g, &PADDING, |t| t.spot == Spot::Bubble);
    g.press(Left, x, y);
    wait(1);
    assert!(!g.moved(x, y - 4.0), "a small move is still a click");
    assert!(!app.get_dragging());
    assert!(
        glide(&g, (x, y), (0.0, -160.0)),
        "the bubble must not see the drag"
    );
    assert!(app.get_dragging());
    assert!(app.get_held(), "the release must not click the bubble");
    assert!(app.get_counts().total >= 2, "the drag covers several rows");
    assert!(
        selected_ids(&app).contains(&t.id),
        "it starts at the pressed row"
    );
    g.release(Left);
    wait(1);
    assert!(!app.get_dragging() && !app.get_held());
    assert!(app.get_counts().total >= 2, "the selection stays");
}

#[test]
fn a_long_hold_then_a_drag_keeps_the_first_message() {
    use gesture::{Button::Left, Spot};
    let (app, _, g) = sized_window();
    // Beside the bubble, where the owner saw it, and on the bubble.
    for want in [Spot::Row, Spot::Bubble] {
        app.invoke_action("clear".into(), 0);
        let xs = if want == Spot::Row {
            [1096.0, 1092.0, 1088.0, 1100.0]
        } else {
            PADDING
        };
        // A system message cannot be selected, so skip those.
        let (x, y, t) = find_spot(&g, &xs, |t| t.spot == want && t.swipe);
        g.press(Left, x, y);
        wait(460);
        assert_eq!(selected_ids(&app), [t.id], "the hold selects the row");
        wait(1600);
        assert_eq!(selected_ids(&app), [t.id], "holding longer changes nothing");
        assert!(glide(&g, (x, y), (2.0, -160.0)));
        let ids = selected_ids(&app);
        assert!(
            ids.contains(&t.id),
            "{want:?}: the drag must keep the held row"
        );
        assert!(ids.len() >= 2, "{want:?}: the drag extends from it");
        g.release(Left);
        wait(1);
        assert!(
            selected_ids(&app).contains(&t.id),
            "the release keeps it too"
        );
    }
}

#[test]
fn a_drag_on_text_selects_text_until_it_leaves_the_bubble() {
    use gesture::{Button::Left, Mode, Spot};
    let (app, _, g) = sized_window();
    let xs = [1000.0, 960.0, 900.0, 420.0, 460.0, 500.0];
    let (x, y, t) = find_spot(&g, &xs, |t| t.spot == Spot::Text);
    g.press(Left, x, y);
    wait(1);
    // Sideways and a little down stays in the bubble: the text selects.
    let inside = (t.bottom - 1.0 - y).min(12.0);
    assert!(
        !glide(&g, (x, y), (-30.0, inside)),
        "the text sees the drag"
    );
    assert!(!app.get_dragging());
    assert_eq!(g.press_state().unwrap().mode, Mode::Owned);
    // Below the bubble the drag turns into message selection.
    assert!(g.moved(x, t.bottom + 60.0));
    assert!(app.get_dragging());
    wait(1);
    assert!(app.get_counts().total >= 1);
    g.release(Left);
    wait(1);
    assert!(!app.get_dragging());
}

#[test]
fn double_click_on_a_bubble_outside_the_text_replies() {
    use gesture::{Button::Left, Spot};
    let (app, _, g) = sized_window();
    // Photos and cards open on a click, so try bubble edges until one
    // replies.
    let mut replied = 0;
    for y in (360..700).rev().step_by(8) {
        for x in PADDING {
            let y = y as f32;
            g.press(Left, x, y);
            wait(1);
            let target = g.press_state().and_then(|p| p.target);
            g.release(Left);
            g.cancel();
            if target.is_none_or(|t| t.spot != Spot::Bubble) {
                continue;
            }
            g.press(Left, x, y);
            g.release(Left);
            g.press(Left, x, y);
            g.release(Left);
            wait(1);
            g.cancel();
            if app.get_context().kind == "reply" {
                replied += 1;
                app.invoke_action("cancel".into(), 0);
            }
        }
    }
    assert!(replied >= 2, "bubble edges reply: {replied}");

    let xs = [1000.0, 960.0, 900.0, 420.0, 460.0, 500.0];
    let (x, y, _) = find_spot(&g, &xs, |t| t.spot == Spot::Text);
    g.press(Left, x, y);
    g.release(Left);
    g.press(Left, x, y);
    g.release(Left);
    wait(1);
    assert_eq!(
        app.get_context().kind,
        "",
        "on text it selects a word instead"
    );
}

#[test]
fn swiping_a_message_replies_to_it() {
    use gesture::{Button::Left, REACH, Spot};
    let (app, _, g) = sized_window();
    for mine in [false, true] {
        let (x, y, t) = find_spot(&g, &PADDING, |t| {
            t.spot == Spot::Bubble && t.mine == mine && t.swipe
        });
        // Both slide right to reply.
        let toward = 1.0;
        // An incoming message does nothing when slid left.
        if !mine {
            g.press(Left, x, y);
            wait(1);
            assert!(!glide(&g, (x, y), (-40.0, 0.0)));
            assert_eq!(app.get_swipe_id(), -1);
            g.release(Left);
            g.cancel();
        }

        // A short swipe springs back without replying.
        g.press(Left, x, y);
        wait(1);
        assert!(
            glide(&g, (x, y), (toward * 30.0, 2.0)),
            "the bubble must not see the swipe"
        );
        assert_eq!(app.get_swipe_id(), t.id);
        assert!(app.get_swipe_live());
        assert_eq!(app.get_swipe_dx(), toward * 30.0);
        assert!(g.moved(x + toward * 30.0, y + 80.0));
        assert!(!app.get_dragging(), "the axis stays locked");
        assert_eq!(app.get_swipe_id(), t.id);
        g.release(Left);
        wait(1);
        assert_eq!(app.get_swipe_id(), -1);
        assert!(!app.get_swipe_live());
        assert_eq!(app.get_context().kind, "");
        g.cancel();

        // Past the reach it replies, and the slide holds back.
        g.press(Left, x, y);
        wait(1);
        glide(&g, (x, y), (toward * 120.0, 0.0));
        let dx = app.get_swipe_dx().abs();
        assert!(dx > REACH && dx < 120.0, "past the reach it slows: {dx}");
        g.release(Left);
        wait(1);
        assert_eq!(app.get_context().kind, "reply", "mine: {mine}");
        assert!(!app.get_held());
        app.invoke_action("cancel".into(), 0);
        g.cancel();
    }
}

#[test]
fn swiping_your_message_left_asks_for_message_info() {
    use gesture::{Button::Left, REACH, Spot};
    let (app, _, g) = sized_window();
    let (x, y, t) = find_spot(&g, &PADDING, |t| {
        t.spot == Spot::Bubble && t.mine && t.swipe
    });
    let sent = Rc::new(RefCell::new(Vec::new()));
    let log = sent.clone();
    app.on_action(move |action, id| log.borrow_mut().push((action.to_string(), id)));
    g.press(Left, x, y);
    wait(1);
    assert!(glide(&g, (x, y), (-120.0, 0.0)));
    assert_eq!(app.get_swipe_id(), t.id);
    assert!(app.get_swipe_dx() < -REACH, "yours slide left too");
    g.release(Left);
    wait(1);
    assert_eq!(*sent.borrow(), [("message-info".to_string(), t.id)]);
    assert_eq!(app.get_swipe_id(), -1, "it springs back");
}

#[test]
fn the_message_info_action_opens_the_panel_and_keeps_the_draft() {
    let (app, _) = window(false);
    let (_, mine) = find(&app, |r| r.mine && !r.system);
    app.set_draft("keep".into());
    app.invoke_action("message-info".into(), mine.id);
    assert!(
        app.get_info_open(),
        "a swipe left on ours opens message info"
    );
    assert_eq!(app.get_context().kind, "", "no reply starts");
    assert_eq!(app.get_counts().total, 0, "nothing is selected");
    assert_eq!(app.get_draft(), "keep");
}

#[test]
fn esc_cancels_a_swipe() {
    use gesture::{Button::Left, Spot};
    let (app, _, g) = sized_window();
    let (x, y, _) = find_spot(&g, &PADDING, |t| t.spot == Spot::Bubble && t.swipe);
    let toward = 1.0;
    g.press(Left, x, y);
    wait(1);
    glide(&g, (x, y), (toward * 100.0, 0.0));
    assert!(g.escape());
    assert_eq!(app.get_swipe_id(), -1);
    g.release(Left);
    wait(1);
    assert_eq!(app.get_context().kind, "");
}

#[test]
fn sideways_touchpad_scroll_swipes_a_message() {
    use gesture::Spot;
    let (app, _, g) = sized_window();
    let (x, y, t) = find_spot(&g, &PADDING, |t| t.spot == Spot::Bubble && t.swipe);
    // Right replies to incoming messages and to yours.
    let toward = 1.0;
    g.moved(x, y);
    assert!(
        !g.wheel(0.0, -40.0, false),
        "a vertical scroll still scrolls"
    );
    assert!(g.wheel(toward * 30.0, 2.0, false));
    wait(1);
    assert_eq!(app.get_swipe_id(), t.id);
    assert_eq!(app.get_swipe_dx(), toward * 30.0);
    assert!(g.wheel(toward * 50.0, 6.0, false));
    assert!(g.wheel(0.0, 20.0, false), "the axis stays locked");
    wait(200);
    assert_eq!(app.get_swipe_id(), -1, "it ends when the scroll stops");
    assert_eq!(app.get_context().kind, "reply");
}

#[test]
fn the_second_pane_drags_after_the_first_press() {
    use gesture::Button::Left;
    let (app, state, g) = sized_window();
    state
        .borrow_mut()
        .split_with(&app, 1, crate::tabs::Side::Right);
    let (x, y) = (1000.0, 640.0);
    assert!(app.invoke_split_target(x, y));
    assert!(g.press(Left, x, y), "the press switches panes");
    // The app renders between frames, which lays out the new rows. Here
    // reading the history's height does it.
    wait(16);
    assert!(app.get_history_height() > 0.0);
    wait(64);
    assert!(
        g.press_state().unwrap().target.is_some(),
        "the press asks its row again"
    );
    glide(&g, (x, y), (0.0, -160.0));
    assert!(app.get_dragging());
    assert!(app.get_counts().total >= 2);
    assert!(g.release(Left));
    wait(1);
    assert!(!app.get_dragging());
}
#[test]
fn middle_button_autoscroll_starts_steers_and_stops() {
    use gesture::Button::{Left, Middle};
    let (app, _, g) = sized_window();
    let (x, y) = (760.0, 400.0);
    assert!(
        !g.press(Middle, 100.0, y),
        "the chat list keeps its middle click"
    );
    assert!(!app.get_autoscroll());

    assert!(g.press(Middle, x, y), "Slint never sees the press");
    assert!(app.get_autoscroll());
    assert_eq!((app.get_autoscroll_x(), app.get_autoscroll_y()), (x, y));
    assert!(g.release(Middle));
    assert!(app.get_autoscroll(), "a quick click keeps scrolling");
    g.moved(x, y - 100.0);
    assert_eq!(app.get_autoscroll_dir(), -1);
    g.moved(x + 3.0, y + 5.0);
    assert_eq!(app.get_autoscroll_dir(), 0, "the dead zone stops");
    g.moved(x, y + 80.0);
    assert_eq!(app.get_autoscroll_dir(), 1);
    assert!(
        g.press(Left, x, y + 80.0),
        "the stopping click does nothing else"
    );
    assert!(!app.get_autoscroll());
    assert!(g.release(Left));

    assert!(g.press(Middle, x, y));
    g.moved(x, y + 60.0);
    assert!(g.release(Middle));
    assert!(!app.get_autoscroll(), "releasing a middle drag stops");

    assert!(g.press(Middle, x, y));
    assert!(g.escape());
    assert!(!app.get_autoscroll(), "Esc stops");
    assert!(g.release(Middle));
    assert!(!g.release(Middle), "only the consumed release is swallowed");

    // The details panel on the right scrolls the same way.
    app.invoke_toggle_info();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(400));
    assert!(
        g.press(Middle, 1000.0, 400.0),
        "the panel takes the middle click"
    );
    assert!(app.get_autoscroll());
    assert!(g.release(Middle));
    g.moved(1000.0, 520.0);
    assert_eq!(app.get_autoscroll_dir(), 1);
    assert!(g.escape());
    assert!(!app.get_autoscroll());
}

#[test]
fn autoscroll_speed_grows_with_distance() {
    use gesture::speed;
    assert_eq!(speed(0.0), 0.0);
    assert_eq!(speed(10.0), 0.0);
    assert_eq!(speed(-10.0), 0.0);
    assert!(speed(40.0) > 0.0 && speed(-40.0) < 0.0);
    assert!(speed(200.0) > speed(100.0));
    assert_eq!(speed(-200.0), -speed(200.0));
    assert!(
        speed(100_000.0) <= gesture::MAX_SPEED,
        "speed has a ceiling"
    );
    // Faster than the first live test's 7 px/s per pixel, most of all far out.
    assert!(speed(112.0) >= 1500.0);
    assert!(speed(312.0) >= 8000.0);
    assert!(
        speed(60.0) >= 600.0,
        "near the anchor it stays controllable"
    );
    assert!(speed(60.0) < 800.0);
}

#[test]
fn keyboard_reaches_the_menu() {
    let (app, _) = window(false);
    key(&app, Key::Escape);
    assert!(app.get_history_focus());
    let last = app.get_messages().row_count() - 1;
    assert!(row(&app, last).focused);
    key(&app, Key::UpArrow);
    assert!(row(&app, last - 1).focused);
    key(&app, "r");
    assert_eq!(app.get_context().kind, "reply");
    assert!(!app.get_history_focus(), "replying returns to the composer");
    key(&app, Key::Escape);
    assert_eq!(app.get_context().kind, "");
}

#[test]
fn drag_rows_report_in_any_order_and_a_held_row_stays() {
    let (app, _) = window(false);
    let id = |i| row(&app, i).id;
    // The row under the pointer can answer before the pressed row.
    app.invoke_drag_begin(false);
    app.invoke_drag_over(id(5), false);
    app.invoke_drag_over(id(2), true);
    assert_eq!(app.get_counts().total, 4);
    app.invoke_drag_end();
    // A drag from a selected row unselects the rows it covers...
    app.invoke_drag_begin(false);
    app.invoke_drag_over(id(2), true);
    app.invoke_drag_over(id(3), false);
    assert_eq!(app.get_counts().total, 2);
    app.invoke_drag_end();
    // ...unless the press selected that row by holding still.
    app.invoke_action("clear".into(), 0);
    app.invoke_action("hold".into(), id(2));
    app.invoke_drag_begin(true);
    app.invoke_drag_over(id(2), true);
    app.invoke_drag_over(id(4), false);
    assert_eq!(app.get_counts().total, 3);
    app.invoke_drag_over(id(2), false);
    assert!(row(&app, 2).selected, "back over the held row keeps it");
    app.invoke_drag_end();
    assert_eq!(app.get_counts().total, 1);
}

#[test]
fn drag_selection_grows_shrinks_and_cancels() {
    let (app, _) = window(false);
    let id = |i| row(&app, i).id;
    app.invoke_drag_over(id(2), true);
    app.invoke_drag_over(id(6), false);
    assert_eq!(app.get_counts().total, 5);
    app.invoke_drag_over(id(3), false);
    assert_eq!(app.get_counts().total, 2);
    app.invoke_drag_cancel();
    assert_eq!(
        app.get_counts().total,
        0,
        "Esc restores the previous selection"
    );
    app.set_dragging(true);
    key(&app, Key::Escape);
    assert!(!app.get_dragging(), "Esc ends the drag");
    app.invoke_action("clear".into(), 0);
    app.invoke_drag_over(id(1), true);
    app.invoke_drag_over(id(2), false);
    app.invoke_drag_end();
    assert_eq!(app.get_counts().total, 2);
    assert!(row(&app, 1).selected && row(&app, 2).selected);
}

#[test]
fn quote_jumps_to_source_and_back() {
    let (app, _) = window(false);
    let source = row(&app, 1).id;
    app.invoke_action("reply".into(), source);
    app.set_draft("About that".into());
    app.invoke_send();
    let sent = row(&app, app.get_messages().row_count() - 1);
    app.set_top_id(sent.id);
    app.invoke_action("quote".into(), sent.id);
    assert_eq!(app.get_flash_id(), source);
    assert!(app.get_can_back());
    app.invoke_back();
    assert!(!app.get_can_back());
}

#[test]
fn viewer_stays_within_its_list() {
    let (app, _) = window(false);
    app.invoke_open_chat(4);
    let (_, photo) = find(&app, |r| r.kind == "photo");
    app.invoke_open_photo(photo.id, 10.0, 10.0, 200.0, 120.0);
    assert_eq!(app.get_modal(), "viewer");
    assert_eq!((app.get_shown().position, app.get_shown().count), (1, 3));
    app.invoke_viewer_step(1);
    app.invoke_viewer_step(1);
    app.invoke_viewer_step(1);
    assert_eq!(app.get_shown().position, 3);
    assert_eq!(
        app.get_from_w(),
        0.0,
        "other photos have no thumbnail to return to"
    );
    app.set_modal("".into());
    app.invoke_open_chat(0);
    app.set_find_only(true);
    app.set_query("cabin".into());
    app.invoke_refresh();
    let (_, photo) = find(&app, |r| r.kind == "photo");
    app.invoke_open_photo(photo.id, 0.0, 0.0, 0.0, 0.0);
    assert_eq!(app.get_shown().count, 1);
    assert_eq!(app.get_shown().caption, "This is the view from the cabin.");
}

#[test]
fn group_rows_show_runs_and_avatars() {
    let (app, _) = window(false);
    app.invoke_open_chat(1);
    let rows = app.get_messages();
    let all: Vec<_> = (0..rows.row_count())
        .map(|i| rows.row_data(i).unwrap())
        .collect();
    for pair in all.windows(2) {
        let same = pair[0].sender == pair[1].sender && pair[0].mine == pair[1].mine;
        assert_eq!(pair[1].grouped, same);
        assert_eq!(pair[1].show_avatar, !pair[1].mine && !same);
    }
    let omar = all
        .iter()
        .find(|r| r.sender == "Omar Nabil" && r.show_avatar)
        .unwrap();
    assert!(omar.has_avatar);
    let mona = all
        .iter()
        .find(|r| r.sender == "Mona Adel" && r.show_avatar)
        .unwrap();
    assert!(!mona.has_avatar);
    assert_eq!(mona.initials, "MA");
    // The photo opens the sender's profile; its picture opens the viewer.
    app.invoke_action("avatar".into(), omar.id);
    assert!(app.get_profile_open());
    assert_eq!(app.get_profile().name, "Omar Nabil");
    assert!(app.get_profile().saved);
    app.invoke_action("profile-photo".into(), 0);
    assert_eq!(app.get_modal(), "viewer");
    assert_eq!(app.get_shown().sender, "Omar Nabil");
}

#[test]
fn profiles_open_from_senders_members_and_the_header() {
    use backend::{GROUP, KARIM, ME, MIRA};
    use sup_engine::{ProfileCard, Request, Status, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    let asked = |want: &dyn Fn(&Request) -> bool| log.borrow().iter().any(want);

    apply(Update::Status(Status::Online {
        account: ME.into(),
        name: "You".into(),
    }));
    apply(Update::Members {
        chat: GROUP.into(),
        members: vec![
            sup_store::Member {
                jid: ME.into(),
                name: "~ You".into(),
                role: "admin".into(),
                saved: false,
            },
            sup_store::Member {
                jid: MIRA.into(),
                name: "Mira (mock)".into(),
                role: "member".into(),
                saved: true,
            },
            sup_store::Member {
                jid: KARIM.into(),
                name: "~ Karim".into(),
                role: "member".into(),
                saved: false,
            },
        ],
    });
    let mut from_karim = stored(
        5,
        GROUP,
        "g1",
        false,
        "مرحبا, hello",
        Default::default(),
        None,
    );
    from_karim.sender = KARIM.into();
    from_karim.sender_name = "~ Karim".into();
    apply(Update::History {
        chat: GROUP.into(),
        messages: vec![from_karim],
        older: false,
    });
    let group = state.borrow().index_of(GROUP).unwrap();
    app.invoke_open_chat(group as i32);

    // The unsaved sender is marked in the conversation.
    let karim = row(&app, 0);
    assert!(karim.unsaved);
    assert!(karim.show_sender);

    // Group details: your role, members marked, and an invite link on request.
    app.invoke_toggle_info();
    app.invoke_details_search();
    assert!(app.get_details_line().contains("You're\u{a0}an\u{a0}admin"));
    assert!(app.get_details_admin());
    let members = app.get_details_members();
    let rows: Vec<_> = (0..members.row_count())
        .map(|i| members.row_data(i).unwrap())
        .collect();
    assert_eq!(rows[0].name, "You");
    assert!(rows[0].you && rows[0].saved);
    let k = rows.iter().position(|m| m.name == "~ Karim").unwrap();
    assert!(!rows[k].saved);
    app.invoke_action("details-invite".into(), -1);
    assert_eq!(app.get_details_invite_state(), "loading");
    assert!(asked(
        &|r| matches!(r, Request::InviteLink(g) if g == GROUP)
    ));
    apply(Update::InviteLink {
        chat: GROUP.into(),
        link: Some("https://chat.whatsapp.com/synthetic".into()),
    });
    assert_eq!(
        app.get_details_invite(),
        "https://chat.whatsapp.com/synthetic"
    );

    // Ctrl+click picks members; you can't be picked. While any are
    // picked, a plain click picks too, and Esc clears them.
    let m = rows.iter().position(|m| m.name == "Mira (mock)").unwrap();
    app.invoke_action("details-member-pick".into(), 0);
    assert_eq!(app.get_details_member_picks(), 0, "you are not picked");
    app.invoke_action("details-member-pick".into(), k as i32);
    app.invoke_action("details-member".into(), m as i32);
    assert_eq!(app.get_details_member_picks(), 2);
    assert!(!app.get_profile_open(), "picking opens no profile");
    let picked = app.get_details_members();
    assert!(picked.row_data(k).unwrap().picked && picked.row_data(m).unwrap().picked);
    app.invoke_action("details-members-message".into(), -1);
    assert_eq!(app.get_details_member_picks(), 0, "messaging ends the pick");
    assert!(asked(
        &|r| matches!(r, Request::OpenChat { jid, .. } if jid == KARIM)
    ));
    app.invoke_open_chat(group as i32);
    app.invoke_action("details-members-all".into(), -1);
    assert_eq!(app.get_details_member_picks(), 2);
    key(&app, Key::Escape);
    assert_eq!(app.get_details_member_picks(), 0);

    // A member row opens the profile and asks the engine for its card.
    app.invoke_action("details-member".into(), k as i32);
    assert!(app.get_profile_open());
    assert_eq!(app.get_profile().name, "~ Karim");
    assert!(asked(
        &|r| matches!(r, Request::OpenProfile(j) if j == KARIM)
    ));
    assert_eq!(app.get_profile().status, "Checking WhatsApp");
    apply(Update::Profile(ProfileCard {
        jid: KARIM.into(),
        chat: KARIM.into(),
        name: "~ Karim".into(),
        push: Some("Karim".into()),
        info: sup_core::ProfileInfo {
            about: Some("Hey there".into()),
            username: Some("karim.h".into()),
            ..Default::default()
        },
        checked: sup_protocol::now_ms(),
        groups: vec![(GROUP.into(), "Mock group".into())],
        ..Default::default()
    }));
    let view = app.get_profile();
    assert!(!view.saved, "not in the address book");
    assert_eq!(view.phone, "", "the number is hidden");
    assert_eq!(view.username, "@karim.h");
    assert_eq!(view.about, "Hey there");
    assert_eq!(view.push, "", "the push name is already the display name");
    assert_eq!(view.status, "Checked today");
    assert_eq!(app.get_profile_groups().row_count(), 1);

    // Keyboard: Tab moves through the controls, from the back button.
    app.invoke_action("profile-key-tab".into(), 1);
    assert_eq!(app.get_profile_focus(), "back");
    app.invoke_action("profile-key-tab".into(), -1);
    assert_eq!(app.get_profile_focus(), "block");

    // Blocking asks first, and only the confirmation sends it.
    app.invoke_action("profile-block".into(), 0);
    assert!(app.get_profile_confirm());
    assert_eq!(app.get_profile_focus(), "block-cancel");
    assert!(!asked(&|r| matches!(r, Request::Block { .. })));
    app.invoke_action("profile-block-cancel".into(), 0);
    assert!(!app.get_profile_confirm());
    app.invoke_action("profile-block".into(), 0);
    app.invoke_action("profile-block-confirm".into(), 0);
    assert!(asked(
        &|r| matches!(r, Request::Block { jid, block: true } if jid == KARIM)
    ));

    // Esc goes back to the chat details.
    app.invoke_dismiss();
    assert!(!app.get_profile_open());
    assert!(app.get_details_open());

    // A direct chat's details show the person in the same panel: the
    // card is asked for once, and its about text shows near the top.
    let mira = state.borrow().index_of(MIRA).unwrap();
    app.invoke_open_chat(mira as i32);
    assert!(app.get_details_open());
    assert!(!app.get_details_group());
    assert!(asked(
        &|r| matches!(r, Request::OpenProfile(j) if j == MIRA)
    ));
    apply(Update::Profile(ProfileCard {
        jid: MIRA.into(),
        chat: MIRA.into(),
        name: "Mira (mock)".into(),
        book: Some("Mira (mock)".into()),
        phone: Some("+1 555 0100".into()),
        info: sup_core::ProfileInfo {
            about: Some("في العمل · at work".into()),
            ..Default::default()
        },
        checked: sup_protocol::now_ms(),
        groups: vec![(GROUP.into(), "Mock group".into())],
        ..Default::default()
    }));
    let card = app.get_details_card();
    assert_eq!(card.about, "في العمل · at work");
    assert_eq!(card.phone, "+1 555 0100");
    assert_eq!(app.get_details_groups().row_count(), 1);
    assert!(!app.get_profile_open(), "no separate contact sheet");
    // A name or photo of that person in the chat opens the same panel.
    app.invoke_action("header".into(), -1);
    assert!(!app.get_details_open(), "the header closes the open panel");
    state
        .borrow_mut()
        .open_profile(&app, MIRA.into(), "Mira (mock)".into());
    assert!(app.get_details_open());
    assert!(!app.get_profile_open());
    // Blocking from the panel asks first.
    app.invoke_action("details-block".into(), 0);
    assert!(app.get_details_confirm());
    app.invoke_action("details-block-cancel".into(), 0);
    assert!(!app.get_details_confirm());
    assert!(!asked(
        &|r| matches!(r, Request::Block { jid, .. } if jid == MIRA)
    ));
    // A group in common opens that group.
    app.invoke_action("details-group".into(), 0);
    assert_eq!(state.borrow().current_jid(), GROUP);
}

#[test]
fn saves_never_overwrite_files() {
    let dir = std::env::temp_dir().join(format!(
        "sup-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    std::fs::create_dir(&dir).unwrap();
    inbox::save_unique(&dir, 1, b"original").unwrap();
    inbox::save_unique(&dir, 1, b"copy").unwrap();
    for (name, value) in [("Sup-1.png", "original"), ("Sup-1-1.png", "copy")] {
        assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), value);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

struct Recorder(Rc<RefCell<Vec<sup_engine::Request>>>);

impl backend::Backend for Recorder {
    fn request(&self, r: sup_engine::Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

fn last_send(log: &Rc<RefCell<Vec<sup_engine::Request>>>) -> Option<sup_engine::Request> {
    log.borrow()
        .iter()
        .rev()
        .find(|r| matches!(r, sup_engine::Request::Send { .. }))
        .cloned()
}

fn stored(
    id: i64,
    chat: &str,
    remote: &str,
    from_me: bool,
    text: &str,
    delivery: sup_core::Delivery,
    quote: Option<&str>,
) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        id,
        chat: chat.into(),
        remote_id: remote.into(),
        sender: if from_me { String::new() } else { chat.into() },
        sender_name: if from_me {
            "You".into()
        } else {
            "Mira (mock)".into()
        },
        from_me,
        text: text.into(),
        ts: 1_765_000_000_000 + id,
        delivery,
        quote: quote.map(Into::into),
        ..Default::default()
    }
}

#[test]
fn engine_updates_drive_a_synced_chat() {
    use backend::{GROUP, MIRA};
    use sup_core::Delivery;
    use sup_engine::{Request, Status, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);

    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![stored(
            1,
            MIRA,
            "r1",
            false,
            "Hi from Mira",
            Delivery::None,
            None,
        )],
        older: false,
    });
    assert_eq!(app.get_messages().row_count(), 1);
    let first = row(&app, 0);
    assert_eq!(first.body, "Hi from Mira");

    apply(Update::Message(stored(
        2,
        MIRA,
        "r2",
        true,
        "Reply",
        Delivery::Pending,
        Some("r1"),
    )));
    let mine = row(&app, 1);
    assert_eq!(
        (mine.delivery.as_str(), mine.quote_text.as_str()),
        ("pending", "Hi from Mira")
    );
    assert_eq!(mine.quote_id, first.id);
    apply(Update::Changed(stored(
        2,
        MIRA,
        "r2",
        true,
        "Reply",
        Delivery::Read,
        Some("r1"),
    )));
    assert_eq!(row(&app, 1).delivery, "read");
    assert_eq!(row(&app, 1).id, mine.id, "the row keeps its identity");
    apply(Update::Message(stored(
        2,
        MIRA,
        "r2",
        true,
        "Reply",
        Delivery::Read,
        Some("r1"),
    )));
    assert_eq!(
        app.get_messages().row_count(),
        2,
        "a repeated update adds no row"
    );

    app.set_draft("New text".into());
    app.invoke_send();
    assert_eq!(
        last_send(&log).as_ref(),
        Some(&Request::Send {
            chat: MIRA.into(),
            text: "New text".into(),
            quote: None
        })
    );
    assert!(app.get_draft().is_empty());
    assert_eq!(
        app.get_messages().row_count(),
        2,
        "the row appears when the engine stores it"
    );

    app.invoke_action("reply".into(), first.id);
    app.set_draft("About that".into());
    app.invoke_send();
    assert!(matches!(
        last_send(&log).as_ref(),
        Some(Request::Send { quote: Some(q), .. }) if q == "r1"));

    apply(Update::Changed(stored(
        2,
        MIRA,
        "r2",
        true,
        "Reply",
        Delivery::Failed,
        None,
    )));
    app.invoke_action("retry".into(), mine.id);
    assert_eq!(log.borrow().last(), Some(&Request::Retry(2)));
    apply(Update::Changed(stored(
        2,
        MIRA,
        "r2",
        true,
        "Reply",
        Delivery::Read,
        None,
    )));
    app.invoke_action("edit".into(), mine.id);
    assert!(
        app.get_notice().contains("15 minutes"),
        "messages older than the edit window cannot change"
    );

    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![stored(
            -5,
            MIRA,
            "old",
            false,
            "Older line",
            Delivery::None,
            None,
        )],
        older: true,
    });
    assert_eq!(row(&app, 0).body, "Older line");
    assert_eq!(row(&app, 1).id, first.id);

    apply(Update::Message(stored(
        9,
        GROUP,
        "g1",
        false,
        "Group hello",
        Delivery::None,
        None,
    )));
    let group = (0..app.get_chats().row_count())
        .map(|i| app.get_chats().row_data(i).unwrap())
        .find(|e| e.name == "Mock group")
        .unwrap();
    assert_eq!(group.unread, 1);
    assert_eq!(group.initials, "MG");
    app.invoke_open_chat(group.id);
    assert!(log.borrow().contains(&Request::MarkRead(GROUP.into())));

    apply(Update::Status(Status::Online {
        account: "x".into(),
        name: "You".into(),
    }));
    assert_eq!(app.get_connection(), "Mock server · online");
}

#[test]
fn synced_history_merges_in_time_and_queue_actions_work() {
    use backend::MIRA;
    use sup_core::Delivery;
    use sup_engine::{Request, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    let at = |id: i64, ts: i64, text: &str| {
        let mut m = stored(
            id,
            MIRA,
            &format!("r{id}"),
            false,
            text,
            Delivery::None,
            None,
        );
        m.ts = ts;
        m
    };
    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![at(1, 100, "first"), at(3, 300, "third")],
        older: false,
    });
    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![at(2, 200, "second")],
        older: false,
    });
    let texts: Vec<_> = (0..3).map(|i| row(&app, i).body.to_string()).collect();
    assert_eq!(
        texts,
        ["first", "second", "third"],
        "late history lands in place"
    );

    let mut deleted = at(2, 200, "");
    deleted.deleted = true;
    apply(Update::Changed(deleted));
    assert_eq!(row(&app, 1).body, "This message was deleted");
    app.invoke_open_menu(row(&app, 1).id, 0.0, 0.0, false);
    assert!(!app.get_menu_strip(), "no reactions on a deleted message");
    let offered: Vec<_> = app
        .get_menu_entries()
        .iter()
        .map(|e| e.action.to_string())
        .collect();
    for action in ["reply", "copy", "forward-message", "star", "unstar"] {
        assert!(!offered.iter().any(|a| a == action), "{action} is offered");
    }
    app.invoke_dismiss();
    apply(Update::Removed {
        chat: MIRA.into(),
        id: 1,
        remote_id: String::new(),
    });
    assert_eq!(app.get_messages().row_count(), 2);

    let mut queued = stored(7, MIRA, "q7", true, "queued", Delivery::Pending, None);
    queued.ts = 400;
    apply(Update::Message(queued.clone()));
    let q = row(&app, 2);
    app.invoke_open_menu(q.id, 0.0, 0.0, false);
    let labels: Vec<_> = (0..app.get_menu_entries().row_count())
        .map(|i| {
            app.get_menu_entries()
                .row_data(i)
                .unwrap()
                .label
                .to_string()
        })
        .collect();
    assert!(labels.contains(&"Edit".to_string()) && labels.contains(&"Withdraw".to_string()));
    app.invoke_action("edit".into(), q.id);
    app.set_draft("queued, fixed".into());
    app.invoke_send();
    assert_eq!(
        log.borrow().last(),
        Some(&Request::EditPending {
            id: 7,
            text: "queued, fixed".into()
        })
    );
    app.invoke_action("withdraw".into(), q.id);
    assert_eq!(log.borrow().last(), Some(&Request::Cancel(7)));

    apply(Update::Stale(vec![queued]));
    assert!(app.get_notice().contains("over a day"));
    app.invoke_action("send-held".into(), q.id);
    assert_eq!(
        log.borrow().last(),
        Some(&Request::ConfirmStale {
            ids: vec![7],
            send: true
        })
    );

    apply(Update::State(vec![(
        format!("draft:{MIRA}"),
        "saved words".into(),
    )]));
    assert_eq!(app.get_draft(), "saved words");
    app.set_draft("keep this".into());
    app.invoke_open_chat(1);
    assert!(log.borrow().contains(&Request::SaveState {
        key: format!("draft:{MIRA}"),
        value: Some("keep this".into())
    }));
    assert!(
        matches!(log.borrow().last(), Some(Request::SaveState { key, .. }) if key == "selected")
    );
}

#[test]
fn synced_reactions_edits_and_deletes_go_through_the_engine() {
    use backend::MIRA;
    use sup_core::Delivery;
    use sup_engine::{Request, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    let mut mine = stored(1, MIRA, "r1", true, "just sent", Delivery::Sent, None);
    mine.ts = sup_protocol::now_ms();
    apply(Update::Message(mine.clone()));
    let row0 = row(&app, 0);

    app.invoke_react(row0.id, "👍".into());
    assert_eq!(
        log.borrow().last(),
        Some(&Request::React {
            id: 1,
            emoji: "👍".into()
        })
    );
    mine.reactions = vec![sup_store::StoredReaction {
        sender: sup_store::ME.into(),
        sender_name: "You".into(),
        emoji: "👍".into(),
    }];
    apply(Update::Changed(mine.clone()));
    assert_eq!(row(&app, 0).reactions.row_count(), 1);
    app.invoke_react(row0.id, "👍".into());
    assert_eq!(
        log.borrow().last(),
        Some(&Request::React {
            id: 1,
            emoji: String::new()
        }),
        "the same emoji removes it"
    );

    app.invoke_open_menu(row0.id, 0.0, 0.0, false);
    let labels: Vec<_> = (0..app.get_menu_entries().row_count())
        .map(|i| {
            app.get_menu_entries()
                .row_data(i)
                .unwrap()
                .label
                .to_string()
        })
        .collect();
    for expected in ["Edit", "Delete for me", "Delete for everyone"] {
        assert!(
            labels.contains(&expected.to_string()),
            "{expected} in {labels:?}"
        );
    }
    app.invoke_action("edit".into(), row0.id);
    app.set_draft("just sent, fixed".into());
    app.invoke_send();
    assert!(log.borrow().contains(&Request::Edit {
        id: 1,
        text: "just sent, fixed".into()
    }));
    // Deleting asks first, and only the confirmation sends it.
    app.invoke_action("delete-all".into(), row0.id);
    assert_eq!(app.get_modal(), "confirm");
    assert!(!matches!(log.borrow().last(), Some(Request::Delete { .. })));
    app.invoke_dismiss();
    app.invoke_action("confirm-cancel".into(), 0);
    assert_eq!(app.get_modal(), "", "Cancel keeps the message");
    app.invoke_action("confirm".into(), 0);
    assert!(!matches!(log.borrow().last(), Some(Request::Delete { .. })));
    app.invoke_action("delete-all".into(), row0.id);
    app.invoke_action("confirm".into(), 0);
    assert_eq!(app.get_modal(), "");
    assert_eq!(
        log.borrow().last(),
        Some(&Request::Delete {
            id: 1,
            everyone: true
        })
    );
    mine.edited = true;
    mine.text = "just sent, fixed".into();
    apply(Update::Changed(mine));
    assert!(row(&app, 0).edited);
}

#[test]
fn live_test_sends_at_once_and_stops_on_a_block() {
    use backend::MIRA;
    use sup_engine::{Request, Status, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let mut chats = backend::live_chats();
    chats.extend(backend::mock_chats());
    let state = bind(&app, Inbox::with_chats(chats));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    state.borrow_mut().set_live(&app);
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    assert_eq!(row(&app, 0).sender, "Sup", "the explainer chat opens first");
    app.invoke_open_chat(0);
    apply(Update::Status(Status::Pairing("2@synthetic-code".into())));
    assert_eq!(app.get_onboarding(), "pairing");
    app.invoke_dismiss();
    assert_eq!(app.get_onboarding(), "pairing", "Esc does not skip pairing");
    apply(Update::Status(Status::Online {
        account: "x".into(),
        name: "You".into(),
    }));
    assert_eq!(app.get_onboarding(), "linked", "a moment to show it worked");

    app.invoke_open_chat(1);
    app.set_draft("hello".into());
    app.invoke_send();
    assert!(
        !log.borrow().contains(&Request::Unlock),
        "sending is on from the start, with no unlock step"
    );
    assert_eq!(
        last_send(&log),
        Some(Request::Send {
            chat: MIRA.into(),
            text: "hello".into(),
            quote: None
        })
    );

    let mut m = stored(1, MIRA, "r1", false, "hi", sup_core::Delivery::None, None);
    m.ts = sup_protocol::now_ms();
    apply(Update::Message(m));
    let r = row(&app, 0);
    app.invoke_react(r.id, "👍".into());
    assert!(
        log.borrow()
            .iter()
            .any(|q| matches!(q, Request::React { .. })),
        "the adapter maps reactions"
    );

    apply(Update::Status(Status::Blocked("Temporary ban".into())));
    assert!(app.get_connection().contains("Temporary ban"));
}

#[test]
fn scrolling_near_the_top_loads_older_history_once() {
    use backend::MIRA;
    use sup_engine::{Request, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let page: Vec<_> = (100..160)
        .map(|i| {
            let mut m = stored(
                i,
                MIRA,
                &format!("r{i}"),
                false,
                "line",
                sup_core::Delivery::None,
                None,
            );
            m.ts = i;
            m
        })
        .collect();
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: page,
            older: false,
        },
    );
    let older = |log: &Rc<RefCell<Vec<Request>>>| {
        log.borrow()
            .iter()
            .filter(|r| matches!(r, Request::LoadOlder { .. }))
            .count()
    };
    app.invoke_top_changed(row(&app, 50).id);
    assert_eq!(older(&log), 0, "far from the top, nothing loads");
    app.invoke_top_changed(row(&app, 10).id);
    app.invoke_top_changed(row(&app, 5).id);
    assert_eq!(older(&log), 1, "one request per oldest message");
    assert!(log.borrow().contains(&Request::LoadOlder {
        chat: MIRA.into(),
        before: 100
    }));
    let earlier: Vec<_> = (40..100)
        .map(|i| {
            let mut m = stored(
                i,
                MIRA,
                &format!("r{i}"),
                false,
                "earlier",
                sup_core::Delivery::None,
                None,
            );
            m.ts = i;
            m
        })
        .collect();
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: earlier,
            older: true,
        },
    );
    assert_eq!(app.get_messages().row_count(), 120);
    app.invoke_top_changed(row(&app, 3).id);
    assert!(log.borrow().contains(&Request::LoadOlder {
        chat: MIRA.into(),
        before: 40
    }));
}

/// Mira's chat from the mock server with `count` synced messages, in a
/// window large enough to scroll, and a step that runs timers, change
/// handlers and the list's layout.
fn long_chat(count: i64) -> (App, Rc<RefCell<Inbox>>, impl Fn(usize)) {
    use backend::MIRA;
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(Default::default())));
    app.show().unwrap();
    app.window()
        .set_size(slint::LogicalSize::new(1120.0, 760.0));
    state.borrow_mut().apply(
        &app,
        sup_engine::Update::History {
            chat: MIRA.into(),
            messages: mira_page(10_000, 10_000 + count),
            older: false,
        },
    );
    let weak = app.as_weak();
    let frames = move |n: usize| {
        for _ in 0..n {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
            // A pointer event walks the items, which lays the list out.
            if let Some(app) = weak.upgrade() {
                app.window().dispatch_event(WindowEvent::PointerMoved {
                    position: slint::LogicalPosition::new(1100.0, 300.0),
                });
            }
        }
    };
    frames(30);
    (app, state, frames)
}

/// Synced messages `from..to` in Mira's chat, one a day so each row keeps
/// its day pill, with text of varied length so rows differ in height.
fn mira_page(from: i64, to: i64) -> Vec<sup_store::StoredMessage> {
    (from..to)
        .map(|i| {
            let text = "words ".repeat(1 + (i % 7) as usize * 9);
            let mut m = stored(
                i,
                backend::MIRA,
                &format!("r{i}"),
                i % 3 == 0,
                &text,
                sup_core::Delivery::None,
                None,
            );
            m.ts = i * 86_400_000;
            m
        })
        .collect()
}

/// The top message and where its bubble sits below the history's top edge.
fn place_of(app: &App) -> (i32, f32) {
    (app.get_top_id(), app.invoke_anchor_offset())
}

#[test]
fn older_pages_keep_the_reading_place() {
    use sup_engine::Update;
    let (app, state, frames) = long_chat(240);
    let older = |from: i64, to: i64| {
        state.borrow_mut().apply(
            &app,
            Update::History {
                chat: backend::MIRA.into(),
                messages: mira_page(from, to),
                older: true,
            },
        );
    };
    // Read a few rows below the top of what is loaded, as when the page
    // was asked for.
    app.invoke_reveal(12);
    frames(4);
    app.invoke_scroll_by(-23.0);
    frames(4);
    let row = |id: i32| {
        let s = state.borrow();
        MessageId::from_ui(id).and_then(|id| s.history.row_of(id))
    };
    let before = place_of(&app);
    assert!(
        matches!(row(before.0), Some(1..30)),
        "near the top: {before:?}"
    );

    // A page of 200, longer than the distance to the top, lands above.
    older(9_800, 10_000);
    frames(4);
    let after = place_of(&app);
    assert_eq!(after.0, before.0, "the same message stays on top");
    assert!(
        (after.1 - before.1).abs() < 1.0,
        "and does not move: {before:?} then {after:?}"
    );

    // At the very first message, the place holds too.
    app.invoke_reveal(0);
    frames(4);
    // The note that a page loads takes room above the first row, where the
    // page's last row shows next. Without it the top row is the reader's.
    app.set_loading_older(false);
    frames(4);
    let before = place_of(&app);
    assert_eq!(
        row(before.0),
        Some(0),
        "at the first message: {before:?}, y {}",
        app.get_history_y()
    );
    older(9_600, 9_800);
    frames(12);
    let after = place_of(&app);
    assert_eq!(after.0, before.0, "the reader's message stays on top");
    assert!(
        (after.1 - before.1).abs() < 1.0,
        "and does not move: {before:?} then {after:?}"
    );
    assert_eq!(row(after.0), Some(200), "the page went above it");
}

#[test]
fn settling_at_the_bottom_never_pulls_back_a_reader() {
    let (app, _state, frames) = long_chat(120);
    inbox::scroll_bottom(&app);
    frames(1);
    // The reader scrolls up before the later passes run.
    app.invoke_scroll_by(-900.0);
    frames(2);
    let reading = app.get_history_y();
    frames(40);
    assert_eq!(app.get_history_y(), reading, "the reader keeps their place");
    assert!(!app.get_following());
}

#[test]
fn back_returns_to_the_exact_place_after_a_jump() {
    let (app, state, frames) = long_chat(240);
    app.invoke_reveal(150);
    frames(4);
    app.invoke_scroll_by(-37.0);
    frames(4);
    let before = place_of(&app);
    let target = row(&app, 20).id;
    state
        .borrow_mut()
        .jump(&app, MessageId::from_ui(target).unwrap());
    frames(2);
    assert_eq!(app.get_flash_id(), target, "the message is highlighted");
    frames(60);
    assert!(app.get_jumped(), "Back to where you were is offered");
    let top = MessageId::from_ui(app.get_top_id()).and_then(|id| state.borrow().history.row_of(id));
    assert!(
        matches!(top, Some(15..=20)),
        "the jump lands just above the message: {top:?}"
    );
    app.invoke_back();
    frames(60);
    assert!(!app.get_jumped());
    let after = place_of(&app);
    assert_eq!(after.0, before.0, "back at the same message");
    assert!(
        (after.1 - before.1).abs() < 1.0,
        "at the same spot: {before:?} then {after:?}"
    );
}

#[test]
fn a_jump_lands_once_when_no_frame_comes_between() {
    // Timers run while the window draws nothing, as when it is covered.
    // The glide and the hold after it must not run past the message.
    let (app, state, frames) = long_chat(240);
    let target = MessageId::from_ui(row(&app, 120).id).unwrap();
    state.borrow_mut().jump(&app, target);
    frames(1);
    for _ in 0..90 {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(8));
    }
    frames(60);
    let top = MessageId::from_ui(app.get_top_id()).and_then(|id| state.borrow().history.row_of(id));
    assert!(matches!(top, Some(115..=120)), "just above it: {top:?}");
}

#[test]
fn a_filter_result_opens_in_the_chat() {
    let (app, _) = window(false);
    let all = app.get_messages().row_count();
    let (_, sample) = find(&app, |r| !r.system && r.body.split_whitespace().count() > 2);
    let word: String = sample.body.split_whitespace().next().unwrap().into();
    let filter = |app: &App| {
        app.invoke_show_search();
        app.set_find_only(true);
        app.set_query(word.as_str().into());
        app.invoke_refresh();
        assert!(app.get_history_filtered(), "the history shows results");
        assert!(app.get_messages().row_count() < all);
    };

    // A click on a result.
    filter(&app);
    let hit = row(&app, 0).id;
    app.invoke_action("context".into(), hit);
    assert!(
        !app.get_is_search() && app.get_query().is_empty(),
        "the filter clears"
    );
    assert!(!app.get_history_filtered());
    assert_eq!(app.get_messages().row_count(), all, "every message shows");
    assert_eq!(app.get_flash_id(), hit, "the message is highlighted");
    assert!(app.get_jumped(), "Back returns to where the reader was");

    // Enter in the filter box shows the newest result.
    filter(&app);
    let newest = row(&app, app.get_messages().row_count() - 1).id;
    app.invoke_history_key("context".into());
    assert!(!app.get_history_filtered());
    assert_eq!(app.get_flash_id(), newest);
}

#[test]
fn day_pills_and_unread_divider() {
    use backend::MIRA;
    use sup_engine::Update;
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(Default::default())));
    app.show().unwrap();
    let now = sup_protocol::now_ms();
    let day = 24 * 60 * 60 * 1000;
    let msgs: Vec<_> = [
        (1, now - 3 * day),
        (2, now - 3 * day + 1000),
        (3, now - day),
        (4, now - 10),
        (5, now),
    ]
    .into_iter()
    .map(|(i, ts)| {
        let mut m = stored(
            i,
            MIRA,
            &format!("r{i}"),
            false,
            "line",
            sup_core::Delivery::None,
            None,
        );
        m.ts = ts;
        m
    })
    .collect();
    // Open another chat so Mira's messages count as unread.
    app.invoke_open_chat(1);
    state.borrow_mut().apply(
        &app,
        Update::History {
            chat: MIRA.into(),
            messages: msgs,
            older: false,
        },
    );
    state.borrow_mut().apply(
        &app,
        Update::Chats(vec![sup_store::ChatRecord {
            jid: MIRA.into(),
            name: "Mira (mock)".into(),
            is_group: false,
            unread: 2,
            updated_at: now,
            ..Default::default()
        }]),
    );
    let mira = (0..app.get_chats().row_count())
        .map(|i| app.get_chats().row_data(i).unwrap())
        .find(|e| e.name == "Mira (mock)")
        .unwrap();
    app.invoke_open_chat(mira.id);
    let days: Vec<_> = (0..5).map(|i| row(&app, i).day.to_string()).collect();
    assert!(
        !days[0].is_empty() && days[1].is_empty(),
        "one pill per day: {days:?}"
    );
    assert_eq!(days[2], "Yesterday");
    assert_eq!(days[3], "Today");
    assert!(days[4].is_empty());
    assert_eq!(row(&app, 3).unread_mark, "2 unread messages");
    assert!(!row(&app, 3).grouped, "the divider starts a new run");
}

#[test]
fn read_receipts_wait_for_the_window() {
    use backend::MIRA;
    use sup_engine::{Request, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let reads = |log: &Rc<RefCell<Vec<Request>>>| {
        log.borrow()
            .iter()
            .filter(|r| matches!(r, Request::MarkRead(_)))
            .count()
    };
    app.set_window_active(false);
    let mut m = stored(
        1,
        MIRA,
        "r1",
        false,
        "while away",
        sup_core::Delivery::None,
        None,
    );
    m.ts = sup_protocol::now_ms();
    state.borrow_mut().apply(&app, Update::Message(m));
    assert_eq!(
        reads(&log),
        0,
        "no receipt while the window is in the background"
    );
    app.set_window_active(true);
    state.borrow_mut().window_focused(&app);
    assert_eq!(reads(&log), 1);
    state.borrow_mut().window_focused(&app);
    assert_eq!(reads(&log), 1, "only once");
}

fn hits(app: &App) -> Vec<SearchHit> {
    let model = app.get_search_hits();
    (0..model.row_count())
        .map(|i| model.row_data(i).unwrap())
        .collect()
}

/// A wide window, so the search panel sits beside the conversation.
fn wide() -> (App, Rc<RefCell<Inbox>>) {
    let (app, state) = window(false);
    app.window()
        .set_size(slint::LogicalSize::new(1200.0, 760.0));
    (app, state)
}

fn search_for(app: &App, query: &str) -> Vec<SearchHit> {
    app.set_search_query(query.into());
    app.invoke_search_changed();
    hits(app)
}

fn palette(app: &App) -> Vec<PaletteItem> {
    let model = app.get_palette_items();
    (0..model.row_count())
        .map(|i| model.row_data(i).unwrap())
        .collect()
}

fn palette_for(app: &App, query: &str) -> Vec<PaletteItem> {
    app.set_palette_query(query.into());
    app.invoke_palette_changed();
    palette(app)
}

#[test]
fn global_search_opens_results_and_returns() {
    let (app, _) = wide();
    with_two(&app, Key::Control, Key::Shift, "F");
    assert!(app.get_search_open(), "Ctrl+Shift+F opens the panel");
    assert_eq!(app.get_search_title(), "Search messages");
    assert!(app.get_search_note().contains("every chat"));
    key(&app, "coastal");
    assert_eq!(app.get_search_query(), "coastal", "the query has focus");
    let found = hits(&app);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].chat, "Lina Osman");
    assert_eq!(found[0].hit, "coastal");
    assert_eq!(found[0].pre, "Do you still have the ");
    assert_eq!(app.get_search_count(), "1 result");
    let before = app.get_person().name;
    key(&app, Key::Return);
    assert_eq!(app.get_person().name, "Lina Osman");
    let (_, target) = find(&app, |r| r.body.contains("coastal"));
    assert_eq!(app.get_flash_id(), target.id, "the message is highlighted");
    assert!(app.get_jumped(), "Back to where you were is offered");
    assert!(
        app.get_search_open(),
        "the panel stays open on a wide window"
    );

    with(&app, Key::Alt, Key::LeftArrow);
    assert_eq!(app.get_person().name, before, "Alt+Left returns");
    assert!(app.get_can_forward());
    assert_eq!(app.get_search_query(), "coastal", "the query stays");
    with(&app, Key::Alt, Key::RightArrow);
    assert_eq!(
        app.get_person().name,
        "Lina Osman",
        "Alt+Right goes forward"
    );

    // Close and reopen: query and results are still there.
    key(&app, Key::Escape);
    assert!(!app.get_search_open(), "Esc closes the panel");
    with_two(&app, Key::Control, Key::Shift, "F");
    assert_eq!(app.get_search_query(), "coastal");
    assert_eq!(hits(&app).len(), 1);
}

#[test]
fn search_filters_chips_and_arabic() {
    let (app, _) = wide();
    app.invoke_action("search-all".into(), -1);
    let photos = search_for(&app, "has:image");
    // Six in the first chats, and six in the photo walk demo.
    assert_eq!(photos.len(), 12, "every demo photo");
    assert!(app.get_search_kinds().row_data(0).unwrap().active);
    app.invoke_search_chip("has:image".into());
    assert_eq!(app.get_search_query(), "");
    assert!(hits(&app).is_empty());
    app.invoke_search_chip("has:document".into());
    assert_eq!(app.get_search_query(), "has:document");
    let docs = hits(&app);
    assert_eq!(docs.len(), 2, "the proofs and the photo walk's trail map");
    let proofs = docs.iter().find(|d| d.post == "Print proofs.pdf").unwrap();
    assert_eq!(proofs.chat, "Studio crew");

    let arabic = search_for(&app, "المنظر");
    assert_eq!(arabic.len(), 1);
    assert!(arabic[0].rtl);
    assert_eq!(arabic[0].hit, "المنظر");
    let mixed = search_for(&app, "cairo موعدنا");
    assert_eq!(mixed.len(), 1, "Arabic and English words together");
    assert_eq!(mixed[0].chat, "Youssef Ali");

    let scoped = search_for(&app, r#"in:"road trips" from:sara"#);
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].post, "We have to go back sometime.");
    let extra = app.get_search_extra();
    let labels: Vec<_> = (0..extra.row_count())
        .map(|i| extra.row_data(i).unwrap().label.to_string())
        .collect();
    assert_eq!(labels, ["Starred", "From sara", "In road trips"]);
    app.invoke_search_chip("from".into());
    assert_eq!(app.get_search_query(), r#"in:"road trips""#);

    assert_eq!(
        search_for(&app, "from:me").len(),
        28,
        "our own demo messages, five of them in the structured demo chats"
    );
    assert!(search_for(&app, "is:starred").is_empty());
    assert_eq!(app.get_search_status(), "No starred messages found.");
    // Star a message: the Starred filter finds it.
    let (_, row) = find(&app, |r| !r.body.is_empty() && !r.mine);
    app.invoke_action("star".into(), row.id);
    let starred = search_for(&app, "is:starred");
    assert_eq!(starred.len(), 1);
    assert_eq!(starred[0].chat, app.get_person().name);
    assert!(search_for(&app, "zebra").is_empty());
    assert_eq!(app.get_search_status(), "No messages found.");
    // A file name match shows the file name with a file mark.
    let files = search_for(&app, "file:proofs");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].kind, "file");
    assert_eq!(files[0].hit, "proofs");
    let plain = search_for(&app, "proofs");
    assert!(plain.len() > 1, "text mentions match too");
    assert!(plain.iter().any(|h| h.kind == "file" && h.pre == "Print "));
    assert!(plain.iter().any(|h| h.kind.is_empty()));
    assert_eq!(search_for(&app, "link:proofs").len(), 0);
}

#[test]
fn whole_chat_search_takes_over_the_filter() {
    let (app, _) = wide();
    let name = app.get_person().name.to_string();
    let plain = |w: &&str| w.chars().count() >= 3 && w.chars().all(char::is_alphanumeric);
    let (_, row) = find(&app, |r| {
        !r.mine && r.body.split_whitespace().any(|w| plain(&w))
    });
    let word = row.body.split_whitespace().find(plain).unwrap().to_string();
    app.invoke_show_search();
    app.set_find_only(true);
    app.set_query(word.as_str().into());
    app.invoke_refresh();
    assert!(app.get_history_filtered());
    // The button hands the words to the panel, scoped to this chat.
    app.invoke_action("search-whole-chat".into(), -1);
    assert!(app.get_search_open());
    assert_eq!(app.get_search_query(), word.as_str());
    assert!(!app.get_is_search(), "the in-chat filter clears");
    assert!(!app.get_history_filtered());
    let found = hits(&app);
    assert!(!found.is_empty());
    assert!(found.iter().all(|h| h.chat == name.as_str()), "{found:?}");
    let extra = app.get_search_extra();
    let labels: Vec<_> = (0..extra.row_count())
        .map(|i| extra.row_data(i).unwrap().label.to_string())
        .collect();
    assert_eq!(labels, ["Starred", format!("This chat: {name}").as_str()]);
    // Opening a result keeps the scope; removing the chip searches every chat.
    app.invoke_search_open_hit(0);
    assert_eq!(app.get_person().name, name.as_str());
    app.invoke_search_chip("scope".into());
    assert_eq!(app.get_search_extra().row_count(), 1);
    assert_eq!(app.get_search_query(), word.as_str());
}

#[test]
fn in_chat_filter_matches_words_like_the_archive() {
    let (app, _) = window(false);
    let plain = |w: &&str| w.chars().count() >= 3 && w.chars().all(char::is_alphanumeric);
    let (_, row) = find(&app, |r| {
        !r.mine && r.body.split_whitespace().filter(plain).count() >= 3
    });
    let words: Vec<&str> = row.body.split_whitespace().filter(plain).collect();
    // Two words in any order, not as one phrase.
    app.invoke_show_search();
    app.set_find_only(true);
    app.set_query(format!("{} {}", words[2], words[0]).into());
    app.invoke_refresh();
    assert!(app.get_history_filtered());
    let rows = app.get_messages();
    assert!(
        (0..rows.row_count()).any(|i| rows.row_data(i).unwrap().id == row.id),
        "words in any order match"
    );
}

#[test]
fn back_and_forward_across_chats() {
    let (app, _) = window(false);
    let name = |app: &App| app.get_person().name.to_string();
    let first = name(&app);
    app.invoke_open_chat(2);
    app.invoke_open_chat(3);
    assert!(app.get_can_back());
    assert!(!app.get_jumped(), "a chat switch is not a jump");
    with(&app, Key::Alt, Key::LeftArrow);
    assert_eq!(name(&app), "Youssef Ali");
    with(&app, Key::Alt, Key::LeftArrow);
    assert_eq!(name(&app), first);
    assert!(!app.get_can_back());
    with(&app, Key::Alt, Key::RightArrow);
    assert_eq!(name(&app), "Youssef Ali");
    app.invoke_open_chat(5);
    assert!(!app.get_can_forward(), "a new step clears forward");
    with(&app, Key::Alt, Key::UpArrow);
    assert_ne!(name(&app), "Omar Nabil", "Alt+Up opens the chat above");
}

#[test]
fn command_menu_finds_chats_and_commands() {
    let (app, _) = wide();
    with(&app, Key::Control, "k");
    assert_eq!(app.get_modal(), "palette");
    let start = palette(&app);
    assert_eq!(start[0].kind, "chat", "recent chats first");
    let lina = palette_for(&app, "lina");
    assert_eq!(lina[0].label, "Lina Osman");
    app.invoke_palette_run(0);
    assert_eq!(app.get_modal(), "");
    assert_eq!(app.get_person().name, "Lina Osman");

    with(&app, Key::Control, "k");
    let items = palette_for(&app, "sac");
    assert_eq!(items[0].label, "Search all chats");
    assert_eq!(items[0].hint, "Ctrl+Shift+F");
    app.invoke_palette_run(0);
    assert!(app.get_search_open());

    // Message actions need a message. Without one they show dimmed, and
    // only when the query names them.
    app.set_search_open(false);
    app.invoke_restore_focus();
    with(&app, Key::Control, "k");
    assert!(palette(&app).iter().all(|i| i.enabled));
    let named = palette_for(&app, "reply");
    let reply = named.iter().find(|i| i.label == "Reply").unwrap();
    assert!(!reply.enabled);
    assert_eq!(reply.detail, "Not available here");
    key(&app, Key::Escape);
    assert_eq!(app.get_modal(), "");

    key(&app, Key::Escape);
    assert!(app.get_history_focus());
    with(&app, Key::Control, "k");
    let items = palette_for(&app, "reply");
    assert_eq!(items[0].label, "Reply");
    assert!(items[0].enabled);
    let index = items.iter().position(|i| i.label == "Reply").unwrap();
    app.invoke_palette_run(index as i32);
    assert_eq!(app.get_context().kind, "reply");
}

#[test]
fn guide_lists_searches_and_rebinds() {
    let (app, state) = window(false);
    with(&app, Key::Control, "/");
    assert_eq!(app.get_modal(), "shortcuts");
    let rows = app.get_guide_rows();
    let first = rows.row_data(0).unwrap();
    assert!(first.header);
    assert_eq!(first.label, "General");
    app.set_guide_query("reply".into());
    app.invoke_guide_changed();
    let rows = app.get_guide_rows();
    assert_eq!(rows.row_data(1).unwrap().label, "Reply");
    assert_eq!(rows.row_data(1).unwrap().keys, "R");

    app.invoke_guide_capture("search-all".into());
    assert!(app.get_guide_capturing());
    app.invoke_guide_key("p".into(), false, false, false);
    assert!(app.get_guide_note().contains("Add Ctrl or Alt"));
    app.invoke_guide_key("k".into(), true, false, false);
    assert!(app.get_guide_note().contains("used by Find a chat"));
    assert!(app.get_guide_capturing());
    app.invoke_guide_key("k".into(), true, false, false);
    assert!(!app.get_guide_capturing());
    assert_eq!(state.borrow().keymap.keys("search-all"), "Ctrl+K");
    assert_eq!(state.borrow().keymap.keys("palette"), "");
    key(&app, Key::Escape);
    assert_eq!(app.get_modal(), "");
    with(&app, Key::Control, "k");
    assert!(app.get_search_open(), "Ctrl+K now searches all chats");

    // Single keys work for history actions.
    app.invoke_action("shortcuts".into(), -1);
    app.invoke_guide_capture("reply".into());
    app.invoke_guide_key("ق".into(), false, false, false);
    assert_eq!(state.borrow().keymap.keys("reply"), "ق");
    app.invoke_guide_reset();
    assert_eq!(state.borrow().keymap.keys("palette"), "Ctrl+K");
    assert_eq!(state.borrow().keymap.keys("reply"), "R");
}

#[test]
fn context_menu_shows_registry_shortcuts() {
    let (app, _) = window(false);
    let (_, target) = find(&app, |r| r.kind == "text" && r.mine);
    app.invoke_open_menu(target.id, 10.0, 10.0, false);
    let entries = app.get_menu_entries();
    let all: Vec<_> = (0..entries.row_count())
        .map(|i| {
            let e = entries.row_data(i).unwrap();
            (e.label.to_string(), e.hint.to_string())
        })
        .collect();
    assert!(all.contains(&("Edit".into(), "E".into())), "{all:?}");
    assert!(all.contains(&("Delete".into(), "Del".into())), "{all:?}");
    key(&app, Key::Escape);
    // A selection menu counts what it acts on.
    app.invoke_action("select".into(), target.id);
    app.invoke_open_menu(target.id, 10.0, 10.0, false);
    let entries = app.get_menu_entries();
    assert_eq!(entries.row_data(0).unwrap().label, "Copy text (1)");
}

#[test]
fn synced_whole_chat_search_asks_the_archive_and_marks_files() {
    use backend::MIRA;
    use sup_core::Delivery;
    use sup_engine::{Request, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    app.invoke_show_search();
    app.set_query("plan".into());
    app.invoke_refresh();
    app.invoke_action("search-whole-chat".into(), -1);
    let Some(Request::Search { filter, before, .. }) = log.borrow().last().cloned() else {
        panic!("no search request")
    };
    assert_eq!(filter.text, "plan");
    assert!(filter.chat.is_some(), "the archive searches one chat");
    assert_eq!(before, None);
    let name = app.get_person().name.to_string();
    let extra = app.get_search_extra();
    assert_eq!(
        extra.row_data(1).unwrap().label,
        format!("This chat: {name}").as_str()
    );

    let mut file = stored(7, MIRA, "r7", false, "", Delivery::None, None);
    file.media = Some(sup_core::MediaInfo {
        kind: sup_core::MediaKind::Document,
        file_name: "Q3 plan.pdf".into(),
        ..Default::default()
    });
    let link = stored(
        6,
        MIRA,
        "r6",
        false,
        "see https://example.com/plan",
        Delivery::None,
        None,
    );
    let text = stored(5, MIRA, "r5", false, "the plan", Delivery::None, None);
    apply(Update::Results {
        filter,
        before: None,
        messages: vec![file, link, text],
    });
    let found = hits(&app);
    let kinds: Vec<_> = found.iter().map(|h| h.kind.to_string()).collect();
    assert_eq!(kinds, ["file", "link", ""]);
    assert_eq!(found[0].pre, "Q3 ");
    assert_eq!(found[0].hit, "plan");
}

#[test]
fn synced_search_pages_through_the_engine_and_loads_back() {
    use backend::MIRA;
    use sup_core::Delivery;
    use sup_engine::{Request, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![stored(
            50,
            MIRA,
            "r50",
            false,
            "newest",
            Delivery::None,
            None,
        )],
        older: false,
    });
    app.invoke_action("search-all".into(), -1);
    search_for(&app, "from:mira plan");
    let Some(Request::Search {
        filter,
        before,
        limit,
    }) = log.borrow().last().cloned()
    else {
        panic!("no search request")
    };
    assert_eq!(filter.text, "plan");
    assert_eq!(filter.from.as_deref(), Some("mira"));
    assert_eq!((before, limit), (None, 40));
    assert_eq!(app.get_search_status(), "Searching…");

    let page: Vec<_> = (0..40)
        .map(|i| {
            stored(
                40 - i,
                MIRA,
                &format!("r{}", 40 - i),
                false,
                "the plan",
                Delivery::None,
                None,
            )
        })
        .collect();
    apply(Update::Results {
        filter: filter.clone(),
        before: None,
        messages: page,
    });
    assert_eq!(hits(&app).len(), 40);
    assert_eq!(app.get_search_count(), "40+ results");
    // A late page for an older query is dropped.
    apply(Update::Results {
        filter: sup_core::query::Query::parse("other").filter(0),
        before: None,
        messages: vec![stored(9, MIRA, "x", false, "other", Delivery::None, None)],
    });
    assert_eq!(hits(&app).len(), 40);

    app.invoke_search_load_more();
    assert_eq!(
        log.borrow().last(),
        Some(&Request::Search {
            filter: filter.clone(),
            before: Some(1),
            limit: 40
        })
    );

    // The hit is older than what is loaded: load back to it, then jump.
    app.invoke_search_open_hit(39);
    assert_eq!(
        log.borrow().last(),
        Some(&Request::LoadRange {
            chat: MIRA.into(),
            from: 1,
            before: Some(50),
        })
    );
    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![stored(
            1,
            MIRA,
            "r1",
            false,
            "the plan",
            Delivery::None,
            None,
        )],
        older: true,
    });
    let (_, target) = find(&app, |r| r.body == "the plan");
    assert_eq!(app.get_flash_id(), target.id);
    assert!(app.get_jumped());

    // Rebinding saves to the archive, and saved keys load at startup.
    app.invoke_action("shortcuts".into(), -1);
    app.invoke_guide_capture("details".into());
    app.invoke_guide_key("d".into(), true, true, false);
    assert!(log.borrow().contains(&Request::SaveState {
        key: "keys.details".into(),
        value: Some("Ctrl+Alt+D".into())
    }));
    apply(Update::State(vec![(
        "keys.palette".into(),
        "Ctrl+P".into(),
    )]));
    assert_eq!(state.borrow().keymap.keys("palette"), "Ctrl+P");
}

fn entries(app: &App) -> Vec<Entry> {
    let list = app.get_chats();
    (0..list.row_count())
        .map(|i| list.row_data(i).unwrap())
        .collect()
}

fn names(app: &App) -> Vec<String> {
    entries(app).iter().map(|e| e.name.to_string()).collect()
}

fn record(jid: &str, name: &str, updated_at: i64) -> sup_store::ChatRecord {
    sup_store::ChatRecord {
        jid: jid.into(),
        name: name.into(),
        is_group: sup_protocol::is_group(jid),
        updated_at,
        ..Default::default()
    }
}

/// Mock chats plus three synthetic ones, with a recorder for requests.
type RequestLog = Rc<RefCell<Vec<sup_engine::Request>>>;

fn synced_list() -> (App, Rc<RefCell<Inbox>>, RequestLog) {
    use backend::{GROUP, MIRA};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let mut archived = record("a@s.whatsapp.net", "Archived one", 50);
    archived.archived = true;
    let mut pinned = record("p@s.whatsapp.net", "Pinned one", 10);
    pinned.pinned_at = 99;
    let mut muted = record("m@s.whatsapp.net", "Muted one", 40);
    muted.muted_until = -1;
    muted.unread = 3;
    state.borrow_mut().apply(
        &app,
        sup_engine::Update::Chats(vec![
            pinned,
            archived,
            muted,
            record(MIRA, "Mira (mock)", 30),
            record(GROUP, "Mock group", 20),
        ]),
    );
    (app, state, log)
}

fn index_of(app: &App, name: &str) -> i32 {
    entries(app)
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} listed"))
        .id
}

#[test]
fn archived_chats_leave_the_list_and_pins_stay_on_top() {
    use sup_engine::Update;
    let (app, state, _) = synced_list();
    assert_eq!(
        names(&app),
        ["Pinned one", "Muted one", "Mira (mock)", "Mock group"],
        "archived chats leave the list; pinned first"
    );
    assert_eq!(app.get_archived_count(), 1);
    let list = entries(&app);
    assert!(list[0].pinned);
    assert!(
        list[1].muted && list[1].unread == 3,
        "muted keeps its count"
    );

    // A new message moves a chat up, but never above the pinned chat.
    state.borrow_mut().apply(
        &app,
        Update::Message(stored(
            9,
            backend::GROUP,
            "g9",
            false,
            "hello",
            sup_core::Delivery::None,
            None,
        )),
    );
    assert_eq!(names(&app)[..2], ["Pinned one", "Mock group"]);

    app.invoke_action("show-archived".into(), 0);
    assert_eq!(names(&app), ["Archived one"]);
    // A search covers archived chats too.
    app.invoke_action("side-main".into(), 0);
    app.set_filter_query("archived".into());
    app.invoke_refresh();
    assert_eq!(names(&app), ["Archived one"]);
    app.set_filter_query("".into());
    app.invoke_refresh();
    assert_eq!(names(&app).len(), 4);
}

#[test]
fn the_chat_menu_acts_on_one_chat_or_the_selection() {
    use sup_engine::Request;
    use sup_protocol::ChatChange;
    let (app, _state, log) = synced_list();
    let mira = index_of(&app, "Mira (mock)");
    let group = index_of(&app, "Mock group");
    let pinned = index_of(&app, "Pinned one");
    app.invoke_chat_click(mira, true, false);
    app.invoke_chat_click(group, true, false);
    assert_eq!(entries(&app).iter().filter(|e| e.selected).count(), 2);

    // Right-clicking another chat acts on that chat alone.
    app.invoke_chat_menu(pinned, 20.0, 200.0);
    assert_eq!(app.get_modal(), "menu");
    let labels: Vec<String> = (0..app.get_menu_entries().row_count())
        .map(|i| {
            app.get_menu_entries()
                .row_data(i)
                .unwrap()
                .label
                .to_string()
        })
        .collect();
    assert!(labels.contains(&"Unpin chat".to_string()), "{labels:?}");
    app.set_modal("".into());

    app.invoke_chat_menu(mira, 20.0, 200.0);
    let labels: Vec<String> = (0..app.get_menu_entries().row_count())
        .map(|i| {
            app.get_menu_entries()
                .row_data(i)
                .unwrap()
                .label
                .to_string()
        })
        .collect();
    assert_eq!(
        labels,
        [
            "Mark 2 chats as unread",
            "Pin 2 chats",
            "Mute 2 chats",
            "Add 2 chats to favorites",
            "Add 2 chats to a folder",
            "Open 2 chats in new tabs",
            "Archive 2 chats",
            "Delete 2 chats"
        ],
        "the labels say how many chats the action affects"
    );
    app.invoke_action("chat-archive".into(), -2);
    let last = log.borrow().last().cloned();
    assert_eq!(
        last,
        Some(Request::ChangeChats {
            chats: vec![backend::MIRA.into(), backend::GROUP.into()],
            change: ChatChange::Archive(true)
        })
    );
    assert_eq!(names(&app), ["Pinned one", "Muted one"]);
    assert_eq!(app.get_archived_count(), 3);
    assert!(
        entries(&app).iter().all(|e| !e.selected),
        "the selection clears"
    );

    // Pinning a fourth chat is refused, as in WhatsApp.
    let muted = index_of(&app, "Muted one");
    for _ in 0..2 {
        app.invoke_action("show-archived".into(), 0);
        let first = entries(&app).iter().find(|e| !e.pinned).unwrap().id;
        app.invoke_chat_menu(first, 0.0, 0.0);
        app.invoke_action("chat-pin".into(), -2);
        app.invoke_action("side-main".into(), 0);
    }
    app.invoke_chat_menu(muted, 0.0, 0.0);
    app.invoke_action("chat-pin".into(), -2);
    assert_eq!(app.get_notice(), "You can pin up to 3 chats");

    // Marking read uses the receipt path.
    let before = log.borrow().len();
    app.invoke_chat_menu(muted, 0.0, 0.0);
    app.invoke_action("chat-read".into(), -2);
    assert_eq!(
        log.borrow()[before..],
        [Request::MarkRead("m@s.whatsapp.net".into())]
    );
    assert_eq!(entries(&app)[index_of_pos(&app, "Muted one")].unread, 0);

    // Deleting asks first.
    app.invoke_chat_menu(muted, 0.0, 0.0);
    app.invoke_action("chat-delete".into(), -2);
    assert_eq!(app.get_modal(), "confirm");
    assert_eq!(app.get_confirm_title(), "Delete “Muted one”?");
    app.invoke_action("confirm".into(), 0);
    assert_eq!(app.get_modal(), "");
    assert!(!names(&app).contains(&"Muted one".to_string()));
    assert_eq!(
        log.borrow().last().cloned(),
        Some(Request::ChangeChats {
            chats: vec!["m@s.whatsapp.net".into()],
            change: ChatChange::Delete { until: None }
        })
    );
}

fn index_of_pos(app: &App, name: &str) -> usize {
    entries(app).iter().position(|e| e.name == name).unwrap()
}

#[test]
fn keyboard_moves_selects_and_opens_the_chat_menu() {
    let (app, _state, _) = synced_list();
    app.invoke_focus_chats();
    let focused = |app: &App| {
        entries(app)
            .iter()
            .find(|e| e.focused)
            .map(|e| e.name.to_string())
    };
    // Up from the top reaches the Archived row.
    for _ in 0..6 {
        key(&app, Key::UpArrow);
    }
    assert!(app.get_archived_focus());
    key(&app, Key::DownArrow);
    assert_eq!(focused(&app).as_deref(), Some("Pinned one"));
    with(&app, Key::Shift, Key::DownArrow);
    assert_eq!(entries(&app).iter().filter(|e| e.selected).count(), 2);
    key(&app, Key::Escape);
    assert_eq!(entries(&app).iter().filter(|e| e.selected).count(), 0);
    key(&app, " ");
    assert_eq!(entries(&app).iter().filter(|e| e.selected).count(), 1);
    with(&app, Key::Shift, Key::F10);
    assert_eq!(
        app.get_modal(),
        "menu",
        "Shift+F10 opens the focused chat's menu"
    );
    key(&app, Key::Escape);
    assert_eq!(app.get_modal(), "");
    // Enter on the Archived row opens the archived view; Esc returns.
    app.invoke_focus_chats();
    for _ in 0..6 {
        key(&app, Key::UpArrow);
    }
    key(&app, Key::Return);
    assert_eq!(app.get_side_view(), "archived");
    assert_eq!(names(&app), ["Archived one"]);
    app.invoke_dismiss();
    assert_eq!(app.get_side_view(), "");
}

#[test]
fn renamed_senders_update_rows_quotes_and_reactions() {
    use sup_engine::{Rename, Update};
    use sup_store::names::UNKNOWN;
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(Default::default())));
    app.show().unwrap();
    let lid = "100000000000001@lid";
    let carried = "100000000000002@lid";
    let mut from_lid = stored(
        1,
        backend::GROUP,
        "g1",
        false,
        "hi",
        sup_core::Delivery::None,
        None,
    );
    from_lid.sender = lid.into();
    from_lid.sender_name = UNKNOWN.into();
    from_lid.reactions = vec![sup_store::StoredReaction {
        sender: lid.into(),
        sender_name: UNKNOWN.into(),
        emoji: "👍".into(),
    }];
    let mut named = stored(
        2,
        backend::GROUP,
        "g2",
        false,
        "yo",
        sup_core::Delivery::None,
        None,
    );
    named.sender = carried.into();
    named.sender_name = "~ Carried".into();
    let mut reply = stored(
        3,
        backend::GROUP,
        "g3",
        true,
        "re",
        sup_core::Delivery::Read,
        Some("g1"),
    );
    reply.sender_name = "You".into();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    apply(Update::History {
        chat: backend::GROUP.into(),
        messages: vec![from_lid, named, reply],
        older: false,
    });
    app.invoke_open_chat(1);
    let sender_of = |remote: &str| {
        let thread = state.borrow().chats[1].clone();
        let c = thread.borrow();
        c.messages()
            .iter()
            .find(|m| m.remote_id.as_deref() == Some(remote))
            .unwrap()
            .clone()
    };
    assert_eq!(sender_of("g1").sender, UNKNOWN);
    apply(Update::Renamed(vec![
        Rename {
            jid: lid.into(),
            name: "+20 100 123 4567".into(),
            weak: true,
        },
        Rename {
            jid: carried.into(),
            name: "+20 100 765 4321".into(),
            weak: true,
        },
    ]));
    assert_eq!(sender_of("g1").sender, "+20 100 123 4567");
    assert_eq!(
        sender_of("g2").sender,
        "~ Carried",
        "a number never replaces a name the message carried"
    );
    apply(Update::Renamed(vec![Rename {
        jid: lid.into(),
        name: "Sam Mock".into(),
        weak: false,
    }]));
    let first = sender_of("g1");
    assert_eq!(first.sender, "Sam Mock");
    assert_eq!(first.reactions[0].sender, "Sam Mock");
    assert_eq!(sender_of("g3").quote.unwrap().sender, "Sam Mock");
    assert_eq!(row(&app, 0).sender, "Sam Mock", "the open chat redraws");
}

#[test]
fn starred_messages_open_in_their_chat_even_when_not_loaded() {
    use sup_engine::{Request, Update};
    let (app, state, log) = synced_list();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    let near = stored(
        20,
        backend::MIRA,
        "r20",
        false,
        "loaded",
        sup_core::Delivery::None,
        None,
    );
    apply(Update::History {
        chat: backend::MIRA.into(),
        messages: vec![near.clone()],
        older: false,
    });
    let mut far = stored(
        5,
        backend::MIRA,
        "r5",
        false,
        "far back",
        sup_core::Delivery::None,
        None,
    );
    far.starred = true;
    let mut close = near.clone();
    close.starred = true;
    app.invoke_action("show-starred".into(), 0);
    assert_eq!(log.borrow().last(), Some(&Request::Starred { limit: 500 }));
    apply(Update::Starred(vec![close, far.clone()]));
    assert_eq!(app.get_starred().row_count(), 2);
    let first = app.get_starred().row_data(0).unwrap();
    assert_eq!(first.name, "Mira (mock)");
    assert_eq!(first.preview, "loaded", "the name is on the first line");

    app.invoke_open_starred(0);
    assert_eq!(app.get_person().name, "Mira (mock)");
    assert!(app.get_flash_id() >= 0, "the loaded message flashes");

    app.invoke_open_starred(1);
    assert_eq!(
        log.borrow().last(),
        Some(&Request::LoadRange {
            chat: backend::MIRA.into(),
            from: 5,
            before: Some(20)
        })
    );
    app.set_flash_id(-1);
    apply(Update::History {
        chat: backend::MIRA.into(),
        messages: vec![far],
        older: true,
    });
    let flashed = app.get_flash_id();
    assert!(flashed >= 0, "the jump finishes when the page arrives");
    assert_eq!(row(&app, 0).body, "far back");
}

#[test]
fn chat_actions_run_from_the_command_menu_and_the_guide() {
    use sup_engine::Request;
    use sup_protocol::ChatChange;
    let (app, state, log) = synced_list();
    let mira = index_of(&app, "Mira (mock)");
    app.invoke_open_chat(mira);
    with(&app, Key::Control, "k");
    let items = palette_for(&app, "archive chat");
    let at = items
        .iter()
        .position(|i| i.label == "Archive chat")
        .expect("the open chat can be archived");
    assert!(items[at].enabled);
    app.invoke_palette_run(at as i32);
    assert!(log.borrow().contains(&Request::ChangeChats {
        chats: vec![backend::MIRA.into()],
        change: ChatChange::Archive(true),
    }));
    assert!(!names(&app).contains(&"Mira (mock)".to_string()));

    // Side views run from the command menu too, and back returns.
    with(&app, Key::Control, "k");
    let items = palette_for(&app, "archived chats");
    app.invoke_palette_run(
        items
            .iter()
            .position(|i| i.label == "Archived chats")
            .unwrap() as i32,
    );
    assert_eq!(app.get_side_view(), "archived");
    with(&app, Key::Control, "k");
    let items = palette_for(&app, "back to all");
    let back = items
        .iter()
        .position(|i| i.label == "Back to all chats")
        .unwrap();
    app.invoke_palette_run(back as i32);
    assert_eq!(app.get_side_view(), "");

    // A rebound chat action runs from its shortcut on the selected chats.
    let group = index_of(&app, "Mock group");
    app.invoke_chat_click(group, true, false);
    state.borrow_mut().keymap.set("chat-pin", "Ctrl+Alt+P");
    with_two(&app, Key::Control, Key::Alt, "p");
    assert!(log.borrow().contains(&Request::ChangeChats {
        chats: vec![backend::GROUP.into()],
        change: ChatChange::Pin(true),
    }));

    // The guide lists the chat actions under their own heading.
    with(&app, Key::Control, "/");
    app.set_guide_query("mute".into());
    app.invoke_guide_changed();
    let rows = app.get_guide_rows();
    let labels: Vec<String> = (0..rows.row_count())
        .map(|i| rows.row_data(i).unwrap().label.to_string())
        .collect();
    assert!(labels.contains(&"Chats".to_string()));
    assert!(labels.contains(&"Mute for 8 hours".to_string()));
}

fn pointer(app: &App, x: f32, y: f32, button: slint::platform::PointerEventButton, down: bool) {
    let position = slint::LogicalPosition::new(x, y);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    app.window().dispatch_event(if down {
        WindowEvent::PointerPressed { position, button }
    } else {
        WindowEvent::PointerReleased { position, button }
    });
}

/// Right-click points over the history until one opens a message menu.
fn right_click_a_message(app: &App, g: &Rc<gesture::Gestures>, xs: &[f32]) -> (f32, f32) {
    use slint::platform::PointerEventButton::Right;
    for y in (420..680).rev().step_by(6) {
        for &x in xs {
            let y = y as f32;
            g.press(gesture::Button::Right, x, y);
            pointer(app, x, y, Right, true);
            pointer(app, x, y, Right, false);
            if app.get_modal() == "menu" {
                return (x, y);
            }
        }
    }
    panic!("no message took the right-click");
}

#[test]
fn right_click_replaces_an_open_menu_at_once() {
    use slint::platform::PointerEventButton::Left;
    let (app, _, g) = sized_window();
    let first = right_click_a_message(&app, &g, &[400.0, 1040.0]);
    assert_eq!((app.get_menu_x(), app.get_menu_y()), first);
    // A right-click elsewhere closes this menu without being consumed, so
    // the message under it opens its own menu in the same click.
    let before = (app.get_menu_x(), app.get_menu_y());
    assert!(
        !g.press(gesture::Button::Right, 10.0, 10.0),
        "the press still reaches Slint"
    );
    assert!(app.get_modal().is_empty(), "the old menu closes first");
    let second = right_click_a_message(&app, &g, &[420.0, 1020.0]);
    assert_ne!(second, before);
    assert_eq!(app.get_modal(), "menu");
    // A left click outside still only dismisses.
    pointer(&app, 300.0, 700.0, Left, true);
    pointer(&app, 300.0, 700.0, Left, false);
    assert!(app.get_modal().is_empty());
}

/// A right-click on the empty space beside a bubble opens that message's
/// menu at the pointer.
#[test]
fn right_click_beside_a_bubble_opens_its_menu() {
    use gesture::Spot;
    let (app, _, g) = sized_window();
    // Beside your messages on the left, and beside incoming ones on the right.
    let xs = [700.0, 640.0, 1040.0, 1000.0];
    let (x, y, t) = find_spot(&g, &xs, |t| t.spot == Spot::Row && t.swipe);
    assert!(g.press(gesture::Button::Right, x, y), "the press is taken");
    g.release(gesture::Button::Right);
    wait(16);
    assert_eq!(app.get_modal(), "menu");
    assert_eq!((app.get_menu_x(), app.get_menu_y()), (x, y));
    app.invoke_action("select".into(), -2);
    assert_eq!(selected_ids(&app), [t.id], "the menu acts on that row");
}

#[test]
fn clicking_a_row_band_toggles_it_while_selecting() {
    use slint::platform::PointerEventButton::Left;
    let (app, _, _) = sized_window();
    let far = row(&app, 0).id;
    app.invoke_action("select".into(), far);
    assert_eq!(app.get_counts().total, 1);
    // The right margin is part of every row's band and outside any bubble.
    let (x, y) = (1100.0, 600.0);
    pointer(&app, x, y, Left, true);
    pointer(&app, x, y, Left, false);
    assert_eq!(app.get_counts().total, 2, "a click on the band selects");
    pointer(&app, x, y, Left, true);
    pointer(&app, x, y, Left, false);
    assert_eq!(app.get_counts().total, 1, "a second click deselects");
    app.invoke_action("clear".into(), 0);
    pointer(&app, x, y, Left, true);
    pointer(&app, x, y, Left, false);
    assert_eq!(
        app.get_counts().total,
        0,
        "outside selection a plain click selects nothing"
    );
}

#[test]
fn dragging_from_a_selected_row_unselects() {
    let (app, _) = window(false);
    let id = |i| row(&app, i).id;
    app.invoke_drag_over(id(1), true);
    app.invoke_drag_over(id(6), false);
    app.invoke_drag_end();
    assert_eq!(app.get_counts().total, 6);
    app.invoke_drag_over(id(3), true);
    app.invoke_drag_over(id(4), false);
    assert_eq!(app.get_counts().total, 4);
    assert!(!row(&app, 3).selected && !row(&app, 4).selected);
    app.invoke_drag_over(id(7), false);
    assert_eq!(app.get_counts().total, 2, "only rows 1 and 2 stay");
    app.invoke_drag_end();
    app.invoke_drag_over(id(5), true);
    app.invoke_drag_over(id(7), false);
    app.invoke_drag_end();
    assert_eq!(
        app.get_counts().total,
        5,
        "a drag from an unselected row adds again"
    );
}

fn pane(app: &App) -> Vec<String> {
    let rows = app.global::<EmojiPane>().get_rows();
    (0..rows.row_count())
        .flat_map(|r| {
            let cells = rows.row_data(r).unwrap().cells;
            (0..cells.row_count())
                .map(|c| cells.row_data(c).unwrap().emoji.to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Let Slint build the open overlay, so its `init` runs and takes focus.
fn settle(app: &App) {
    let position = slint::LogicalPosition::new(1.0, 1.0);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
}

fn search_emoji(app: &App, query: &str) -> Vec<String> {
    app.global::<EmojiPane>().set_query(query.into());
    app.global::<EmojiPane>().invoke_changed();
    pane(app)
}

#[test]
fn emoji_picker_searches_pages_and_remembers() {
    let (app, _) = window(false);
    let (index, target) = find(&app, |r| r.kind == "text" && !r.mine);
    app.invoke_open_menu(target.id, 100.0, 100.0, true);
    assert_eq!(
        app.get_menu_entries().row_count(),
        0,
        "the strip opens alone"
    );
    app.invoke_action("more-reactions".into(), -2);
    assert_eq!(app.get_modal(), "emoji");
    settle(&app);
    let p = app.global::<EmojiPane>();
    assert_eq!(p.get_tab(), 0, "Recent comes first");
    assert_eq!(pane(&app)[0], "👍");
    assert_eq!(p.get_count() as usize, pane(&app).len());

    assert!(search_emoji(&app, "heart").contains(&"❤️".to_string()));
    assert!(search_emoji(&app, "قلب").contains(&"❤️".to_string()));
    assert!(search_emoji(&app, "qxjvkwpq").is_empty());
    assert_eq!(p.get_count(), 0);
    search_emoji(&app, "");
    p.set_tab(9);
    p.invoke_changed();
    assert!(pane(&app).contains(&"🏁".to_string()), "the Flags tab");
    // Every row holds eight emoji except the last.
    let rows = p.get_rows();
    assert!((0..rows.row_count() - 1).all(|r| rows.row_data(r).unwrap().cells.row_count() == 8));

    // Typing goes to the search box. Arrows move and Enter picks.
    p.set_tab(0);
    p.invoke_changed();
    for ch in ["p", "a", "r", "t", "y"] {
        key(&app, ch);
    }
    assert_eq!(p.get_query(), "party");
    let found = pane(&app);
    assert!(found.contains(&"🎉".to_string()));
    key(&app, Key::RightArrow);
    assert_eq!(p.get_index(), 1);
    key(&app, Key::LeftArrow);
    key(&app, Key::Return);
    assert!(app.get_modal().is_empty());
    assert!(
        row(&app, index)
            .reactions
            .iter()
            .any(|c| c.mine && c.emoji == found[0].as_str())
    );

    // The pick leads Recent next time, and Esc clears a search first.
    settle(&app);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(200));
    settle(&app);
    app.invoke_action("emoji".into(), -1);
    assert_eq!(app.get_modal(), "emoji");
    settle(&app);
    assert_eq!(pane(&app)[0], found[0]);
    key(&app, "x");
    key(&app, Key::Escape);
    assert_eq!(app.get_modal(), "emoji", "Esc clears the search");
    assert_eq!(p.get_query(), "");
    key(&app, Key::Tab);
    assert_eq!(p.get_tab(), 1, "Tab moves to the next category");
    key(&app, Key::Return);
    assert!(
        app.get_draft().ends_with("😀"),
        "the composer gets the emoji"
    );
}

#[test]
fn about_shows_the_version_and_opens_from_the_command_menu() {
    let (app, _) = window(false);
    let info = app.global::<AboutInfo>();
    assert_eq!(info.get_version(), env!("CARGO_PKG_VERSION"));
    assert_eq!(info.get_flavor(), flavor());
    key(&app, Key::Escape);
    with(&app, Key::Control, "k");
    let items = palette_for(&app, "about");
    let at = items
        .iter()
        .position(|i| i.label == "About Sup")
        .expect("About in the command menu");
    app.invoke_palette_run(at as i32);
    assert_eq!(app.get_modal(), "about");
    assert!(notices_path().is_some(), "the repository has the notices");
    key(&app, Key::Escape);
    assert!(app.get_modal().is_empty());
}

#[test]
fn formatting_shortcuts_wrap_the_selection() {
    let (app, _) = window(false);
    key(&app, "meet at the lake");
    let select = |a: usize, b: usize| app.invoke_composer_select(a as i32, b as i32);
    select(12, 16);
    with(&app, Key::Control, "b");
    assert_eq!(app.get_draft(), "meet at the *lake*");
    assert_eq!(
        (app.get_composer_anchor(), app.get_composer_cursor()),
        (13, 17),
        "the word stays selected"
    );
    with(&app, Key::Control, "b");
    assert_eq!(
        app.get_draft(),
        "meet at the lake",
        "Ctrl+B again removes it"
    );
    select(0, 4);
    with(&app, Key::Control, "i");
    assert_eq!(app.get_draft(), "_meet_ at the lake");
    select(7, 9);
    with_two(&app, Key::Control, Key::Shift, "x");
    assert_eq!(app.get_draft(), "_meet_ ~at~ the lake");
    select(12, 15);
    with_two(&app, Key::Control, Key::Shift, "M");
    assert_eq!(app.get_draft(), "_meet_ ~at~ ```the``` lake");
    assert!(!app.get_details_open());
    // With nothing selected, Ctrl+I keeps opening chat details.
    select(3, 3);
    with(&app, Key::Control, "i");
    assert!(app.get_details_open());
    assert_eq!(app.get_draft(), "_meet_ ~at~ ```the``` lake");
    // Ctrl+B with nothing selected leaves an empty pair to type into.
    app.invoke_type_here();
    app.set_draft("".into());
    with(&app, Key::Control, "b");
    key(&app, "hi");
    assert_eq!(app.get_draft(), "*hi*");
    app.invoke_composer_edited();
    assert_eq!(
        app.get_composer_left(),
        100_000,
        "no hint far from the limit"
    );
    // Near WhatsApp's limit, a hint counts what is left.
    app.set_draft("a".repeat(65_530).into());
    app.invoke_composer_edited();
    assert_eq!(app.get_composer_left(), 6);
    app.set_draft("".into());
    with(&app, Key::Control, "b");
    key(&app, "hi");
    // Bubbles render the markers as styles.
    app.invoke_send();
    let (_, sent) = find(&app, |r| r.body == "*hi*");
    assert_eq!(
        slint::StyledText::from_markdown("**hi**").ok(),
        Some(sent.styled)
    );
}

#[test]
fn mentions_suggest_group_members_and_insert_a_name() {
    let (app, state) = window(false);
    // Private chats have no one to mention.
    key(&app, "@");
    assert_eq!(app.get_mentions().row_count(), 0);
    app.set_draft("".into());
    state.borrow_mut().open(&app, 1);
    app.invoke_type_here();
    key(&app, "Thanks @n");
    let names = |app: &App| -> Vec<String> {
        let m = app.get_mentions();
        (0..m.row_count())
            .map(|i| m.row_data(i).unwrap().name.to_string())
            .collect()
    };
    let found = names(&app);
    assert!(found.len() >= 2, "{found:?}");
    assert!(
        found
            .iter()
            .all(|n| n.split(' ').any(|w| w.to_lowercase().starts_with('n')))
    );
    key(&app, "a");
    let found = names(&app);
    assert!(found.contains(&"Nadia Karim".to_string()), "{found:?}");
    key(&app, Key::DownArrow);
    assert_eq!(app.get_mention_index(), 1 % found.len() as i32);
    key(&app, Key::UpArrow);
    key(&app, Key::Return);
    assert_eq!(
        app.get_draft(),
        format!("Thanks @{} ", found[0]),
        "Enter picks, not sends"
    );
    assert_eq!(app.get_mentions().row_count(), 0);
    assert_eq!(app.get_composer_cursor() as usize, app.get_draft().len());
    // A space ends the mention; Esc closes the list and keeps the text.
    key(&app, "and @");
    assert!(app.get_mentions().row_count() > 0);
    key(&app, Key::Escape);
    assert_eq!(app.get_mentions().row_count(), 0);
    assert!(app.get_draft().ends_with("and @"));
    assert!(!app.get_history_focus(), "Esc closed the list only");
    // Arabic names match Arabic letters, and an email is not a mention.
    app.set_draft("".into());
    key(&app, "mail me@home");
    assert_eq!(app.get_mentions().row_count(), 0);
}

#[test]
fn double_click_on_a_row_band_replies() {
    use gesture::Button::Left;
    let (app, _, g) = sized_window();
    let flush = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    // The right margin is part of every row's band and outside any bubble.
    let (x, y) = (1100.0, 600.0);
    assert!(!g.press(Left, x, y), "the first click reaches Slint");
    g.release(Left);
    assert!(
        !g.press(Left, x + 2.0, y + 1.0),
        "the second press reaches Slint too: on text it selects a word"
    );
    assert!(!g.release(Left));
    flush();
    assert_eq!(app.get_reply_request(), 1);
    assert_eq!(app.get_context().kind, "reply");
    let replied = app.get_context().text;
    app.invoke_action("cancel".into(), 0);
    assert_eq!(app.get_context().kind, "");

    // Two clicks far apart are two clicks.
    g.press(Left, x, y);
    g.release(Left);
    assert!(!g.press(Left, x, y - 200.0));
    g.release(Left);
    flush();
    assert_eq!(app.get_context().kind, "");

    // Outside the history, a double-click is Slint's, for word selection.
    g.press(Left, 100.0, 300.0);
    g.release(Left);
    assert!(!g.press(Left, 100.0, 300.0));
    g.release(Left);

    // While selecting, clicks toggle rows and never reply.
    let far = row(&app, 0).id;
    app.invoke_action("select".into(), far);
    g.press(Left, x, y);
    g.release(Left);
    assert!(!g.press(Left, x, y), "both clicks reach Slint");
    g.release(Left);
    flush();
    assert_eq!(app.get_context().kind, "");
    app.invoke_action("clear".into(), 0);

    // The same row replies again; the reply names its message. A click
    // elsewhere first, so these two do not count as a third.
    g.press(Left, 100.0, 300.0);
    g.release(Left);
    g.press(Left, x, y);
    g.release(Left);
    g.press(Left, x, y);
    g.release(Left);
    flush();
    assert_eq!(app.get_context().text, replied);
}

#[test]
fn settings_and_downloads_open_from_history_and_keep_the_draft() {
    let (app, _) = window(false);
    key(&app, "Cairo");
    key(&app, Key::Escape);
    assert!(app.get_history_focus());
    with(&app, Key::Control, ",");
    settle(&app);
    assert_eq!(app.get_modal(), "settings");
    for section in [7, 1, 2, 12, 3, 10, 6, 9, 0] {
        key(&app, Key::DownArrow);
        assert_eq!(app.get_settings_section(), section);
    }
    key(&app, Key::Escape);
    with(&app, Key::Control, "j");
    settle(&app);
    assert_eq!(app.get_modal(), "downloads");
    key(&app, Key::Escape);
    assert_eq!(app.get_modal(), "");
    assert_eq!(app.get_draft(), "Cairo");
}

#[test]
fn invalid_chat_indices_do_not_switch_or_lose_the_draft() {
    let (app, _) = window(false);
    let name = app.get_person().name;
    app.set_draft("keep this".into());
    for invalid in [-1, i32::MAX] {
        app.invoke_open_chat(invalid);
        assert_eq!(app.get_person().name, name);
        assert_eq!(app.get_draft(), "keep this");
    }
}

#[test]
fn chat_row_drag_previews_both_halves_and_escape_cancels() {
    use slint::platform::PointerEventButton::Left;
    let (app, _, g) = sized_window();
    let chat = app.get_chats().row_data(1).unwrap();
    let original = app.get_person().id;
    pointer(&app, 120., 291., Left, true);
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(520., 305.),
    });
    assert!(app.get_chat_split());
    assert!(g.escape());
    pointer(&app, 520., 305., Left, false);
    assert!(!app.get_split_open());
    assert_eq!(app.get_person().id, original);
    pointer(&app, 120., 291., Left, true);
    pointer(&app, 520., 305., Left, false);
    assert!(app.get_split_open() && app.get_split_left());
    assert_eq!(app.get_split_person().id, chat.id);
    app.invoke_drag_chat(chat.id, 940., 305., true);
    assert!(!app.get_split_left());
    assert_eq!(app.get_person().id, original);
}

#[test]
fn ctrl_alt_click_opens_a_chat_side_by_side() {
    use slint::platform::PointerEventButton::Left;
    let (app, _, _) = sized_window();
    let original = app.get_person().id;
    let chat = app.get_chats().row_data(1).unwrap();
    for k in [Key::Control, Key::Alt] {
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: k.into() });
    }
    pointer(&app, 120., 291., Left, true);
    pointer(&app, 120., 291., Left, false);
    for k in [Key::Alt, Key::Control] {
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: k.into() });
    }
    assert!(app.get_split_open());
    assert_eq!(app.get_split_person().id, chat.id);
    assert_eq!(app.get_person().id, original, "the open chat stays put");
    assert_eq!(app.get_tabs().row_count(), 1, "no new tab");
}

#[test]
fn the_second_pane_takes_right_and_triple_clicks() {
    use gesture::Button::{Left, Right};
    let wait = |ms| i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
    let (app, state, g) = sized_window();
    let original = app.get_person().id;
    let other = app.get_chats().row_data(1).unwrap().id;
    state
        .borrow_mut()
        .split_with(&app, 1, crate::tabs::Side::Right);
    let (x, y) = (1000.0, 500.0);
    assert!(app.invoke_split_target(x, y));
    assert!(!app.invoke_in_history(x, y));
    assert!(
        !app.invoke_split_target(x, 100.0),
        "the pane's header is out"
    );

    // A right-click makes the pane the working one, then asks the message
    // under the pointer for its menu.
    assert!(g.press(Right, x, y), "Slint must not see the press");
    assert!(g.release(Right));
    assert_eq!(app.get_person().id, other);
    assert_eq!(app.get_split_person().id, original);
    assert!(
        app.invoke_in_history(x, y),
        "the main history moved under it"
    );
    let before = app.get_point_menu_request();
    wait(80);
    assert_eq!(app.get_point_menu_request(), before + 1);
    assert_eq!((app.get_point_menu_x(), app.get_point_menu_y()), (x, y));
    app.invoke_dismiss();

    // A triple-click on the other pane: the first press switches, the
    // second asks for a reply, the third selects the message's text.
    let x = 300.0 + 120.0;
    assert!(app.invoke_split_target(x, y));
    let (replies, selects) = (app.get_reply_request(), app.get_select_request());
    assert!(g.press(Left, x, y));
    g.release(Left);
    assert_eq!(app.get_person().id, original);
    g.press(Left, x, y);
    g.release(Left);
    assert_eq!(app.get_reply_request(), replies + 1);
    assert!(g.press(Left, x, y), "the third press selects the text");
    g.release(Left);
    assert_eq!(app.get_select_request(), selects + 1);
}

#[test]
fn chat_row_drop_inserts_at_the_marker_and_click_still_opens() {
    use slint::platform::PointerEventButton::Left;
    let (app, _, _) = sized_window();
    let chat = app.get_chats().row_data(1).unwrap();
    pointer(&app, 120., 291., Left, true);
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(434., 18.),
    });
    assert_eq!(app.get_chat_slot(), 0);
    pointer(&app, 434., 18., Left, false);
    assert_eq!(app.get_tabs().row_count(), 2);
    assert_eq!(app.get_tab_active(), 0);
    assert_eq!(app.get_person().id, chat.id);
    let third = app.get_chats().row_data(2).unwrap();
    app.invoke_drag_chat(third.id, 820., 18., true);
    assert_eq!(app.get_tab_active(), 2);
    pointer(&app, 120., 291., Left, true);
    pointer(&app, 120., 291., Left, false);
    assert_eq!(app.get_person().id, chat.id);
    assert_eq!(app.get_tabs().row_count(), 3);
}

#[test]
fn search_mode_switches_one_field_between_names_and_messages() {
    let (app, _, _) = sized_window();
    app.invoke_search_mode(false);
    key(&app, "coastal");
    assert_eq!(
        app.get_chats().row_count(),
        0,
        "message bodies are not names"
    );
    app.invoke_search_mode(true);
    assert_eq!(app.get_search_query(), "coastal", "the word comes along");
    assert_eq!(hits(&app)[0].chat, "Lina Osman");
    app.set_search_query("Cairo".into());
    app.invoke_search_changed();
    assert!(hits(&app).iter().any(|h| h.chat == "Youssef Ali"));
    app.invoke_search_mode(false);
    assert_eq!(app.get_filter_query(), "Cairo", "and back again");
    with_two(&app, Key::Control, Key::Shift, "F");
    assert_eq!(app.get_search_query(), "Cairo");
    with(&app, Key::Control, "f");
    assert!(app.get_is_search());
}

fn clicks(g: &Rc<gesture::Gestures>, n: usize, x: f32, y: f32) {
    use gesture::Button::Left;
    for _ in 0..n {
        g.press(Left, x, y);
        g.release(Left);
    }
}

/// Paste the clipboard into the chat list filter and return it.
fn pasted(app: &App) -> String {
    app.set_filter_query("".into());
    app.invoke_search_mode(false);
    with(app, Key::Control, "v");
    app.get_filter_query().to_string()
}

/// Triple-click down the last incoming message until its text is found.
/// Returns the point on the text.
fn select_last_incoming(app: &App, g: &Rc<gesture::Gestures>) -> (f32, f32) {
    let flush = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    for y in (570..680).rev().step_by(5) {
        let (x, y) = (392., y as f32);
        clicks(g, 3, x, y);
        flush();
        with(app, Key::Control, "c");
        if !pasted(app).is_empty() {
            return (x, y);
        }
    }
    panic!("no message text found");
}

#[test]
fn triple_click_selects_the_whole_message_for_copy() {
    let (app, _, g) = sized_window();
    app.invoke_open_chat(2);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    select_last_incoming(&app, &g);
    assert_eq!(app.get_context().kind, "", "no reply starts");
    assert_eq!(app.get_filter_query(), sup_core::demo::MIXED);
}

#[test]
fn double_click_on_text_leaves_words_to_the_text_and_never_replies() {
    let (app, _, g) = sized_window();
    app.invoke_open_chat(2);
    let flush = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    flush();
    let (x, y) = select_last_incoming(&app, &g);
    // Start over, and wait out the last click so a new count starts.
    app.invoke_type_here();
    std::thread::sleep(Duration::from_millis(600));
    // A marker on the clipboard shows whether the next copy took anything.
    app.set_draft("marker".into());
    app.invoke_composer_select(0, 6);
    app.invoke_composer_clip("copy".into());
    app.set_draft("".into());
    clicks(&g, 2, x, y);
    flush();
    with(&app, Key::Control, "c");
    assert_eq!(
        pasted(&app),
        "marker",
        "two clicks do not select the message"
    );
    assert_eq!(
        app.get_context().kind,
        "",
        "a double-click on text never replies"
    );
    // Beside the bubble, a double-click replies.
    std::thread::sleep(Duration::from_millis(600));
    clicks(&g, 2, 1000., y);
    flush();
    assert_eq!(app.get_context().kind, "reply");
}

#[test]
fn right_click_on_text_opens_the_message_menu_and_keeps_the_selection() {
    use gesture::Button::Right;
    let (app, _, g) = sized_window();
    app.invoke_open_chat(2);
    let flush = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    flush();
    let (x, y) = select_last_incoming(&app, &g);
    let actions = |app: &App| {
        let m = app.get_menu_entries();
        (0..m.row_count())
            .map(|i| m.row_data(i).unwrap().action.to_string())
            .collect::<Vec<_>>()
    };

    // No selection: the plain message menu.
    app.invoke_type_here();
    assert!(g.press(Right, x, y), "the text never sees the press");
    g.release(Right);
    flush();
    assert_eq!(app.get_modal(), "menu");
    assert!(actions(&app).contains(&"copy".to_string()));
    assert!(!actions(&app).contains(&"copy-text".to_string()));
    app.invoke_dismiss();

    // With a selection, the menu offers it and leaves it in place.
    std::thread::sleep(Duration::from_millis(600));
    clicks(&g, 3, x, y);
    flush();
    g.press(Right, x, y);
    g.release(Right);
    flush();
    assert_eq!(app.get_modal(), "menu");
    let entries = actions(&app);
    let selection = entries.iter().position(|a| a == "copy-text");
    let whole = entries.iter().position(|a| a == "copy");
    assert!(selection.is_some() && whole.is_some() && selection < whole);
    assert!(app.get_menu_keeps_focus());
    app.invoke_action("copy-text".into(), -2);
    flush();
    assert_eq!(app.get_modal(), "");
    assert_eq!(pasted(&app), sup_core::demo::MIXED);
}

/// A left click on a message's text, seen by the gestures and by Slint.
fn click_text(app: &App, g: &Rc<gesture::Gestures>, x: f32, y: f32) {
    use slint::platform::PointerEventButton::Left;
    // Wait out the last click, so both start a new count.
    std::thread::sleep(Duration::from_millis(600));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(600));
    g.press(gesture::Button::Left, x, y);
    pointer(app, x, y, Left, true);
    g.release(gesture::Button::Left);
    pointer(app, x, y, Left, false);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
}

/// The selected part of the draft.
fn chosen(app: &App) -> String {
    let (a, b) = (app.get_composer_anchor(), app.get_composer_cursor());
    app.get_draft()[a.min(b) as usize..a.max(b) as usize].to_string()
}

#[test]
fn select_all_and_paste_reach_the_composer_after_a_click_on_message_text() {
    let (app, _, g) = sized_window();
    app.on_paste_image(|| false);
    app.invoke_open_chat(2);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    let (x, y) = select_last_incoming(&app, &g);
    app.set_filter_query("".into());
    app.invoke_type_here();
    key(&app, "مرحبا hello");
    with(&app, Key::Control, "a");
    with(&app, Key::Control, "c");

    click_text(&app, &g, x, y);
    assert!(!app.get_composer_focused(), "the text took the click");
    with(&app, Key::Control, "a");
    assert!(app.get_composer_focused());
    assert_eq!(chosen(&app), "مرحبا hello");

    click_text(&app, &g, x, y);
    with(&app, Key::Control, "v");
    assert!(app.get_composer_focused());
    assert_eq!(
        app.get_draft().matches("hello").count(),
        2,
        "the paste came in"
    );
}

#[test]
fn select_all_stays_in_message_text_that_has_a_selection() {
    let (app, _, g) = sized_window();
    app.invoke_open_chat(2);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    let (x, y) = select_last_incoming(&app, &g);
    app.set_filter_query("".into());
    app.invoke_type_here();
    key(&app, "a draft");
    // Slint counts its own clicks, so the second press selects a word.
    click_text(&app, &g, x, y);
    pointer(&app, x, y, slint::platform::PointerEventButton::Left, true);
    pointer(&app, x, y, slint::platform::PointerEventButton::Left, false);
    with(&app, Key::Control, "c");
    let word = pasted(&app);
    assert!(!word.is_empty() && word != sup_core::demo::MIXED, "{word}");
    app.set_filter_query("".into());
    click_text(&app, &g, x, y);
    pointer(&app, x, y, slint::platform::PointerEventButton::Left, true);
    pointer(&app, x, y, slint::platform::PointerEventButton::Left, false);
    with(&app, Key::Control, "a");
    assert!(!app.get_composer_focused());
    with(&app, Key::Control, "c");
    assert_eq!(pasted(&app), sup_core::demo::MIXED);
}

#[test]
fn keys_work_after_a_clicked_message_scrolls_away() {
    let (app, _) = window(true);
    app.window()
        .set_size(slint::LogicalSize::new(1120.0, 760.0));
    let flush = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    flush();
    let g = gesture::Gestures::new(&app);
    app.invoke_type_here();
    key(&app, "draft");
    let on_text = (420..680).rev().step_by(5).any(|y| {
        click_text(&app, &g, 392.0, y as f32);
        !app.get_composer_focused() && app.get_modal().is_empty()
    });
    assert!(on_text, "no message took the click");
    // The list drops rows that are far out of view, and the focus with them.
    app.invoke_scroll_by(-6000.0);
    for _ in 0..5 {
        flush();
    }
    with(&app, Key::Control, "a");
    assert_eq!(chosen(&app), "", "Slint drops the key");
    gesture::keep_app_focus(&app);
    with(&app, Key::Control, "a");
    assert_eq!(chosen(&app), "draft");
    // An open dialog keeps the focus it has.
    app.set_modal("about".into());
    gesture::keep_app_focus(&app);
    app.invoke_dismiss();
    assert!(app.get_composer_focused());
}

/// The top left corner of the first photo tile in the details panel. The
/// panel is 360 px wide on a 1120 px window; tiles sit 1 px past its edge
/// line and 16 px in, under the person, the tabs and the Select row.
fn first_tile(app: &App) -> (f32, f32) {
    (1120.0 - 360.0 + 17.0, app.get_details_list_top())
}

#[test]
fn ctrl_and_shift_clicks_pick_shared_tiles_and_esc_clears_them() {
    use slint::platform::PointerEventButton::Left;
    let (app, state, _) = sized_window();
    let wait = |ms| i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
    // The one-to-one demo chat with the most photos.
    let chat = {
        let s = state.borrow();
        (0..s.chats.len())
            .filter(|&i| !s.chats[i].borrow().is_group())
            .max_by_key(|&i| {
                let c = s.chats[i].borrow();
                c.messages().iter().filter(|m| m.photo().is_some()).count()
            })
            .expect("a demo chat")
    };
    app.invoke_open_chat(chat as i32);
    app.invoke_toggle_info();
    app.set_details_tab("media".into());
    wait(600);
    let media = app.get_details_media();
    assert!(media.row_count() >= 3, "three tiles to pick");
    let (left, top) = first_tile(&app);
    let cell = (359.0 - 32.0 - 8.0) / 3.0;
    let click = |k: usize| {
        let x = left + (k % 3) as f32 * (cell + 4.0) + cell / 2.0;
        let y = top + (k / 3) as f32 * (cell + 4.0) + cell / 2.0;
        pointer(&app, x, y, Left, true);
        pointer(&app, x, y, Left, false);
        wait(16);
    };
    let held = |modifier: Key, k: usize| {
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: modifier.into(),
        });
        click(k);
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: modifier.into(),
        });
    };
    let picked = || -> Vec<usize> {
        (0..media.row_count())
            .filter(|&i| media.row_data(i).is_some_and(|r| r.picked))
            .collect()
    };
    // Ctrl+click picks a tile instead of opening it.
    held(Key::Control, 0);
    assert_eq!(app.get_modal(), "", "the viewer stays closed");
    assert_eq!(picked(), [0]);
    assert_eq!(app.get_details_pick().count, 1);
    // Shift+click adds the range from the last pick.
    held(Key::Shift, 2);
    assert_eq!(picked(), [0, 1, 2]);
    assert_eq!(app.get_details_pick().title, "3 selected");
    assert!(app.get_details_pick().save_ok, "demo photos save");
    assert!(!app.get_details_pick().goto, "Show in chat takes one item");
    // While anything is picked, a plain click toggles.
    click(1);
    assert_eq!(picked(), [0, 2]);
    assert_eq!(app.get_modal(), "");
    // Esc clears the picks and keeps the panel open.
    key(&app, Key::Escape);
    assert!(picked().is_empty());
    assert_eq!(app.get_details_pick().count, 0);
    assert!(app.get_details_open());

    // Select mode: a plain click picks, and another tab starts over.
    app.invoke_action("details-pick-mode".into(), -1);
    assert!(app.get_details_picking());
    click(0);
    assert_eq!(picked(), [0]);
    assert!(app.get_details_pick().goto);
    app.set_details_tab("files".into());
    wait(16);
    assert!(!app.get_details_picking(), "picks belong to one tab");
    assert!(picked().is_empty());
}

#[test]
fn the_chat_button_on_a_media_tile_stays_under_the_pointer_and_jumps() {
    use slint::platform::PointerEventButton::Left;
    let (app, state, _) = sized_window();
    let wait = |ms| i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
    // A one-to-one chat with photos, so the panel has no group header.
    let chat = {
        let s = state.borrow();
        s.chats
            .iter()
            .position(|c| {
                let c = c.borrow();
                !c.is_group() && c.messages().iter().any(|m| m.photo().is_some())
            })
            .expect("a demo chat with photos")
    };
    app.invoke_open_chat(chat as i32);
    app.invoke_toggle_info();
    app.set_details_tab("media".into());
    wait(600);
    let media = app.get_details_media();
    assert!(media.row_count() > 0, "the panel lists the photos");
    let tile = media.row_data(0).unwrap();
    assert!(tile.msg >= 0, "a loaded message");
    let (left, top) = first_tile(&app);
    let cell = (359.0 - 32.0 - 8.0) / 3.0;
    let move_to = |x: f32, y: f32| {
        app.window().dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(x, y),
        });
        wait(16);
    };
    assert_eq!(app.get_flash_id(), -1);
    // Hover the tile, then slide onto its chat button in the top corner.
    move_to(left + cell / 2.0, top + cell / 2.0);
    let (bx, by) = (left + cell - 5.0 - 13.0, top + 5.0 + 13.0);
    for step in (0..=4).rev() {
        move_to(bx - step as f32 * 6.0, by + step as f32 * 6.0);
    }
    pointer(&app, bx, by, Left, true);
    pointer(&app, bx, by, Left, false);
    // Tiles with the same title are told apart by their message.
    let same: Vec<i32> = (0..media.row_count())
        .filter_map(|i| media.row_data(i))
        .filter(|r| r.title == tile.title)
        .map(|r| r.msg)
        .collect();
    assert!(
        same.contains(&app.get_flash_id()),
        "the message is shown in the chat, not opened in the viewer: flash {}",
        app.get_flash_id()
    );
}

#[test]
fn settings_can_turn_off_each_reply_gesture() {
    use gesture::{Button::Left, Spot};
    let (app, _, g) = sized_window();
    let flush = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    // Double-click off: two clicks beside a bubble reply no more.
    gesture::set_reply_gestures(true, false);
    let (x, y) = (1100.0, 600.0);
    g.press(Left, x, y);
    g.release(Left);
    g.press(Left, x + 2.0, y + 1.0);
    g.release(Left);
    flush();
    assert_eq!(app.get_reply_request(), 0);
    assert_eq!(app.get_context().kind, "");
    g.cancel();
    // Swipe off: a sideways drag never slides a message.
    gesture::set_reply_gestures(false, true);
    let (x, y, t) = find_spot(&g, &PADDING, |t| t.spot == Spot::Bubble);
    assert!(!t.swipe, "the swipe setting is off");
    let toward = if t.mine { -1.0 } else { 1.0 };
    g.press(Left, x, y);
    wait(1);
    glide(&g, (x, y), (toward * 120.0, 0.0));
    assert_eq!(app.get_swipe_id(), -1);
    g.release(Left);
    wait(1);
    assert_eq!(app.get_context().kind, "");
    gesture::set_reply_gestures(true, true);
}

#[test]
fn a_preview_loads_its_page_when_the_chat_opens_and_the_tray_drops_it() {
    use backend::{GROUP, MIRA};
    use sup_core::Delivery;
    use sup_engine::{Request, Update};
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    let asked = || {
        log.borrow()
            .iter()
            .filter(|r| **r == Request::LoadPage(GROUP.into()))
            .count()
    };
    let page: Vec<_> = (1..=5)
        .map(|i| {
            let text = format!("Group {i} · مجموعة");
            stored(
                i,
                GROUP,
                &format!("g{i}"),
                false,
                &text,
                Delivery::None,
                None,
            )
        })
        .collect();
    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![stored(10, MIRA, "m1", false, "Hi", Delivery::None, None)],
        older: false,
    });
    apply(Update::Previews(vec![page[4].clone()]));
    let group = 1;
    assert_eq!(state.borrow().chats[group].borrow().len(), 1);
    assert!(state.borrow().page_pending(group));
    assert_eq!(asked(), 0, "nothing loads before the chat opens");

    state.borrow_mut().open(&app, group);
    assert_eq!(asked(), 1);
    assert_eq!(
        app.get_messages().row_count(),
        1,
        "the preview shows at once"
    );
    state.borrow_mut().open(&app, 0);
    state.borrow_mut().open(&app, group);
    assert_eq!(asked(), 1, "asked once");
    apply(Update::History {
        chat: GROUP.into(),
        messages: page.clone(),
        older: false,
    });
    assert!(!state.borrow().page_pending(group));
    assert_eq!(app.get_messages().row_count(), 5);
    assert_eq!(row(&app, 4).body, "Group 5 · مجموعة");

    // In the tray, a chat out of sight keeps its newest message.
    state.borrow_mut().open(&app, 0);
    state.borrow_mut().release_memory();
    assert!(log.borrow().contains(&Request::ReleaseMemory));
    {
        let s = state.borrow();
        let chat = s.chats[group].borrow();
        assert_eq!(chat.len(), 1);
        assert_eq!(chat.last().unwrap().text, "Group 5 · مجموعة");
    }
    state.borrow_mut().open(&app, group);
    assert_eq!(asked(), 2, "the page loads again");
    apply(Update::History {
        chat: GROUP.into(),
        messages: page,
        older: false,
    });
    assert_eq!(app.get_messages().row_count(), 5);
}

/// Photos and cards settle their height after they arrive. A reader at the
/// newest message stays there; one who scrolled up is not moved.
#[test]
fn the_newest_message_stays_in_view_while_rows_grow() {
    use sup_engine::Update;
    let (app, state, frames) = long_chat(60);
    let bottom = || app.get_history_visible() - app.get_history_height();
    let grow = |i: i64| {
        let mut m = mira_page(i, i + 1).remove(0);
        m.text = "words ".repeat(400);
        m.edited = true;
        state.borrow_mut().apply(&app, Update::Changed(m));
        frames(8);
    };
    app.invoke_bottom();
    frames(8);
    assert!((app.get_history_y() - bottom()).abs() < 5.0, "at the end");
    grow(10_058);
    assert!(
        (app.get_history_y() - bottom()).abs() < 5.0,
        "still at the end: {} of {}",
        app.get_history_y(),
        bottom()
    );

    app.invoke_scroll_by(-900.0);
    frames(4);
    grow(10_059);
    assert!(
        app.get_history_y() > bottom() + 300.0,
        "the reader keeps their place: {} of {}",
        app.get_history_y(),
        bottom()
    );
}

/// Editing puts the caret after the last word, so typing goes on there.
#[test]
fn editing_starts_at_the_end_of_the_message() {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let _state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    app.show().unwrap();
    app.invoke_open_chat(0);
    app.set_draft("مرحبا hello".into());
    app.invoke_send();
    let last = app.get_messages().row_count() - 1;
    let id = app.get_messages().row_data(last).unwrap().id;
    app.invoke_action("edit".into(), id);
    assert_eq!(app.get_draft(), "مرحبا hello");
    for text in [" ", "x"] {
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
    }
    assert_eq!(app.get_draft(), "مرحبا hello x");
}
