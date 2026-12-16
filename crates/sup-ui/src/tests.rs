use super::*;
use slint::platform::{Key, WindowEvent};

fn window(stress: bool) -> App {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    bind(&app, stress);
    app.show().unwrap();
    app.invoke_type_here();
    app
}

fn key(app: &App, text: impl Into<SharedString>) {
    let text = text.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn compose_switch_reply_and_edit() {
    let app = window(false);
    let name = app.get_person().name;
    app.set_draft("saved".into());
    app.invoke_open_chat(2);
    assert_eq!(app.get_person().unread, 0);
    assert!(app.get_draft().is_empty());
    let count = app.get_messages().row_count();
    app.invoke_action("reply".into(), (count - 1) as i32);
    key(&app, "مرحبا");
    key(&app, Key::Return);
    assert_eq!(app.get_messages().row_count(), count + 1);
    let sent = app.get_messages().row_data(count).expect("sent message");
    assert_eq!(sent.body, "مرحبا");
    assert_eq!(sent.quote, demo::MIXED);
    app.invoke_action("edit".into(), count as i32);
    app.set_draft("updated".into());
    app.invoke_send();
    assert_eq!(app.get_messages().row_data(count).unwrap().body, "updated");
    app.invoke_open_chat(0);
    assert_eq!(app.get_person().name, name);
    assert_eq!(app.get_draft(), "saved");
}

#[test]
fn multiline_emoji_and_shortcuts() {
    let app = window(false);
    key(&app, "أهلا");
    key(&app, "👍");
    key(&app, Key::Backspace);
    assert_eq!(app.get_draft(), "أهلا");
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    key(&app, Key::Return);
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    key(&app, "Cairo");
    assert_eq!(app.get_draft(), "أهلا\nCairo");
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    key(&app, "f");
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    assert!(app.get_is_search());
    key(&app, Key::Escape);
    assert!(!app.get_is_search());
}

#[test]
fn filter_and_select_mixed_content() {
    let app = window(false);
    app.set_filter_query("cairo".into());
    app.invoke_refresh();
    assert_eq!(app.get_chats().row_count(), 1);
    app.set_query("المنظر".into());
    app.invoke_refresh();
    let model = app.get_messages();
    assert_eq!(model.row_count(), 1);
    assert_eq!(model.row_data(0).unwrap().id, 4);
    app.set_query("".into());
    app.invoke_refresh();
    app.invoke_action("select".into(), 4);
    app.invoke_action("range".into(), 6);
    assert_eq!(app.get_selected(), 3);
    assert_eq!(app.get_save_count(), 1);
    assert_eq!(app.get_copy_count(), 3);
    app.invoke_action("clear".into(), 0);
    app.invoke_action("open".into(), 5);
    assert_eq!(app.get_modal(), "photo");
    assert_eq!(app.get_preview().size().width, 840);
    key(&app, Key::Escape);
    assert!(app.get_modal().is_empty());
}

#[test]
fn stress_model_reads_both_ends() {
    let app = window(true);
    let rows = app.get_messages();
    assert_eq!(rows.row_count(), 100_000);
    assert!(rows.row_data(0).unwrap().body.starts_with(demo::MIXED));
    assert!(rows.row_data(99_999).unwrap().body.contains("camera"));
    assert!(rows.row_data(100_000).is_none());
}

#[test]
fn saves_never_overwrite_files() {
    let dir = std::env::temp_dir().join(format!(
        "sup-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    std::fs::create_dir(&dir).unwrap();
    save_unique(&dir, 1, b"original").unwrap();
    save_unique(&dir, 1, b"copy").unwrap();
    for (name, value) in [("Sup-1.png", "original"), ("Sup-1-1.png", "copy")] {
        assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), value);
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}
