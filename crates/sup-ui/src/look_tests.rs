//! Themes, layout, folders, favorites, bulk chat changes, Undo, the
//! sender filter and copying, driven through the window with synthetic
//! chats.

use super::*;
use slint::{
    Model,
    platform::{Key, WindowEvent},
};
use sup_engine::Request;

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

/// The newest showing toast offers Undo.
fn undo_offered(app: &App) -> bool {
    let rows = app.get_toasts();
    (0..rows.row_count())
        .rev()
        .filter_map(|i| rows.row_data(i))
        .find(|r| !r.leaving)
        .is_some_and(|r| r.action == "Undo")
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

fn ctrl(app: &App, text: &str) {
    let w = app.window();
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    w.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    w.dispatch_event(WindowEvent::KeyReleased { text: text.into() });
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
}

fn listed(app: &App) -> Vec<String> {
    let chats = app.get_chats();
    (0..chats.row_count())
        .map(|i| chats.row_data(i).unwrap().name.to_string())
        .collect()
}

fn saved(log: &Log) -> Vec<(String, Option<String>)> {
    log.borrow()
        .iter()
        .filter_map(|r| match r {
            Request::SaveState { key, value } => Some((key.clone(), value.clone())),
            _ => None,
        })
        .collect()
}

fn chip_keys(app: &App) -> Vec<String> {
    let chips = app.get_chips();
    (0..chips.row_count())
        .map(|i| chips.row_data(i).unwrap().key.to_string())
        .collect()
}

fn lists_update(
    lists: Vec<sup_store::ChatList>,
    favorites: Vec<String>,
    created: Option<&str>,
) -> sup_engine::Update {
    sup_engine::Update::Lists {
        lists,
        favorites,
        favorites_known: true,
        created: created.map(str::to_string),
    }
}

fn chat_list(id: &str, name: &str, chats: Vec<String>) -> sup_store::ChatList {
    sup_store::ChatList {
        id: id.into(),
        name: name.into(),
        color: 3,
        kind: sup_store::ListKind::Custom,
        chats,
    }
}

#[test]
fn lists_sync_with_the_phone_and_favorites_follow_it() {
    let (app, state, log) = synced();
    let mut s = state.borrow_mut();
    let (a, b) = (s.chat_tag(0), s.chat_tag(1));
    // A favorite kept on this PC that the phone lacks moves to a folder
    // the first time the phone's favorites arrive.
    s.open_chat_menu(&app, 0, 10.0, 10.0);
    s.act(&app, "chat-favorite", -2);
    log.borrow_mut().clear();
    s.apply(
        &app,
        lists_update(
            vec![chat_list("3", "عمل · Work", vec![b.clone()])],
            vec![b.clone()],
            None,
        ),
    );
    assert_eq!(
        chip_keys(&app),
        ["all", "unread", "favorites", "groups", "f1", "l3"]
    );
    let chips = app.get_chips();
    assert_eq!(chips.row_data(4).unwrap().label, "Favorites on this PC");
    assert_eq!(chips.row_data(5).unwrap().label, "عمل · Work");
    let b_name = s.chats[1].borrow().name.clone();
    s.chip_pick(&app, "favorites");
    assert_eq!(listed(&app), [b_name], "the phone's favorites win");
    s.chip_pick(&app, "f1");
    assert_eq!(listed(&app), ["Mira (mock)"]);
    s.chip_pick(&app, "all");
    let list = chips.row_data(5).unwrap();
    assert!(list.synced && list.custom);
    assert!(!chips.row_data(4).unwrap().synced, "a folder has no dot");

    // A new list goes to the engine and opens when the engine names it.
    s.open_folder(&app, None, vec![0]);
    app.set_folder_name("Clients".into());
    s.folder_save(&app);
    assert!(log.borrow().iter().any(|r| matches!(r,
        Request::SaveList { id: None, name, chats, .. } if name == "Clients" && *chats == [a.clone()])));
    s.apply(
        &app,
        lists_update(
            vec![
                chat_list("3", "عمل · Work", vec![b.clone()]),
                chat_list("4", "Clients", vec![a.clone()]),
            ],
            vec![b.clone()],
            Some("4"),
        ),
    );
    assert_eq!(app.get_chip(), "l4");

    // Favorites and list changes go to the phone; Undo sends them back.
    log.borrow_mut().clear();
    s.open_chat_menu(&app, 0, 10.0, 10.0);
    s.act(&app, "chat-favorite", -2);
    s.open_chat_menu(&app, 0, 10.0, 10.0);
    s.act(&app, "list-toggle:3", -2);
    {
        let sent = log.borrow();
        assert!(
            sent.iter().any(
                |r| matches!(r, Request::Favorite { on: true, chats } if *chats == [a.clone()])
            )
        );
        assert!(sent.iter().any(|r| matches!(r, Request::ListChats { id, on: true, chats } if id == "3" && *chats == [a.clone()])));
    }
    log.borrow_mut().clear();
    s.act(&app, "undo-chats", -1);
    assert!(
        log.borrow()
            .iter()
            .any(|r| matches!(r, Request::ListChats { id, on: false, .. } if id == "3"))
    );
    // Deleting a list asks the engine.
    s.chip_menu(&app, "l4", 10.0, 10.0);
    s.act(&app, "chip-delete", -2);
    assert!(
        log.borrow()
            .iter()
            .any(|r| matches!(r, Request::DeleteList(id) if id == "4"))
    );
    assert!(!chip_keys(&app).contains(&"l4".to_string()));
}

#[test]
fn folders_filter_the_list_and_stay_on_this_pc() {
    let (app, state, log) = synced();
    let mut s = state.borrow_mut();
    s.open_folder(&app, None, vec![1]);
    assert_eq!(app.get_modal(), "folder");
    assert_eq!(app.get_folder_picked(), 1);
    assert!(app.get_folder_sync(), "new folders sync when Sup is linked");
    app.set_folder_sync(false);
    app.set_folder_name("  Work  ".into());
    s.folder_save(&app);
    assert_eq!(app.get_modal(), "");
    assert_eq!(
        chip_keys(&app),
        ["all", "unread", "favorites", "groups", "f1"]
    );
    assert_eq!(app.get_chip(), "f1", "a new folder opens");
    assert_eq!(listed(&app), ["Mock group"]);
    // A second folder can't take the same name.
    s.open_folder(&app, None, vec![0]);
    app.set_folder_sync(false);
    app.set_folder_name("work".into());
    s.folder_save(&app);
    assert_eq!(
        app.get_folder_error(),
        "A folder or list with this name exists"
    );
    app.set_modal("".into());
    // Folders save as UI state and never reach WhatsApp.
    let keys: Vec<String> = saved(&log).into_iter().map(|(k, _)| k).collect();
    assert!(keys.contains(&crate::folders::LIST_KEY.to_string()));
    assert!(
        !log.borrow()
            .iter()
            .any(|r| matches!(r, Request::ChangeChats { .. }))
    );
    // Reordering moves the chip; deleting drops it and offers Undo.
    s.chip_dropped(&app, "f1", 1);
    assert_eq!(chip_keys(&app)[1], "f1");
    s.chip_menu(&app, "f1", 10.0, 10.0);
    s.act(&app, "chip-delete", -2);
    assert_eq!(chip_keys(&app), ["all", "unread", "favorites", "groups"]);
    assert_eq!(app.get_chip(), "all");
    assert!(undo_offered(&app));
    s.act(&app, "undo-chats", -1);
    assert_eq!(
        chip_keys(&app)[1],
        "f1",
        "Undo puts the folder back in place"
    );
}

#[test]
fn favorites_come_from_the_chat_menu_and_filter() {
    let (app, state, log) = synced();
    let mut s = state.borrow_mut();
    s.open_chat_menu(&app, 0, 10.0, 10.0);
    let entries = app.get_menu_entries();
    let labels: Vec<String> = (0..entries.row_count())
        .map(|i| entries.row_data(i).unwrap().label.to_string())
        .collect();
    assert!(labels.contains(&"Add to favorites".to_string()));
    assert!(labels.contains(&"Add to folder".to_string()));
    s.act(&app, "chat-favorite", -2);
    s.chip_pick(&app, "favorites");
    assert_eq!(listed(&app), ["Mira (mock)"]);
    assert!(
        !log.borrow()
            .iter()
            .any(|r| matches!(r, Request::ChangeChats { .. })),
        "favorites stay local"
    );
    // Ctrl+] steps to the next chip.
    s.chip_pick(&app, "all");
    drop(s);
    ctrl(&app, "]");
    assert_eq!(app.get_chip(), "unread");
}

#[test]
fn bulk_changes_apply_to_the_selection_and_undo() {
    let (app, state) = demo();
    let mut s = state.borrow_mut();
    s.chat_click(&app, 1, true, false);
    s.chat_click(&app, 2, true, false);
    assert_eq!(app.get_bulk().count, 2);
    s.bulk_act(&app, "chat-archive", 0.0, 0.0);
    assert!(s.chats[1].borrow().archived && s.chats[2].borrow().archived);
    assert_eq!(app.get_bulk().count, 0, "the selection clears");
    assert!(undo_offered(&app));
    assert_eq!(app.get_notice(), "Archived 2 chats");
    s.act(&app, "undo-chats", -1);
    assert!(!s.chats[1].borrow().archived && !s.chats[2].borrow().archived);
    assert_eq!(app.get_notice(), "Undone: archived 2 chats");
    // Mute opens a menu of durations for the selection.
    s.chat_click(&app, 3, true, false);
    s.bulk_act(&app, "bulk-mute", 100.0, 100.0);
    assert_eq!(app.get_modal(), "menu");
    s.act(&app, "chat-mute-always", -2);
    assert!(s.chats[3].borrow().muted(0));
}

#[test]
fn sender_filter_shows_one_person_and_clears() {
    let (app, state) = demo();
    let mut s = state.borrow_mut();
    let (jid, name, from) = {
        let c = s.chats[s.current].borrow();
        let m = c
            .messages()
            .iter()
            .find(|m| !m.mine && !m.is_system())
            .unwrap();
        let count = c
            .messages()
            .iter()
            .filter(|x| !x.mine && !x.is_system() && x.sender == m.sender)
            .count();
        (m.sender_jid.clone(), m.sender.clone(), count)
    };
    let all = app.get_messages().row_count();
    s.filter_sender(&app, &jid, &name);
    assert_eq!(app.get_messages().row_count(), from);
    assert!(from < all);
    assert_eq!(app.get_sender_count(), from as i32);
    assert!(!app.get_sender_filter().is_empty());
    s.clear_sender(&app);
    assert_eq!(app.get_messages().row_count(), all);
    assert_eq!(app.get_sender_filter(), "");
}

#[test]
fn text_size_keys_step_and_save() {
    let (app, state, log) = synced();
    let scale = || app.global::<Density>().get_scale();
    ctrl(&app, "=");
    assert!((scale() - 1.1).abs() < 1e-4);
    ctrl(&app, "-");
    ctrl(&app, "-");
    assert!((scale() - 0.9).abs() < 1e-4);
    ctrl(&app, "-");
    assert!((scale() - 0.9).abs() < 1e-4, "90% is the smallest");
    ctrl(&app, "0");
    assert!((scale() - 1.0).abs() < 1e-4);
    assert!(
        saved(&log)
            .iter()
            .any(|(k, v)| k == "appearance.scale" && v.as_deref() == Some("110"))
    );
    drop(state);
}

#[test]
fn light_theme_density_and_panes_apply_and_persist() {
    let (app, state, log) = synced();
    let mut s = state.borrow_mut();
    s.appearance_set(&app, "mode", "light");
    let t = app.global::<Theme>();
    assert!(t.get_light());
    assert_eq!(t.get_panel(), slint::Color::from_rgb_u8(255, 255, 255));
    assert_eq!(app.global::<Looks>().get_mode(), "light");
    s.appearance_set(&app, "accent", "2");
    assert_eq!(appearance::hex(t.get_mint()), "#6340d4");
    s.appearance_set(&app, "density", "2");
    assert_eq!(app.global::<Density>().get_level(), 2);
    s.layout_changed(&app, "side", 300.0);
    assert_eq!(app.get_side_pref(), 300.0);
    s.layout_changed(&app, "details", 9999.0);
    assert_eq!(app.get_details_pref(), appearance::DETAILS_MAX as f32);
    s.layout_changed(&app, "reset-side", 0.0);
    assert_eq!(app.get_side_pref(), 0.0);
    // A per-chat wallpaper follows the chat.
    s.appearance_set(&app, "per-chat", "on");
    s.appearance_set(&app, "wall", "gradient:dusk");
    assert_eq!(app.get_wall().kind, "gradient");
    let other = 1 - s.current;
    s.open(&app, other);
    assert_eq!(app.get_wall().kind, "doodle");
    let keys: Vec<String> = saved(&log).into_iter().map(|(k, _)| k).collect();
    for k in [
        "appearance.mode",
        "appearance.accent",
        "appearance.density",
        "appearance.details",
    ] {
        assert!(keys.contains(&k.to_string()), "{k}");
    }
    assert!(keys.iter().any(|k| k.starts_with("appearance.wall.")));
}

#[test]
fn theme_json_imports_from_a_file() {
    let (app, state, _log) = synced();
    let dir = std::env::temp_dir().join(format!("sup-theme-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.json");
    std::fs::write(
        &file,
        r##"{"name": "Paper", "base": "light", "accent": "rose", "colors": {"text": "#202020"}}"##,
    )
    .unwrap();
    let mut s = state.borrow_mut();
    s.import_theme(&app, &file);
    let t = app.global::<Theme>();
    assert!(t.get_light());
    assert_eq!(appearance::hex(t.get_text()), "#202020");
    assert_eq!(app.get_notice(), "Imported “Paper”");
    assert!(app.global::<Looks>().get_custom_colors());
    assert!(s.theme_json().contains("\"text\": \"#202020\""));
    std::fs::write(&file, "{\"base\": \"sepia\"}").unwrap();
    s.import_theme(&app, &file);
    assert_eq!(app.get_notice(), "Unknown base theme “sepia”");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn every_menu_icon_exists_and_differs_within_a_menu() {
    use crate::commands::{ACTIONS, Menu};
    for menu in [Menu::Message, Menu::Selection, Menu::Chat] {
        let icons: Vec<(&str, &str)> = ACTIONS
            .iter()
            .filter(|a| a.menu == menu)
            .map(|a| (a.id, a.icon))
            .collect();
        for (id, icon) in &icons {
            assert!(assets::has_icon(icon), "{id} uses a missing icon “{icon}”");
            let same: Vec<&str> = icons
                .iter()
                .filter(|(_, i)| i == icon)
                .map(|(a, _)| *a)
                .collect();
            assert_eq!(same.len(), 1, "{same:?} share the icon “{icon}”");
        }
    }
    for icon in [
        "chevron-left",
        "chevron-right",
        "folder-plus",
        "folder",
        "plus",
        "pencil",
        "trash",
    ] {
        assert!(assets::has_icon(icon), "{icon}");
    }
}

#[test]
fn copying_says_what_was_copied() {
    let (app, _state) = demo();
    app.global::<Clip>()
        .invoke_copy("Phone number".into(), "+20 100 000 0000".into());
    let notice = app.get_notice().to_string();
    assert!(
        notice == "Phone number copied" || notice == "Clipboard unavailable",
        "{notice}"
    );
    app.global::<Clip>().invoke_copy("Text".into(), "".into());
    assert_eq!(app.get_notice(), "Nothing to copy");
}
