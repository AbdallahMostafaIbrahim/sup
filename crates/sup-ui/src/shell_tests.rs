//! Tabs, split view, chat windows, onboarding and the details panel,
//! driven through the window with synthetic chats.

use super::*;
use slint::{
    Model,
    platform::{Key, WindowEvent},
};
use sup_engine::{Request, Update};

type Log = Rc<RefCell<Vec<Request>>>;

struct Recorder(Log);

impl backend::Backend for Recorder {
    fn request(&self, r: Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

thread_local! {
    static READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The testing backend, once per thread.
fn init() {
    if !READY.with(|r| r.replace(true)) {
        i_slint_backend_testing::init_no_event_loop();
    }
}

fn demo() -> (App, Rc<RefCell<Inbox>>) {
    init();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::new(false));
    app.show().unwrap();
    app.invoke_type_here();
    (app, state)
}

fn synced() -> (App, Rc<RefCell<Inbox>>, Log) {
    init();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log: Log = Rc::new(RefCell::new(vec![]));
    state
        .borrow_mut()
        .set_backend(Box::new(Recorder(log.clone())));
    app.show().unwrap();
    (app, state, log)
}

fn press(app: &App, text: impl Into<slint::SharedString>) {
    let text = text.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn ctrl(app: &App, text: impl Into<slint::SharedString>) {
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    press(app, text);
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
}

/// Let timers and change handlers run.
fn settle() {
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
}

fn titles(app: &App) -> Vec<String> {
    let tabs = app.get_tabs();
    (0..tabs.row_count())
        .map(|i| tabs.row_data(i).unwrap().title.to_string())
        .collect()
}

fn message(id: i64, chat: &str, text: &str) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        id,
        chat: chat.into(),
        remote_id: format!("r{id}"),
        sender: chat.into(),
        sender_name: "Mira (mock)".into(),
        text: text.into(),
        ts: 1_765_000_000_000 + id,
        ..Default::default()
    }
}

#[test]
fn each_tab_keeps_its_draft_filter_and_selection() {
    let (app, state) = demo();
    let first = app.get_person().name;
    app.set_draft("draft in the first tab".into());
    app.invoke_chat_open_tab(2);
    assert_eq!(titles(&app).len(), 2);
    assert_eq!(app.get_tab_active(), 1);
    let second = app.get_person().name;
    assert_ne!(first, second);
    assert!(app.get_draft().is_empty());
    // Select a message and filter the second tab.
    let rows = app.get_messages();
    let id = rows.row_data(0).unwrap().id;
    app.invoke_action("select".into(), id);
    assert_eq!(app.get_counts().total, 1);
    app.set_query("a".into());
    app.set_is_search(true);
    app.invoke_refresh();
    // Back to the first tab: its draft returns, the filter does not follow.
    app.invoke_action("tab-select".into(), 0);
    assert_eq!(app.get_person().name, first);
    assert_eq!(app.get_draft(), "draft in the first tab");
    assert_eq!(app.get_query(), "");
    assert_eq!(app.get_counts().total, 0);
    // And forward again: filter and selection come back.
    app.invoke_action("tab-select".into(), 1);
    assert_eq!(app.get_person().name, second);
    assert_eq!(app.get_query(), "a");
    assert_eq!(app.get_counts().total, 1);
    // Opening a chat that has a tab moves to it.
    app.invoke_chat_open_tab(0);
    assert_eq!(app.get_tab_active(), 0);
    assert_eq!(titles(&app).len(), 2);
    // A plain click navigates inside the active tab.
    app.invoke_chat_click(3, false, false);
    assert_eq!(titles(&app)[0], app.get_person().name.to_string());
    assert_eq!(state.borrow().tabs().active().unwrap().chat, 3);
}

#[test]
fn tab_shortcuts_open_switch_and_close() {
    let (app, _) = demo();
    // Ctrl+T picks a chat for a new tab.
    ctrl(&app, "t");
    assert_eq!(app.get_modal(), "palette");
    assert_eq!(app.get_palette_hint(), "Open a chat in a new tab");
    let items = app.get_palette_items();
    assert!(
        (0..items.row_count()).all(|i| items.row_data(i).unwrap().kind == "chat"),
        "the picker lists chats only"
    );
    let pick = items.row_data(1).unwrap().label;
    press(&app, Key::DownArrow);
    press(&app, Key::Return);
    assert_eq!(app.get_modal(), "");
    assert_eq!(titles(&app).len(), 2);
    assert_eq!(app.get_person().name, pick);
    app.invoke_chat_open_tab(4);
    app.invoke_chat_open_tab(5);
    assert_eq!(titles(&app).len(), 4);
    assert_eq!(app.get_tab_active(), 3);
    ctrl(&app, Key::Tab);
    assert_eq!(app.get_tab_active(), 0, "Ctrl+Tab wraps");
    // Ctrl+Shift+Tab arrives as Backtab.
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    press(&app, Key::Backtab);
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    assert_eq!(app.get_tab_active(), 3);
    ctrl(&app, "2");
    assert_eq!(app.get_tab_active(), 1);
    ctrl(&app, "9");
    assert_eq!(app.get_tab_active(), 3, "Ctrl+9 is the last tab");
    let last = app.get_person().name;
    ctrl(&app, "w");
    assert_eq!(titles(&app).len(), 3);
    assert!(!titles(&app).contains(&last.to_string()));
    for _ in 0..3 {
        ctrl(&app, "w");
    }
    assert!(titles(&app).is_empty(), "the last tab closes too");
    assert!(app.get_home());
    assert_eq!(app.get_tab_active(), -1);
    // Nothing is left to close, and nothing breaks.
    ctrl(&app, "w");
    app.invoke_action("tab-close".into(), 0);
    ctrl(&app, "Tab");
    ctrl(&app, "9");
    assert!(app.get_home());
    assert_eq!(app.get_notice(), "");
}

/// Command+W closes the window once every tab is closed.
#[cfg(target_os = "macos")]
#[test]
fn command_w_closes_tabs_then_the_window() {
    let (app, _) = demo();
    let kinds: Rc<RefCell<Vec<String>>> = Rc::default();
    let log = kinds.clone();
    app.on_window_frame(move |kind, _, _| log.borrow_mut().push(kind.into()));
    ctrl(&app, "w");
    assert!(app.get_home());
    assert!(!kinds.borrow().contains(&"close".to_string()));
    ctrl(&app, "w");
    assert!(kinds.borrow().contains(&"close".to_string()), "{kinds:?}");
}

#[test]
fn tabs_reorder_and_merge_into_split_view() {
    let (app, state) = demo();
    for chat in [1, 2, 3] {
        app.invoke_chat_open_tab(chat);
    }
    let before = titles(&app);
    app.invoke_action("tab-move:0".into(), 3);
    let after = titles(&app);
    assert_eq!(after[0], before[3]);
    assert_eq!(
        app.get_tab_active(),
        0,
        "the active tab moved with the drag"
    );
    // Dragging a tab into the right half merges it as the second chat.
    app.invoke_action("tab-split".into(), 1);
    assert_eq!(titles(&app).len(), 3);
    assert!(app.get_split_open());
    assert!(!app.get_split_left());
    assert_eq!(app.get_split_person().name, before[0]);
    let tabs = app.get_tabs();
    assert!(tabs.row_data(0).unwrap().split);
    assert_eq!(state.borrow().split_chat(), Some(0));
}

#[test]
fn split_view_follows_the_engine_and_swaps_panes() {
    use backend::{GROUP, MIRA};
    let (app, state, _) = synced();
    let apply = |u: Update| state.borrow_mut().apply(&app, u);
    apply(Update::History {
        chat: MIRA.into(),
        messages: vec![message(1, MIRA, "Hi from Mira")],
        older: false,
    });
    apply(Update::History {
        chat: GROUP.into(),
        messages: vec![message(2, GROUP, "Group hello")],
        older: false,
    });
    assert_eq!(app.get_person().name, "Mira (mock)");
    state
        .borrow_mut()
        .split_with(&app, 1, crate::tabs::Side::Right);
    assert!(app.get_split_open());
    assert_eq!(app.get_split_person().name, "Mock group");
    assert_eq!(app.get_split_messages().row_count(), 1);
    // A message in the second chat reaches its pane, not the main one.
    apply(Update::Message(message(3, GROUP, "Arrives in the pane")));
    assert_eq!(app.get_split_messages().row_count(), 2);
    assert_eq!(app.get_messages().row_count(), 1);
    // And one in the working chat reaches the main history only.
    apply(Update::Message(message(
        4,
        MIRA,
        "Arrives in the main pane",
    )));
    assert_eq!(app.get_messages().row_count(), 2);
    assert_eq!(app.get_split_messages().row_count(), 2);
    // A click in the pane makes it the working pane; sides stay.
    app.invoke_action("split-focus".into(), 0);
    assert_eq!(app.get_person().name, "Mock group");
    assert_eq!(app.get_split_person().name, "Mira (mock)");
    assert!(app.get_split_left(), "Mira stays on the left");
    assert_eq!(app.get_messages().row_count(), 2);
    // Opening the other pane's chat from the list also works there.
    app.invoke_open_chat(0);
    assert_eq!(app.get_person().name, "Mira (mock)");
    assert!(app.get_split_open());
    app.invoke_action("split-close".into(), 0);
    assert!(!app.get_split_open());
    assert_eq!(app.get_person().name, "Mira (mock)");
}

#[test]
fn open_tabs_are_saved_and_restored() {
    use backend::{GROUP, MIRA};
    let (app, state, log) = synced();
    app.invoke_chat_open_tab(1);
    state
        .borrow_mut()
        .split_with(&app, 0, crate::tabs::Side::Left);
    let saved = log
        .borrow()
        .iter()
        .rev()
        .find_map(|r| match r {
            Request::SaveState { key, value } if key == "tabs.list" => value.clone(),
            _ => None,
        })
        .expect("tabs saved");
    // Mira's tab merged into the group's tab as its left pane.
    assert_eq!(saved, format!("{GROUP}\t<{MIRA}\n0"));
    // A new window restores them from the archive.
    let (app, state, _) = synced();
    state.borrow_mut().apply(
        &app,
        Update::State(vec![("tabs.list".into(), format!("{MIRA}\n{saved}"))]),
    );
    assert_eq!(titles(&app), ["Mira (mock)", "Mock group"]);
    assert_eq!(app.get_tab_active(), 0);
    let (app, state, _) = synced();
    state
        .borrow_mut()
        .apply(&app, Update::State(vec![("tabs.list".into(), saved)]));
    assert_eq!(titles(&app), ["Mock group"]);
    assert_eq!(app.get_person().name, "Mock group");
    assert!(app.get_split_open());
    assert!(app.get_split_left());
    // Unknown chats are skipped.
    let (app, state, _) = synced();
    state.borrow_mut().apply(
        &app,
        Update::State(vec![("tabs.list".into(), "gone@s.whatsapp.net\n0".into())]),
    );
    assert_eq!(titles(&app).len(), 1);
}

#[test]
fn chat_menu_offers_tabs_split_and_windows() {
    let (app, state) = demo();
    state.borrow_mut().open_chat_menu(&app, 2, 10.0, 10.0);
    let entries = app.get_menu_entries();
    let labels: Vec<String> = (0..entries.row_count())
        .map(|i| entries.row_data(i).unwrap().label.to_string())
        .collect();
    assert!(labels.contains(&"Open in".to_string()), "{labels:?}");
    app.invoke_menu_sub("menu-open".into());
    let entries = app.get_menu_sub_entries();
    let labels: Vec<String> = (0..entries.row_count())
        .map(|i| entries.row_data(i).unwrap().label.to_string())
        .collect();
    assert_eq!(labels, ["New tab", "Split view", "New window"]);
    app.invoke_action("chat-open-tab".into(), -2);
    assert_eq!(titles(&app).len(), 2);
    state.borrow_mut().open_chat_menu(&app, 4, 10.0, 10.0);
    app.invoke_action("chat-split".into(), -2);
    assert!(app.get_split_open());
    state.borrow_mut().open_chat_menu(&app, 5, 10.0, 10.0);
    app.invoke_action("chat-window".into(), -2);
    settle();
    assert_eq!(state.borrow().windows_for_test().len(), 1);
    // The window shows the chat and sends from its own composer.
    let window = state.borrow().windows_for_test()[0].clone_strong();
    let before = window.get_messages().row_count();
    window.set_draft("From the window — من النافذة".into());
    window.invoke_send();
    assert_eq!(window.get_messages().row_count(), before + 1);
    assert!(window.get_draft().is_empty());
    // Its emoji picker puts the pick at the cursor.
    window.set_draft("Hi there".into());
    window.invoke_select(2, 2);
    window.invoke_open_emoji();
    assert!(window.global::<crate::EmojiPane>().get_count() > 0);
    window.invoke_pick_emoji("🎉".into());
    assert_eq!(window.get_draft(), "Hi🎉 there");
    window.set_draft("".into());
    // Opening it again brings the same window forward.
    state.borrow_mut().open_window(&app, 5);
    settle();
    assert_eq!(state.borrow().windows_for_test().len(), 1);
}

#[test]
fn shared_views_update_when_the_open_chat_sends() {
    let (app, state) = demo();
    state.borrow_mut().open_window(&app, 0);
    settle();
    let window = state.borrow().windows_for_test()[0].clone_strong();
    let before = window.get_messages().row_count();
    app.set_draft("sent from the main window".into());
    app.invoke_send();
    assert_eq!(window.get_messages().row_count(), before + 1);
    let main_rows = app.get_messages().row_count();
    window.set_draft("and from the window — والنافذة".into());
    window.invoke_send();
    assert_eq!(app.get_messages().row_count(), main_rows + 1);
    assert_eq!(window.get_messages().row_count(), before + 2);
}

#[test]
fn a_reaction_shows_who_reacted_and_changes_nothing() {
    use crate::Reactors;
    let (app, _) = demo();
    app.invoke_open_chat(1);
    let messages = app.get_messages();
    let (index, row) = (0..messages.row_count())
        .map(|i| (i, messages.row_data(i).unwrap()))
        .find(|(_, m)| m.reactions.row_count() > 0)
        .expect("a message with reactions");
    let chips = |app: &App| -> Vec<(String, i32, bool)> {
        let r = app.get_messages().row_data(index).unwrap().reactions;
        (0..r.row_count())
            .map(|i| r.row_data(i).unwrap())
            .map(|c| (c.emoji.to_string(), c.count, c.mine))
            .collect()
    };
    let before = chips(&app);
    let emoji = before[0].0.clone();
    app.invoke_action(format!("reactions:{emoji}").into(), row.id);
    assert_eq!(app.get_modal(), "reactions");
    let view = app.global::<Reactors>();
    assert_eq!(view.get_people().row_count() as i32, before[0].1);
    assert!(view.get_people().iter().all(|p| p.emoji == emoji));
    assert_eq!(chips(&app), before, "looking changes no reaction");
    // The All tab lists everyone.
    view.invoke_act("tab".into(), 0);
    let all: i32 = before.iter().map(|c| c.1).sum();
    assert_eq!(view.get_people().row_count() as i32, all);
}

#[test]
fn member_filters_narrow_the_list_and_combine() {
    let (app, _) = demo();
    app.invoke_open_chat(4);
    app.invoke_toggle_info();
    settle();
    let names = |app: &App| -> Vec<String> {
        app.get_details_members()
            .iter()
            .map(|m| m.name.to_string())
            .collect()
    };
    let all = names(&app);
    let chips: Vec<_> = app.get_details_member_chips().iter().collect();
    assert!(!chips.is_empty());
    for chip in &chips {
        app.invoke_action(format!("details-members-filter:{}", chip.key).into(), -1);
        assert_eq!(names(&app).len() as i32, chip.count, "{}", chip.label);
        assert!(names(&app).iter().all(|n| all.contains(n)));
        app.invoke_action(format!("details-members-filter:{}", chip.key).into(), -1);
        assert_eq!(names(&app), all, "{} off again", chip.label);
    }
}

#[test]
fn details_show_members_and_toggle_chat_state() {
    let (app, _) = demo();
    app.invoke_open_chat(4);
    app.invoke_toggle_info();
    settle();
    assert!(app.get_details_open());
    assert!(app.get_details_group());
    assert!(app.get_details_member_count() > 0);
    let members = app.get_details_members().row_count();
    app.set_details_query("sara".into());
    app.invoke_details_search();
    let filtered = app.get_details_members();
    assert!(filtered.row_count() < members);
    assert!((0..filtered.row_count()).all(|i| {
        filtered
            .row_data(i)
            .unwrap()
            .name
            .to_lowercase()
            .contains("sara")
    }));
    assert!(!app.get_details_pinned());
    app.invoke_action("details-pin".into(), -1);
    assert!(app.get_details_pinned());
    app.invoke_action("details-mute".into(), -1);
    assert!(app.get_details_muted());
    app.invoke_action("details-mute".into(), -1);
    assert!(!app.get_details_muted());
    // Shared files come from the loaded messages.
    assert!(app.get_details_files().row_count() > 0);
}

#[test]
fn onboarding_waits_for_a_choice() {
    init();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::live_chats()));
    state.borrow_mut().set_live(&app);
    app.set_onboarding("welcome".into());
    app.show().unwrap();
    app.invoke_dismiss();
    assert_eq!(app.get_onboarding(), "welcome", "Esc does not skip it");
    state.borrow_mut().apply(
        &app,
        Update::Status(sup_engine::Status::Pairing("2@synthetic".into())),
    );
    assert_eq!(app.get_onboarding(), "pairing");
}

