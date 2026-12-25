//! The chat menu, command menu, search modes, home page, narrow chat list
//! and toasts, driven through the window with synthetic chats.

use super::*;
use slint::{
    Model, ModelRc,
    platform::{Key, WindowEvent},
};
use std::time::Duration;

fn demo() -> (App, Rc<RefCell<Inbox>>) {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::new(false));
    app.show().unwrap();
    size(&app, 1120.0);
    app.invoke_type_here();
    (app, state)
}

fn size(app: &App, width: f32) {
    app.window().set_size(slint::LogicalSize::new(width, 760.0));
    wait(400);
}

fn wait(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
}

fn press(app: &App, text: impl Into<slint::SharedString>) {
    let text = text.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn rows<T: Clone + 'static>(model: ModelRc<T>) -> Vec<T> {
    model.iter().collect()
}

fn find(app: &App, query: &str) -> Vec<PaletteItem> {
    app.set_palette_query(query.into());
    app.invoke_palette_changed();
    rows(app.get_palette_items())
}

fn run(app: &App, label: &str) {
    let at = rows(app.get_palette_items())
        .iter()
        .position(|i| i.label == label)
        .unwrap_or_else(|| panic!("no {label}"));
    app.invoke_palette_run(at as i32);
}

#[test]
fn the_chat_menu_has_groups_and_second_levels() {
    let (app, state) = demo();
    app.invoke_chat_menu(2, 20.0, 200.0);
    assert_eq!(app.get_menu_chat(), 2, "the row it acts on is marked");
    let menu = rows(app.get_menu_entries());
    assert_eq!(menu.iter().filter(|e| e.gap).count(), 3, "four groups");
    assert!(!menu[0].gap);
    let subs: Vec<_> = menu.iter().filter(|e| e.sub).collect();
    assert_eq!(subs.len(), 3, "mute, add to folder and open in");
    let last = menu.last().unwrap();
    assert_eq!(last.action, "chat-delete");

    app.invoke_menu_sub("menu-mute".into());
    let mute: Vec<_> = rows(app.get_menu_sub_entries())
        .iter()
        .map(|e| e.label.to_string())
        .collect();
    assert_eq!(
        mute,
        [
            "For 8 hours",
            "For 1 week",
            "Always",
            "Notification settings"
        ]
    );
    app.invoke_action("chat-mute-8h".into(), -2);
    assert!(
        state.borrow().chats[2]
            .borrow()
            .muted(sup_protocol::now_ms())
    );
    // A muted chat needs one step to unmute.
    app.invoke_chat_menu(2, 20.0, 200.0);
    let menu = rows(app.get_menu_entries());
    assert!(menu.iter().any(|e| e.action == "chat-unmute"));
    assert!(menu.iter().all(|e| e.action != "menu-mute"));
}

#[test]
fn select_chats_in_the_menu_starts_a_selection() {
    let (app, _) = demo();
    app.invoke_chat_menu(2, 20.0, 200.0);
    app.invoke_action("chat-select".into(), -2);
    let picked: Vec<_> = rows(app.get_chats())
        .iter()
        .filter(|c| c.selected)
        .map(|c| c.id)
        .collect();
    assert_eq!(picked, [2]);
    assert_eq!(app.get_bulk().count, 1);
}

#[test]
fn the_command_menu_has_sections_icons_and_ends_with_message_search() {
    let (app, _) = demo();
    app.invoke_action("palette".into(), -1);
    let start = rows(app.get_palette_items());
    assert_eq!(start[0].head, "Chats");
    assert_eq!(app.get_palette_heads(), 2);
    assert!(start.iter().all(|i| i.enabled));

    // Every command draws its own icon.
    for a in commands::ACTIONS.iter().filter(|a| a.runnable) {
        assert!(assets::has_icon(a.picture()), "{} has no icon", a.id);
    }

    let found = find(&app, "coastal");
    let last = found.last().unwrap();
    assert_eq!(last.label, "Search messages for “coastal”");
    run(&app, "Search messages for “coastal”");
    assert_eq!(app.get_modal(), "");
    assert!(app.get_search_open());
    assert_eq!(app.get_search_query(), "coastal");
    assert_eq!(app.get_search_hits().row_count(), 1);

    // With nothing else to run, message search comes first.
    app.invoke_action("palette".into(), -1);
    let found = find(&app, "reply");
    assert!(found[0].enabled);
    assert_eq!(found[0].head, "Messages");
}

