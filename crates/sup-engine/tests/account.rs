//! Account, privacy and blocklist checks against Sup's in-process mock
//! server: reads only when a section opens, the cache, pacing, rate limits,
//! refusals, changes from the phone and unblocking. Synthetic data only.
//! These are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use sup_engine::account::{
    AccountChange, AccountEdit, Ask, Card, PrivacyKey, PrivacyValue, Setting,
};
use sup_engine::{Config, Engine, Request, Status, Update};
use sup_protocol::mock::{Fault, MockServer};
use sup_store::Unprotected;

const A: &str = "15550100001@s.whatsapp.net";
const B: &str = "15550100142@s.whatsapp.net";
const C: &str = "15550100177@s.whatsapp.net";

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s.register(C, "Cy Mock");
    s.seed_account(A, Some("Coffee first. القهوة أولاً"), Some("ada.mock"));
    s.seed_blocklist(A, &[C]);
    s
}

fn start(root: &Path, server: &MockServer, tweak: impl FnOnce(&mut Config)) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "alpha", Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.picture_gap = Duration::from_millis(10);
    config.account_gap = Duration::from_millis(10);
    tweak(&mut config);
    let engine = Engine::start(config, Arc::new(server.clone()), move |u| {
        let _ = tx.send(u);
    });
    Client { engine, updates }
}

impl Client {
    fn request(&self, r: Request) {
        assert!(self.engine.request(r));
    }

    fn ask(&self, ask: Ask) {
        self.request(Request::Account(ask));
    }

    fn find<T>(&self, within: Duration, mut pick: impl FnMut(&Update) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(u) => {
                    if let Some(t) = pick(&u) {
                        return Some(t);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn wait<T>(&self, what: &str, pick: impl FnMut(&Update) -> Option<T>) -> T {
        self.find(Duration::from_secs(5), pick)
            .unwrap_or_else(|| panic!("timed out waiting for {what}"))
    }

    fn pair(&self, server: &MockServer) {
        let code = self.wait("pairing code", |u| match u {
            Update::Status(Status::Pairing(c)) => Some(c.clone()),
            _ => None,
        });
        assert!(server.scan(&code, A));
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    /// The next card that matches `done`.
    fn card(&self, what: &str, done: impl Fn(&Card) -> bool) -> Card {
        self.wait(what, |u| match u {
            Update::Account(card) if done(card) => Some(card.clone()),
            _ => None,
        })
    }

    fn error(&self, what: &str) -> String {
        self.wait(what, |u| match u {
            Update::Error(e) => Some(e.clone()),
            _ => None,
        })
    }
}

fn settle() {
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
fn nothing_is_read_until_a_section_opens_and_answers_are_cached() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    settle();
    assert!(server.account_requests(A).is_empty());

    c.ask(Ask::OpenProfile);
    let card = c.card("the profile", |c| c.checked > 0);
    assert_eq!(card.name, "Ada Mock");
    assert_eq!(card.about.as_deref(), Some("Coffee first. القهوة أولاً"));
    assert_eq!(card.username.as_deref(), Some("ada.mock"));
    assert!(card.phone.as_deref().is_some_and(|p| p.contains("555")));

    c.ask(Ask::OpenPrivacy);
    let card = c.card("privacy and blocklist", |c| {
        c.privacy_checked > 0 && c.blocked_checked > 0
    });
    assert_eq!(
        card.privacy.get(PrivacyKey::LastSeen),
        Some(&PrivacyValue::Contacts)
    );
    assert_eq!(card.privacy.timer, Some(0));
    assert_eq!(
        card.blocked
            .iter()
            .map(|(j, _)| j.as_str())
            .collect::<Vec<_>>(),
        [C]
    );

    // Opening again within the refresh window reads nothing.
    c.ask(Ask::Close);
    c.ask(Ask::OpenProfile);
    c.ask(Ask::OpenPrivacy);
    settle();
    assert_eq!(
        server.account_requests(A),
        ["account", "privacy", "blocklist"]
    );
}

#[test]
fn an_old_cache_is_read_again_when_the_section_opens() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |cfg| {
        cfg.account_refresh = Duration::from_millis(50)
    });
    c.pair(&server);
    c.ask(Ask::OpenProfile);
    c.card("the profile", |c| c.checked > 0);
    std::thread::sleep(Duration::from_millis(100));
    c.ask(Ask::OpenProfile);
    settle();
    assert_eq!(server.account_requests(A), ["account", "account"]);
}

#[test]
fn a_section_opened_offline_reads_once_online() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.ask(Ask::OpenPrivacy);
    // Changes need a connection.
    c.ask(Ask::Set(Setting::Privacy(
        PrivacyKey::LastSeen,
        PrivacyValue::Nobody,
    )));
    assert!(c.error("the offline refusal").contains("offline"));
    c.pair(&server);
    c.card("privacy", |c| {
        c.privacy_checked > 0 && c.blocked_checked > 0
    });
    assert_eq!(server.account_requests(A), ["privacy", "blocklist"]);
}

#[test]
fn changes_go_one_at_a_time_and_a_newer_one_replaces_a_queued_one() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |cfg| {
        cfg.account_gap = Duration::from_millis(300)
    });
    c.pair(&server);
    c.ask(Ask::Edit(AccountEdit::Name("Ada A".into())));
    c.ask(Ask::Edit(AccountEdit::Name("Ada B".into())));
    c.ask(Ask::Edit(AccountEdit::Name("Ada C".into())));
    c.ask(Ask::Set(Setting::Privacy(
        PrivacyKey::LastSeen,
        PrivacyValue::Nobody,
    )));
    c.ask(Ask::Set(Setting::Timer(86_400)));
    let busy = c.card("queued changes", |c| c.busy("timer"));
    // Ada A on its way, Ada C in place of Ada B, then the two settings.
    assert_eq!(busy.busy, ["name", "name", "last", "timer"]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(server.account_requests(A), ["name:Ada A"]);
    let done = c.card("every change", |c| {
        c.busy.is_empty() && c.privacy.timer.is_some()
    });
    assert_eq!(done.name, "Ada C");
    assert_eq!(
        server.account_requests(A),
        ["name:Ada A", "name:Ada C", "set:last=none", "timer:86400"]
    );
    assert_eq!(server.name(A).as_deref(), Some("Ada C"));
    assert_eq!(
        server.privacy(A).get(PrivacyKey::LastSeen),
        Some(&PrivacyValue::Nobody)
    );
}

