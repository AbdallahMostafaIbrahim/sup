//! The downloads list, saving, Settings → Storage, the viewer's filmstrip
//! and copy, and bounded decoding. Synthetic engine updates and files only.

use super::*;
use slint::Model;
use sup_core::{MediaInfo, MediaKind};
use sup_engine::{
    Request, Update,
    storage::{ChatReport, MoveState, Report},
};
use sup_store::media::{ChatUsage, KindUsage, Usage};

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
    notices: Rc<RefCell<Vec<String>>>,
    saves: Scratch,
}

/// A folder under the system temp folder, removed when the test ends.
/// sup-ui has no tempfile dependency, and adding one changes the lock.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sup-ui-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn setup() -> Setup {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state.borrow_mut().set_backend(Box::new(Log(log.clone())));
    let notices = Rc::new(RefCell::new(vec![]));
    let sink = notices.clone();
    *state.borrow().media.notice.borrow_mut() = Some(Box::new(move |t: &str| {
        sink.borrow_mut().push(t.to_string())
    }));
    let saves = Scratch::new();
    *state.borrow().media.saves.borrow_mut() = saves.path().join("Sup");
    app.show().unwrap();
    Setup {
        app,
        state,
        log,
        notices,
        saves,
    }
}

impl Setup {
    fn apply(&self, u: Update) {
        self.state.borrow_mut().apply(&self.app, u);
    }

    fn ui_id(&self, store_id: i64) -> i32 {
        let s = self.state.borrow();
        let c = s.chats[s.current].borrow();
        c.by_store_id(store_id).unwrap().ui()
    }

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn transfers(&self) -> Vec<TransferRow> {
        self.state.borrow().render_downloads(&self.app);
        let rows = self.app.global::<Transfers>().get_rows();
        (0..rows.row_count())
            .map(|i| rows.row_data(i).unwrap())
            .collect()
    }

    fn storage(&self, action: &str, value: &str) {
        self.state
            .borrow_mut()
            .storage_act(&self.app, action, value);
    }

    fn downloaded(&self, id: i64, bytes: Vec<u8>) {
        self.apply(Update::Downloaded {
            chat: backend::MIRA.into(),
            id,
            bytes,
        });
    }
}

fn stored(id: i64, media: MediaInfo) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        id,
        chat: backend::MIRA.into(),
        remote_id: format!("r{id}"),
        sender: backend::MIRA.into(),
        sender_name: "Mira (mock)".into(),
        ts: 1_765_000_000_000 + id,
        media: Some(media),
        ..Default::default()
    }
}

fn doc() -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Document,
        mime: "application/pdf".into(),
        size: 2048,
        file_name: "خطة Plan.pdf".into(),
        handle: "h".into(),
        ..Default::default()
    }
}

fn photo() -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Photo,
        mime: "image/png".into(),
        size: 9000,
        width: 640,
        height: 400,
        thumbnail: attach::thumbnail_of(&attach::sample_png(640, 400, 0)),
        handle: "h".into(),
        ..Default::default()
    }
}

fn history(s: &Setup, messages: Vec<sup_store::StoredMessage>) {
    s.apply(Update::History {
        chat: backend::MIRA.into(),
        messages,
        older: false,
    });
}

