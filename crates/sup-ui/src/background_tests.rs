//! The background features end to end in the testing backend: synthetic
//! chats, a recording engine, a recording toaster and a fake clock.

use super::*;
use crate::{
    backend::{self, GROUP, MIRA},
    bind,
};
use slint::{
    Model, SharedString,
    platform::{Key, WindowEvent},
};
use sup_engine::Request;

const NOW: i64 = 1_800_000_000_000;

struct Fake {
    now: Rc<Cell<i64>>,
    idle: Rc<Cell<u64>>,
    autostart: Rc<Cell<bool>>,
    /// How often the UI thread waited for the login item.
    waits: Rc<Cell<usize>>,
    checks: Checks,
}

/// Login item reads that have not been answered yet.
type Checks = Rc<RefCell<Vec<Box<dyn FnOnce(bool) + Send>>>>;

impl System for Fake {
    fn now_ms(&self) -> i64 {
        self.now.get()
    }
    fn minute(&self) -> u16 {
        12 * 60
    }
    fn idle(&self) -> Duration {
        Duration::from_secs(self.idle.get())
    }
    fn autostart(&self) -> bool {
        self.waits.set(self.waits.get() + 1);
        self.autostart.get()
    }
    fn check_autostart(&self, done: Box<dyn FnOnce(bool) + Send>) {
        self.checks.borrow_mut().push(done);
    }
    fn set_autostart(&self, on: bool) -> bool {
        self.autostart.set(on);
        true
    }
    fn check_hello(&self, done: Box<dyn FnOnce(bool) + Send>) {
        done(true)
    }
    fn verify_hello(&self, _app: &App, done: Box<dyn FnOnce(bool) + Send>) {
        done(true)
    }
}

type Log<T> = Rc<RefCell<Vec<T>>>;

struct Toasts(Log<String>);

impl Toaster for Toasts {
    fn show(&self, n: &Notice) {
        self.0.borrow_mut().push(format!(
            "show {} | {} | {}{}",
            n.tag,
            n.title,
            n.lines.join(" / "),
            if n.reply { " | reply" } else { "" }
        ));
    }
    fn remove(&self, tag: &str) {
        self.0.borrow_mut().push(format!("remove {tag}"));
    }
    fn clear(&self) {
        self.0.borrow_mut().push("clear".into());
    }
}

struct Engine(Log<Request>);

impl backend::Backend for Engine {
    fn request(&self, r: Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

struct Rig {
    app: App,
    state: Rc<RefCell<Inbox>>,
    bg: Rc<Background>,
    requests: Log<Request>,
    toasts: Log<String>,
    now: Rc<Cell<i64>>,
    idle: Rc<Cell<u64>>,
    waits: Rc<Cell<usize>>,
    checks: Checks,
}

fn rig() -> Rig {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let requests: Log<Request> = Default::default();
    state
        .borrow_mut()
        .set_backend(Box::new(Engine(requests.clone())));
    app.show().unwrap();
    app.invoke_type_here();
    let toasts: Log<String> = Default::default();
    let now = Rc::new(Cell::new(NOW));
    let idle = Rc::new(Cell::new(0));
    let waits = Rc::new(Cell::new(0));
    let checks = Checks::default();
    let fake = Fake {
        now: now.clone(),
        idle: idle.clone(),
        autostart: Default::default(),
        waits: waits.clone(),
        checks: checks.clone(),
    };
    let bg = install(
        &app,
        state.clone(),
        Box::new(fake),
        Some(Box::new(Toasts(toasts.clone()))),
        true,
    );
    let rig = Rig {
        app,
        state,
        bg,
        requests,
        toasts,
        now,
        idle,
        waits,
        checks,
    };
    deliver(&rig, Update::State(vec![]));
    rig
}

fn deliver(r: &Rig, update: Update) {
    let seen = Seen::of(&update);
    r.state.borrow_mut().apply(&r.app, update);
    observe(seen);
}

fn message(id: i64, chat: &str, sender: &str, text: &str, ts: i64) -> StoredMessage {
    StoredMessage {
        id,
        chat: chat.into(),
        remote_id: format!("r{id}"),
        sender: format!("{sender}@s.whatsapp.net"),
        sender_name: sender.into(),
        text: text.into(),
        ts,
        ..Default::default()
    }
}

fn press(app: &App, mods: &[Key], text: &str) {
    for m in mods {
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: (*m).into() });
    }
    let text = SharedString::from(text);
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    for m in mods.iter().rev() {
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: (*m).into() });
    }
}