#[test]
fn guide_and_command_menu_draw_keycaps() {
    let (app, state) = demo();
    state.borrow_mut().open_guide(&app);
    let rows = app.get_guide_rows();
    let back = (0..rows.row_count())
        .map(|i| rows.row_data(i).unwrap())
        .find(|r| r.id == "back")
        .unwrap();
    let caps: Vec<(String, String)> = (0..back.caps.row_count())
        .map(|i| {
            let c = back.caps.row_data(i).unwrap();
            (c.kind.to_string(), c.text.to_string())
        })
        .collect();
    assert_eq!(
        caps,
        [("key".into(), "Alt".into()), ("arrow".into(), "".into())]
    );
    assert_eq!(app.get_palette_keys(), "Ctrl+K");
    assert_eq!(app.get_palette_caps().row_count(), 2);
}

#[test]
fn a_window_opened_during_lock_stays_hidden_and_keeps_unsent_text() {
    let (app, state, log) = synced();
    state.borrow_mut().open_window(&app, 0);
    // The window is created on the next turn. Lock in between.
    state.borrow_mut().set_locked(&app, true);
    settle();
    let window = state.borrow().windows_for_test()[0].clone_strong();
    assert!(window.get_locked());
    window.set_draft("keep this".into());
    window.invoke_send();
    assert_eq!(window.get_draft(), "keep this");
    assert!(
        !log.borrow()
            .iter()
            .any(|r| matches!(r, Request::Send { .. }))
    );
    state.borrow_mut().set_locked(&app, false);
    assert!(!window.get_locked());
    window.invoke_send();
    assert!(window.get_draft().is_empty());
    assert!(
        log.borrow()
            .iter()
            .any(|r| matches!(r, Request::Send { text, .. } if text == "keep this"))
    );
}