#[test]
fn downloads_join_the_list_and_move_through_their_states() {
    let s = setup();
    history(&s, vec![stored(1, doc()), stored(2, doc())]);
    s.requests();
    s.app.invoke_action("download".into(), s.ui_id(1));
    s.app.invoke_action("download".into(), s.ui_id(2));
    let rows = s.transfers();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, 2, "newest first");
    assert!(rows.iter().all(|r| r.state == "running"));
    assert_eq!(rows[1].name, "خطة Plan.pdf");
    assert!(rows[1].detail.contains("Mira (mock)"));
    s.apply(Update::DownloadSlow {
        chat: backend::MIRA.into(),
        id: 1,
    });
    assert_eq!(s.transfers()[1].note, "Slow connection");
    s.downloaded(1, b"%PDF".to_vec());
    s.apply(Update::DownloadFailed {
        chat: backend::MIRA.into(),
        id: 2,
        reason: "The download timed out. Check the connection and try again".into(),
        gone: false,
    });
    let rows = s.transfers();
    assert_eq!(rows[1].state, "done");
    assert_eq!(rows[0].state, "failed");
    let summary = s.app.global::<Transfers>().get_summary();
    assert!(
        summary.contains("1 finished") && summary.contains("1 failed"),
        "{summary}"
    );
    assert!(rows[0].note.contains("timed out"));
    // Retry from the panel asks the engine again.
    s.requests();
    s.state.borrow_mut().downloads_act(&s.app, "retry", 2);
    assert_eq!(s.requests(), [Request::Download { id: 2, keep: false }]);
    // The list saves to the archive and comes back.
    s.state.borrow().transfers_changed(&s.app);
    let saved = s
        .requests()
        .into_iter()
        .find_map(|r| match r {
            Request::SaveState { key, value } if key == downloads::KEY => value,
            _ => None,
        })
        .unwrap();
    let mut back = downloads::Transfers::default();
    back.load(&saved);
    assert_eq!(back.list().len(), 2);
    // Prefetches and voice notes stay out of the list.
    s.state.borrow_mut().downloads_act(&s.app, "clear", -1);
    assert_eq!(s.transfers().len(), 1, "the running one stays");
}

#[test]
fn download_saves_to_the_sup_folder_and_shows_it_in_explorer() {
    let s = setup();
    history(&s, vec![stored(3, doc()), stored(4, photo())]);
    let revealed = || media::REVEALED.with(|r| r.borrow().clone());
    let before = revealed().len();
    // Prefetch never opens Explorer.
    s.downloaded(4, attach::sample_png(32, 32, 0));
    assert_eq!(revealed().len(), before);
    s.app.invoke_action("save".into(), s.ui_id(3));
    assert!(
        s.requests()
            .contains(&Request::Download { id: 3, keep: true }),
        "a saved file is kept"
    );
    s.downloaded(3, b"%PDF-1".to_vec());
    let folder = s.saves.path().join("Sup");
    let path = folder.join("خطة Plan.pdf");
    assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1");
    assert_eq!(revealed().last(), Some(&path), "Explorer selects the file");
    assert!(
        s.notices.borrow().iter().any(|n| n.starts_with("Saved")),
        "{:?}",
        s.notices.borrow()
    );
    assert!(s.transfers()[0].saved);
    s.state.borrow_mut().downloads_act(&s.app, "reveal", 3);
    assert_eq!(revealed().last(), Some(&path));
    // Downloading again shows the same file instead of a copy.
    s.app.invoke_action("save".into(), s.ui_id(3));
    s.downloaded(3, b"%PDF-1".to_vec());
    assert_eq!(revealed().last(), Some(&path));
    assert!(!folder.join("خطة Plan (1).pdf").exists());
    // A photo downloads the same way.
    s.app.invoke_action("save".into(), s.ui_id(4));
    s.downloaded(4, attach::sample_png(32, 32, 0));
    let shown = revealed().last().cloned().unwrap();
    assert_eq!(shown.parent(), Some(folder.as_path()));
    // Go to message closes the panel and stays in the chat.
    s.app.set_modal("downloads".into());
    s.state.borrow_mut().downloads_act(&s.app, "goto", 3);
    assert_eq!(s.app.get_modal(), "");
}

#[test]
fn a_cleanup_sends_rows_back_to_waiting_for_a_tap() {
    let s = setup();
    history(&s, vec![stored(4, doc())]);
    s.app.invoke_action("download".into(), s.ui_id(4));
    s.downloaded(4, b"%PDF".to_vec());
    assert_eq!(s.state.borrow().media.state(4), Some(media::State::Ready));
    s.apply(Update::MediaRemoved(vec![4]));
    assert_eq!(s.state.borrow().media.state(4), Some(media::State::Remote));
    s.apply(Update::Cleaned {
        files: 1,
        bytes: 2048,
    });
    assert!(s.app.get_notice().starts_with("Removed 1 file"));
}