fn saved(r: &Rig) -> Vec<(String, Option<String>)> {
    r.requests
        .borrow()
        .iter()
        .filter_map(|q| match q {
            Request::SaveState { key, value } => Some((key.clone(), value.clone())),
            _ => None,
        })
        .collect()
}

fn toasts(r: &Rig) -> Vec<String> {
    std::mem::take(&mut *r.toasts.borrow_mut())
}

#[test]
fn notifications_group_by_chat_and_skip_the_chat_being_read() {
    let r = rig();
    let group_tag = notify::tag(GROUP);
    // Mira's chat is open in a focused window: no notification.
    deliver(&r, Update::Message(message(1, MIRA, "Mira", "Hi", NOW)));
    assert!(toasts(&r).is_empty());
    // The group is not open.
    deliver(
        &r,
        Update::Message(message(2, GROUP, "Sam", "Lunch? غداء", NOW)),
    );
    assert_eq!(
        toasts(&r),
        vec![format!(
            "show {group_tag} | Mock group | Sam: Lunch? غداء | reply"
        )]
    );
    // A burst waits and then shows once with a count.
    for id in 3..6 {
        r.now.set(NOW + id * 100);
        deliver(
            &r,
            Update::Message(message(id, GROUP, "Sam", "more", NOW + id * 100)),
        );
    }
    assert!(toasts(&r).is_empty());
    r.now.set(NOW + notify::BURST);
    r.bg.tick();
    assert_eq!(
        toasts(&r),
        vec![format!(
            "show {group_tag} | Mock group | Sam: more / 4 new messages | reply"
        )]
    );
    // History imports never notify.
    deliver(
        &r,
        Update::History {
            chat: GROUP.into(),
            messages: vec![message(9, GROUP, "Sam", "old", NOW - 86_400_000)],
            older: false,
        },
    );
    assert!(toasts(&r).is_empty());
    // With the window in the background, the open chat notifies too.
    r.app.set_window_active(false);
    r.now.set(NOW + 60_000);
    deliver(
        &r,
        Update::Message(message(10, MIRA, "Mira", "Still there?", NOW + 60_000)),
    );
    assert_eq!(toasts(&r).len(), 1);
    r.app.set_window_active(true);
    // Opening the group withdraws its notification.
    r.app.invoke_open_chat(1);
    assert_eq!(toasts(&r), vec![format!("remove {group_tag}")]);
    // A chat read on the phone withdraws its notification.
    r.now.set(NOW + 120_000);
    deliver(
        &r,
        Update::Message(message(11, MIRA, "Mira", "Ping", NOW + 120_000)),
    );
    assert_eq!(toasts(&r).len(), 1);
    deliver(
        &r,
        Update::Chats(vec![sup_store::ChatRecord {
            jid: MIRA.into(),
            name: "Mira (mock)".into(),
            is_group: false,
            unread: 0,
            updated_at: 0,
            ..Default::default()
        }]),
    );
    assert_eq!(toasts(&r), vec![format!("remove {}", notify::tag(MIRA))]);
}