#[test]
fn the_command_menu_opens_every_page_of_settings() {
    let (app, _) = demo();
    app.invoke_action("palette".into(), -1);
    let pages: Vec<_> = find(&app, "settings")
        .into_iter()
        .filter(|i| i.detail == "Settings")
        .map(|i| i.label.to_string())
        .collect();
    assert_eq!(pages.len(), 11, "{pages:?}");
    assert_eq!(pages[..3], ["Account", "General", "Appearance"]);
    find(&app, "storage");
    run(&app, "Storage");
    assert_eq!(app.get_modal(), "settings");
    assert_eq!(app.get_settings_section(), 3);
    app.invoke_dismiss();

    app.invoke_action("palette".into(), -1);
    find(&app, "settings");
    run(&app, "Settings");
    assert_eq!(app.get_modal(), "settings");
}

#[test]
fn privacy_mode_runs_from_the_command_menu() {
    let (app, _) = demo();
    let seen: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let log = seen.clone();
    app.global::<Prefs>()
        .on_set(move |k, v| log.borrow_mut().push((k.into(), v.into())));
    app.invoke_action("palette".into(), -1);
    find(&app, "privacy");
    run(&app, "Toggle privacy mode");
    wait(50);
    app.invoke_action("palette".into(), -1);
    find(&app, "lock");
    run(&app, "Lock Sup");
    wait(50);
    assert_eq!(
        *seen.borrow(),
        [
            ("privacy".to_string(), "on".to_string()),
            ("lock-now".to_string(), String::new())
        ]
    );
}

#[test]
fn the_chat_picker_on_the_home_page_offers_every_chat() {
    let (app, state) = demo();
    let open = app.get_person().name;
    app.invoke_action("tab-new".into(), -1);
    assert!(find(&app, &open).iter().all(|i| i.label != open));
    app.invoke_dismiss();
    app.invoke_action("tab-close".into(), 0);
    assert!(app.get_home());
    app.invoke_action("tab-new".into(), -1);
    assert_eq!(find(&app, &open)[0].label, open);
    assert!(state.borrow().home());
}

#[test]
fn a_typed_query_in_the_other_mode_stays() {
    let (app, _) = demo();
    app.set_filter_query("lina".into());
    app.set_search_query("Cairo".into());
    app.invoke_search_carry(true);
    assert_eq!(app.get_search_query(), "Cairo");
    // Filters mean nothing to the names of chats.
    app.set_filter_query("".into());
    app.set_search_open(true);
    app.set_search_query("from:lina coastal".into());
    app.invoke_search_carry(false);
    assert_eq!(app.get_filter_query(), "");
}

#[test]
fn an_empty_search_says_what_to_do_next() {
    let (app, _) = demo();
    app.invoke_search_mode(true);
    app.set_search_query("zzzz".into());
    app.invoke_search_changed();
    assert_eq!(app.get_search_title(), "No messages found");
    assert!(!app.get_search_filtered());
    app.invoke_search_chip("is:starred".into());
    assert!(app.get_search_filtered());
    app.invoke_search_chip("clear".into());
    assert!(!app.get_search_filtered());
    assert_eq!(app.get_search_query(), "zzzz", "the words stay");
}

#[test]
fn home_lists_unread_chats_first() {
    let (app, _) = demo();
    app.invoke_action("tab-close".into(), 0);
    let stats = app.get_home_stats();
    let unread = rows(stats.unread);
    assert!(!unread.is_empty() && unread.len() <= 5);
    assert!(unread.iter().all(|e| e.unread > 0 || e.marked));
    let total: i32 = unread.iter().map(|e| e.unread).sum();
    assert!(stats.unread_note.contains(&total.to_string()));
    let first = &unread[0];
    app.invoke_open_chat(first.id);
    assert_eq!(app.get_person().name, first.name);
}