fn toast_rows(app: &App) -> Vec<ToastItem> {
    let rows = app.get_toasts();
    (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .collect()
}

#[test]
fn closing_the_last_tab_shows_home_and_a_chat_brings_a_tab_back() {
    let (app, state) = demo();
    app.set_draft("Half a thought — نصف فكرة".into());
    let first = app.get_person().name.to_string();
    app.invoke_action("tab-close".into(), 0);
    assert!(app.get_home());
    assert!(titles(&app).is_empty());
    // The demo counts the chats in memory.
    let stats = app.get_home_stats();
    assert_eq!(stats.tallies.row_count(), 3);
    assert_eq!(stats.hours.row_count(), 24);
    assert_eq!(stats.days.row_count(), 14);
    assert!(stats.top.row_count() > 0);
    assert!(!stats.headline.is_empty());
    // No chat is open: the list shows none as current, and chat actions
    // have nothing to act on.
    {
        let s = state.borrow();
        assert_eq!(s.open_chat(), None);
        assert_eq!(s.shown_jid(), "");
    }
    ctrl(&app, "i");
    assert!(!app.get_info(), "details need a chat");
    ctrl(&app, "f");
    assert!(!app.get_is_search());
    press(&app, Key::Escape);
    assert!(app.get_home());
    // A busy chat on the home page opens in a new tab.
    let top = stats.top.row_data(0).unwrap();
    app.invoke_open_chat(top.chat);
    assert!(!app.get_home());
    assert_eq!(titles(&app), [top.name.to_string()]);
    assert_eq!(app.get_person().name, top.name);
    // The first chat kept its draft.
    let at = state
        .borrow()
        .chats
        .iter()
        .position(|c| c.borrow().name == first);
    app.invoke_chat_open_tab(at.unwrap() as i32);
    assert_eq!(app.get_person().name.to_string(), first);
    assert_eq!(app.get_draft(), "Half a thought — نصف فكرة");
}

#[test]
fn the_home_page_asks_the_engine_and_keeps_unread_counts() {
    use backend::{GROUP, MIRA};
    let (app, state, log) = synced();
    app.invoke_open_chat(0);
    app.invoke_action("tab-close".into(), 0);
    assert!(app.get_home());
    let saved = log.borrow().iter().rev().find_map(|r| match r {
        Request::SaveState { key, value } if key == "tabs.list" => value.clone(),
        _ => None,
    });
    assert_eq!(saved.as_deref(), Some("0"), "no tabs is saved too");
    assert!(
        log.borrow()
            .iter()
            .any(|r| matches!(r, Request::Stats { .. }))
    );
    let mut report = sup_engine::StatsReport::default();
    report.archive.today = sup_store::Tally {
        sent: 3,
        received: 1200,
    };
    report.archive.top = vec![sup_store::TopChat {
        jid: GROUP.into(),
        name: "Mock group".into(),
        messages: 9,
        sent: 0,
    }];
    report.files = 4;
    report.file_bytes = 3 << 20;
    state
        .borrow_mut()
        .apply(&app, Update::Stats(Box::new(report)));
    let stats = app.get_home_stats();
    assert_eq!(
        stats.headline,
        "Today you sent 3 messages and received 1,200."
    );
    let top = stats.top.row_data(0).unwrap();
    assert_eq!((top.name.as_str(), top.chat), ("Mock group", 1));
    assert_eq!(stats.store.row_data(0).unwrap().note, "3.0 MB");
    // A message for the chat that was open counts as unread, and nothing
    // marks it read.
    log.borrow_mut().clear();
    state.borrow_mut().apply(
        &app,
        Update::Message(message(5, MIRA, "Are you there? هل أنت هنا؟")),
    );
    assert_eq!(state.borrow().chats[0].borrow().unread, 1);
    assert!(
        !log.borrow()
            .iter()
            .any(|r| matches!(r, Request::MarkRead(_)))
    );
    // A new window starts on the home page.
    let (app, state, _) = synced();
    state
        .borrow_mut()
        .apply(&app, Update::State(vec![("tabs.list".into(), "0".into())]));
    assert!(app.get_home());
    assert!(titles(&app).is_empty());
    // Opening a chat from the list gives it a tab.
    app.invoke_open_chat(1);
    assert!(!app.get_home());
    assert_eq!(titles(&app), ["Mock group"]);
}

#[test]
fn toasts_stack_dismiss_and_run_their_action() {
    let (app, state) = demo();
    for text in ["One", "Two", "Three", "Four — أربعة"] {
        state.borrow().notify(&app, text);
    }
    let showing: Vec<String> = toast_rows(&app)
        .iter()
        .filter(|t| !t.leaving)
        .map(|t| format!("{}:{}", t.text, t.depth))
        .collect();
    assert_eq!(showing, ["Two:2", "Three:1", "Four — أربعة:0"]);
    assert_eq!(app.get_notice(), "Four — أربعة");
    // Hovering pauses the stack; leaving resumes it.
    app.invoke_toast_hover(true);
    assert!(state.borrow().toasts.toasts().paused());
    app.invoke_toast_hover(false);
    assert!(!state.borrow().toasts.toasts().paused());
    // Esc outside the composer dismisses the newest.
    app.invoke_focus_history_quiet();
    press(&app, Key::Escape);
    assert_eq!(app.get_notice(), "Three");
    let three = toast_rows(&app)
        .into_iter()
        .find(|t| t.text == "Three")
        .unwrap();
    app.invoke_toast_dismiss(three.id);
    assert_eq!(app.get_notice(), "Two");
    // Undo runs from its toast and the toast leaves.
    state.borrow_mut().toasts.clear();
    {
        let mut s = state.borrow_mut();
        s.chat_click(&app, 1, true, false);
        s.bulk_act(&app, "chat-archive", 0.0, 0.0);
        assert!(s.chats[1].borrow().archived);
    }
    let undo = toast_rows(&app).pop().unwrap();
    assert_eq!(undo.action, "Undo");
    app.invoke_toast_act(undo.id);
    assert!(!state.borrow().chats[1].borrow().archived);
    assert!(app.get_notice().starts_with("Undone: archived "));
}

#[test]
fn a_tab_menu_closes_the_tab_or_the_others() {
    let (app, state) = demo();
    for chat in [1, 2, 3] {
        app.invoke_chat_open_tab(chat);
    }
    let labels = |app: &App| -> Vec<String> {
        app.get_menu_entries()
            .iter()
            .map(|e| e.label.to_string())
            .collect()
    };
    let before = titles(&app);
    app.invoke_action("tab-menu".into(), 1);
    assert_eq!(app.get_modal(), "menu");
    assert_eq!(
        labels(&app),
        [
            "Close tab",
            "Close other tabs",
            "Open in split view",
            "Open in new window"
        ]
    );
    app.invoke_action("tab-menu:split:1".into(), -2);
    assert_eq!(app.get_modal(), "", "the menu closes");
    assert!(app.get_split_open());
    assert_eq!(app.get_split_person().name, before[1]);
    app.invoke_action("split-close".into(), -1);
    let before = titles(&app);
    app.invoke_action("tab-menu:close:0".into(), -2);
    assert_eq!(titles(&app), before[1..]);
    app.invoke_action("tab-menu:others:0".into(), -2);
    assert_eq!(titles(&app), [before[1].clone()]);
    assert_eq!(app.get_person().name, before[1], "the kept tab shows");
    app.invoke_action("tab-menu".into(), 0);
    assert_eq!(labels(&app), ["Close tab", "Open in new window"]);
    assert_eq!(state.borrow().split_chat(), None);
}

#[test]
fn undo_reaches_the_last_change_once_no_typing_is_left() {
    let (app, state) = demo();
    let archive = || {
        let mut s = state.borrow_mut();
        s.chat_click(&app, 1, true, false);
        s.bulk_act(&app, "chat-archive", 0.0, 0.0);
    };
    let archived = || state.borrow().chats[1].borrow().archived;
    archive();
    assert!(archived());
    app.invoke_type_here();
    ctrl(&app, "z");
    assert!(!archived(), "from an empty composer");
    archive();
    app.invoke_focus_history_quiet();
    ctrl(&app, "z");
    assert!(!archived(), "from the messages");
    // Typing is undone first.
    archive();
    app.invoke_type_here();
    press(&app, "h");
    ctrl(&app, "z");
    assert!(app.get_draft().is_empty());
    assert!(archived(), "the archived chat stays");
}

#[test]
fn return_in_the_folder_search_picks_the_match() {
    let (app, state) = demo();
    state.borrow_mut().open_folder(&app, None, vec![]);
    settle();
    app.set_folder_name("Work".into());
    // From the name to the search, past the sync switch if it shows.
    while !app.get_folder_query().starts_with('a') {
        press(&app, Key::Tab);
        press(&app, "a");
        assert!(
            app.get_folder_name().len() < 9,
            "the search takes the focus"
        );
    }
    let first = app.get_folder_rows().row_data(0).unwrap();
    press(&app, Key::Return);
    assert_eq!(app.get_modal(), "folder", "it does not save yet");
    assert_eq!(app.get_folder_query(), "", "ready for the next name");
    assert_eq!(app.get_folder_picked(), 1);
    assert!(
        app.get_folder_rows()
            .iter()
            .any(|r| r.id == first.id && r.picked)
    );
    press(&app, Key::Return);
    assert_ne!(app.get_modal(), "folder", "with no search it saves");
}

#[test]
fn arrows_in_a_list_with_no_chats_do_nothing() {
    let (app, state) = demo();
    app.set_filter_query("no chat has this name".into());
    app.invoke_refresh();
    for key in ["down", "down", "up", "shift-down", "shift-up"] {
        state.borrow_mut().chat_key(&app, key);
    }
    assert_eq!(app.get_chats().row_count(), 0);
}

// Reads element opacity, which needs Slint's debug info. Release builds and
// tests share one build in CI, so it is not on by default.
#[test]
#[ignore = "run with SLINT_EMIT_DEBUG_INFO=1 at build time"]
fn every_tab_shows_from_the_start_and_after_the_bar_settles() {
    use i_slint_backend_testing::ElementHandle;
    let (app, _) = demo();
    let seen = |title: &str| {
        ElementHandle::find_by_accessible_label(&app, title)
            .filter(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab))
            .map(|e| e.computed_opacity())
            .collect::<Vec<_>>()
    };
    for _ in 0..30 {
        settle();
    }
    let first = titles(&app)[0].clone();
    assert_eq!(seen(&first), [1.0], "the first tab stays visible");
    app.invoke_chat_open_tab(3);
    for _ in 0..30 {
        settle();
    }
    for title in titles(&app) {
        assert_eq!(seen(&title), [1.0], "{title}");
    }
}