#[test]
fn removed_chats_and_deleted_history_withdraw_notifications() {
    let r = rig();
    r.app.set_window_active(false);
    deliver(&r, Update::Message(message(1, GROUP, "Sam", "secret", NOW)));
    assert_eq!(toasts(&r).len(), 1);
    // Deleting the chat withdraws what it showed.
    deliver(&r, Update::ChatRemoved { chat: GROUP.into() });
    assert_eq!(toasts(&r), vec![format!("remove {}", notify::tag(GROUP))]);
    // So does clearing it.
    r.now.set(NOW + 60_000);
    deliver(
        &r,
        Update::Message(message(2, MIRA, "Mira", "secret", NOW + 60_000)),
    );
    assert_eq!(toasts(&r).len(), 1);
    deliver(&r, Update::Cleared { chat: MIRA.into() });
    assert_eq!(toasts(&r), vec![format!("remove {}", notify::tag(MIRA))]);
    // Deleting the history withdraws every notification.
    r.now.set(NOW + 120_000);
    deliver(
        &r,
        Update::Message(message(3, MIRA, "Mira", "secret", NOW + 120_000)),
    );
    assert_eq!(toasts(&r).len(), 1);
    deliver(&r, Update::Erased);
    assert_eq!(toasts(&r), vec!["clear".to_string()]);
}

#[test]
fn muted_chats_and_quiet_hours_stay_silent() {
    let r = rig();
    r.app.invoke_open_chat(1);
    r.app
        .global::<Prefs>()
        .invoke_set("mute".into(), "on".into());
    assert!(r.app.global::<Prefs>().get_muted());
    assert!(saved(&r).contains(&(format!("settings.mute.{GROUP}"), Some("on".into()))));
    r.app.invoke_open_chat(0);
    r.app.set_window_active(false);
    deliver(&r, Update::Message(message(1, GROUP, "Sam", "x", NOW)));
    assert!(toasts(&r).is_empty());
    // Quiet hours that cover noon.
    let prefs = r.app.global::<Prefs>();
    prefs.invoke_set("quiet".into(), "on".into());
    for _ in 0..20 {
        prefs.invoke_set("quiet-from".into(), "-".into());
    }
    assert_eq!(prefs.get_quiet_from(), "12:00");
    deliver(&r, Update::Message(message(2, MIRA, "Mira", "x", NOW)));
    assert!(toasts(&r).is_empty());
    prefs.invoke_set("quiet".into(), "off".into());
    deliver(&r, Update::Message(message(3, MIRA, "Mira", "x", NOW)));
    assert_eq!(toasts(&r).len(), 1);
}

#[test]
fn privacy_mode_hides_previews_and_notification_text() {
    let r = rig();
    deliver(
        &r,
        Update::Message(message(1, GROUP, "Sam", "secret plan", NOW)),
    );
    toasts(&r);
    let preview = |r: &Rig| {
        let chats = r.app.get_chats();
        (0..chats.row_count())
            .map(|i| chats.row_data(i).unwrap())
            .find(|c| c.name == "Mock group")
            .unwrap()
            .preview
    };
    assert!(preview(&r).contains("secret plan"));
    press(&r.app, &[Key::Control, Key::Shift], "H");
    assert!(r.app.global::<Prefs>().get_privacy());
    assert_eq!(preview(&r), privacy::HIDDEN_PREVIEW);
    assert!(saved(&r).contains(&("settings.privacy".into(), Some("on".into()))));
    // Turning it on withdraws toasts that may show text.
    assert_eq!(toasts(&r), vec!["clear".to_string()]);
    r.now.set(NOW + 10_000);
    deliver(
        &r,
        Update::Message(message(2, GROUP, "Sam", "secret plan", NOW + 10_000)),
    );
    let shown = toasts(&r);
    assert_eq!(
        shown,
        vec![format!(
            "show {} | Mock group | New message",
            notify::tag(GROUP)
        )]
    );
    // The shortcut turns it off again.
    press(&r.app, &[Key::Control, Key::Shift], "H");
    assert!(!r.app.global::<Prefs>().get_privacy());
    assert!(preview(&r).contains("secret plan"));
}

#[test]
fn media_notifications_show_a_short_label() {
    let r = rig();
    let voice = sup_core::MediaInfo {
        kind: sup_core::MediaKind::Voice,
        duration: 4,
        ..Default::default()
    };
    deliver(
        &r,
        Update::Message(StoredMessage {
            media: Some(voice),
            ..message(1, GROUP, "Sam", "", NOW)
        }),
    );
    assert_eq!(
        toasts(&r),
        vec![format!(
            "show {} | Mock group | Sam: Voice message | reply",
            notify::tag(GROUP)
        )]
    );
}