fn report() -> Report {
    Report {
        archive_bytes: 40 << 20,
        cache: Usage {
            items: 3,
            bytes: 900 << 20,
            kept: 100 << 20,
            logical: 1000 << 20,
        },
        cache_file_bytes: 910 << 20,
        budget: sup_store::media::DEFAULT_BUDGET,
        cache_path: r"C:\Users\x\AppData\Local\Sup\accounts\mock-you\media.db".into(),
        free: Some(80 << 30),
        chats: vec![ChatReport {
            chat: backend::GROUP.into(),
            name: "Mock group".into(),
            usage: ChatUsage {
                chat: backend::GROUP.into(),
                files: 3,
                bytes: 1000 << 20,
                kinds: vec![
                    KindUsage {
                        kind: "video".into(),
                        files: 1,
                        bytes: 800 << 20,
                    },
                    KindUsage {
                        kind: "photo".into(),
                        files: 2,
                        bytes: 200 << 20,
                    },
                ],
            },
        }],
        corrupt: 0,
    }
}

#[test]
fn storage_settings_show_usage_and_send_choices_to_the_engine() {
    let s = setup();
    s.storage("refresh", "");
    assert_eq!(s.requests(), [Request::StorageReport]);
    s.apply(Update::Storage(report()));
    let g = s.app.global::<Storage>();
    assert!(g.get_ready());
    assert!(g.get_summary().contains("of 5 GB"));
    assert_eq!(g.get_budget(), "5 GB");
    assert!(g.get_duplicates().contains("100"), "{}", g.get_duplicates());
    assert_eq!(g.get_chats().row_count(), 1);
    assert_eq!(g.get_chats().row_data(0).unwrap().name, "Mock group");

    // A bigger limit saves at once.
    s.storage("budget", "+");
    assert_eq!(
        s.requests(),
        [Request::SaveState {
            key: "storage.budget".into(),
            value: Some((10u64 << 30).to_string()),
        }]
    );
    assert_eq!(g.get_budget(), "10 GB");
    s.storage("auto:videos", "wifi");
    s.storage("auto:videos", "sometimes");
    assert_eq!(
        s.requests(),
        [Request::SaveState {
            key: "storage.auto.videos".into(),
            value: Some("wifi".into()),
        }]
    );
    assert_eq!(g.get_auto().row_data(2).unwrap(), "wifi");

    // Review one chat: untick photos, only files over 1 MB.
    s.storage("review", backend::GROUP);
    assert_eq!(g.get_page(), "chat");
    assert_eq!(g.get_review_kinds().row_count(), 2);
    s.storage("kind", "photo");
    s.storage("min", "+");
    assert!(g.get_min_size().contains("MB"), "{}", g.get_min_size());
    assert!(g.get_plan().starts_with("up to 1 file"), "{}", g.get_plan());
    s.storage("delete", "");
    let delete = s.requests();
    let Request::DeleteMedia {
        chat,
        kinds,
        min_size,
    } = &delete[0]
    else {
        panic!("{delete:?}")
    };
    assert_eq!(chat, backend::GROUP);
    assert!(kinds.contains(&"video".to_string()) && !kinds.contains(&"photo".to_string()));
    assert_eq!(*min_size, 1 << 20);
    // Turning auto-download off for the chat lists it under exclusions.
    s.storage("exclude", "");
    assert_eq!(
        s.requests(),
        [Request::SaveState {
            key: format!("storage.exclude.{}", backend::GROUP),
            value: Some("on".into()),
        }]
    );
    assert!(g.get_review_excluded());
    assert_eq!(g.get_excluded().row_count(), 1);
    s.storage("include", backend::GROUP);
    assert_eq!(g.get_excluded().row_count(), 0);
    s.requests();
    s.storage("clear", "");
    s.storage("dedupe", "");
    assert_eq!(s.requests(), [Request::ClearCache, Request::Dedupe]);
}