#[test]
fn a_chat_left_at_its_end_opens_at_its_end() {
    let (app, state) = demo();
    app.invoke_open_chat(4);
    settle();
    app.invoke_open_chat(0);
    settle();
    assert!(
        state.borrow().kept_position(4).is_none(),
        "the end is not a row to come back to"
    );
}

#[test]
fn ctrl_w_closes_the_tab_from_the_history_too() {
    let (app, _) = demo();
    app.invoke_chat_open_tab(3);
    settle();
    let before = titles(&app).len();
    app.invoke_focus_history();
    settle();
    ctrl(&app, "w");
    assert_eq!(titles(&app).len(), before - 1);
}

#[test]
fn typing_after_search_opens_again_replaces_the_old_words() {
    let (app, _) = demo();
    app.set_search_query("ridge".into());
    app.invoke_focus_search();
    settle();
    press(&app, "m");
    assert_eq!(app.get_search_query(), "m");
}

#[test]
fn a_blocked_chat_offers_to_unblock_and_sends_nothing() {
    let (app, state, log) = synced();
    state.borrow_mut().open_window(&app, 0);
    settle();
    let window = state.borrow().windows_for_test()[0].clone_strong();
    let jid = state.borrow().chat().jid.clone();
    let card = |chats: Vec<String>| {
        sup_engine::Update::Account(sup_engine::account::Card {
            blocked_chats: chats,
            ..Default::default()
        })
    };
    state.borrow_mut().apply(&app, card(vec![jid.clone()]));
    assert!(app.get_chat_blocked() && window.get_blocked());
    app.set_draft("hello".into());
    app.invoke_send();
    window.set_draft("hello".into());
    window.invoke_send();
    let sent = |log: &Log| {
        log.borrow()
            .iter()
            .any(|r| matches!(r, Request::Send { .. }))
    };
    assert!(!sent(&log));
    window.invoke_act("unblock-chat".into(), -1);
    assert!(log.borrow().iter().any(|r| *r
        == Request::Block {
            jid: jid.clone(),
            block: false
        }));
    state.borrow_mut().apply(&app, card(vec![]));
    assert!(!app.get_chat_blocked() && !window.get_blocked());
    app.invoke_send();
    assert!(sent(&log));
}

