//! Settings → Account and Privacy with synthetic engine cards. No network.

use super::*;
use slint::Model;
use sup_engine::account::{
    AccountEdit, Ask, Card, PrivacyKey, PrivacySettings, PrivacyValue, Setting, StatusAudience,
};
use sup_engine::{Request, Update};

struct Log(Rc<RefCell<Vec<Request>>>);

impl backend::Backend for Log {
    fn request(&self, r: Request) -> bool {
        self.0.borrow_mut().push(r);
        true
    }
}

struct Setup {
    app: App,
    state: Rc<RefCell<Inbox>>,
    log: Rc<RefCell<Vec<Request>>>,
}

fn setup() -> Setup {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state.borrow_mut().set_backend(Box::new(Log(log.clone())));
    app.show().unwrap();
    Setup { app, state, log }
}

impl Setup {
    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn act(&self, action: &str, value: &str) {
        self.state
            .borrow_mut()
            .account_act(&self.app, action, value);
    }

    fn card(&self, card: Card) {
        self.state
            .borrow_mut()
            .apply(&self.app, Update::Account(card));
    }
}

const ME: &str = "15550100001@s.whatsapp.net";
const BLOCKED: &str = "15550100177@s.whatsapp.net";

fn card() -> Card {
    let mut privacy = PrivacySettings::default();
    privacy.set(PrivacyKey::LastSeen, PrivacyValue::ContactsExcept);
    privacy.set(PrivacyKey::Online, PrivacyValue::MatchLastSeen);
    privacy.set(PrivacyKey::Photo, PrivacyValue::Contacts);
    privacy.set(PrivacyKey::About, PrivacyValue::Everyone);
    privacy.set(PrivacyKey::Groups, PrivacyValue::Contacts);
    privacy.set(PrivacyKey::ReadReceipts, PrivacyValue::Everyone);
    privacy.set(PrivacyKey::Calls, PrivacyValue::Known);
    privacy.timer = Some(7 * 24 * 60 * 60);
    Card {
        jid: ME.into(),
        phone: Some("+1 555 010 0001".into()),
        name: "سارة Mock".into(),
        about: Some("Coffee first. القهوة أولاً".into()),
        username: Some("sara.mock".into()),
        checked: 1_765_000_000_000,
        privacy,
        status: Some(StatusAudience::ContactsExcept),
        privacy_checked: 1_765_000_000_000,
        blocked: vec![(BLOCKED.into(), "Cy Mock".into())],
        blocked_checked: 1_765_000_000_000,
        blocked_chats: vec![],
        busy: vec![],
        online: true,
    }
}

#[test]
fn opening_a_section_asks_the_engine_and_shows_the_card() {
    let s = setup();
    s.act("open-profile", "");
    s.act("open-privacy", "");
    s.act("close", "");
    assert_eq!(
        s.requests(),
        [
            Request::Account(Ask::OpenProfile),
            Request::Account(Ask::OpenPrivacy),
            Request::Account(Ask::Close),
        ]
    );
    s.card(card());
    let g = s.app.global::<Account>();
    assert_eq!(g.get_name(), "سارة Mock");
    assert_eq!(g.get_about(), "Coffee first. القهوة أولاً");
    assert_eq!(g.get_phone(), "+1 555 010 0001");
    assert_eq!(g.get_username(), "sara.mock");
    assert_eq!(g.get_initials(), "سM");
    assert!(!g.get_read_only());
    assert!(g.get_privacy_known());
    let rows = g.get_rows();
    assert_eq!(rows.row_count(), 5);
    let last = rows.row_data(0).unwrap();
    assert_eq!(last.key, "last");
    assert_eq!(last.current, 3);
    assert_eq!(last.settable, 3);
    assert_eq!(last.options.row_data(3).unwrap(), "My contacts except…");
    assert!(last.note.contains("phone"));
    let online = rows.row_data(1).unwrap();
    assert_eq!(online.current, 1);
    assert_eq!(g.get_timer(), 2);
    assert!(g.get_silence_unknown());
    assert_eq!(g.get_status_audience(), "My contacts except…");
    let blocked = g.get_blocked();
    assert_eq!(blocked.row_count(), 1);
    assert_eq!(blocked.row_data(0).unwrap().name, "Cy Mock");
    assert_eq!(blocked.row_data(0).unwrap().phone, "+1 555 010 0177");
}

