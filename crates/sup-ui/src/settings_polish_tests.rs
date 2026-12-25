//! Settings, the lock screen and the way back from dialogs that Settings
//! opens. Synthetic chats and a recording engine. No network.

use super::*;
use crate::lock;
use slint::{Model, platform::Key};
use sup_engine::{Request, Status, Update};

struct Log(Rc<RefCell<Vec<Request>>>);

impl backend::Backend for Log {
    fn request(&self, r: Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

struct Still;

impl background::System for Still {
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
    fn minute(&self) -> u16 {
        12 * 60
    }
    fn idle(&self) -> std::time::Duration {
        Default::default()
    }
    fn autostart(&self) -> bool {
        false
    }
    fn check_autostart(&self, done: Box<dyn FnOnce(bool) + Send>) {
        done(false)
    }
    fn set_autostart(&self, _on: bool) -> bool {
        true
    }
    fn check_hello(&self, done: Box<dyn FnOnce(bool) + Send>) {
        done(false)
    }
    fn verify_hello(&self, _app: &App, done: Box<dyn FnOnce(bool) + Send>) {
        done(false)
    }
}

struct Rig {
    app: App,
    state: Rc<RefCell<Inbox>>,
    log: Rc<RefCell<Vec<Request>>>,
    _bg: Rc<background::Background>,
}

fn rig() -> Rig {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state.borrow_mut().set_backend(Box::new(Log(log.clone())));
    app.show().unwrap();
    let bg = background::install(&app, state.clone(), Box::new(Still), None, true);
    let r = Rig {
        app,
        state,
        log,
        _bg: bg,
    };
    r.deliver(Update::State(vec![]));
    r
}

impl Rig {
    fn deliver(&self, update: Update) {
        let seen = background::Seen::of(&update);
        self.state.borrow_mut().apply(&self.app, update);
        background::observe(seen);
    }

    fn key(&self, k: impl Into<slint::SharedString>) {
        let text = k.into();
        self.app
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
        self.app
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
        self.settle();
    }

    fn settle(&self) {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(400));
    }

    fn open(&self, section: i32) {
        self.app.set_settings_section(section);
        self.app.set_modal("settings".into());
        self.settle();
        self.key(Key::Shift);
    }

    fn prefs(&self) -> Prefs<'_> {
        self.app.global::<Prefs>()
    }
}

#[test]
fn a_page_inside_a_section_goes_back_before_settings_close() {
    let r = rig();
    for (page, section) in [(5, 6), (8, 12)] {
        r.open(page);
        r.key(Key::Escape);
        assert_eq!(r.app.get_settings_section(), section);
        assert_eq!(r.app.get_modal(), "settings");
        r.key(Key::Escape);
        assert_eq!(r.app.get_modal(), "");
    }
}

#[test]
fn old_section_numbers_still_move_from_their_new_place() {
    let r = rig();
    // Shortcuts opens About, and Search by meaning opens Chats.
    for (old, next) in [(4, 9), (5, 9), (8, 3), (11, 3)] {
        r.open(old);
        r.key(Key::DownArrow);
        assert_eq!(r.app.get_settings_section(), next, "after {old}");
        r.app.set_modal("".into());
        r.settle();
    }
}

#[test]
fn the_unlink_row_asks_and_cancel_returns_to_settings() {
    let r = rig();
    r.open(9);
    // The row waits for the account. This one has arrived.
    r.app.global::<Account>().set_read_only(false);
    // Add photo, Name, About, Re-sync, then Unlink.
    for _ in 0..5 {
        r.key(Key::Tab);
    }
    r.key(" ");
    assert_eq!(r.app.get_modal(), "confirm");
    assert_eq!(r.app.get_confirm_title(), "Unlink this PC?");
    r.key(Key::Escape);
    assert_eq!(r.app.get_modal(), "settings");
    assert!(!r.log.borrow().contains(&Request::Logout));
    r.app.invoke_action("confirm-cancel".into(), 0);
    assert_eq!(
        r.app.get_modal(),
        "settings",
        "a late cancel changes nothing"
    );
    r.key(Key::Escape);
    assert_eq!(r.app.get_modal(), "");
}

#[test]
fn tab_stays_inside_settings() {
    let r = rig();
    r.open(0);
    // Shift+Tab on the section list keeps it, so Down still moves it.
    r.key(Key::Backtab);
    r.key(Key::DownArrow);
    assert_eq!(r.app.get_settings_section(), 7);
    r.app.set_modal("".into());
    r.settle();
    // However often Tab moves, Down still reaches the list. About is the
    // last section, so Down wraps to Account.
    for tabs in 1..12 {
        r.open(6);
        for _ in 0..tabs {
            r.key(Key::Tab);
        }
        r.key(Key::DownArrow);
        assert_eq!(r.app.get_settings_section(), 9, "after {tabs} tabs");
        r.app.set_modal("".into());
        r.settle();
    }
}