#[test]
fn a_narrow_window_opens_the_list_for_a_moment() {
    let (app, _) = demo();
    size(&app, 740.0);
    assert!(app.get_compact_list());
    let preference = app.get_compact_pref();
    app.set_peek(true);
    wait(400);
    assert!(!app.get_compact_list(), "names show");
    // Esc closes it and the preference stays.
    app.invoke_dismiss();
    wait(400);
    assert!(app.get_compact_list());
    assert_eq!(app.get_compact_pref(), preference);
    // So does opening another chat.
    app.set_peek(true);
    wait(400);
    app.invoke_open_chat(3);
    wait(400);
    assert!(!app.get_peek());
}

#[test]
fn problems_stay_longer_and_look_different() {
    let (app, state) = demo();
    state.borrow().notify(&app, "Could not save the file");
    state.borrow().notify(&app, "Copied");
    let shown = rows(app.get_toasts());
    assert!(shown[0].problem && !shown[1].problem);
    for (text, bad) in [
        ("Could not open the link", true),
        ("Sup is busy. Try again in a moment", true),
        ("Archived 1 chat", false),
        ("Starred on this PC", false),
    ] {
        assert_eq!(toast::is_problem(text), bad, "{text}");
    }
}

#[test]
fn reset_all_shortcuts_can_be_undone() {
    let (app, state) = demo();
    app.invoke_action("shortcuts".into(), -1);
    app.invoke_guide_capture("reply".into());
    app.invoke_guide_key("q".into(), false, false, false);
    assert_eq!(state.borrow().keymap.keys("reply"), "Q");
    app.invoke_guide_reset();
    assert_eq!(state.borrow().keymap.keys("reply"), "R");
    let toast = rows(app.get_toasts()).pop().unwrap();
    assert_eq!(toast.action, "Undo");
    app.invoke_toast_act(toast.id);
    assert_eq!(state.borrow().keymap.keys("reply"), "Q");
}

#[test]
fn the_guide_lists_the_search_filters() {
    let (app, _) = demo();
    app.invoke_action("shortcuts".into(), -1);
    app.set_guide_query("from:name".into());
    app.invoke_guide_changed();
    let guide = rows(app.get_guide_rows());
    assert_eq!(guide[0].label, "Search filters");
    assert!(guide[1].fixed);
}

#[test]
fn leaving_the_code_screen_stops_linking() {
    use sup_engine::{Status, Update};
    struct Quiet;
    impl backend::Backend for Quiet {
        fn request(&self, _: sup_engine::Request) -> bool {
            true
        }
    }
    let (app, state) = demo();
    state.borrow_mut().set_live(&app);
    state.borrow_mut().set_backend(Box::new(Quiet));
    let code = || Update::Status(Status::Pairing("2@synthetic".into()));
    state.borrow_mut().apply(&app, code());
    assert_eq!(app.get_onboarding(), "pairing");
    app.invoke_action("live-back".into(), 0);
    assert_eq!(app.get_onboarding(), "welcome");
    // A code that was on its way does not bring the screen back.
    state.borrow_mut().apply(&app, code());
    assert_eq!(app.get_onboarding(), "welcome");
    press(&app, Key::Escape);
    assert_eq!(app.get_onboarding(), "welcome");
}

#[test]
fn toasts_keep_their_time_while_the_command_menu_is_open() {
    let (app, state) = demo();
    let toasts = state.borrow().toasts.clone();
    app.invoke_action("palette".into(), -1);
    wait(400);
    assert!(toasts.toasts().paused());
    app.invoke_dismiss();
    wait(400);
    assert!(!toasts.toasts().paused());
}