#[test]
fn the_lock_hides_everything_and_opens_with_the_passcode() {
    let r = rig();
    let prefs = r.app.global::<Prefs>();
    let locker = r.app.global::<Locker>();
    // No passcode yet: Ctrl+L explains instead of locking.
    press(&r.app, &[Key::Control], "l");
    assert!(!locker.get_locked());
    prefs.invoke_set_passcode("24".into(), "24".into());
    assert_eq!(prefs.get_passcode_error(), "Use at least 4 characters");
    prefs.invoke_set_passcode("2468".into(), "2469".into());
    assert_eq!(prefs.get_passcode_error(), "The passcodes do not match");
    prefs.invoke_set_passcode("2468".into(), "2468".into());
    assert_eq!(prefs.get_passcode_error(), "");
    assert!(prefs.get_passcode_set());
    let hash = saved(&r)
        .into_iter()
        .find(|(k, _)| k == "settings.passcode")
        .and_then(|(_, v)| v)
        .unwrap();
    assert!(hash.starts_with("argon2id$") && !hash.contains("2468"));

    press(&r.app, &[Key::Control], "l");
    assert!(locker.get_locked());
    locker.invoke_unlock("2468".into());
    r.app.set_modal("settings".into());
    r.bg.lock_now();
    assert!(locker.get_locked());
    assert_eq!(r.app.get_modal(), "", "locking closes menus and panels");
    // Notifications while locked say nothing about the chat.
    assert_eq!(toasts(&r), ["clear", "remove locked", "clear"]);
    deliver(&r, Update::Message(message(1, GROUP, "Sam", "secret", NOW)));
    deliver(&r, Update::Message(message(2, MIRA, "Mira", "secret", NOW)));
    let shown = toasts(&r);
    assert_eq!(shown, vec!["show locked | Sup | New message".to_string()]);

    locker.invoke_unlock("1111".into());
    assert_eq!(locker.get_error(), "Wrong passcode");
    assert!(locker.get_locked());
    locker.invoke_unlock("2468".into());
    assert!(!locker.get_locked());
}

#[test]
fn wrong_passcodes_wait_and_idle_time_locks() {
    let r = rig();
    let locker = r.app.global::<Locker>();
    r.app
        .global::<Prefs>()
        .invoke_set_passcode("2468".into(), "2468".into());
    // Fifteen idle minutes is the default.
    r.idle.set(14 * 60);
    r.bg.check_idle();
    assert!(!locker.get_locked());
    r.idle.set(15 * 60);
    r.bg.check_idle();
    assert!(locker.get_locked());
    for _ in 0..lock::FREE_TRIES {
        locker.invoke_unlock("0000".into());
    }
    assert_eq!(locker.get_error(), "Wrong passcode. Try again in 30 s");
    locker.invoke_unlock("2468".into());
    assert!(locker.get_locked(), "the right passcode waits too");
    assert_eq!(locker.get_error(), "Too many tries. Try again in 30 s");
    r.now.set(NOW + lock::FIRST_WAIT);
    locker.invoke_unlock("2468".into());
    assert!(!locker.get_locked());
    // Windows Hello unlocks once it is turned on.
    r.app
        .global::<Prefs>()
        .invoke_set("hello".into(), "on".into());
    assert!(r.app.global::<Prefs>().get_hello());
    press(&r.app, &[Key::Control], "l");
    assert!(locker.get_hello());
    locker.invoke_hello_unlock();
    assert!(!locker.get_locked());
}

#[test]
fn a_saved_passcode_locks_at_startup() {
    let r = rig();
    let hash = lock::hash("2468").unwrap();
    deliver(
        &r,
        Update::State(vec![
            ("settings.passcode".into(), hash),
            ("settings.privacy".into(), "on".into()),
            ("draft:x".into(), "kept".into()),
        ]),
    );
    assert!(r.app.global::<Locker>().get_locked());
    assert!(r.app.global::<Prefs>().get_privacy());
    assert!(r.app.global::<Prefs>().get_passcode_set());
}