#[test]
fn account_actions_reach_the_engine() {
    let r = rig();
    r.state.borrow_mut().account_act(&r.app, "resync", "");
    assert_eq!(r.log.borrow().last(), Some(&Request::ResyncHistory));
    r.state.borrow_mut().account_act(&r.app, "unlink", "");
    r.app.invoke_action("confirm".into(), 0);
    assert_eq!(r.log.borrow().last(), Some(&Request::Logout));
}

#[test]
fn menus_offer_every_choice_and_check_the_one_in_use() {
    let r = rig();
    let p = r.prefs();
    let set = |k: &str, v: &str| p.invoke_set(k.into(), v.into());
    assert_eq!(p.get_dnd_options().row_count(), 6);
    assert_eq!(p.get_dnd_at(), 0);
    set("dnd", "=2");
    assert_eq!((p.get_dnd_at(), p.get_dnd().as_str()), (2, "Until 15:00"));
    set("dnd", "=5");
    assert_eq!(p.get_dnd(), p.get_dnd_options().row_data(5).unwrap());
    set("dnd", "=0");
    assert!(!p.get_dnd_on());
    assert_eq!(p.get_dnd_at(), 0);
    set("quiet-from", "=3");
    set("quiet-to", "=47");
    assert_eq!(p.get_quiet_from(), "01:30");
    assert_eq!(p.get_quiet_to(), "23:30");
    assert_eq!((p.get_quiet_from_at(), p.get_quiet_to_at()), (3, 47));
    // Left and Right still step.
    set("quiet-to", "+");
    assert_eq!(p.get_quiet_to(), "00:00");
    for i in 0..p.get_lock_options().row_count() {
        set("lock-after", &format!("={i}"));
        assert_eq!(p.get_lock_at(), i as i32);
        assert_eq!(
            p.get_lock_after(),
            p.get_lock_options().row_data(i).unwrap()
        );
    }
}

#[test]
fn a_menu_row_opens_picks_and_closes_from_the_keyboard() {
    let r = rig();
    r.open(1);
    let p = r.prefs();
    // The switch, the preview choice, then Pause notifications.
    for _ in 0..3 {
        r.key(Key::Tab);
    }
    r.key(" ");
    r.key(Key::DownArrow);
    r.key(Key::Return);
    assert_eq!(p.get_dnd_at(), 1);
    // Esc closes the menu, not Settings, and changes nothing.
    r.key(" ");
    r.key(Key::DownArrow);
    r.key(Key::Escape);
    assert_eq!(p.get_dnd_at(), 1);
    assert_eq!(r.app.get_modal(), "settings");
    r.key(Key::LeftArrow);
    assert_eq!(p.get_dnd_at(), 0);
}

#[test]
fn changing_or_removing_the_passcode_needs_the_current_one() {
    let r = rig();
    let p = r.prefs();
    p.invoke_set_passcode("2468".into(), "2468".into());
    assert!(p.get_passcode_set());
    p.invoke_set("remove-passcode".into(), "1111".into());
    assert!(p.get_passcode_set());
    assert_eq!(p.get_passcode_error(), "Wrong passcode");
    // The first-time form cannot replace a passcode.
    p.invoke_set_passcode("9999".into(), "9999".into());
    assert_eq!(p.get_passcode_error(), "Wrong passcode");
    p.invoke_change_passcode("2468".into(), "1357".into(), "1357".into());
    assert_eq!(p.get_passcode_error(), "");
    // Wrong answers add up, here and on the lock screen.
    for _ in 0..lock::FREE_TRIES {
        p.invoke_set("remove-passcode".into(), "0000".into());
    }
    assert!(p.get_passcode_error().contains("Try again in"));
    p.invoke_set("remove-passcode".into(), "1357".into());
    assert!(p.get_passcode_set(), "the right passcode waits too");
}

#[test]
fn history_can_go_without_the_passcode_only_once_the_phone_unlinked_sup() {
    let r = rig();
    let p = r.prefs();
    let locker = r.app.global::<Locker>();
    p.invoke_set_passcode("2468".into(), "2468".into());
    p.invoke_set("lock-now".into(), "".into());
    assert!(locker.get_locked() && !locker.get_unlinked());
    let misses = locker.get_misses();
    locker.invoke_unlock("1111".into());
    assert_eq!(locker.get_misses(), misses + 1);
    r.deliver(Update::Status(Status::LoggedOut));
    assert!(locker.get_unlinked() && locker.get_locked());
    locker.invoke_erase();
    r.settle();
    assert_eq!(r.log.borrow().last(), Some(&Request::EraseLocal));
    assert!(locker.get_locked(), "until the engine deleted it");
    r.deliver(Update::Erased);
    assert!(!locker.get_locked());
    assert!(!p.get_passcode_set());
}

#[test]
fn free_space_reads_in_whole_gigabytes_when_there_is_plenty() {
    let gb = 1u64 << 30;
    assert_eq!(storage::disk_size(960 * gb + gb / 2), "960 GB");
    assert_eq!(storage::disk_size(80 * gb), sup_core::file_size(80 * gb));
}
