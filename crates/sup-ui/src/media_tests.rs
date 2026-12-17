//! Media in synced chats, driven by synthetic engine updates. Decoding runs
//! inline in tests, so results are visible at once.

use super::*;
use slint::Model;
use sup_core::{MediaInfo, MediaKind};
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
    notices: Rc<RefCell<Vec<String>>>,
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
    app.show().unwrap();
    Setup {
        app,
        state,
        log,
        notices,
    }
}

impl Setup {
    fn apply(&self, u: Update) {
        self.state.borrow_mut().apply(&self.app, u);
    }

    fn rows(&self) -> Vec<Row> {
        let rows = self.app.get_messages();
        (0..rows.row_count())
            .map(|i| rows.row_data(i).unwrap())
            .collect()
    }

    fn row_of(&self, store_id: i64) -> Row {
        let id = {
            let s = self.state.borrow();
            let c = s.chats[s.current].borrow();
            c.by_store_id(store_id).unwrap()
        };
        self.rows().into_iter().find(|r| r.id == id.ui()).unwrap()
    }

    fn ui_id(&self, store_id: i64) -> i32 {
        self.row_of(store_id).id
    }

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }
}

fn stored(id: i64, text: &str, media: MediaInfo) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        id,
        chat: backend::MIRA.into(),
        remote_id: format!("r{id}"),
        sender: backend::MIRA.into(),
        sender_name: "Mira (mock)".into(),
        text: text.into(),
        ts: 1_765_000_000_000 + id,
        media: Some(media),
        ..Default::default()
    }
}

fn photo_info(thumb: bool) -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Photo,
        mime: "image/png".into(),
        size: 2_400_000,
        width: 640,
        height: 400,
        thumbnail: if thumb {
            attach::thumbnail_of(&attach::sample_png(640, 400, 0))
        } else {
            vec![]
        },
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
fn photos_show_a_thumbnail_prefetch_and_then_the_photo() {
    let s = setup();
    history(&s, vec![stored(1, "غروب sunset", photo_info(true))]);
    let row = s.row_of(1);
    assert_eq!(row.kind, "photo");
    assert_eq!(row.media_state, "remote");
    assert_eq!(row.media_note, "2.3 MB");
    assert!(row.picture.size().width > 0, "the thumbnail shows at once");
    assert!(row.picture.size().width <= 24, "the thumbnail is soft");
    assert_eq!(row.body, "غروب sunset");
    assert!(
        s.requests().contains(&Request::Prefetch(vec![1])),
        "a drawn row asks for its file"
    );
    // Drawing the row again does not ask again.
    s.rows();
    assert!(
        !s.requests()
            .iter()
            .any(|r| matches!(r, Request::Prefetch(_)))
    );

    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 1,
        bytes: attach::sample_png(1600, 1000, 0),
    });
    let row = s.row_of(1);
    assert_eq!(row.media_state, "");
    assert_eq!(row.picture.size().width, media::BUBBLE_EDGE);
    // The viewer opens the conversation copy and asks for the full size.
    s.app.invoke_open_photo(row.id, 0.0, 0.0, 0.0, 0.0);
    assert_eq!(s.app.get_shown().caption, "غروب sunset");
    assert!(
        s.requests()
            .contains(&Request::Download { id: 1, keep: false })
    );
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 1,
        bytes: attach::sample_png(1600, 1000, 0),
    });
    assert_eq!(s.app.get_shown().picture.size().width, 1600);
}

#[test]
fn failures_show_once_and_retry_only_on_tap() {
    let s = setup();
    history(&s, vec![stored(2, "", photo_info(false))]);
    s.rows();
    s.requests();
    s.apply(Update::DownloadFailed {
        chat: backend::MIRA.into(),
        id: 2,
        reason: "The download was interrupted".into(),
        gone: false,
    });
    assert_eq!(s.row_of(2).media_state, "failed");
    s.rows();
    assert!(
        s.requests().is_empty(),
        "a failure is never retried on its own"
    );
    s.app.invoke_action("download".into(), s.ui_id(2));
    assert_eq!(s.requests(), [Request::Download { id: 2, keep: false }]);
    assert_eq!(s.row_of(2).media_state, "loading");
    s.apply(Update::DownloadFailed {
        chat: backend::MIRA.into(),
        id: 2,
        reason: "The file is no longer on the server".into(),
        gone: true,
    });
    let row = s.row_of(2);
    assert_eq!(
        (row.media_state.as_str(), row.media_note.as_str()),
        ("gone", "No longer available")
    );
    // An image that cannot be decoded fails once and stays failed.
    history(&s, vec![stored(3, "", photo_info(false))]);
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 3,
        bytes: b"not an image".to_vec(),
    });
    assert_eq!(s.row_of(3).media_state, "failed");
}