#[test]
fn notification_actions_open_mark_read_and_reply() {
    let r = rig();
    let act = |args: &str, reply: Option<&str>| {
        r.bg.activated(Activation {
            arguments: args.into(),
            reply: reply.map(Into::into),
        })
    };
    act(&format!("open:{GROUP}"), None);
    assert_eq!(r.app.get_person().name, "Mock group");
    act(&format!("read:{MIRA}"), None);
    assert!(
        r.requests
            .borrow()
            .contains(&Request::MarkRead(MIRA.into()))
    );
    r.requests.borrow_mut().clear();
    act(&format!("reply:{MIRA}"), Some("On my way — في الطريق"));
    assert_eq!(
        r.requests.borrow()[0],
        Request::Send {
            chat: MIRA.into(),
            text: "On my way — في الطريق".into(),
            quote: None,
        }
    );
    assert!(
        r.requests
            .borrow()
            .contains(&Request::MarkRead(MIRA.into()))
    );
    assert_eq!(
        r.app.get_person().name,
        "Mock group",
        "a reply does not switch chats"
    );
    // A click while locked opens the chat after unlocking.
    r.app
        .global::<Prefs>()
        .invoke_set_passcode("2468".into(), "2468".into());
    r.bg.lock_now();
    act(&format!("open:{MIRA}"), None);
    act(&format!("read:{GROUP}"), None);
    assert!(
        !r.requests
            .borrow()
            .contains(&Request::MarkRead(GROUP.into()))
    );
    assert_eq!(r.app.get_person().name, "Mock group");
    r.app.global::<Locker>().invoke_unlock("2468".into());
    assert_eq!(r.app.get_person().name, "Mira (mock)");
}

#[test]
fn quick_reply_sends_in_the_live_test() {
    let r = rig();
    r.state.borrow_mut().set_live(&r.app);
    r.app.set_window_active(false);
    deliver(&r, Update::Message(message(1, GROUP, "Sam", "hi", NOW)));
    let shown = toasts(&r);
    assert!(
        shown[0].ends_with("| reply"),
        "sending is on, so the toast offers a reply box"
    );
    r.bg.activated(Activation {
        arguments: format!("reply:{GROUP}"),
        reply: Some("hello".into()),
    });
    assert!(
        r.requests
            .borrow()
            .iter()
            .any(|q| matches!(q, Request::Send { .. }))
    );
}

#[test]
fn settings_open_from_the_keyboard_and_save_with_the_prefix() {
    let r = rig();
    press(&r.app, &[Key::Control], ",");
    assert_eq!(r.app.get_modal(), "settings");
    // The section list has focus. Down twice passes Appearance and opens
    // Notifications, Tab reaches its first switch and Space turns
    // notifications off.
    press(&r.app, &[], &SharedString::from(Key::DownArrow));
    press(&r.app, &[], &SharedString::from(Key::DownArrow));
    press(&r.app, &[], &SharedString::from(Key::Tab));
    press(&r.app, &[], " ");
    assert!(!r.app.global::<Prefs>().get_notifications());
    press(&r.app, &[], &SharedString::from(Key::Return));
    assert!(r.app.global::<Prefs>().get_notifications());
    press(&r.app, &[], &SharedString::from(Key::Escape));
    assert_eq!(r.app.get_modal(), "");

    let prefs = r.app.global::<Prefs>();
    prefs.invoke_set("preview".into(), "sender".into());
    prefs.invoke_set_passcode("2468".into(), "2468".into());
    prefs.invoke_set("lock-after".into(), "+".into());
    assert_eq!(prefs.get_lock_after(), "30 min");
    prefs.invoke_set("lock-after".into(), "-".into());
    prefs.invoke_set("lock-after".into(), "-".into());
    prefs.invoke_set("lock-after".into(), "-".into());
    prefs.invoke_set("lock-after".into(), "-".into());
    assert_eq!(prefs.get_lock_after(), "Never");
    prefs.invoke_set("autostart".into(), "on".into());
    assert!(prefs.get_autostart());
    let keys: Vec<String> = saved(&r).into_iter().map(|(k, _)| k).collect();
    assert!(keys.contains(&"settings.preview".into()));
    assert!(keys.contains(&"settings.lock-after".into()));
    assert!(keys.iter().all(|k| k.starts_with("settings.")), "{keys:?}");
    // Removing the passcode clears its key and turns the lock off.
    prefs.invoke_set("remove-passcode".into(), "2468".into());
    assert!(!prefs.get_passcode_set());
    assert_eq!(
        saved(&r).last().unwrap(),
        &("settings.passcode".to_string(), None)
    );
}