#[test]
fn a_cache_move_shows_progress_then_the_new_place() {
    let s = setup();
    s.apply(Update::CacheMove(MoveState::Copying {
        done: 50 << 20,
        total: 200 << 20,
    }));
    let g = s.app.global::<Storage>();
    assert!(g.get_moving());
    assert!((g.get_move_progress() - 0.25).abs() < 0.01);
    assert!(g.get_move_note().contains("50"), "{}", g.get_move_note());
    s.apply(Update::CacheMove(MoveState::Done(
        r"D:\Sup cache\media.db".into(),
    )));
    assert!(!g.get_moving());
}

#[test]
fn saved_states_load_rules_the_save_folder_and_the_list() {
    let s = setup();
    let mut list = downloads::Transfers::default();
    list.start(downloads::Transfer {
        id: 9,
        chat: backend::MIRA.into(),
        name: "Old.pdf".into(),
        size: 10,
        kind: MediaKind::Document,
        state: downloads::State::Running,
        slow: false,
        saved: None,
        at: 1,
    });
    list.done(9, 2);
    s.apply(Update::State(vec![
        (downloads::KEY.into(), list.encode()),
        (storage::SAVES_KEY.into(), r"D:\My files".into()),
        ("storage.auto.photos".into(), "never".into()),
    ]));
    assert_eq!(s.transfers()[0].name, "Old.pdf");
    assert_eq!(
        *s.state.borrow().media.saves.borrow(),
        std::path::PathBuf::from(r"D:\My files")
    );
    assert_eq!(
        s.app.global::<Storage>().get_auto().row_data(0).unwrap(),
        "never"
    );
}

#[test]
fn diagnostics_list_sizes_and_states_without_content() {
    let s = setup();
    s.apply(Update::Storage(report()));
    let lines = s.state.borrow().diagnostics(&s.app);
    let labels: Vec<String> = lines.iter().map(|l| l.label.to_string()).collect();
    for want in [
        "Version",
        "Connection",
        "Memory",
        "Media cache",
        "Messages archive",
    ] {
        assert!(labels.iter().any(|l| l == want), "{want} in {labels:?}");
    }
    let all: String = lines
        .iter()
        .map(|l| format!("{} {}", l.label, l.value))
        .collect();
    assert!(!all.contains("@s.whatsapp.net"));
}

#[test]
fn diagnostics_sample_cpu_and_frames_only_while_open() {
    let s = setup();
    let labels = |s: &Setup| -> Vec<String> {
        s.state
            .borrow()
            .diagnostics(&s.app)
            .iter()
            .map(|l| l.label.to_string())
            .collect()
    };
    assert!(
        !labels(&s).contains(&"CPU".to_string()),
        "closed: no sampling"
    );
    assert!(
        labels(&s).contains(&"Power".to_string()),
        "power always shows"
    );
    s.app.set_modal("settings".into());
    s.app.set_settings_section(5);
    s.state.borrow_mut().storage_act(&s.app, "perf", "");
    assert!(crate::perf::panel_sampling());
    let open = labels(&s);
    assert!(open.contains(&"CPU".to_string()), "{open:?}");
    assert!(open.contains(&"Frames".to_string()), "{open:?}");
    let me = Rc::downgrade(&s.state);
    crate::perf::panel_tick(&s.app, &me);
    let cpu = s
        .state
        .borrow()
        .diagnostics(&s.app)
        .into_iter()
        .find(|l| l.label == "CPU")
        .unwrap();
    assert!(cpu.value.contains("of all"), "{}", cpu.value);
    // Another section: the next tick stops sampling.
    s.app.set_settings_section(3);
    crate::perf::panel_tick(&s.app, &me);
    assert!(!crate::perf::panel_sampling());
    assert!(!labels(&s).contains(&"CPU".to_string()));
}