#[test]
fn a_clicked_message_in_a_chat_window_leaves_the_shortcuts_working() {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    let (app, state) = demo();
    app.invoke_open_chat(0);
    state.borrow_mut().open_window(&app, 2);
    settle();
    let window = state.borrow().windows_for_test()[0].clone_strong();
    window
        .window()
        .set_size(slint::LogicalSize::new(520.0, 720.0));
    settle();
    let send = |e| window.window().dispatch_event(e);
    let ctrl = |text: &str| {
        for text in [Key::Control.into(), slint::SharedString::from(text)] {
            send(WindowEvent::KeyPressed { text });
        }
        for text in [slint::SharedString::from(text), Key::Control.into()] {
            send(WindowEvent::KeyReleased { text });
        }
    };
    // Click over the messages until one takes the focus from the composer,
    // which shows as a letter that types nothing.
    let click = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        send(WindowEvent::PointerMoved { position });
        send(WindowEvent::PointerPressed { position, button });
        send(WindowEvent::PointerReleased { position, button });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(700));
        window.set_draft("".into());
        let text = slint::SharedString::from("x");
        send(WindowEvent::KeyPressed { text: text.clone() });
        send(WindowEvent::KeyReleased { text });
        window.get_draft().is_empty()
    };
    let hit = (80..640)
        .step_by(8)
        .any(|y| [60.0, 90.0, 400.0].iter().any(|&x| click(x, y as f32)));
    assert!(hit, "no message took the click");
    window.set_draft("draft".into());
    window.invoke_select(0, 0);
    ctrl("a");
    assert_eq!((window.get_anchor() - window.get_cursor()).abs(), 5);
    ctrl("c");
    ctrl("v");
    ctrl("v");
    assert_eq!(window.get_draft(), "draftdraft");
}

#[test]
fn a_click_in_a_chat_window_opens_the_main_window_at_the_message() {
    let (app, state) = demo();
    app.invoke_open_chat(0);
    state.borrow_mut().open_window(&app, 4);
    settle();
    let window = state.borrow().windows_for_test()[0].clone_strong();
    let id = window.get_messages().row_data(0).unwrap().id;
    // Selecting stays with the main window's toolbar.
    window.invoke_act("select".into(), id);
    assert_ne!(app.get_person().id, 4);
    window.invoke_act("show".into(), id);
    settle();
    assert_eq!(app.get_person().id, 4);
}