#[test]
fn coming_to_the_front_does_not_wait_for_the_login_item() {
    let r = rig();
    let prefs = r.app.global::<Prefs>();
    r.checks.borrow_mut().clear();
    focused();
    r.bg.check_autostart();
    assert_eq!(r.waits.get(), 0, "macOS takes about 100 ms to answer");
    let last = r.checks.borrow_mut().pop().unwrap();
    last(true);
    assert!(prefs.get_autostart(), "the answer still reaches Settings");
}

#[test]
fn a_late_login_item_answer_does_not_undo_a_change() {
    let r = rig();
    let prefs = r.app.global::<Prefs>();
    r.bg.check_autostart();
    prefs.invoke_set("autostart".into(), "on".into());
    for done in r.checks.take() {
        done(false);
    }
    assert!(prefs.get_autostart());
}

#[test]
fn assistants_are_off_until_chosen_and_work_from_the_keyboard() {
    let r = rig();
    let a = r.app.global::<crate::Assistants>();
    assert!(!a.get_on());
    assert_eq!(a.get_level(), 0, "read only first");
    a.set_available(true);
    // Rows that slide open are there at once.
    r.app.global::<crate::Motion>().set_reduce(true);
    r.app.set_settings_section(10);
    press(&r.app, &[Key::Control], ",");
    r.app.set_settings_section(10);
    // Tab reaches the switch, then the levels.
    press(&r.app, &[], &SharedString::from(Key::Tab));
    press(&r.app, &[], " ");
    assert!(a.get_on());
    press(&r.app, &[], &SharedString::from(Key::Tab));
    press(&r.app, &[], &SharedString::from(Key::Tab));
    press(&r.app, &[], " ");
    assert_eq!(a.get_level(), 1);
    press(&r.app, &[], &SharedString::from(Key::Tab));
    press(&r.app, &[], " ");
    assert_eq!(a.get_level(), 1, "Full asks first");
    // The next frame builds the question, then it takes the focus.
    press(&r.app, &[], &SharedString::from(Key::Shift));
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));
    // The question starts on Cancel. Tab reaches "Allow full access".
    press(&r.app, &[], &SharedString::from(Key::Tab));
    press(&r.app, &[], " ");
    assert_eq!(a.get_level(), 2);
    let keys = saved(&r);
    assert!(keys.contains(&("settings.mcp".into(), Some("on".into()))));
    assert!(keys.contains(&("settings.mcp-level".into(), Some("full".into()))));

    // Tab goes on to the setup choice and the Copy button.
    let done: Log<String> = Default::default();
    let log = done.clone();
    a.on_act(move |x| log.borrow_mut().push(x.into()));
    a.set_activity(slint::ModelRc::new(slint::VecModel::from(vec![
        crate::ActivityRow {
            time: "14:05".into(),
            client: "مساعد Code".into(),
            tool: "Send message".into(),
            result: "Sent".into(),
            failed: false,
        },
    ])));
    for _ in 0..12 {
        press(&r.app, &[], &SharedString::from(Key::Tab));
        press(&r.app, &[], &SharedString::from(Key::Return));
        if done.borrow().iter().any(|x| x == "clear") {
            break;
        }
    }
    let done = done.borrow();
    assert!(done.iter().any(|x| x.starts_with("copy-")), "{done:?}");
    assert!(done.iter().any(|x| x == "clear"), "{done:?}");
}

fn row(r: &Rig, name: &str) -> crate::Entry {
    let chats = r.app.get_chats();
    (0..chats.row_count())
        .map(|i| chats.row_data(i).unwrap())
        .find(|c| c.name == name)
        .unwrap()
}

