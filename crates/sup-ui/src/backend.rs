//! Connects the UI to the engine. `--mock` runs the engine against Sup's
//! in-process mock server with two scripted contacts. Nothing leaves the
//! machine and no WhatsApp account is involved.

use crate::{App, inbox::Inbox};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};
use sup_core::Chat;
use sup_engine::{Config, Engine, Request, Update};
use sup_protocol::mock::{MockServer, spawn_bot};

/// Where UI requests go. The engine in the app, a recorder in tests.
pub trait Backend {
    fn request(&self, request: Request) -> bool;
}

impl Backend for Engine {
    fn request(&self, request: Request) -> bool {
        Engine::request(self, request)
    }
}

pub const ME: &str = "mock-you@s.whatsapp.net";
pub const MIRA: &str = "mock-mira@s.whatsapp.net";
pub const SAM: &str = "mock-sam@s.whatsapp.net";
pub const GROUP: &str = "mock-group@g.us";
/// Synthetic people for profiles. The numbers are in the 555-01xx range,
/// which is reserved for fiction.
pub const LAYLA: &str = "15550100142@s.whatsapp.net";
pub const BAKERY: &str = "15550100123@s.whatsapp.net";
/// Not in the address book, known only by an anonymous ID.
pub const KARIM: &str = "100200300400500@lid";
/// Not in the address book, with a number.
pub const OMAR: &str = "15550100177@s.whatsapp.net";

/// Indexing for search by meaning waits on battery and in battery saver.
fn on_battery() -> bool {
    let power = sup_platform::power();
    power.on_battery || power.saver
}

/// The chats mock mode starts with, before the archive loads.
pub fn mock_chats() -> Vec<Chat> {
    let mut mira = Chat::new("Mira (mock)", &sup_core::picture_key(MIRA), &[]);
    mira.jid = MIRA.into();
    let mut group = Chat::new("Mock group", &sup_core::picture_key(GROUP), &[]);
    group.jid = GROUP.into();
    group.group = true;
    vec![mira, group]
}

type Handle = (slint::Weak<App>, Rc<RefCell<Inbox>>);

thread_local! {
    static UI: RefCell<Option<Handle>> = const { RefCell::new(None) };
    /// The mock server, for scripted bursts (see [`mock_burst`]) and
    /// screenshot stages that hold uploads.
    static MOCK: RefCell<Option<MockServer>> = const { RefCell::new(None) };
}

/// Whether mock mode runs in this window.
pub fn mock_running() -> bool {
    MOCK.with(|m| m.borrow().is_some())
}

