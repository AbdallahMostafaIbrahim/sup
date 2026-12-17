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

/// The chats mock mode starts with, before the archive loads.
pub fn mock_chats() -> Vec<Chat> {
    let mut mira = Chat::new("Mira (mock)", "", &[]);
    mira.jid = MIRA.into();
    let mut group = Chat::new("Mock group", "", &[]);
    group.jid = GROUP.into();
    group.group = true;
    vec![mira, group]
}

type Handle = (slint::Weak<App>, Rc<RefCell<Inbox>>);

thread_local! {
    static UI: RefCell<Option<Handle>> = const { RefCell::new(None) };
}

/// Apply an engine update on the UI thread.
fn deliver(update: Update) {
    let _ = slint::invoke_from_event_loop(move || {
        UI.with(|ui| {
            if let Some((weak, state)) = &*ui.borrow()
                && let Some(app) = weak.upgrade()
            {
                let seen = crate::background::Seen::of(&update);
                state.borrow_mut().apply(&app, update);
                crate::background::observe(seen);
            }
        });
    });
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

/// A local diagnostics log for the live test: `<data>/live/sup.log`.
/// whatsapp-rust redacts phone numbers in its log lines. Sup logs no
/// message text. The file restarts when it passes 5 MB.
#[cfg(feature = "live")]
mod diagnostics {
    use std::{
        fs::{File, OpenOptions},
        io::Write,
        path::Path,
        sync::Mutex,
    };

    struct FileLog(Mutex<File>);

    impl log::Log for FileLog {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Info
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
                if let Ok(mut f) = self.0.lock() {
                    let _ = writeln!(f, "{now} {:<5} {} {}", r.level(), r.target(), r.args());
                }
            }
        }
        fn flush(&self) {
            if let Ok(mut f) = self.0.lock() {
                let _ = f.flush();
            }
        }
    }

    pub fn start(path: &Path) {
        let big = std::fs::metadata(path).is_ok_and(|m| m.len() > 5 << 20);
        let file = OpenOptions::new()
            .create(true)
            .append(!big)
            .write(true)
            .truncate(big)
            .open(path);
        if let Ok(file) = file
            && log::set_boxed_logger(Box::new(FileLog(Mutex::new(file)))).is_ok()
        {
            log::set_max_level(log::LevelFilter::Info);
            log::info!(target: "sup", "Live test started, Sup {}", env!("CARGO_PKG_VERSION"));
        }
    }
}

/// Link the owner's WhatsApp account through whatsapp-rust. Data lives in
/// its own folder, apart from mock mode. Sends are paced a second apart.
#[cfg(feature = "live")]
pub fn start_live(app: &App, state: &Rc<RefCell<Inbox>>) {
    UI.with(|ui| *ui.borrow_mut() = Some((app.as_weak(), state.clone())));
    let root = sup_platform::data_dir().join("live");
    let dir = root.join("accounts").join("whatsapp");
    let started = std::fs::create_dir_all(&dir)
        .map_err(sup_store::StoreError::from)
        .and_then(|_| {
            sup_store::KeyFiles::new(&dir, &sup_store::WindowsUser).load_or_create("session")
        });
    let key = match started {
        Ok(key) => key,
        Err(e) => {
            state
                .borrow()
                .notify(app, &format!("Could not open the account folder: {e}"));
            return;
        }
    };
    diagnostics::start(&root.join("sup.log"));
    // whatsapp-rust keeps its own tables in a separate file under the same key.
    let connector = sup_wa::WhatsApp::new(dir.join("whatsapp.db"), &key);
    let mut config = Config::new(root, "whatsapp", Arc::new(sup_store::WindowsUser));
    config.send_gap = Duration::from_secs(1);
    // Sending is on. The engine still spaces sends a second apart and stops
    // without retrying when WhatsApp blocks or replaces the session.
    config.locked = false;
    let engine = Engine::start(config, Arc::new(connector), deliver);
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
    server.seed_media("mock-seed-photo", photo);
    server.seed_media("mock-seed-doc", notes);
    server.seed_media("mock-seed-voice", voice);
    server.seed_media("mock-seed-sticker", sticker);
    server.expire_media("mock-seed-expired");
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

/// Start the mock server, its contacts and the engine.
pub fn start_mock(app: &App, state: &Rc<RefCell<Inbox>>) {
    UI.with(|ui| *ui.borrow_mut() = Some((app.as_weak(), state.clone())));
    let server = MockServer::new();
    server.register(ME, "You");
    server.register(MIRA, "Mira (mock)");
    server.register(SAM, "Sam (mock)");
    server.group(GROUP, "Mock group", &[ME, MIRA, SAM]);
    server.set_auto_pair(Some(ME));
    seed_media(&server);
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
    let config = Config::new(root, "mock-you", Arc::new(sup_store::WindowsUser));
    let engine = Engine::start(config, Arc::new(server), deliver);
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
    state.borrow_mut().set_backend(Box::new(engine));
}