#[test]
fn read_receipts_wait_until_the_message_is_visible() {
    let r = rig();
    let reads = |r: &Rig| {
        r.requests
            .borrow()
            .iter()
            .filter(|q| matches!(q, Request::MarkRead(c) if c == MIRA))
            .count()
    };
    let before = reads(&r);
    // At the newest message in a focused window: read at once.
    deliver(&r, Update::Message(message(1, MIRA, "Mira", "one", NOW)));
    assert_eq!(reads(&r), before + 1);
    // Locked: nothing on screen counts as read until unlocked.
    r.app
        .global::<Prefs>()
        .invoke_set_passcode("2468".into(), "2468".into());
    r.bg.lock_now();
    deliver(&r, Update::Message(message(2, MIRA, "Mira", "two", NOW)));
    assert_eq!(reads(&r), before + 1);
    r.app.global::<Locker>().invoke_unlock("2468".into());
    assert_eq!(reads(&r), before + 2);
    // Scrolled up: the receipt waits until the reader reaches the bottom.
    r.app.set_window_active(false);
    deliver(&r, Update::Message(message(3, MIRA, "Mira", "three", NOW)));
    assert_eq!(reads(&r), before + 2);
    r.state.borrow_mut().flush_reads(&r.app);
    assert_eq!(reads(&r), before + 2, "still in the background");
    r.app.set_window_active(true);
    r.app.invoke_reached_bottom();
    assert_eq!(reads(&r), before + 3);
}

#[test]
fn turning_receipts_off_saves_the_engine_switch() {
    let r = rig();
    let prefs = r.app.global::<Prefs>();
    assert!(prefs.get_receipts() && prefs.get_presence());
    assert!(!prefs.get_send_typing() && !prefs.get_appear_online());
    prefs.invoke_set("read-receipts".into(), "off".into());
    prefs.invoke_set("send-typing".into(), "on".into());
    let s = saved(&r);
    assert!(s.contains(&(sup_engine::keys::READ_RECEIPTS.into(), Some("off".into()))));
    assert!(s.contains(&(sup_engine::keys::SEND_TYPING.into(), Some("on".into()))));
}

#[test]
fn chat_levels_mentions_and_do_not_disturb() {
    let r = rig();
    r.state.borrow_mut().apply(
        &r.app,
        Update::Status(sup_engine::Status::Online {
            account: "15550100999@s.whatsapp.net".into(),
            name: "Me".into(),
        }),
    );
    // The group's dialog, opened from its menu.
    r.app.invoke_chat_menu(1, 10.0, 10.0);
    r.app.invoke_action("chat-notify".into(), -2);
    assert_eq!(r.app.get_modal(), "chat-notify");
    let prefs = r.app.global::<Prefs>();
    assert_eq!(prefs.get_chat_name(), "Mock group");
    assert!(prefs.get_chat_group());
    prefs.invoke_set("chat-level".into(), "mentions".into());
    assert_eq!(prefs.get_chat_level(), 1);
    prefs.invoke_set("chat-sound".into(), "off".into());
    assert!(!prefs.get_chat_sound());
    assert!(saved(&r).contains(&(format!("settings.notify.{GROUP}"), Some("mentions".into()))));
    assert!(saved(&r).contains(&(format!("settings.sound.{GROUP}"), Some("off".into()))));
    toasts(&r);
    deliver(&r, Update::Message(message(1, GROUP, "Sam", "lunch?", NOW)));
    assert!(toasts(&r).is_empty());
    deliver(
        &r,
        Update::Message(message(2, GROUP, "Sam", "@15550100999 lunch?", NOW)),
    );
    assert_eq!(toasts(&r).len(), 1);
    // Do not disturb holds every chat.
    prefs.invoke_set("dnd".into(), "+".into());
    assert!(prefs.get_dnd_on());
    assert_eq!(prefs.get_dnd(), "Until 13:00");
    prefs.invoke_set("dnd".into(), "+".into());
    assert_eq!(prefs.get_dnd(), "Until 15:00");
    r.app.set_window_active(false);
    deliver(&r, Update::Message(message(3, MIRA, "Mira", "x", NOW)));
    assert!(toasts(&r).is_empty());
    prefs.invoke_set("dnd".into(), "-".into());
    prefs.invoke_set("dnd".into(), "-".into());
    assert!(!prefs.get_dnd_on());
    assert_eq!(prefs.get_dnd(), "Off");
    deliver(&r, Update::Message(message(4, MIRA, "Mira", "y", NOW)));
    assert_eq!(toasts(&r).len(), 1);
}

