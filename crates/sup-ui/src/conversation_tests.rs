//! The conversation view: search in place, the unread divider, large emoji
//! and the way back. Demo chats and synthetic messages only.

use super::*;
use slint::{Model, SharedString, platform::Key, platform::WindowEvent};
use sup_core::{Message, YOU};

fn open() -> (App, Rc<RefCell<Inbox>>) {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::new(false));
    app.show().unwrap();
    (app, state)
}

fn rows(app: &App) -> Vec<Row> {
    app.get_messages().iter().collect()
}

fn search(app: &App, text: &str) {
    app.invoke_show_search();
    app.set_query(text.into());
    app.invoke_refresh();
}

fn key(app: &App, text: impl Into<SharedString>) {
    let text = text.into();
    let w = app.window();
    w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn search_in_chat_keeps_the_conversation_and_steps_through_matches() {
    let (app, _) = open();
    let all = rows(&app).len();
    search(&app, "the");
    assert_eq!(rows(&app).len(), all, "nothing is hidden");
    assert!(!app.get_history_filtered());
    let count = app.get_find_count();
    assert!(count > 2, "{count} matches");
    let at = |app: &App| {
        let found: Vec<_> = rows(app).into_iter().filter(|r| r.found).collect();
        assert_eq!(found.len(), 1, "one current match");
        found[0].id
    };
    assert_eq!(app.get_find_at(), 1, "the newest match comes first");
    let newest = at(&app);
    // Enter goes to older matches and Shift+Enter comes back.
    key(&app, Key::Return);
    assert_eq!(app.get_find_at(), 2);
    assert!(at(&app) < newest);
    let w = app.window();
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    key(&app, Key::Return);
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    assert_eq!(app.get_find_at(), 1);
    // Past the newest it starts over at the oldest.
    key(&app, Key::DownArrow);
    assert_eq!(app.get_find_at(), count);
    // The funnel shows only the matches, and brings the rest back.
    app.set_find_only(true);
    app.invoke_refresh();
    assert_eq!(rows(&app).len(), count as usize);
    app.set_find_only(false);
    app.invoke_refresh();
    assert_eq!(rows(&app).len(), all);
    // A word nothing holds.
    search(&app, "zzzz");
    assert_eq!(app.get_find_count(), 0);
    assert_eq!(rows(&app).len(), all);
    key(&app, Key::Escape);
    assert!(!app.get_is_search());
    assert_eq!(app.get_find_count(), -1);
    assert!(rows(&app).iter().all(|r| !r.found));
}

#[test]
fn a_new_message_joins_the_search_without_moving_it() {
    let (app, state) = open();
    search(&app, "the");
    app.invoke_history_key("find-older".into());
    let (count, at) = (app.get_find_count(), app.get_find_at());
    let here = rows(&app).iter().find(|r| r.found).unwrap().id;
    {
        let mut s = state.borrow_mut();
        s.push_demo(&app, "Nadia Karim", "Bring the map");
        s.refresh(&app);
    }
    assert_eq!(app.get_find_count(), count + 1);
    assert_eq!(app.get_find_at(), at + 1, "one more match below");
    assert_eq!(rows(&app).iter().find(|r| r.found).unwrap().id, here);
}

#[test]
fn unread_counts_only_what_others_sent_and_goes_with_an_answer() {
    let (app, state) = open();
    let chat = state.borrow().chats[2].clone();
    {
        let mut c = chat.borrow_mut();
        for (sender, mine) in [("Youssef Ali", false), (YOU, true), ("Youssef Ali", false)] {
            c.push(|id| Message::new(id, sender, "One more", mine, "10:00"));
        }
        c.unread = 2;
    }
    app.invoke_open_chat(2);
    let marks = |app: &App| {
        rows(app)
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.unread_mark.is_empty())
            .map(|(i, r)| (i, r.unread_mark.to_string()))
            .collect::<Vec<_>>()
    };
    let n = rows(&app).len();
    assert_eq!(marks(&app), [(n - 3, "2 unread messages".to_string())]);
    // A message that arrives while the chat is open is not unread.
    state
        .borrow_mut()
        .push_demo(&app, "Youssef Ali", "Still here?");
    assert_eq!(marks(&app), [(n - 3, "2 unread messages".to_string())]);
    app.invoke_type_here();
    app.set_draft("Yes".into());
    app.invoke_send();
    assert!(marks(&app).is_empty(), "an answer clears the divider");
}

#[test]
fn a_few_emoji_show_large_and_a_star_shows_on_its_message() {
    let (app, _) = open();
    for text in ["😂", "👍🏽🎉", "ok 👍"] {
        app.set_draft(text.into());
        app.invoke_send();
    }
    let sent = rows(&app);
    let sizes: Vec<_> = sent[sent.len() - 3..].iter().map(|r| r.emoji).collect();
    assert_eq!(sizes, [1, 2, 0]);
    let last = sent.last().unwrap();
    assert!(!last.starred);
    app.invoke_action("star".into(), last.id);
    assert!(rows(&app).last().unwrap().starred);
}

#[test]
fn keys_act_on_the_whole_selection() {
    let (app, state) = open();
    let ids: Vec<_> = state
        .borrow()
        .chat()
        .messages()
        .iter()
        .rev()
        .filter(|m| !m.is_system())
        .take(3)
        .map(|m| m.id)
        .collect();
    let before = state.borrow().chat().len();
    for id in &ids {
        app.invoke_action("select".into(), id.ui());
    }
    assert_eq!(app.get_counts().total, 3);
    assert!(app.invoke_shortcut(
        slint::platform::Key::Delete.into(),
        false,
        false,
        false,
        true
    ));
    assert_eq!(app.get_modal(), "confirm");
    assert_eq!(app.get_confirm_title(), "Delete 3 messages for you?");
    app.invoke_action("confirm".into(), 0);
    assert_eq!(state.borrow().chat().len(), before - 3);
    assert_eq!(app.get_counts().total, 0);
    assert!(
        ids.iter()
            .all(|&id| state.borrow().chat().get(id).is_none())
    );
}