#[test]
fn documents_voice_and_stickers_render_and_act() {
    let s = setup();
    let doc = MediaInfo {
        kind: MediaKind::Document,
        file_name: "Plan تقرير.pdf".into(),
        size: 2048,
        handle: "h".into(),
        ..Default::default()
    };
    let voice = MediaInfo {
        kind: MediaKind::Voice,
        duration: 42,
        size: 9000,
        handle: "h".into(),
        ..Default::default()
    };
    let sticker = MediaInfo {
        kind: MediaKind::Sticker,
        size: 500,
        handle: "h".into(),
        ..Default::default()
    };
    history(
        &s,
        vec![
            stored(4, "", doc),
            stored(5, "", voice),
            stored(6, "", sticker),
        ],
    );
    let row = s.row_of(4);
    assert_eq!(
        (row.kind.as_str(), row.file_name.as_str()),
        ("document", "Plan تقرير.pdf")
    );
    assert_eq!(row.file_meta, "2 KB  ·  PDF");
    let voice_row = s.row_of(5);
    assert_eq!(
        (voice_row.kind.as_str(), voice_row.play_time.as_str()),
        ("voice", "0:42")
    );
    assert_eq!(voice_row.speed, "1x");
    s.requests();
    // Play asks for the file without keeping it.
    s.app.invoke_action("play".into(), voice_row.id);
    assert_eq!(s.requests(), [Request::Download { id: 5, keep: false }]);
    // Seek and speed without playback change nothing and never panic.
    s.app.invoke_action("seek:0.5".into(), voice_row.id);
    s.app.invoke_action("speed".into(), voice_row.id);
    assert_eq!(s.row_of(5).speed, "1.5x");
    // Opening a document keeps it, then hands it to its app.
    s.app.invoke_action("open".into(), row.id);
    assert_eq!(s.requests(), [Request::Download { id: 4, keep: true }]);
    // A WebP sticker decodes.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 6,
        bytes: attach::sample_webp(128),
    });
    let sticker_row = s.row_of(6);
    assert_eq!(
        (sticker_row.kind.as_str(), sticker_row.media_state.as_str()),
        ("sticker", "")
    );
    assert_eq!(sticker_row.picture.size().width, 128);
}

#[test]
fn privacy_mode_veils_media_pictures() {
    let s = setup();
    crate::privacy::set(true);
    history(&s, vec![stored(1, "sunset", photo_info(true))]);
    let veiled = |w: u32| w > 0 && w <= 8;
    assert!(veiled(s.row_of(1).picture.size().width), "the thumbnail");
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 1,
        bytes: attach::sample_png(1600, 1000, 0),
    });
    let row = s.row_of(1);
    assert!(veiled(row.picture.size().width), "the decoded photo");
    // The viewer's full size stays veiled too.
    s.app.invoke_open_photo(row.id, 0.0, 0.0, 0.0, 0.0);
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 1,
        bytes: attach::sample_png(1600, 1000, 0),
    });
    assert!(veiled(s.app.get_shown().picture.size().width));
    crate::privacy::set(false);
}

#[test]
fn media_actions_come_from_the_registry() {
    let s = setup();
    let doc = MediaInfo {
        kind: MediaKind::Document,
        file_name: "Plan.pdf".into(),
        size: 2048,
        handle: "h".into(),
        ..Default::default()
    };
    let voice = MediaInfo {
        kind: MediaKind::Voice,
        duration: 3,
        size: 900,
        handle: "h".into(),
        ..Default::default()
    };
    history(&s, vec![stored(7, "", doc), stored(8, "", voice)]);
    let actions = |store_id: i64| -> Vec<String> {
        let id = sup_core::MessageId::from_ui(s.ui_id(store_id)).unwrap();
        s.state
            .borrow_mut()
            .open_menu(&s.app, id, 100.0, 100.0, false);
        let entries = s.app.get_menu_entries();
        (0..entries.row_count())
            .map(|i| entries.row_data(i).unwrap().action.to_string())
            .collect()
    };
    let doc_actions = actions(7);
    for a in ["save", "download", "open-file"] {
        assert!(doc_actions.iter().any(|x| x == a), "{a} in {doc_actions:?}");
    }
    assert!(!doc_actions.iter().any(|x| x == "play"));
    let voice_actions = actions(8);
    assert!(voice_actions.iter().any(|x| x == "play"));
    // A file on this PC no longer offers a download.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: b"%PDF".to_vec(),
    });
    assert!(!actions(7).iter().any(|x| x == "download"));
    // The command menu lists them too.
    assert!(commands::action("attach").is_some_and(|a| a.runnable));
    assert_eq!(commands::action("play").map(|a| a.keys), Some("P"));
}