#[test]
fn controls_become_one_request_each() {
    let s = setup();
    s.card(card());
    s.act("name", "Mona");
    s.act("about", "");
    s.act("remove-photo", "");
    s.act("set", "last=2");
    // The phone-only value shows but is never sent.
    s.act("set", "last=3");
    s.act("set", "nonsense=1");
    s.act("timer", "1");
    s.act("silence", "off");
    s.act("unblock", BLOCKED);
    assert_eq!(
        s.requests(),
        [
            Request::Account(Ask::Edit(AccountEdit::Name("Mona".into()))),
            Request::Account(Ask::Edit(AccountEdit::About(String::new()))),
            Request::Account(Ask::Edit(AccountEdit::Photo(None))),
            Request::Account(Ask::Set(Setting::Privacy(
                PrivacyKey::LastSeen,
                PrivacyValue::Nobody
            ))),
            Request::Account(Ask::Set(Setting::Timer(86_400))),
            Request::Account(Ask::Set(Setting::Privacy(
                PrivacyKey::Calls,
                PrivacyValue::Everyone
            ))),
            Request::Account(Ask::Unblock(BLOCKED.into())),
        ]
    );
}

#[test]
fn the_read_receipts_switch_sets_whatsapp_too() {
    let s = setup();
    s.act("receipts", "off");
    assert_eq!(
        s.requests(),
        [Request::Account(Ask::Set(Setting::Privacy(
            PrivacyKey::ReadReceipts,
            PrivacyValue::Nobody
        )))]
    );
    let mut c = card();
    c.busy = vec!["readreceipts".into()];
    s.card(c);
    assert!(s.app.global::<Account>().get_receipts_busy());
}

#[test]
fn requests_in_flight_show_as_saving() {
    let s = setup();
    let mut c = card();
    c.busy = vec![
        "name".into(),
        "photo".into(),
        "last".into(),
        format!("unblock:{BLOCKED}"),
    ];
    s.card(c);
    let g = s.app.global::<Account>();
    assert!(g.get_busy_name());
    assert!(g.get_busy_photo());
    assert!(!g.get_busy_about());
    assert!(g.get_rows().row_data(0).unwrap().busy);
    assert!(!g.get_rows().row_data(1).unwrap().busy);
    assert!(g.get_blocked().row_data(0).unwrap().busy);
}

#[test]
fn before_the_first_answer_the_sections_say_so() {
    let s = setup();
    let mut c = card();
    c.privacy = PrivacySettings::default();
    c.privacy_checked = 0;
    c.blocked = vec![];
    c.blocked_checked = 0;
    c.checked = 0;
    c.online = false;
    s.card(c);
    let g = s.app.global::<Account>();
    assert!(!g.get_privacy_known());
    assert_eq!(g.get_rows().row_count(), 0);
    assert_eq!(g.get_timer(), -1);
    assert!(!g.get_calls_known());
    assert!(!g.get_blocked_known());
    assert_eq!(
        g.get_profile_status(),
        "Sup reads your profile when it's online"
    );
}

#[test]
fn the_own_photo_shows_when_it_arrives() {
    let s = setup();
    s.card(card());
    assert!(!s.app.global::<Account>().get_has_photo());
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 120, 90, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    s.state.borrow_mut().apply(
        &s.app,
        Update::Pictures(vec![(ME.into(), png.into_inner())]),
    );
    assert!(s.app.global::<Account>().get_has_photo());
    s.state
        .borrow_mut()
        .apply(&s.app, Update::Pictures(vec![(ME.into(), vec![])]));
    assert!(!s.app.global::<Account>().get_has_photo());
}

#[test]
fn the_offline_demo_shows_no_account() {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    state.borrow_mut().account_act(&app, "open-profile", "");
    let g = app.global::<Account>();
    assert!(g.get_read_only());
    assert_eq!(
        g.get_profile_status(),
        "The offline demo has no WhatsApp account"
    );
}
