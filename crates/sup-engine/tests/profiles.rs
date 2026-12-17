//! Profile checks against Sup's in-process mock server: lookups only when a
//! profile opens, the daily cache, pacing, the shared rate-limit pause,
//! full-size pictures, invite links, blocking and group details. Synthetic
//! data only. These are mock results, not live WhatsApp results.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use sup_core::{BusinessProfile, GroupInfo, ProfileInfo};
use sup_engine::{Config, Engine, ProfileCard, Request, Status, Update};
use sup_protocol::mock::{Fault, MockServer};
use sup_store::Unprotected;

const A: &str = "mock-a@s.whatsapp.net";
const B: &str = "15550100142@s.whatsapp.net";
const SHOP: &str = "15550100123@s.whatsapp.net";
/// Outside A's address book, known by an anonymous ID only.
const K: &str = "100200300400500@lid";
const G: &str = "mock-g@g.us";

struct Client {
    engine: Engine,
    updates: mpsc::Receiver<Update>,
}

fn server() -> MockServer {
    let s = MockServer::new();
    s.register(A, "Ada Mock");
    s.register(B, "Bo Mock");
    s.register(SHOP, "Mock Bakery");
    s.register_stranger(K, "Karim");
    s.group(G, "Mock group", &[A, B, K]);
    s.seed_group_info(
        G,
        GroupInfo {
            description: "Weekly plans. خطط الأسبوع".into(),
            creator: B.into(),
            created: 1_700_000_000_000,
        },
    );
    s.seed_profile(
        B,
        ProfileInfo {
            about: Some("On my way. في الطريق".into()),
            username: Some("bo.mock".into()),
            ..Default::default()
        },
    );
    s.seed_profile(
        SHOP,
        ProfileInfo {
            about: Some("Fresh bread".into()),
            verified_name: Some("Mock Bakery".into()),
            business: Some(BusinessProfile {
                description: "Bread before sunrise".into(),
                category: "Bakery".into(),
                websites: vec!["https://bakery.example".into()],
                email: "hi@bakery.example".into(),
                address: "1 Mock Street".into(),
                hours: vec!["Mon  07:00–22:00".into()],
            }),
            ..Default::default()
        },
    );
    s.seed_picture(B, "pic-b", vec![1]);
    s.seed_full_picture(B, "full-b", vec![7, 7, 7]);
    s
}

fn start(root: &Path, server: &MockServer, tweak: impl FnOnce(&mut Config)) -> Client {
    let (tx, updates) = mpsc::channel();
    let mut config = Config::new(root.to_path_buf(), "alpha", Arc::new(Unprotected));
    config.backoff = Duration::from_millis(30);
    config.picture_gap = Duration::from_millis(10);
    config.lookup_gap = Duration::from_millis(10);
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
        self.online();
    }

    /// Wait until the first sync's contacts and groups have arrived.
    fn ready(&self) {
        self.wait("group details", |u| {
            matches!(u, Update::GroupInfo { .. }).then_some(())
        });
    }

    fn online(&self) {
        self.wait("online", |u| {
            matches!(u, Update::Status(Status::Online { .. })).then_some(())
        });
    }

    /// The next card for `jid` that matches `done`.
    fn card(&self, jid: &str, done: impl Fn(&ProfileCard) -> bool) -> ProfileCard {
        self.wait("a profile", |u| match u {
            Update::Profile(card) if card.jid == jid && done(card) => Some(card.clone()),
            _ => None,
        })
    }
}

fn settle() {
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
fn nothing_is_looked_up_until_a_profile_opens() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    // Group details arrive with the group, with no extra request.
    let (info, creator) = c.wait("group details", |u| match u {
        Update::GroupInfo {
            chat,
            info,
            creator_name,
        } if chat == G => Some((info.clone(), creator_name.clone())),
        _ => None,
    });
    assert_eq!(info.description, "Weekly plans. خطط الأسبوع");
    assert_eq!(creator, "Bo Mock");
    settle();
    assert!(server.profile_lookups().is_empty());
    assert!(server.full_picture_lookups().is_empty());
    assert!(server.invite_lookups().is_empty());
}

#[test]
fn a_profile_shows_the_cache_at_once_and_is_looked_up_once_a_day() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    {
        let c = start(root.path(), &server, |_| {});
        c.pair(&server);
        c.ready();
        c.request(Request::OpenProfile(B.into()));
        // The archive answers first, while the lookup runs.
        let first = c.card(B, |_| true);
        assert_eq!(first.name, "Bo Mock");
        assert_eq!(first.book.as_deref(), Some("Bo Mock"));
        assert_eq!(first.phone.as_deref(), Some("+1 555 010 0142"));
        assert_eq!(first.groups, vec![(G.to_owned(), "Mock group".to_owned())]);
        let card = c.card(B, |c| c.checked > 0);
        assert!(!card.loading);
        assert_eq!(card.info.about.as_deref(), Some("On my way. في الطريق"));
        assert_eq!(card.info.username.as_deref(), Some("bo.mock"));
        assert_eq!(server.profile_lookups(), vec![B]);
        // Opening it again this session costs nothing.
        c.request(Request::OpenProfile(B.into()));
        c.card(B, |c| c.checked > 0);
        settle();
        assert_eq!(server.profile_lookups().len(), 1);
    }
    // After a restart the cache answers, even offline, and a profile
    // checked today is not looked up again.
    server.set_reachable(A, false);
    {
        let c = start(root.path(), &server, |_| {});
        c.request(Request::OpenProfile(B.into()));
        let card = c.card(B, |_| true);
        assert_eq!(card.info.about.as_deref(), Some("On my way. في الطريق"));
        assert!(card.checked > 0);
    }
    server.set_reachable(A, true);
    {
        let c = start(root.path(), &server, |_| {});
        c.online();
        c.request(Request::OpenProfile(B.into()));
        c.card(B, |_| true);
        settle();
        assert_eq!(server.profile_lookups().len(), 1);
    }
    // A day later it is looked up again.
    let c = start(root.path(), &server, |cfg| cfg.profile_refresh = 0);
    c.online();
    c.request(Request::OpenProfile(B.into()));
    c.card(B, |c| !c.loading && c.checked > 0);
    settle();
    assert_eq!(server.profile_lookups(), vec![B, B]);
}