#[test]
fn saving_several_files_reports_each_failure() {
    let s = setup();
    let file = |name: &str| MediaInfo {
        kind: MediaKind::Document,
        file_name: name.into(),
        size: 3,
        handle: "h".into(),
        ..Default::default()
    };
    history(
        &s,
        vec![stored(7, "", file("a.txt")), stored(8, "", file("b.txt"))],
    );
    s.requests();
    let dir = std::env::temp_dir().join(format!("sup-batch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"old").unwrap();
    let media = s.state.borrow().media.clone();
    media.save_batch(&dir, vec![(7, "a.txt".into()), (8, "b.txt".into())]);
    assert_eq!(
        s.requests(),
        [
            Request::Download { id: 7, keep: true },
            Request::Download { id: 8, keep: true }
        ]
    );
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: b"new".to_vec(),
    });
    s.apply(Update::DownloadFailed {
        chat: backend::MIRA.into(),
        id: 8,
        reason: "the server no longer has it".into(),
        gone: true,
    });
    assert_eq!(
        s.notices.borrow().last().unwrap(),
        "Saved 1 file. Not saved: b.txt: the server no longer has it"
    );
    assert_eq!(
        std::fs::read(dir.join("a.txt")).unwrap(),
        b"old",
        "never overwrites"
    );
    assert_eq!(std::fs::read(dir.join("a (1).txt")).unwrap(), b"new");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn decoded_photos_stay_bounded() {
    let s = setup();
    let count = media::FULL_IMAGES as i64 + 3;
    history(
        &s,
        (100..100 + count)
            .map(|i| stored(i, "", photo_info(true)))
            .collect(),
    );
    let media = s.state.borrow().media.clone();
    for i in 100..100 + count {
        s.apply(Update::Downloaded {
            chat: backend::MIRA.into(),
            id: i,
            bytes: attach::sample_png(64, 40, 0),
        });
    }
    assert_eq!(media.decoded_count(), media::FULL_IMAGES);
    let oldest = s.row_of(100);
    assert_eq!(
        oldest.media_state, "remote",
        "the oldest falls back to its thumbnail"
    );
    assert!(oldest.picture.size().width <= 24);
    assert_eq!(s.row_of(100 + count - 1).media_state, "");
}

#[test]
fn deleted_media_leaves_the_row() {
    let s = setup();
    history(&s, vec![stored(9, "caption", photo_info(true))]);
    let mut gone = stored(9, "", photo_info(true));
    gone.deleted = true;
    gone.media = None;
    s.apply(Update::Changed(gone));
    let row = s.row_of(9);
    assert_eq!(row.kind, "text");
    assert_eq!(row.body, "This message was deleted");
    assert!(s.state.borrow().media.info(9).is_none());
}

#[test]
fn attachments_stage_caption_and_send() {
    let s = setup();
    let dir = std::env::temp_dir().join(format!("sup-attach-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let photo = dir.join("beach.png");
    std::fs::write(&photo, attach::sample_png(300, 200, 5)).unwrap();
    let doc = dir.join("Notes ملاحظات.txt");
    std::fs::write(&doc, b"hello").unwrap();
    s.state.borrow_mut().attach_path(&s.app, &photo);
    s.state.borrow_mut().attach_path(&s.app, &doc);
    s.state
        .borrow_mut()
        .attach_path(&s.app, &dir.join("missing.bin"));
    let tray = s.app.get_attachments();
    assert_eq!(tray.row_count(), 2);
    let first = tray.row_data(0).unwrap();
    assert!(first.has_thumb);
    assert_eq!(first.name, "Photo");
    assert_eq!(tray.row_data(1).unwrap().name, "Notes ملاحظات.txt");
    assert!(
        s.app.get_notice().contains("Could not read missing.bin"),
        "a failed file is named"
    );
    // The photo opened the editor. Closing it keeps the files in the tray;
    // see editor_tests.rs for sending from the editor.
    assert_eq!(s.app.get_modal(), "editor");
    s.state.borrow_mut().hide_editor(&s.app);
    // Remove the document, then send the photo with a caption.
    s.app.invoke_remove_attachment(1);
    assert_eq!(s.app.get_attachments().row_count(), 1);
    s.app.set_draft("At the beach 🏖️ على الشاطئ".into());
    s.requests();
    s.app.invoke_send();
    let sent: Vec<_> = s
        .requests()
        .into_iter()
        .filter(|r| matches!(r, Request::SendMedia { .. }))
        .collect();
    let [
        Request::SendMedia {
            chat,
            media,
            bytes,
            caption,
            quote,
        },
    ] = &sent[..]
    else {
        panic!("expected one media send, got {}", sent.len())
    };
    assert_eq!(chat, backend::MIRA);
    assert_eq!(media.kind, MediaKind::Photo);
    assert_eq!((media.width, media.height), (300, 200));
    assert!(!media.thumbnail.is_empty());
    // Photos are re-encoded, which strips their metadata.
    assert_eq!(media.mime, "image/jpeg");
    assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
    assert_eq!(media.size, bytes.len() as u64);
    assert_eq!(caption, "At the beach 🏖️ على الشاطئ");
    assert_eq!(*quote, None);
    assert_eq!(s.app.get_attachments().row_count(), 0);
    assert!(s.app.get_draft().is_empty());
    // Esc clears the tray.
    s.state.borrow_mut().attach_path(&s.app, &doc);
    s.app.invoke_dismiss();
    assert_eq!(s.app.get_attachments().row_count(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_offline_demo_keeps_its_media() {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let _state = bind(&app, Inbox::new(false));
    app.show().unwrap();
    app.invoke_open_chat(0);
    let rows = app.get_messages();
    let photos = (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .filter(|r| r.kind == "photo")
        .count();
    assert!(photos > 0);
    assert!(
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .all(|r| r.media_state.is_empty())
    );
}