#[test]
fn bad_input_never_reaches_whatsapp() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    c.ask(Ask::Edit(AccountEdit::Name("   ".into())));
    assert!(c.error("an empty name").contains("empty"));
    c.ask(Ask::Edit(AccountEdit::Name("x".repeat(26))));
    assert!(c.error("a long name").contains("25"));
    c.ask(Ask::Edit(AccountEdit::About("y".repeat(140))));
    assert!(c.error("a long about").contains("139"));
    // My contacts except… needs a list only the phone can set.
    c.ask(Ask::Set(Setting::Privacy(
        PrivacyKey::LastSeen,
        PrivacyValue::ContactsExcept,
    )));
    assert!(c.error("a phone-only value").contains("phone"));
    c.ask(Ask::Set(Setting::Timer(3600)));
    assert!(c.error("an unknown timer").contains("phone"));
    settle();
    assert!(server.account_requests(A).is_empty());
}

#[test]
fn a_rate_limit_pauses_account_requests_and_drops_queued_changes() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    server.inject(Fault::SlowNextAccount);
    c.ask(Ask::OpenPrivacy);
    c.ask(Ask::Edit(AccountEdit::About("Later".into())));
    let e = c.error("the rate limit");
    assert!(e.contains("slow down"), "{e}");
    // A change asked during the pause is refused at once.
    c.ask(Ask::Edit(AccountEdit::About("Even later".into())));
    assert!(c.error("the pause").contains("slow down"));
    std::thread::sleep(Duration::from_millis(500));
    // The blocklist read waits out the pause; the queued change went.
    assert_eq!(server.account_requests(A), ["privacy"]);
}

#[test]
fn a_refusal_says_what_did_not_change() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    server.inject(Fault::FailNextAccount);
    c.ask(Ask::Edit(AccountEdit::About("Nope".into())));
    assert_eq!(
        c.error("the refusal"),
        "WhatsApp did not change your about. Try again later"
    );
    server.inject(Fault::FailNextAccount);
    c.ask(Ask::Set(Setting::Privacy(
        PrivacyKey::Photo,
        PrivacyValue::Nobody,
    )));
    assert_eq!(
        c.error("the refusal"),
        "WhatsApp did not change who can see your profile photo. Try again later"
    );
    assert_eq!(server.about(A).as_deref(), Some("Coffee first. القهوة أولاً"));
}