/// Mira sends `count` messages within about a second, as after a long
/// time offline. For `SUP_PERF`. Each text is unique.
pub fn mock_burst(count: usize) {
    let Some(server) = MOCK.with(|m| m.borrow().clone()) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("sup-mock-burst".into())
        .spawn(move || {
            for i in 0..count {
                server.send_as(MIRA, ME, &format!("Burst {i} · رسالة {i}"), None);
                if i % 100 == 99 {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });
}

/// Our own messages with receipts, for screenshots of message info and
/// voice notes. A group message from our phone that Mira and Layla read,
/// Sam and Karim got and Omar has not. In Mira's chat, our voice note she
/// played, one she only got, and a new one from her. Mock mode only.
pub fn mock_receipts() {
    use sup_protocol::{Event, Incoming, Receipt};
    let Some(server) = MOCK.with(|m| m.borrow().clone()) else {
        return;
    };
    let now = sup_protocol::now_ms();
    let ours = |id: &str, chat: &str, text: &str, ago: i64| Incoming {
        id: id.into(),
        chat: chat.into(),
        sender: ME.into(),
        sender_name: "You".into(),
        from_me: true,
        text: text.into(),
        ts: now - ago,
        ..Default::default()
    };
    let receipt = |chat: &str, id: &str, from: &str, status: Receipt, ago: i64| Event::Receipt {
        chat: chat.into(),
        id: id.into(),
        from: from.into(),
        status,
        ts: now - ago,
    };
    let ride = "mock-mine-ride";
    server.push(
        ME,
        Event::Message(ours(
            ride,
            GROUP,
            "Ride at 7 tomorrow? I'll bring the map 🗺️ الخريطة معايا",
            12 * 60_000,
        )),
    );
    for (from, read, ago) in [
        (MIRA, true, 9 * 60_000),
        (LAYLA, true, 4 * 60_000),
        (SAM, false, 11 * 60_000),
        (KARIM, false, 10 * 60_000),
    ] {
        server.push(
            ME,
            receipt(GROUP, ride, from, Receipt::Delivered, ago + 30_000),
        );
        if read {
            server.push(ME, receipt(GROUP, ride, from, Receipt::Read, ago));
        }
    }
    let note = |seconds: f32, seed: u32| {
        crate::voice::finish(&crate::voice::synthetic_speech(
            seconds,
            crate::voice::RATE,
            seed,
        ))
        .ok()
    };
    let voice = |n: &crate::voice::Note| sup_core::MediaInfo {
        kind: sup_core::MediaKind::Voice,
        mime: "audio/ogg; codecs=opus".into(),
        size: n.bytes.len() as u64,
        duration: n.seconds,
        waveform: n.waveform.clone(),
        handle: "mock-seed-ptt-9".into(),
        ..Default::default()
    };
    let (Some(a), Some(b), Some(c)) = (note(5.0, 7), note(3.0, 9), note(7.0, 11)) else {
        return;
    };
    let heard = "mock-mine-heard";
    server.push(
        ME,
        Event::Message(Incoming {
            media: Some(voice(&a)),
            ..ours(heard, MIRA, "", 6 * 60_000)
        }),
    );
    server.push(ME, receipt(MIRA, heard, MIRA, Receipt::Played, 5 * 60_000));
    let waiting = "mock-mine-waiting";
    server.push(
        ME,
        Event::Message(Incoming {
            media: Some(voice(&b)),
            ..ours(waiting, MIRA, "", 3 * 60_000)
        }),
    );
    server.push(
        ME,
        receipt(MIRA, waiting, MIRA, Receipt::Delivered, 2 * 60_000),
    );
    server.push(
        ME,
        Event::Message(Incoming {
            id: "mock-new-voice".into(),
            chat: MIRA.into(),
            chat_name: "Mira (mock)".into(),
            sender: MIRA.into(),
            sender_name: "Mira (mock)".into(),
            ts: now - 60_000,
            media: Some(voice(&c)),
            ..Default::default()
        }),
    );
}

/// Synthetic votes and answers from group members on our newest poll and
/// event in the mock group, for screenshots.
pub fn mock_answers(poll: Option<String>, event: Option<String>) {
    use sup_protocol::{Event, Rsvp};
    let Some(server) = MOCK.with(|m| m.borrow().clone()) else {
        return;
    };
    let now = sup_protocol::now_ms();
    if let Some(id) = poll {
        for (voter, option) in [
            (LAYLA, "The bridge · الكوبري"),
            (OMAR, "The bridge · الكوبري"),
            (KARIM, "Café Riche"),
        ] {
            server.push(
                ME,
                Event::PollVote {
                    chat: GROUP.into(),
                    id: id.clone(),
                    voter: voter.into(),
                    options: vec![option.into()],
                    ts: now,
                },
            );
        }
    }
    if let Some(id) = event {
        for (who, response) in [
            (LAYLA, Rsvp::Going),
            (OMAR, Rsvp::Going),
            (KARIM, Rsvp::Maybe),
        ] {
            server.push(
                ME,
                Event::EventResponse {
                    chat: GROUP.into(),
                    id: id.clone(),
                    responder: who.into(),
                    response,
                    ts: now,
                },
            );
        }
    }
}

/// A voice or video call from Mira rings out while Sup runs, for
/// screenshots and checks of missed calls. Synthetic.
pub fn mock_missed_call(video: bool) {
    if let Some(server) = MOCK.with(|m| m.borrow().clone()) {
        server.missed_call(ME, MIRA, video);
    }
}

/// The mock server for the engine. A connection waits while the seed
/// thread holds a clone of `seeding`; it lets go when done or if it fails.
struct Seeded {
    server: MockServer,
    seeding: Arc<()>,
}

impl sup_protocol::Connector for Seeded {
    fn connect(&self, token: Option<String>) -> sup_protocol::Link {
        while Arc::strong_count(&self.seeding) > 1 {
            std::thread::sleep(Duration::from_millis(5));
        }
        sup_protocol::Connector::connect(&self.server, token)
    }
}

/// Updates from the engine waiting for the UI thread, oldest first.
static INCOMING: std::sync::Mutex<Vec<Update>> = std::sync::Mutex::new(Vec::new());
/// A drain is queued on the event loop.
static DRAINING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    /// Updates taken from [`INCOMING`] that did not fit the last slice.
    static TAKEN: RefCell<std::collections::VecDeque<Update>> = RefCell::default();
}

/// UI time one drain may take before input and frames get a turn.
const SLICE: Duration = Duration::from_millis(12);

/// Queue an engine update for the UI thread. Updates that arrive close
/// together apply as one batch, so the side list renders once per batch
/// instead of once per update.
fn deliver(update: Update) {
    crate::mcp::observe(&update);
    if matches!(update, Update::State(_)) {
        crate::perf::mark("engine_state");
    }
    INCOMING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(update);
    // Before the window exists there is no event loop to wake; the first
    // drain after it starts takes what waited.
    if !DRAINING.swap(true, std::sync::atomic::Ordering::AcqRel)
        && slint::invoke_from_event_loop(drain).is_err()
    {
        DRAINING.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Apply queued updates in order for up to [`SLICE`], then render. The
/// rest go on after pending input and frames.
fn drain() {
    DRAINING.store(false, std::sync::atomic::Ordering::Release);
    crate::perf::mark_once("first_drain");
    let fresh = std::mem::take(&mut *INCOMING.lock().unwrap_or_else(|e| e.into_inner()));
    TAKEN.with(|t| t.borrow_mut().extend(fresh));
    let Some((weak, state)) = UI.with(|ui| ui.borrow().clone()) else {
        return;
    };
    let Some(app) = weak.upgrade() else { return };
    let start = std::time::Instant::now();
    state.borrow_mut().begin_batch();
    while start.elapsed() < SLICE {
        let Some(update) = TAKEN.with(|t| t.borrow_mut().pop_front()) else {
            break;
        };
        let seen = crate::background::Seen::of(&update);
        state.borrow_mut().apply(&app, update);
        crate::background::observe(seen);
    }
    state.borrow_mut().end_batch(&app);
    if TAKEN.with(|t| !t.borrow().is_empty()) {
        slint::Timer::single_shot(Duration::ZERO, drain);
    }
}

/// A local chat that explains the live test. It never syncs.
pub fn live_chats() -> Vec<Chat> {
    let mut about = Chat::new("About this test", "", &[]);
    for line in [
        "This is a test build linked to your own WhatsApp account.",
        "Sending is on. Send your first message to yourself or a trusted contact.",
        "Sup sends read receipts only for new messages in the open chat while this window is in front, and spaces sends a second apart.",
        "Sup never shows you as online, so your phone keeps its notifications.",
        "If WhatsApp blocks or replaces the session, Sup stops and does not retry on its own.",
        "Photos and stickers load as they scroll into view. Voice notes, videos and documents download when you open them.",
    ] {
        about.push(|id| sup_core::Message::new(id, "Sup", line, false, ""));
    }
    vec![about]
}

/// Render a pairing code as a QR image.
#[cfg(feature = "live")]
pub fn qr_image(code: &str) -> slint::Image {
    use slint::{Rgba8Pixel, SharedPixelBuffer};
    let Ok(qr) = qrcode::QrCode::new(code.as_bytes()) else {
        return slint::Image::default();
    };
    let width = qr.width();
    let colors = qr.to_colors();
    let (quiet, scale) = (4usize, 6usize);
    let side = (width + quiet * 2) * scale;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(side as u32, side as u32);
    let pixels = buffer.make_mut_slice();
    for (i, px) in pixels.iter_mut().enumerate() {
        let (x, y) = ((i % side) / scale, (i / side) / scale);
        let dark = x >= quiet
            && y >= quiet
            && x < quiet + width
            && y < quiet + width
            && colors[(y - quiet) * width + (x - quiet)] == qrcode::Color::Dark;
        let v = if dark { 0 } else { 255 };
        *px = Rgba8Pixel {
            r: v,
            g: v,
            b: v,
            a: 255,
        };
    }
    slint::Image::from_rgba8(buffer)
}

#[cfg(not(feature = "live"))]
pub fn qr_image(_code: &str) -> slint::Image {
    slint::Image::default()
}

/// The protocol session files whatsapp-rust keeps in the account folder.
/// They go after WhatsApp unlinks this PC. See [`sup_store::take_unlinked`].
#[cfg_attr(not(feature = "live"), allow(dead_code))]
pub const SESSION_FILES: [&str; 1] = ["whatsapp.db"];

/// Link the owner's WhatsApp account through whatsapp-rust. Data lives in
/// its own folder, apart from mock mode. Sends are paced a second apart.
/// The diagnostics log is `<data>/live/sup.log`. See [`crate::diagnostics`].
#[cfg(feature = "live")]
pub fn start_live(app: &App, state: &Rc<RefCell<Inbox>>) {
    UI.with(|ui| *ui.borrow_mut() = Some((app.as_weak(), state.clone())));
    let root = sup_platform::data_dir().join("live");
    let dir = root.join("accounts").join("whatsapp");
    let session = dir.join(SESSION_FILES[0]);
    let started = std::fs::create_dir_all(&dir)
        .map_err(sup_store::StoreError::from)
        .and_then(|_| {
            crate::diagnostics::start(&root.join("sup.log"));
            // After an unlink, link again from scratch. History stays.
            if sup_store::take_unlinked(&dir, &SESSION_FILES)? {
                log::info!(target: "sup", "Cleared the session WhatsApp unlinked");
            }
            // The same key protects Sup's session file and whatsapp-rust's.
            sup_store::KeyFiles::new(&dir, &sup_store::WindowsUser)
                .load_or_create_for("session", &[&session, &dir.join("session.db")])
        });
    let key = match started {
        Ok(key) => key,
        Err(e) => {
            let advice = e.advice().to_string();
            state.borrow_mut().apply(
                app,
                Update::StoreFailed {
                    reason: e.to_string(),
                    advice,
                    folder: dir,
                },
            );
            return;
        }
    };
    // whatsapp-rust keeps its own tables in a separate file under the same key.
    let connector = sup_wa::WhatsApp::new(session, &key);
    let mut config = Config::new(root, "whatsapp", Arc::new(sup_store::WindowsUser));
    config.send_gap = Duration::from_secs(1);
    // "Wi-Fi only" auto-download waits on metered connections.
    config.metered = Arc::new(sup_platform::metered);
    config.meaning.pause = Arc::new(on_battery);
    // Sending is on. The engine still spaces sends a second apart and stops
    // without retrying when WhatsApp blocks or replaces the session.
    config.locked = false;
    let engine = Engine::start(config, Arc::new(connector), deliver);
    crate::mcp::engine(engine.remote());
    state.borrow_mut().set_backend(Box::new(engine));
}

#[cfg(not(feature = "live"))]
pub fn start_live(app: &App, state: &Rc<RefCell<Inbox>>) {
    state.borrow().notify(
        app,
        "This build has no live mode. Build with --features live",
    );
}

/// Synthetic media in Mira's chat: a photo, a document, a voice note, a
/// sticker, a photo the server no longer has, an audio file and, where
/// Media Foundation can write them, a video with sound and a GIF. The files are generated,
/// so mock mode needs no assets and no network. Fixed IDs keep restarts
/// from adding copies.
pub fn seed_media(server: &MockServer) {
    use sup_core::{MediaInfo, MediaKind};
    let photo = crate::attach::sample_png(960, 640, 0);
    let sticker = crate::attach::sample_webp(256);
    let voice = crate::audio::tone_wav(3.0, 16_000);
    let notes = "Synthetic notes for Sup's mock mode.
ملاحظات تجريبية.
"
    .as_bytes()
    .to_vec();
    let base = sup_protocol::now_ms() - 3_600_000;
    let item = |n: i64, text: &str, info: MediaInfo| sup_protocol::Incoming {
        id: format!("mock-seed-{n}"),
        chat: MIRA.into(),
        chat_name: "Mira (mock)".into(),
        sender: MIRA.into(),
        sender_name: "Mira (mock)".into(),
        text: text.into(),
        ts: base + n * 60_000,
        media: Some(info),
        ..Default::default()
    };
    let mut messages = vec![
        item(
            1,
            "The view from the office 🌇 المنظر",
            MediaInfo {
                kind: MediaKind::Photo,
                mime: "image/png".into(),
                size: photo.len() as u64,
                width: 960,
                height: 640,
                thumbnail: crate::attach::thumbnail_of(&photo),
                handle: "mock-seed-photo".into(),
                ..Default::default()
            },
        ),
        item(
            2,
            "",
            MediaInfo {
                kind: MediaKind::Document,
                mime: "text/plain".into(),
                size: notes.len() as u64,
                file_name: "Synthetic notes.txt".into(),
                handle: "mock-seed-doc".into(),
                ..Default::default()
            },
        ),
        item(
            3,
            "",
            MediaInfo {
                kind: MediaKind::Voice,
                mime: "audio/wav".into(),
                size: voice.len() as u64,
                duration: 3,
                handle: "mock-seed-voice".into(),
                ..Default::default()
            },
        ),
        item(
            4,
            "",
            MediaInfo {
                kind: MediaKind::Sticker,
                mime: "image/webp".into(),
                size: sticker.len() as u64,
                width: 256,
                height: 256,
                handle: "mock-seed-sticker".into(),
                ..Default::default()
            },
        ),
        item(
            5,
            "An old photo",
            MediaInfo {
                kind: MediaKind::Photo,
                mime: "image/png".into(),
                size: 48_000,
                thumbnail: crate::attach::thumbnail_of(&crate::attach::sample_png(96, 64, 90)),
                handle: "mock-seed-expired".into(),
                ..Default::default()
            },
        ),
    ];
    let music = crate::audio::tone_wav(24.0, 22_050);
    messages.push(item(
        6,
        "",
        MediaInfo {
            kind: MediaKind::Audio,
            mime: "audio/wav".into(),
            size: music.len() as u64,
            duration: 24,
            file_name: "Synthetic theme — لحن تجريبي.wav".into(),
            handle: "mock-seed-audio".into(),
            ..Default::default()
        },
    ));
    server.seed_media("mock-seed-audio", music);
    let clips = [
        (
            7,
            "Trail clip — مقطع",
            480,
            270,
            5.0,
            false,
            "mock-seed-video",
        ),
        (8, "", 320, 320, 2.0, true, "mock-seed-gif"),
    ];
    for (n, caption, width, height, seconds, gif, handle) in clips {
        let Ok(video) = crate::video::sample_mp4(width, height, seconds, !gif) else {
            continue;
        };
        messages.push(item(
            n,
            caption,
            MediaInfo {
                kind: MediaKind::Video,
                mime: "video/mp4".into(),
                size: video.len() as u64,
                duration: seconds as u32,
                width,
                height,
                thumbnail: crate::attach::thumbnail_of(&crate::video::sample_poster(width, height)),
                handle: handle.into(),
                gif,
                ..Default::default()
            },
        ));
        server.seed_media(handle, video);
    }
    // Two voice notes in a row, encoded as WhatsApp sends them, so the
    // second plays after the first. Then an animated sticker.
    for (n, seconds, seed) in [(9, 4.0, 1), (10, 6.0, 4)] {
        let pcm = crate::voice::synthetic_speech(seconds, crate::voice::RATE, seed);
        let Ok(note) = crate::voice::finish(&pcm) else {
            continue;
        };
        let handle = format!("mock-seed-ptt-{n}");
        messages.push(item(
            n,
            "",
            MediaInfo {
                kind: MediaKind::Voice,
                mime: "audio/ogg; codecs=opus".into(),
                size: note.bytes.len() as u64,
                duration: note.seconds,
                waveform: note.waveform,
                handle: handle.clone(),
                ..Default::default()
            },
        ));
        server.seed_media(&handle, note.bytes);
    }
    let animated = crate::attach::sample_animated_webp(256, 12);
    messages.push(item(
        11,
        "",
        MediaInfo {
            kind: MediaKind::Sticker,
            mime: "image/webp".into(),
            size: animated.len() as u64,
            width: 256,
            height: 256,
            animated: true,
            handle: "mock-seed-animated".into(),
            ..Default::default()
        },
    ));
    server.seed_media("mock-seed-animated", animated);
    // Two stickers from one pack, named in their files, so the sticker tab
    // groups them.
    let pack = sup_store::PackInfo {
        id: "mock.shapes".into(),
        name: "Mock shapes".into(),
        publisher: "Sup test".into(),
    };
    for (n, edge, color) in [(12, 256, [255, 138, 101]), (13, 240, [129, 199, 255])] {
        let file = crate::attach::sample_pack_sticker(edge, color, &pack);
        let handle = format!("mock-seed-pack-{n}");
        messages.push(item(
            n,
            "",
            MediaInfo {
                kind: MediaKind::Sticker,
                mime: "image/webp".into(),
                size: file.len() as u64,
                width: edge,
                height: edge,
                handle: handle.clone(),
                ..Default::default()
            },
        ));
        server.seed_media(&handle, file);
    }
    server.seed_media("mock-seed-photo", photo);
    server.seed_media("mock-seed-doc", notes);
    server.seed_media("mock-seed-voice", voice);
    server.seed_media("mock-seed-sticker", sticker);
    server.expire_media("mock-seed-expired");
    messages.extend(seed_people(server, base));
    server.seed_history(ME, messages, 10);
    // Mira and the group have pictures; Sam shows initials.
    server.seed_picture(
        MIRA,
        "mock-pic-mira",
        include_bytes!("../../../assets/demo/lina.jpg").to_vec(),
    );
    server.seed_picture(
        GROUP,
        "mock-pic-group",
        crate::attach::sample_png(96, 96, 40),
    );
}

/// Synthetic profiles: about text, usernames, a business, group details and
/// two people outside the address book who write in the group. Returns
/// their history messages.
pub fn seed_people(server: &MockServer, base: i64) -> Vec<sup_protocol::Incoming> {
    use sup_core::{BusinessProfile, GroupInfo, ProfileInfo};
    let day = 24 * 60 * 60 * 1000;
    server.seed_profile(
        MIRA,
        ProfileInfo {
            about: Some("Designing calm software. تصميم هادئ".into()),
            username: Some("mira.designs".into()),
            ..Default::default()
        },
    );
    server.seed_profile(
        LAYLA,
        ProfileInfo {
            about: Some("في الطريق 🚲 On my way".into()),
            username: Some("layla.m".into()),
            ..Default::default()
        },
    );
    server.seed_profile(
        KARIM,
        ProfileInfo {
            about: Some("Hey there! I am using WhatsApp.".into()),
            ..Default::default()
        },
    );
    server.seed_profile(
        BAKERY,
        ProfileInfo {
            about: Some("Fresh bread every morning".into()),
            verified_name: Some("Nile Bakery".into()),
            business: Some(BusinessProfile {
                description:
                    "Sourdough, simit and baladi bread, baked before sunrise. عيش بلدي طازة كل يوم."
                        .into(),
                category: "Bakery".into(),
                websites: vec!["https://nilebakery.example".into()],
                email: "hello@nilebakery.example".into(),
                address: "14 Corniche Road, Maadi, Cairo".into(),
                hours: vec![
                    "Sat  07:00–22:00".into(),
                    "Sun  07:00–22:00".into(),
                    "Mon  07:00–22:00".into(),
                    "Fri  Open 24 hours".into(),
                ],
            }),
            ..Default::default()
        },
    );
    let portrait = |name: &str| match name {
        "layla" => include_bytes!("../../../assets/demo/sara.jpg").to_vec(),
        "karim" => include_bytes!("../../../assets/demo/youssef.jpg").to_vec(),
        _ => include_bytes!("../../../assets/demo/city.jpg").to_vec(),
    };
    server.seed_picture(LAYLA, "mock-pic-layla", portrait("layla"));
    server.seed_picture(KARIM, "mock-pic-karim", portrait("karim"));
    server.seed_picture(BAKERY, "mock-pic-bakery", portrait("bakery"));
    server.seed_full_picture(
        MIRA,
        "mock-full-mira",
        include_bytes!("../../../assets/demo/lina.jpg").to_vec(),
    );
    server.seed_group_info(
        GROUP,
        GroupInfo {
            description:
                "Plans, photos and the weekly ride. خطط الأسبوع والصور. Be kind, keep it on topic."
                    .into(),
            creator: LAYLA.into(),
            created: base - 400 * day,
        },
    );
    let say = |n: i64, chat: &str, sender: &str, name: &str, text: &str| sup_protocol::Incoming {
        id: format!("mock-people-{n}"),
        chat: chat.into(),
        chat_name: String::new(),
        sender: sender.into(),
        sender_name: name.into(),
        text: text.into(),
        ts: base + 10 * 60_000 + n * 60_000,
        ..Default::default()
    };
    vec![
        say(
            1,
            GROUP,
            LAYLA,
            "Layla",
            "Ride at 7 tomorrow? نتقابل عند الكوبري",
        ),
        say(
            2,
            GROUP,
            KARIM,
            "Karim Haddad",
            "Count me in. Mira added me yesterday 👋",
        ),
        say(3, GROUP, OMAR, "Omar", "Same here. أنا جاي"),
        say(4, GROUP, LAYLA, "Layla", "Great, see you all there"),
        say(
            5,
            BAKERY,
            BAKERY,
            "Nile Bakery",
            "Your order is ready for pickup 🥖",
        ),
    ]
}

/// Start the mock server, its contacts and the engine.
/// Hold file sends halfway in mock mode, for screenshots of the upload bar.
pub fn hold_uploads(hold: bool) {
    MOCK.with(|m| {
        if let Some(server) = &*m.borrow() {
            server.hold_uploads(hold);
        }
    });
}

/// Hold downloads in mock mode, for screenshots of download progress. A
/// held file of 1 MB or more reports part of its bytes.
pub fn hold_downloads(hold: bool) {
    MOCK.with(|m| {
        if let Some(server) = &*m.borrow() {
            server.hold_downloads(hold);
        }
    });
}

/// Mira sends a 30 MB document and a 24 MB video, for screenshots of
/// download progress. Their bytes are synthetic. Mock mode only.
pub fn mock_big_files() {
    use sup_core::{MediaInfo, MediaKind};
    let Some(server) = MOCK.with(|m| m.borrow().clone()) else {
        return;
    };
    let now = sup_protocol::now_ms();
    let files = [
        (
            "mock-big-doc",
            "",
            MediaInfo {
                kind: MediaKind::Document,
                mime: "application/pdf".into(),
                size: 30 << 20,
                file_name: "Site plans 2027 — مخططات.pdf".into(),
                pages: 48,
                handle: "mock-big-doc".into(),
                ..Default::default()
            },
        ),
        (
            "mock-big-video",
            "Drone survey — مسح",
            MediaInfo {
                kind: MediaKind::Video,
                mime: "video/mp4".into(),
                size: 24 << 20,
                duration: 94,
                width: 480,
                height: 270,
                thumbnail: crate::attach::thumbnail_of(&crate::video::sample_poster(480, 270)),
                handle: "mock-big-video".into(),
                ..Default::default()
            },
        ),
    ];
    for (n, (handle, caption, info)) in files.into_iter().enumerate() {
        server.seed_media(handle, vec![0x25; info.size as usize]);
        server.push(
            ME,
            sup_protocol::Event::Message(sup_protocol::Incoming {
                id: format!("{handle}-msg"),
                chat: MIRA.into(),
                chat_name: "Mira (mock)".into(),
                sender: MIRA.into(),
                sender_name: "Mira (mock)".into(),
                text: caption.into(),
                ts: now + n as i64,
                media: Some(info),
                ..Default::default()
            }),
        );
    }
}

/// Start the mock server and the engine against it. Runs before the
/// window exists; updates wait in a queue until [`start_mock`] connects
/// the UI.
pub fn launch_mock() -> Engine {
    let server = MockServer::new();
    MOCK.with(|m| *m.borrow_mut() = Some(server.clone()));
    server.register(ME, "You");
    server.register(MIRA, "Mira (mock)");
    server.register(SAM, "Sam (mock)");
    server.register(LAYLA, "Layla Mansour");
    server.register(BAKERY, "Nile Bakery");
    server.register_stranger(KARIM, "Karim Haddad");
    server.register_stranger(OMAR, "Omar");
    server.group(GROUP, "Mock group", &[ME, MIRA, SAM, LAYLA, KARIM, OMAR]);
    server.set_auto_pair(Some(ME));
    // Synthetic photos, videos and voice notes take a few hundred
    // milliseconds to encode. They are made off the UI thread, and the
    // engine's first connection waits for them.
    let seeded = Seeded {
        server: server.clone(),
        seeding: Arc::new(()),
    };
    {
        let (server, seeding) = (server.clone(), seeded.seeding.clone());
        std::thread::Builder::new()
            .name("sup-mock-seed".into())
            .spawn(move || {
                seed_media(&server);
                drop(seeding);
            })
            .expect("mock seed thread");
    }
    let bots = server.clone();
    std::thread::Builder::new()
        .name("sup-mock-contacts".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("mock runtime");
            runtime.block_on(async move {
                spawn_bot(
                    &bots,
                    MIRA,
                    |t| format!("Got it: {t}"),
                    Duration::from_millis(700),
                );
                spawn_bot(
                    &bots,
                    SAM,
                    |_| "Sam here 👋 هنا".into(),
                    Duration::from_millis(900),
                );
                std::future::pending::<()>().await;
            });
        })
        .expect("mock contacts thread");
    let root = sup_platform::data_dir().join("mock");
    let mut config = Config::new(root, "mock-you", Arc::new(sup_store::WindowsUser));
    config.metered = Arc::new(sup_platform::metered);
    config.meaning.pause = Arc::new(on_battery);
    let engine = Engine::start(config, Arc::new(seeded), deliver);
    crate::perf::mark("engine");
    engine.request(Request::OpenChat {
        jid: MIRA.into(),
        name: "Mira (mock)".into(),
        group: false,
    });
    engine.request(Request::OpenChat {
        jid: GROUP.into(),
        name: "Mock group".into(),
        group: true,
    });
    engine
}

/// Connect the UI to the engine from [`launch_mock`]. Updates that came
/// before the event loop apply once it runs.
pub fn start_mock(app: &App, state: &Rc<RefCell<Inbox>>, engine: Engine) {
    UI.with(|ui| *ui.borrow_mut() = Some((app.as_weak(), state.clone())));
    crate::mcp::engine(engine.remote());
    state.borrow_mut().set_backend(Box::new(engine));
    slint::Timer::single_shot(Duration::ZERO, drain);
}