#[test]
fn business_details_and_unsaved_people_show_on_the_card() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    c.ready();
    c.request(Request::OpenProfile(SHOP.into()));
    let shop = c.card(SHOP, |c| c.checked > 0);
    let business = shop.info.business.expect("a business");
    assert_eq!(business.category, "Bakery");
    assert_eq!(business.websites, vec!["https://bakery.example".to_owned()]);
    assert_eq!(shop.info.verified_name.as_deref(), Some("Mock Bakery"));

    // Someone outside the address book, known by an anonymous ID only.
    c.request(Request::OpenProfile(K.into()));
    let k = c.card(K, |c| c.checked > 0);
    assert_eq!(k.book, None);
    assert_eq!(k.push.as_deref(), Some("Karim"));
    assert_eq!(k.name, "~ Karim");
    assert_eq!(k.phone, None, "the number stays hidden");
    assert_eq!(k.groups.len(), 1);
}

#[test]
fn profile_lookups_are_paced() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |cfg| {
        cfg.lookup_gap = Duration::from_millis(500)
    });
    c.pair(&server);
    c.request(Request::OpenProfile(B.into()));
    c.request(Request::OpenProfile(SHOP.into()));
    std::thread::sleep(Duration::from_millis(250));
    // The second lookup waits for the gap.
    assert_eq!(server.profile_lookups(), vec![B]);
    c.card(SHOP, |c| c.checked > 0);
    assert_eq!(server.profile_lookups(), vec![B, SHOP]);
}

#[test]
fn a_rate_limit_pauses_profile_and_picture_lookups() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    server.inject(Fault::SlowNextProfile);
    c.request(Request::OpenProfile(B.into()));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(server.profile_lookups(), vec![B]);
    // Neither the retry nor other lookups run for minutes.
    c.request(Request::OpenProfile(SHOP.into()));
    c.request(Request::FullPicture(B.into()));
    c.request(Request::Pictures(vec![SHOP.into()]));
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(server.profile_lookups(), vec![B]);
    assert!(server.full_picture_lookups().is_empty());
    assert!(server.picture_lookups().is_empty());
    // The card still shows, marked as loading.
    let card = c.card(SHOP, |_| true);
    assert!(card.loading);
}

#[test]
fn a_picture_rate_limit_also_pauses_profile_lookups() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    server.inject(Fault::SlowNextPicture);
    c.request(Request::Pictures(vec![B.into()]));
    std::thread::sleep(Duration::from_millis(300));
    c.request(Request::OpenProfile(B.into()));
    std::thread::sleep(Duration::from_millis(800));
    assert!(server.profile_lookups().is_empty());
}

#[test]
fn full_pictures_are_looked_up_on_request_and_cached() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    {
        let c = start(root.path(), &server, |_| {});
        c.pair(&server);
        c.request(Request::FullPicture(B.into()));
        let bytes = c.wait("a full picture", |u| match u {
            Update::FullPicture { jid, bytes } if jid == B => Some(bytes.clone()),
            _ => None,
        });
        assert_eq!(bytes, vec![7, 7, 7]);
        assert_eq!(server.full_picture_lookups(), vec![B]);
        // No small-picture lookup ran for it.
        assert!(server.picture_lookups().is_empty());
    }
    let c = start(root.path(), &server, |_| {});
    c.request(Request::FullPicture(B.into()));
    let bytes = c.wait("a cached full picture", |u| match u {
        Update::FullPicture { jid, bytes } if jid == B => Some(bytes.clone()),
        _ => None,
    });
    assert_eq!(bytes, vec![7, 7, 7]);
    settle();
    assert_eq!(server.full_picture_lookups().len(), 1);
}

#[test]
fn invite_links_and_blocks_run_only_on_request() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |_| {});
    c.pair(&server);
    c.request(Request::InviteLink(G.into()));
    let link = c.wait("an invite link", |u| match u {
        Update::InviteLink { chat, link } if chat == G => Some(link.clone()),
        _ => None,
    });
    assert_eq!(link.as_deref(), Some("https://chat.whatsapp.com/mockggus"));
    // Asking again serves the link from memory.
    c.request(Request::InviteLink(G.into()));
    c.wait("the same link", |u| {
        matches!(u, Update::InviteLink { chat, .. } if chat == G).then_some(())
    });
    assert_eq!(server.invite_lookups().len(), 1);

    c.request(Request::OpenProfile(K.into()));
    c.card(K, |c| c.checked > 0);
    assert!(!server.is_blocked(K));
    c.request(Request::Block {
        jid: K.into(),
        block: true,
    });
    assert!(c.card(K, |c| c.blocked).blocked);
    assert!(server.is_blocked(K));
    c.request(Request::Block {
        jid: K.into(),
        block: false,
    });
    c.card(K, |c| !c.blocked);
    assert!(!server.is_blocked(K));
}

#[test]
fn blocking_waits_for_unlock() {
    let root = tempfile::tempdir().unwrap();
    let server = server();
    let c = start(root.path(), &server, |cfg| cfg.locked = true);
    c.pair(&server);
    c.request(Request::Block {
        jid: K.into(),
        block: true,
    });
    settle();
    assert!(!server.is_blocked(K));
}