#[test]
fn changes_on_the_phone_show_at_once_without_a_request() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    c.ask(Ask::OpenPrivacy);
    c.card("privacy", |c| {
        c.privacy_checked > 0 && c.blocked_checked > 0
    });
    let before = server.account_requests(A).len();

    server.phone_sets(
        A,
        Setting::Privacy(PrivacyKey::ReadReceipts, PrivacyValue::Nobody),
    );
    c.card("receipts off", |c| {
        c.privacy.get(PrivacyKey::ReadReceipts) == Some(&PrivacyValue::Nobody)
    });
    server.phone_changes(A, AccountChange::Name("Ada Phone".into()));
    c.card("the new name", |c| c.name == "Ada Phone");
    server.phone_changes(A, AccountChange::About("مرحبا from the phone".into()));
    c.card("the new about", |c| {
        c.about.as_deref() == Some("مرحبا from the phone")
    });
    server.phone_blocks(A, B, true, true);
    let card = c.card("B blocked", |c| c.blocked.iter().any(|(j, _)| j == B));
    assert_eq!(card.blocked.len(), 2);
    server.phone_blocks(A, C, false, true);
    c.card("C unblocked", |c| c.blocked.iter().all(|(j, _)| j != C));
    settle();
    assert_eq!(server.account_requests(A).len(), before);

    // A change without names: the open section reads the list again.
    server.phone_blocks(A, C, true, false);
    c.card("the list again", |c| c.blocked.iter().any(|(j, _)| j == C));
    assert_eq!(server.account_requests(A).len(), before + 1);
    assert_eq!(server.account_requests(A).last().unwrap(), "blocklist");
}

#[test]
fn a_change_from_sup_reaches_the_other_device() {
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    let d = start(other.path(), &server, |_| {});
    d.pair(&server);
    c.ask(Ask::Set(Setting::Privacy(
        PrivacyKey::Online,
        PrivacyValue::MatchLastSeen,
    )));
    d.card("the change on the other device", |c| {
        c.privacy.get(PrivacyKey::Online) == Some(&PrivacyValue::MatchLastSeen)
    });
    c.ask(Ask::Edit(AccountEdit::About("Busy".into())));
    d.card("the about on the other device", |c| {
        c.about.as_deref() == Some("Busy")
    });
}

#[test]
fn unblocking_from_the_list_updates_it() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    c.ask(Ask::OpenPrivacy);
    c.card("the list", |c| c.blocked_checked > 0);
    assert!(server.is_blocked(C));
    c.ask(Ask::Unblock(C.into()));
    let card = c.card("C unblocked", |c| c.blocked.is_empty() && c.busy.is_empty());
    assert!(card.blocked.is_empty());
    assert!(!server.is_blocked(C));
    assert!(server.blocklist(A).is_empty());
}

#[test]
fn a_new_photo_shows_at_once_and_removing_it_clears_it() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    c.ask(Ask::Edit(AccountEdit::Photo(Some(vec![1, 2, 3]))));
    let bytes = c.wait("the new photo", |u| match u {
        Update::Pictures(p) => p.iter().find(|(j, _)| j == A).map(|(_, b)| b.clone()),
        _ => None,
    });
    assert_eq!(bytes, [1, 2, 3]);
    c.ask(Ask::Edit(AccountEdit::Photo(None)));
    let bytes = c.wait("no photo", |u| match u {
        Update::Pictures(p) => p.iter().find(|(j, _)| j == A).map(|(_, b)| b.clone()),
        _ => None,
    });
    assert!(bytes.is_empty());
    assert_eq!(server.account_requests(A), ["photo", "photo-remove"]);
}

#[test]
fn changes_wait_while_sending_is_locked() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |cfg| cfg.locked = true);
    c.pair(&server);
    c.ask(Ask::Edit(AccountEdit::Name("Locked".into())));
    c.ask(Ask::Unblock(C.into()));
    settle();
    assert!(server.account_requests(A).is_empty());
    assert!(server.is_blocked(C));
}