#[test]
fn closed_overlays_fade_and_reopen_fresh() {
    let (app, _) = demo();
    // A pointer event stands in for a frame: it builds and drops elements.
    let frame = |ms: u64| {
        wait(ms);
        app.window().dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(1.0, 1.0),
        });
        app.get_layer()
    };
    app.invoke_action("palette".into(), -1);
    assert_eq!(frame(400), "palette");
    press(&app, Key::Escape);
    assert_eq!(app.get_modal(), "");
    frame(0);
    assert_eq!(frame(40), "palette", "still fading");
    // Keys go to the composer at once, not to the fading menu.
    press(&app, "h");
    assert_eq!(app.get_draft(), "h");

    // Opened again within the fade, it starts over and takes the keys.
    app.invoke_action("palette".into(), -1);
    for _ in 0..4 {
        frame(16);
    }
    press(&app, "a");
    assert_eq!(app.get_palette_query(), "a");
    assert_eq!(app.get_draft(), "h");

    press(&app, Key::Escape);
    frame(0);
    assert_eq!(frame(200), "", "gone after the fade");

    // Another overlay replaces a closing one at once.
    app.invoke_action("palette".into(), -1);
    frame(50);
    press(&app, Key::Escape);
    app.set_modal("about".into());
    assert_eq!(frame(0), "about");

    // Reduced motion closes at once.
    app.global::<Motion>().set_reduce(true);
    press(&app, Key::Escape);
    assert_eq!(frame(1), "");
}

#[test]
fn only_the_last_change_offers_undo_and_names_its_chat() {
    let (app, state) = demo();
    let mut s = state.borrow_mut();
    let name = s.chats[2].borrow().name.to_string();
    s.change_chats(&app, vec![1], sup_protocol::ChatChange::Pin(true));
    s.change_chats(&app, vec![2], sup_protocol::ChatChange::Archive(true));
    let shown = rows(app.get_toasts());
    let undo: Vec<_> = shown.iter().filter(|t| t.action == "Undo").collect();
    assert_eq!(undo.len(), 1, "the older notice lost its button");
    assert_eq!(undo[0].text, format!("Archived {name}").as_str());
    s.act(&app, "undo-chats", -1);
    assert!(!s.chats[2].borrow().archived);
    assert!(s.chats[1].borrow().pinned_at > 0, "the pin stays");
}

#[test]
fn a_click_picks_more_chats_while_some_are_selected() {
    let (app, state) = demo();
    let open = state.borrow().current;
    app.invoke_chat_click(2, true, false);
    app.invoke_chat_click(3, false, false);
    assert_eq!(app.get_bulk().count, 2);
    assert_eq!(state.borrow().current, open, "no chat opened");
    app.invoke_chat_click(3, false, false);
    app.invoke_chat_click(2, false, false);
    assert_eq!(app.get_bulk().count, 0);
    app.invoke_chat_click(3, false, false);
    assert_eq!(state.borrow().current, 3, "then a click opens again");
}

#[test]
fn the_archived_row_has_a_menu_that_marks_all_read() {
    let (app, state) = demo();
    state
        .borrow_mut()
        .change_chats(&app, vec![2], sup_protocol::ChatChange::Archive(true));
    state
        .borrow_mut()
        .change_chats(&app, vec![2], sup_protocol::ChatChange::Read(false));
    app.invoke_archived_menu(40.0, 120.0);
    assert_eq!(app.get_modal(), "menu");
    let labels: Vec<_> = rows(app.get_menu_entries())
        .into_iter()
        .map(|e| e.label.to_string())
        .collect();
    assert_eq!(labels, ["Open archived chats", "Mark all as read"]);
    app.invoke_action("archived-read".into(), -2);
    assert_eq!(app.get_archived_unread(), 0);
}

#[test]
fn settings_pages_answer_to_what_is_on_them() {
    let (app, _state) = demo();
    app.invoke_action("palette".into(), -1);
    for (query, page) in [
        ("wallpaper", "Appearance"),
        ("passcode", "Privacy"),
        ("disk", "Storage"),
    ] {
        assert!(
            find(&app, query).iter().any(|i| i.label == page),
            "{query} finds {page}"
        );
    }
}

#[test]
fn a_closed_tab_leaves_the_others_in_place() {
    let (app, state) = demo();
    for chat in [1, 2, 3] {
        state.borrow_mut().open_in_tab(&app, chat);
    }
    let before = app.get_tabs();
    let ids: Vec<i32> = before.iter().map(|t| t.id).collect();
    state.borrow_mut().close_tab(&app, 1);
    assert!(app.get_tabs() == before, "the same strip, changed in place");
    let left: Vec<i32> = app.get_tabs().iter().map(|t| t.id).collect();
    let mut want = ids.clone();
    want.remove(1);
    assert_eq!(left, want);
}