#[test]
fn the_viewer_strip_follows_the_current_photo_and_jumps() {
    let s = setup();
    history(&s, (10..15).map(|id| stored(id, photo())).collect());
    s.app.invoke_open_photo(s.ui_id(12), 0.0, 0.0, 0.0, 0.0);
    assert_eq!(s.app.get_viewer_strip().row_count(), 5);
    assert_eq!(s.app.get_viewer_strip_at(), 2);
    assert!(
        s.app
            .get_viewer_strip()
            .row_data(0)
            .unwrap()
            .picture
            .size()
            .width
            > 0,
        "thumbnails show"
    );
    s.app.invoke_viewer_jump(4);
    assert_eq!(s.app.get_shown().position, 5);
    assert_eq!(s.app.get_viewer_strip_at(), 4);
    // Copy reads the file, then puts the decoded photo on the clipboard.
    s.requests();
    s.app.invoke_viewer_act("copy-image".into());
    assert!(s.requests().contains(&Request::Download {
        id: 14,
        keep: false
    }));
    s.downloaded(14, attach::sample_png(1200, 800, 0));
    assert_eq!(media::COPIED.with(|c| c.get()), (1200, 800));
    assert!(s.notices.borrow().iter().any(|n| n == "Image copied"));
}

#[test]
fn large_photos_decode_within_bounds() {
    // A 20 MP photo: decoded, then fitted to the viewer's edge.
    let (w, h) = (5472u32, 3648u32);
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 251) as u8, (y % 241) as u8, 90])
    });
    let mut jpg = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 60)
        .encode_image(&img)
        .unwrap();
    let px = media::pixels(&jpg, media::VIEWER_EDGE).unwrap();
    assert_eq!(px.width().max(px.height()), media::VIEWER_EDGE);
    let ratio = |a: u32, b: u32| a as f32 / b as f32;
    assert!((ratio(px.width(), px.height()) - ratio(w, h)).abs() < 0.01);
    // A file that claims to be enormous is refused before decoding.
    assert!(media::pixels(&huge_png_header(), media::VIEWER_EDGE).is_none());
    // A damaged file is refused too.
    assert!(media::pixels(b"\x89PNG\r\n\x1a\nnot really", 512).is_none());
}

/// A PNG signature and header for a 100,000 × 100,000 image, with no data.
fn huge_png_header() -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for b in bytes {
            c ^= *b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = b"IHDR".to_vec();
    chunk.extend(100_000u32.to_be_bytes());
    chunk.extend(100_000u32.to_be_bytes());
    chunk.extend([8, 6, 0, 0, 0]);
    out.extend(13u32.to_be_bytes());
    out.extend(&chunk);
    out.extend(crc(&chunk).to_be_bytes());
    out
}

#[test]
fn downloaded_videos_show_a_sharp_still() {
    if !video::supported() {
        return;
    }
    let Ok(mp4) = video::sample_mp4(320, 240, 2.0, false) else {
        return;
    };
    let s = setup();
    let info = MediaInfo {
        kind: MediaKind::Video,
        mime: "video/mp4".into(),
        size: mp4.len() as u64,
        width: 320,
        height: 240,
        duration: 2,
        thumbnail: attach::thumbnail_of(&attach::sample_png(320, 240, 0)),
        handle: "h".into(),
        ..Default::default()
    };
    history(&s, vec![stored(20, info)]);
    s.app.invoke_action("download".into(), s.ui_id(20));
    s.downloaded(20, mp4);
    assert!(s.state.borrow().media.has_poster(20));
    let picture = s.state.borrow().photos.get(&media::key(20));
    assert_eq!(
        picture.size().width,
        320,
        "the still replaced the blurred thumbnail"
    );
}
