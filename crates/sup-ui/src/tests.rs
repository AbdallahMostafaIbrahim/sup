use super::*;
use slint::{
    Model, SharedString,
    platform::{Key, WindowEvent},
};

fn window(stress: bool) -> (App, Rc<RefCell<Inbox>>) {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, stress);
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
    key(&app, Key::Home);
    assert_eq!(app.get_composer_cursor(), 0);
    for _ in 0..5 {
        key(&app, Key::RightArrow);
    }
    // Arrow keys move through the text in logical order, one character at
    // a time, across the change of direction.
    assert_eq!(app.get_composer_cursor() as usize, "abc م".len());
    with(&app, Key::Shift, Key::End);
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
    app.set_filter_query("cairo".into());
    app.invoke_refresh();
    assert_eq!(app.get_chats().row_count(), 1);
    app.set_filter_query("".into());
    app.invoke_refresh();
    app.invoke_open_chat(1);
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
    assert_eq!(labels, ["Reply", "Copy", "Forward", "Select"]);
    app.invoke_pick_emoji("👍".into());
    assert!(app.get_modal().is_empty());
    let chips = row(&app, index).reactions;
    assert_eq!(chips.row_count(), 1);
    assert!(chips.row_data(0).unwrap().mine);
    app.invoke_open_menu(target.id, 0.0, 0.0, true);
    assert_eq!(app.get_menu_reaction(), "👍");
    app.invoke_action("more-reactions".into(), -2);
    assert_eq!(app.get_modal(), "emoji");
    app.invoke_pick_emoji("🎉".into());
    let chips = row(&app, index).reactions;
    assert_eq!(chips.row_data(0).unwrap().emoji, "🎉");
    app.invoke_react(target.id, "🎉".into());
    assert_eq!(row(&app, index).reactions.row_count(), 0);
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
    app.invoke_action("avatar".into(), omar.id);
    assert_eq!(app.get_modal(), "viewer");
    assert_eq!(app.get_shown().sender, "Omar Nabil");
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