#[test]
fn esc_closes_the_details_panel_from_inside_it() {
    let (app, _state) = demo();
    app.invoke_toggle_info();
    wait(400);
    assert!(app.get_info());
    // Tab moves into the panel, wherever its first control is.
    for _ in 0..3 {
        press(&app, Key::Tab);
    }
    press(&app, Key::Escape);
    press(&app, Key::Escape);
    wait(400);
    assert!(!app.get_info(), "Esc reaches the window");
}

#[test]
fn chat_rows_slide_when_one_moves_up() {
    let (app, state) = demo();
    app.global::<Motion>().set_reduce(false);
    let order = |app: &App| {
        rows(app.get_chats())
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>()
    };
    let before = order(&app);
    let last = before[3] as usize;
    state
        .borrow_mut()
        .change_chats(&app, vec![last], sup_protocol::ChatChange::Pin(true));
    let chats = rows(app.get_chats());
    assert_eq!(chats[0].id as usize, last);
    assert!(chats[0].fresh);
    assert_eq!(
        (chats[1].moved, chats[3].moved, chats[4].moved),
        (-1, -1, 0)
    );
    assert!(app.get_list_t() < 1.0, "the slide has begun");
    wait(300);
    assert_eq!(app.get_list_t(), 1.0);

    // Another chip shows another list, which does not slide.
    app.set_chip("unread".into());
    state.borrow().render(&app);
    assert!(
        rows(app.get_chats())
            .iter()
            .all(|c| c.moved == 0 && !c.fresh)
    );
}

#[test]
fn a_click_on_the_edge_of_the_list_keeps_its_width() {
    let (app, _) = demo();
    size(&app, 1280.0);
    wait(400);
    // Just inside the list, which is 350 wide in a window of 1280.
    let edge = 349.0;
    let send = |event| app.window().dispatch_event(event);
    let at = |x: f32| slint::LogicalPosition::new(x, 400.0);
    let button = slint::platform::PointerEventButton::Left;
    let press = |x: f32| {
        send(WindowEvent::PointerMoved { position: at(x) });
        send(WindowEvent::PointerPressed {
            position: at(x),
            button,
        });
    };
    let release = |x: f32| {
        send(WindowEvent::PointerReleased {
            position: at(x),
            button,
        })
    };
    press(edge);
    send(WindowEvent::PointerMoved {
        position: at(edge + 2.0),
    });
    release(edge + 2.0);
    assert_eq!(app.get_side_pref(), 0.0, "a click is not a drag");
    wait(800);
    press(edge);
    for x in [20.0, 40.0, 60.0] {
        send(WindowEvent::PointerMoved {
            position: at(edge + x),
        });
    }
    release(edge + 60.0);
    let width = app.get_side_pref();
    assert!((width - edge - 60.0).abs() < 2.0, "dragged to {width}");
}

#[test]
fn closing_the_slide_over_list_clears_selected_chats() {
    let (app, _) = demo();
    size(&app, 740.0);
    app.invoke_chat_click(1, true, false);
    app.invoke_chat_click(2, true, false);
    wait(400);
    assert!(app.get_peek(), "selecting opens the list with its toolbar");
    app.invoke_dismiss();
    wait(400);
    assert!(!app.get_peek());
    assert_eq!(app.get_bulk().count, 0);
}

#[test]
fn the_guide_starts_on_a_shortcut_that_can_change() {
    let (app, state) = demo();
    state.borrow_mut().open_guide(&app);
    let row = app
        .get_guide_rows()
        .row_data(app.get_guide_index() as usize)
        .unwrap();
    assert!(!row.fixed && !row.header);
}

#[test]
fn a_window_made_narrow_keeps_the_toolbar_of_selected_chats() {
    let (app, _) = demo();
    size(&app, 1280.0);
    app.invoke_chat_click(1, true, false);
    size(&app, 740.0);
    assert!(app.get_peek(), "the list stays open with its toolbar");
    assert_eq!(app.get_bulk().count, 1);
    size(&app, 1280.0);
    assert!(!app.get_peek());
    assert_eq!(app.get_bulk().count, 1);
}