#[test]
fn preview_nothing_shows_one_anonymous_notification() {
    let r = rig();
    r.app
        .global::<Prefs>()
        .invoke_set("preview".into(), "none".into());
    assert_eq!(r.app.global::<Prefs>().get_preview(), 2);
    deliver(&r, Update::Message(message(1, GROUP, "Sam", "secret", NOW)));
    assert_eq!(
        toasts(&r),
        vec!["show locked | Sup | New message".to_string()]
    );
}

#[test]
fn typing_and_presence_show_in_the_list_and_header() {
    let r = rig();
    // Opening Mira's chat asks the engine to watch her presence.
    r.app.invoke_open_chat(1);
    r.app.invoke_open_chat(0);
    assert!(
        r.requests
            .borrow()
            .contains(&Request::Watch(Some(MIRA.into())))
    );
    deliver(
        &r,
        Update::Presence {
            jid: MIRA.into(),
            online: true,
            last_seen: None,
        },
    );
    assert_eq!(r.app.get_detail(), "online");
    assert!(!r.app.get_detail_live());
    deliver(
        &r,
        Update::Typing {
            chat: GROUP.into(),
            sender: backend::SAM.into(),
            name: "Sam Mock".into(),
            activity: sup_engine::Activity::Typing,
        },
    );
    assert_eq!(row(&r, "Mock group").typing, "Sam is typing…");
    deliver(
        &r,
        Update::Typing {
            chat: MIRA.into(),
            sender: MIRA.into(),
            name: "Mira".into(),
            activity: sup_engine::Activity::Recording,
        },
    );
    assert_eq!(r.app.get_detail(), "recording audio…");
    assert!(r.app.get_detail_live());
    // Her message ends it; the group keeps its typist.
    deliver(&r, Update::Message(message(1, MIRA, "Mira", "hi", NOW)));
    assert_eq!(r.app.get_detail(), "online");
    assert_eq!(row(&r, "Mock group").typing, "Sam is typing…");
    // Turning the switch off forgets both.
    r.app
        .global::<Prefs>()
        .invoke_set("presence".into(), "off".into());
    assert_eq!(row(&r, "Mock group").typing, "");
    assert_ne!(r.app.get_detail(), "online");
}

#[test]
fn the_composer_reports_typing_and_privacy_veils_previews() {
    let r = rig();
    r.app.set_draft("Hello".into());
    r.app.invoke_composer_edited();
    r.app.set_draft("Hello there".into());
    r.app.invoke_composer_edited();
    let typing: Vec<Request> = r
        .requests
        .borrow()
        .iter()
        .filter(|q| matches!(q, Request::Typing { .. }))
        .cloned()
        .collect();
    assert_eq!(
        typing,
        vec![Request::Typing {
            chat: MIRA.into(),
            activity: sup_engine::Activity::Typing
        }],
        "one report per renewal"
    );
    r.app.set_draft("".into());
    r.app.invoke_composer_edited();
    assert!(r.requests.borrow().contains(&Request::Typing {
        chat: MIRA.into(),
        activity: sup_engine::Activity::Idle
    }));
    deliver(&r, Update::Message(message(1, GROUP, "Sam", "secret", NOW)));
    assert!(!row(&r, "Mock group").veiled);
    r.app
        .global::<Prefs>()
        .invoke_set("privacy".into(), "on".into());
    let veiled = row(&r, "Mock group");
    assert!(veiled.veiled);
    assert_eq!(veiled.preview, privacy::HIDDEN_PREVIEW);
}
