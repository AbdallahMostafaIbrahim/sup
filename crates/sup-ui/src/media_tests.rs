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
    for a in ["save", "save-as", "open-file"] {
        assert!(doc_actions.iter().any(|x| x == a), "{a} in {doc_actions:?}");
    }
    // One Download in the menu: it saves and shows the file. Getting a
    // file into Sup stays in the command menu.
    assert!(!doc_actions.iter().any(|x| x == "download"));
    assert_eq!(commands::action("save").map(|a| a.label), Some("Download"));
    assert_eq!(
        commands::action("save-as").map(|a| a.label),
        Some("Save as…")
    );
    assert!(!doc_actions.iter().any(|x| x == "play"));
    let voice_actions = actions(8);
    assert!(voice_actions.iter().any(|x| x == "play"));
    // A file on this PC no longer offers to get it.
    assert!(commands::action("download").is_some_and(|a| a.runnable));
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: b"%PDF".to_vec(),
    });
    assert!(actions(7).iter().any(|x| x == "save"));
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
    // The oldest leaves memory but stays on this PC: it shows a sharp
    // tile, not its blurred thumbnail and a download button.
    let oldest = s.row_of(100);
    assert_eq!(
        oldest.media_state, "",
        "a dropped photo is still on this PC"
    );
    assert_eq!(oldest.picture.size().width, 64);
    assert_eq!(media.tile_state(100).0, "");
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
    assert!(row.gone, "it shows as a sign, not as text someone wrote");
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
fn documents_send_any_file_as_it_is() {
    let s = setup();
    let dir = std::env::temp_dir().join(format!("sup-document-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let photo = dir.join("scan مسح.png");
    let png = attach::sample_png(300, 200, 9);
    std::fs::write(&photo, &png).unwrap();
    // Document in the + menu stages a photo as a file: no editor.
    s.state.borrow_mut().attach_document(&s.app, &photo);
    assert_ne!(s.app.get_modal(), "editor");
    let tray = s.app.get_attachments();
    assert_eq!(tray.row_count(), 1);
    assert_eq!(tray.row_data(0).unwrap().name, "scan مسح.png");
    let staged = s.state.borrow().staged[&s.state.borrow().current][0].clone();
    assert!(
        attach::picked_as_document(&staged),
        "a restart keeps it a document"
    );
    s.app.set_draft("The signed form · النموذج".into());
    s.requests();
    s.app.invoke_send();
    let sent: Vec<_> = s
        .requests()
        .into_iter()
        .filter(|r| matches!(r, Request::SendMedia { .. } | Request::SendFile { .. }))
        .collect();
    let [
        Request::SendMedia {
            media,
            bytes,
            caption,
            ..
        },
    ] = &sent[..]
    else {
        panic!("expected one document send, got {}", sent.len())
    };
    assert_eq!(media.kind, MediaKind::Document);
    assert_eq!(media.mime, "image/png");
    assert_eq!(media.file_name, "scan مسح.png");
    assert!(
        !media.thumbnail.is_empty(),
        "an image document has a thumbnail"
    );
    assert_eq!(bytes, &png, "the file goes byte for byte");
    assert_eq!(caption, "The signed form · النموذج");
    // A photo from Photos and videos still goes through the editor.
    s.state.borrow_mut().attach_path(&s.app, &photo);
    assert_eq!(s.app.get_modal(), "editor");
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

fn video_info(gif: bool, size: usize) -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Video,
        mime: "video/mp4".into(),
        size: size as u64,
        duration: 2,
        width: 320,
        height: 180,
        thumbnail: attach::thumbnail_of(&crate::video::sample_poster(320, 180)),
        handle: "h".into(),
        gif,
        ..Default::default()
    }
}

#[test]
fn gifs_loop_in_their_bubbles_and_open_full_size_from_the_menu() {
    if !crate::video::supported() {
        eprintln!("Media Foundation is missing; skipped");
        return;
    }
    let s = setup();
    history(&s, vec![stored(11, "", video_info(true, 2048))]);
    let gif = s.row_of(11);
    assert_eq!(gif.frames.row_count(), 0, "no frames before the file");
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 11,
        bytes: crate::video::sample_mp4(320, 180, 2.0, false).unwrap(),
    });
    let gif = s.row_of(11);
    assert!(gif.frames.row_count() >= 2, "{}", gif.frames.row_count());
    assert!(gif.frame_ms >= 20);
    assert!(!gif.sound, "a silent GIF has no speaker");
    assert_eq!(gif.media_state, "");

    // A click starts it over in place; the menu opens it full size.
    s.app.invoke_action("replay-gif".into(), gif.id);
    assert_eq!(s.app.get_modal(), "");
    let id = sup_core::MessageId::from_ui(gif.id).unwrap();
    let entries = s.state.borrow().menu_entries_for(id);
    assert!(entries.iter().any(|a| a == "view-gif"), "{entries:?}");
    s.app.invoke_action("view-gif".into(), gif.id);
    assert_eq!(s.app.get_modal(), "viewer");
    s.app.invoke_viewer_closed();
    s.app.set_modal("".into());

    // A GIF with a sound track gets a speaker that starts muted.
    history(&s, vec![stored(13, "", video_info(true, 2048))]);
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 13,
        bytes: crate::video::sample_mp4(320, 180, 1.0, true).unwrap(),
    });
    let loud = s.row_of(13);
    assert!(loud.sound && !loud.sound_on);
    s.app.invoke_action("gif-sound".into(), loud.id);
    assert!(s.row_of(13).sound_on);
    s.app.invoke_action("gif-sound".into(), loud.id);
    assert!(!s.row_of(13).sound_on);
}

#[test]
fn videos_and_gifs_open_in_the_viewer_and_audio_gets_a_card() {
    let s = setup();
    let audio = MediaInfo {
        kind: MediaKind::Audio,
        mime: "audio/wav".into(),
        file_name: "Theme لحن.wav".into(),
        duration: 75,
        size: 2_400_000,
        handle: "h".into(),
        ..Default::default()
    };
    history(
        &s,
        vec![
            stored(10, "Trail مقطع", video_info(false, 4096)),
            stored(11, "", video_info(true, 2048)),
            stored(12, "", audio),
        ],
    );
    let video = s.row_of(10);
    assert_eq!(
        (video.kind.as_str(), video.file_meta.as_str()),
        ("video", "0:02")
    );
    assert!(video.picture.size().width > 0, "the poster shows");
    let gif = s.row_of(11);
    assert_eq!((gif.kind.as_str(), gif.file_meta.as_str()), ("gif", "GIF"));
    let card = s.row_of(12);
    assert_eq!(card.kind, "audio");
    assert_eq!(card.file_name, "Theme لحن", "the title drops the extension");
    assert!(
        card.file_meta.starts_with("1:15  ·  "),
        "{}",
        card.file_meta
    );
    s.requests();

    // A video opens in the viewer with photos, and waits for its file.
    s.app.invoke_open_photo(video.id, 0.0, 0.0, 0.0, 0.0);
    let p = s.app.global::<Player>();
    assert_eq!(s.app.get_modal(), "viewer");
    assert!(p.get_video() && !p.get_gif());
    assert_eq!(p.get_state(), "loading");
    assert_eq!(
        s.app.get_shown().count,
        2,
        "the video and the GIF browse together"
    );
    assert_eq!(s.app.get_shown().caption, "Trail مقطع");
    assert!(s.requests().contains(&Request::Download {
        id: 10,
        keep: false
    }));
    // A failed download explains itself and offers the system player.
    s.apply(Update::DownloadFailed {
        chat: backend::MIRA.into(),
        id: 10,
        reason: "The download was interrupted".into(),
        gone: false,
    });
    assert_eq!(p.get_state(), "error");
    assert_eq!(p.get_error(), "The download was interrupted");
    assert!(
        s.notices.borrow().is_empty(),
        "the viewer shows it, not a notice"
    );
    // The next item is the GIF: it loops muted with no controls.
    s.app.invoke_viewer_step(1);
    assert!(p.get_gif());
    assert_eq!(p.get_state(), "loading");
    s.app.invoke_viewer_closed();
    assert!(!p.get_video());
    // Enter on a video opens the viewer, not another app.
    s.app.set_modal("".into());
    s.app.invoke_action("open".into(), video.id);
    assert_eq!(s.app.get_modal(), "viewer");
    s.app.invoke_viewer_closed();
    s.app.set_modal("".into());

    // Scrubbing an audio file that is not loaded starts it from there.
    s.requests();
    s.app.invoke_action("seek:0.25".into(), card.id);
    assert_eq!(
        s.requests(),
        [Request::Download {
            id: 12,
            keep: false
        }]
    );
    s.app.invoke_action("seek:0.5".into(), card.id);
    assert!(s.requests().is_empty(), "one download for a drag");
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 12,
        bytes: crate::audio::tone_wav(4.0, 8_000),
    });
    let card = s.row_of(12);
    assert!(
        (0.45..0.6).contains(&card.progress),
        "starts where the drag ended: {}",
        card.progress
    );
    assert!(
        card.play_time.starts_with("0:02 / 0:04"),
        "{}",
        card.play_time
    );
    s.state.borrow().media.stop();
}

/// Run the frame timer until `ok`, for up to 30 seconds. The decoder
/// works on real threads; Slint's timers run on mocked time.
fn wait_for(ok: impl Fn() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
        if ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    false
}

#[test]
fn the_viewer_plays_a_synthetic_video_from_the_keyboard() {
    if !crate::video::supported() {
        eprintln!("Media Foundation is missing; skipped");
        return;
    }
    let s = setup();
    let mp4 = crate::video::sample_mp4(320, 180, 6.0, true).expect("synthetic MP4");
    history(&s, vec![stored(20, "", video_info(false, mp4.len()))]);
    s.app.invoke_open_photo(s.ui_id(20), 0.0, 0.0, 0.0, 0.0);
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 20,
        bytes: mp4,
    });
    let p = s.app.global::<Player>();
    assert!(
        wait_for(|| p.get_state() == "ready" && p.get_has_frame()),
        "state {}",
        p.get_state()
    );
    assert!(p.get_playing(), "videos play as they open");
    assert_eq!(p.get_total(), "0:06");
    assert_eq!(p.get_frame().size().width, 320);
    let key = |text: slint::SharedString| {
        s.app
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
        s.app
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    };
    key(" ".into());
    assert!(!p.get_playing(), "Space pauses");
    key("k".into());
    assert!(p.get_playing(), "K plays");
    key("m".into());
    assert!(p.get_muted());
    key(slint::platform::Key::DownArrow.into());
    assert!(!p.get_muted(), "changing the volume unmutes");
    assert!((p.get_volume() - 0.9).abs() < 0.01, "{}", p.get_volume());
    key(">".into());
    assert_eq!(p.get_speed(), "1.5x");
    key("<".into());
    key("<".into());
    assert_eq!(p.get_speed(), "0.5x");
    key("<".into());
    assert_eq!(p.get_speed(), "0.5x", "speed stops at the slowest");
    key(">".into());
    // Right seeks 5 seconds; L seeks 10, past the end, which finishes.
    key(slint::platform::Key::RightArrow.into());
    assert!(p.get_played() > 0.8, "{}", p.get_played());
    key("l".into());
    assert!(wait_for(|| p.get_ended()), "the video ends");
    assert!(!p.get_playing());
    key(" ".into());
    assert!(p.get_playing() && !p.get_ended());
    assert!(p.get_played() < 0.2, "replay starts at the beginning");
    key("f".into());
    assert!(p.get_fullscreen());
    key(slint::platform::Key::Escape.into());
    assert!(!p.get_fullscreen(), "Esc leaves full screen first");
    assert_eq!(s.app.get_modal(), "viewer");
    // The controls hide while playing once the pointer rests.
    assert!(wait_for(|| !p.get_chrome()), "controls hide");
    p.invoke_wake();
    assert!(p.get_chrome());
    s.app.invoke_viewer_closed();
    assert!(!p.get_video() && !p.get_has_frame());
}

#[test]
fn full_queue_reports_video_batch_and_star_failures() {
    struct Busy;
    impl backend::Backend for Busy {
        fn request(&self, _: Request) -> bool {
            false
        }
    }
    let s = setup();
    history(&s, vec![stored(9, "clip", video_info(false, 4096))]);
    let id = s.ui_id(9);
    s.state.borrow_mut().set_backend(Box::new(Busy));
    s.app.invoke_action("star".into(), id);
    assert!(s.app.get_notice().contains("busy"));
    s.app.invoke_open_photo(id, 0.0, 0.0, 0.0, 0.0);
    let player = s.app.global::<Player>();
    assert_eq!(player.get_state(), "error");
    assert!(player.get_error().contains("busy"));
    s.app.invoke_viewer_closed();
    let media = s.state.borrow().media.clone();
    media.save_batch(&std::env::temp_dir(), vec![(9, "clip.mp4".into())]);
    let notices = s.notices.borrow();
    let last = notices.last().unwrap();
    assert!(last.contains("clip.mp4") && last.contains("busy"), "{last}");
}

#[test]
fn cancelling_a_download_finishes_the_batch() {
    let s = setup();
    history(&s, vec![stored(9, "photo", photo_info(false))]);
    let media = s.state.borrow().media.clone();
    media.save_batch(&std::env::temp_dir(), vec![(9, "photo.jpg".into())]);
    media.cancel(9);
    assert!(
        s.notices
            .borrow()
            .last()
            .unwrap()
            .contains("photo.jpg: Cancelled")
    );
}

#[test]
fn expired_photos_leave_the_viewer_and_filmstrip() {
    let s = setup();
    history(
        &s,
        (1..=3)
            .map(|id| stored(id, "caption", photo_info(true)))
            .collect(),
    );
    s.app.invoke_open_photo(s.ui_id(2), 0.0, 0.0, 0.0, 0.0);
    assert_eq!(s.app.get_shown().position, 2);
    s.apply(Update::Removed {
        chat: backend::MIRA.into(),
        id: 1,
        remote_id: String::new(),
    });
    assert_eq!(s.app.get_shown().position, 1);
    assert_eq!(s.app.get_viewer_strip().row_count(), 2);
    let mut revoked = stored(2, "", photo_info(true));
    revoked.deleted = true;
    revoked.media = None;
    s.apply(Update::Changed(revoked));
    assert!(s.app.get_modal().is_empty());
    assert_eq!(s.app.get_viewer_strip().row_count(), 0);
    assert!(s.app.get_shown().caption.is_empty());
    assert_eq!(s.app.get_shown().picture.size().width, 0);
}

fn saved_still(s: &Setup, id: i64) -> Option<Vec<u8>> {
    s.requests().into_iter().find_map(|r| match r {
        Request::SaveStill { id: got, jpeg } if got == id => Some(jpeg),
        _ => None,
    })
}

#[test]
fn video_stills_are_kept_and_come_back_without_the_file() {
    if !video::supported() {
        return;
    }
    let Ok(mp4) = video::sample_mp4(320, 240, 2.0, false) else {
        return;
    };
    let s = setup();
    history(&s, vec![stored(40, "", video_info(false, mp4.len()))]);
    s.rows();
    s.requests();
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 40,
        bytes: mp4,
    });
    let jpeg = saved_still(&s, 40).expect("a still for the archive");
    assert!(jpeg.starts_with(&[0xFF, 0xD8]), "a JPEG");
    assert!(jpeg.len() <= sup_store::MAX_STILL);

    // The next start: the kept still arrives, the video does not.
    // Another video stands in for the same one after a restart.
    history(&s, vec![stored(41, "", video_info(false, 999_999))]);
    assert!(
        s.row_of(41).picture.size().width <= 24,
        "a blurred thumbnail"
    );
    s.requests();
    s.apply(Update::Still { id: 41, jpeg });
    assert!(s.state.borrow().media.has_poster(41));
    let row = s.row_of(41);
    assert_eq!(row.picture.size().width, 320, "the sharp still");
    assert_eq!(row.media_state, "remote", "the video itself is not here");
    assert!(
        !s.requests()
            .iter()
            .any(|r| matches!(r, Request::Download { .. } | Request::SaveStill { .. })),
        "nothing downloads and nothing is kept again"
    );
}

#[test]
fn kept_stills_stay_bounded_in_memory() {
    let s = setup();
    let still = media::pixels(&attach::sample_png(64, 36, 0), 64).unwrap();
    let jpeg = media::jpeg(&still, 64).unwrap();
    let n = media::POSTERS as i64 + 6;
    history(
        &s,
        (100..100 + n)
            .map(|id| stored(id, "", video_info(false, 999_999)))
            .collect(),
    );
    s.rows();
    for id in 100..100 + n {
        s.apply(Update::Still {
            id,
            jpeg: jpeg.clone(),
        });
    }
    {
        let st = s.state.borrow();
        assert_eq!(st.media.poster_count(), media::POSTERS);
        assert!(
            !st.media.has_poster(100),
            "the oldest went back to its thumbnail"
        );
        assert!(st.media.has_poster(100 + n - 1));
    }
    // Its row asks for the kept still again when it shows.
    s.requests();
    s.rows();
    assert!(
        s.requests()
            .iter()
            .any(|r| matches!(r, Request::Prefetch(ids) if ids.contains(&100)))
    );
}

#[test]
fn documents_show_their_first_page() {
    let s = setup();
    let doc = |name: &str, mime: &str, thumbnail: Vec<u8>| MediaInfo {
        kind: MediaKind::Document,
        mime: mime.into(),
        file_name: name.into(),
        size: 52_000,
        pages: 3,
        thumbnail,
        handle: "h".into(),
        ..Default::default()
    };
    history(
        &s,
        vec![
            stored(
                50,
                "",
                doc(
                    "Report تقرير.pdf",
                    "application/pdf",
                    media::sample_page(300, 424),
                ),
            ),
            stored(51, "", doc("Plan.pdf", "application/pdf", vec![])),
            stored(
                52,
                "",
                doc("Budget.xlsx", "application/vnd.ms-excel", vec![]),
            ),
        ],
    );
    let row = s.row_of(50);
    assert_eq!(row.kind, "document");
    assert_eq!(
        row.picture.size().width,
        300,
        "the sender's first page stays sharp"
    );
    assert_eq!(row.file_meta, "3 pages  ·  50 KB  ·  PDF");
    assert_eq!(s.row_of(51).picture.size().width, 0, "no preview yet");
    s.requests();
    // A click on the preview opens the document.
    s.app.invoke_action("open".into(), row.id);
    assert_eq!(s.requests(), [Request::Download { id: 50, keep: true }]);
    // A PDF without a thumbnail gets its first page once it is here, and
    // the archive keeps it.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 51,
        bytes: pdf::sample_pdf(),
    });
    let kept = saved_still(&s, 51).expect("a still for the archive");
    if cfg!(windows) {
        assert!(kept.starts_with(&[0xFF, 0xD8]));
        assert!(s.state.borrow().media.has_poster(51));
        assert_eq!(s.row_of(51).picture.size().width, media::PAGE_EDGE);
    }
    // Other documents keep their icon and are not drawn.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 52,
        bytes: b"PK\x03\x04".to_vec(),
    });
    assert_eq!(saved_still(&s, 52), None);
    assert_eq!(s.row_of(52).picture.size().width, 0);
    // A damaged PDF is tried once: an empty still says so.
    history(
        &s,
        vec![stored(53, "", doc("Broken.pdf", "application/pdf", vec![]))],
    );
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 53,
        bytes: b"%PDF-1.4 broken".to_vec(),
    });
    assert_eq!(saved_still(&s, 53), Some(vec![]));
}

#[test]
fn an_album_gets_every_file_and_shows_progress() {
    let s = setup();
    history(
        &s,
        (60..66)
            .map(|id| stored(id, "", photo_info(true)))
            .collect(),
    );
    let lead = s.row_of(60);
    assert_eq!(lead.tiles.row_count(), 4);
    assert_eq!(
        (lead.album_get, lead.album_here, lead.album_count),
        (6, 0, 6)
    );
    assert!(!lead.album_busy && !lead.album_phone);
    // Two expired on the server: those come from the phone.
    for id in [62, 63] {
        s.apply(Update::DownloadFailed {
            chat: backend::MIRA.into(),
            id,
            reason: sup_protocol::MEDIA_EXPIRED.into(),
            gone: false,
        });
    }
    let menu = {
        let id = sup_core::MessageId::from_ui(lead.id).unwrap();
        s.state
            .borrow_mut()
            .open_menu(&s.app, id, 100.0, 100.0, false);
        let entries = s.app.get_menu_entries();
        (0..entries.row_count())
            .map(|i| entries.row_data(i).unwrap().action.to_string())
            .collect::<Vec<_>>()
    };
    assert!(menu.iter().any(|a| a == "album-get"), "{menu:?}");
    s.app.set_modal("".into());
    s.requests();
    s.app.invoke_action("album-get".into(), lead.id);
    let asked: Vec<i64> = s
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::Download { id, keep: false } => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        [65, 64, 63, 62, 61, 60],
        "every file, asked for last to first so the first starts first"
    );
    let lead = s.row_of(60);
    assert!(lead.album_busy);
    assert_eq!(lead.album_here, 0);
    for id in [60, 61, 62] {
        s.apply(Update::Downloaded {
            chat: backend::MIRA.into(),
            id,
            bytes: attach::sample_png(64, 40, 0),
        });
    }
    let lead = s.row_of(60);
    assert_eq!((lead.album_here, lead.album_count), (3, 6), "3 of 6");
    assert!(lead.album_busy);
    // A click while it runs cancels the rest.
    s.requests();
    s.app.invoke_action("album-cancel".into(), lead.id);
    let mut cancelled: Vec<i64> = s
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::CancelDownload(id) => Some(id),
            _ => None,
        })
        .collect();
    cancelled.sort();
    assert_eq!(cancelled, [63, 64, 65]);
    let lead = s.row_of(60);
    assert!(!lead.album_busy);
    assert_eq!((lead.album_get, lead.album_here), (3, 3));

    // When every missing file expired, the button says they come from
    // the phone. Ten minutes later, so it is another album.
    history(
        &s,
        (70..74)
            .map(|id| {
                let mut m = stored(id, "", photo_info(true));
                m.ts += 600_000;
                m
            })
            .collect(),
    );
    for id in 70..74 {
        s.apply(Update::DownloadFailed {
            chat: backend::MIRA.into(),
            id,
            reason: sup_protocol::MEDIA_EXPIRED.into(),
            gone: false,
        });
    }
    let lead = s.row_of(70);
    assert!(lead.album_phone);
    assert_eq!(lead.album_get, 4);
}

#[test]
fn our_file_shows_upload_progress_and_pauses_from_its_bubble() {
    let s = setup();
    let mut mine = stored(
        30,
        "",
        MediaInfo {
            kind: MediaKind::Document,
            mime: "application/pdf".into(),
            size: 24 << 20,
            file_name: "Survey 2027.pdf".into(),
            ..Default::default()
        },
    );
    mine.from_me = true;
    mine.sender = String::new();
    mine.delivery = sup_core::Delivery::Pending;
    history(&s, vec![mine.clone()]);
    s.apply(Update::UploadProgress {
        id: 30,
        sent: 12 << 20,
        total: 24 << 20,
    });
    let row = s.row_of(30);
    assert_eq!(row.media_state, "sending");
    assert!(
        row.media_note.starts_with("Sending 50%"),
        "{}",
        row.media_note
    );
    assert!((row.progress - 0.5).abs() < 0.01);
    s.requests();
    s.app.invoke_action("pause-send".into(), row.id);
    assert_eq!(s.requests(), [Request::PauseSend(30)]);
    assert_eq!(s.row_of(30).media_state, "paused");
    // Progress that was on its way does not move a paused bar.
    s.apply(Update::UploadProgress {
        id: 30,
        sent: 20 << 20,
        total: 24 << 20,
    });
    let paused = s.row_of(30);
    assert!(
        paused.media_note.starts_with("Paused"),
        "{}",
        paused.media_note
    );
    assert!((paused.progress - 0.5).abs() < 0.01);
    s.app.invoke_action("resume-send".into(), row.id);
    assert_eq!(s.requests(), [Request::ResumeSend(30)]);
    assert_eq!(s.row_of(30).media_state, "sending");
    // The server's ack ends the bar.
    mine.delivery = sup_core::Delivery::Sent;
    s.apply(Update::Changed(mine));
    let done = s.row_of(30).media_state;
    assert!(done != "sending" && done != "paused", "{done}");
}

#[test]
fn the_tray_reorders_by_keyboard_and_by_drop() {
    let s = setup();
    let chat = s.state.borrow().current;
    for name in ["a.pdf", "b.pdf", "ج.pdf"] {
        let file = attach::from_bytes(name, b"%PDF-1.4 synthetic".to_vec());
        s.state.borrow_mut().staged_done(&s.app, chat, file);
    }
    let tray = || {
        let items = s.app.get_attachments();
        (0..items.row_count())
            .map(|i| items.row_data(i).unwrap())
            .map(|a| (a.name.to_string(), a.x))
            .collect::<Vec<_>>()
    };
    let names = || tray().into_iter().map(|(n, _)| n).collect::<Vec<_>>();
    assert_eq!(names(), ["a.pdf", "b.pdf", "ج.pdf"]);
    assert_eq!(
        tray().iter().map(|(_, x)| *x).collect::<Vec<_>>(),
        [0.0, 204.0, 408.0],
        "cards are 196 px with 8 px between"
    );
    // Alt+Right on the first item.
    s.app.invoke_move_attachment(0, 1);
    assert_eq!(names(), ["b.pdf", "a.pdf", "ج.pdf"]);
    // Alt+Left past the start stays at the start.
    s.app.invoke_move_attachment(0, -1);
    assert_eq!(names(), ["b.pdf", "a.pdf", "ج.pdf"]);
    // The last card dropped near the left edge goes first.
    s.app.invoke_drop_attachment(2, 20.0);
    assert_eq!(names(), ["ج.pdf", "b.pdf", "a.pdf"]);
    // The order survives a restart: the tray saves paths, so the saved
    // draft follows the new order.
    s.state.borrow_mut().remove_attachment(&s.app, 0);
    assert_eq!(names(), ["b.pdf", "a.pdf"]);
}

#[test]
fn photos_go_full_screen_and_drag_out_as_a_copy_unless_restricted() {
    let s = setup();
    history(&s, vec![stored(40, "", photo_info(true))]);
    let png = attach::sample_png(800, 500, 0);
    let arrive = || {
        s.apply(Update::Downloaded {
            chat: backend::MIRA.into(),
            id: 40,
            bytes: png.clone(),
        })
    };
    arrive();
    s.app.invoke_open_photo(s.ui_id(40), 0.0, 0.0, 0.0, 0.0);
    assert_eq!(s.app.get_modal(), "viewer");
    // The viewer asks for the file again; it stays in memory for a drag.
    arrive();
    let p = s.app.global::<Player>();
    let key = |text: slint::SharedString| {
        s.app
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
        s.app
            .window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    };
    key("f".into());
    assert!(p.get_fullscreen(), "F fills the screen with the photo");
    key(slint::platform::Key::Escape.into());
    assert!(!p.get_fullscreen(), "Esc leaves full screen first");
    assert_eq!(s.app.get_modal(), "viewer");
    key(slint::platform::Key::F11.into());
    assert!(p.get_fullscreen(), "F11 works too");

    let media = s.state.borrow().media.clone();
    assert!(media.holds(40));
    let path = media.drag_copy(40).unwrap();
    assert!(path.starts_with(media::open_dir()));
    assert_eq!(std::fs::read(&path).unwrap(), png);
    assert_eq!(
        media.drag_copy(40).unwrap(),
        path,
        "a second drag reuses it"
    );
    // View-once and disappearing files never leave Sup.
    media.restrict(40, true);
    assert_eq!(media.drag_copy(40).unwrap_err(), media::RESTRICTED);
    media.restrict(40, false);
    // Closing the viewer ends full screen and lets the file go.
    s.app.invoke_viewer_closed();
    assert!(!p.get_fullscreen());
    assert!(!media.holds(40));
    // The copy leaves with its message.
    media.forget(40);
    assert!(!path.exists());
}

#[test]
fn a_download_shows_its_bytes_in_the_bubble_and_the_downloads_list() {
    let s = setup();
    let doc = MediaInfo {
        kind: MediaKind::Document,
        mime: "application/pdf".into(),
        size: 31_457_280,
        file_name: "Site plans.pdf".into(),
        handle: "h".into(),
        ..Default::default()
    };
    history(&s, vec![stored(7, "", doc)]);
    s.app.invoke_action("download".into(), s.ui_id(7));
    let row = s.row_of(7);
    assert_eq!((row.media_state.as_str(), row.download), ("loading", 0.0));
    assert_eq!(row.media_note, "Downloading", "no bytes reported yet");
    s.apply(Update::DownloadProgress {
        chat: backend::MIRA.into(),
        id: 7,
        received: 13_002_342,
        total: 31_457_280,
    });
    let row = s.row_of(7);
    assert!(row.asked, "a click shows the ring");
    assert!((row.download - 0.413).abs() < 0.001, "{}", row.download);
    assert_eq!(row.media_note, "12.4 of 30.0 MB");
    s.state.borrow_mut().open_downloads(&s.app);
    let rows = s.app.global::<Transfers>().get_rows();
    let entry = rows.row_data(0).unwrap();
    assert!(entry.detail.contains("12.4 of 30.0 MB"), "{}", entry.detail);
    assert!((entry.fraction - 0.413).abs() < 0.001);
    // The file lands: the ring and the bytes go.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: b"%PDF-1.4 synthetic".to_vec(),
    });
    let row = s.row_of(7);
    assert_eq!((row.media_state.as_str(), row.download), ("", 0.0));
    // The list redraws on the next event in the app; here it reopens.
    s.state.borrow_mut().open_downloads(&s.app);
    let entry = s.app.global::<Transfers>().get_rows().row_data(0).unwrap();
    assert_eq!((entry.state.as_str(), entry.fraction), ("done", 0.0));
    // Progress for a file that is not downloading changes nothing.
    s.apply(Update::DownloadProgress {
        chat: backend::MIRA.into(),
        id: 7,
        received: 10,
        total: 20,
    });
    assert_eq!(s.row_of(7).download, 0.0);
}

#[test]
fn a_file_dragged_from_the_chat_comes_from_the_cache_or_starts_downloading() {
    let s = setup();
    let doc = |size: u64| MediaInfo {
        kind: MediaKind::Document,
        mime: "application/pdf".into(),
        size,
        file_name: "Plan خطة.pdf".into(),
        handle: "h".into(),
        ..Default::default()
    };
    let bytes = b"%PDF-1.4 synthetic plan".to_vec();
    history(
        &s,
        vec![
            stored(50, "", doc(bytes.len() as u64)),
            stored(51, "", doc(1_200)),
            stored(52, "", doc(media::DRAG_MAX + 1)),
        ],
    );
    s.rows();
    s.requests();
    let media = s.state.borrow().media.clone();

    // Not on this PC: the drag starts the download, as a click would.
    let err = media.drag_file(51, 10.0, 20.0).unwrap_err();
    assert_eq!(err, "Downloading. Drag it again once it is here");
    assert_eq!(
        s.requests(),
        [Request::Download {
            id: 51,
            keep: false
        }]
    );
    assert_eq!(
        media.drag_file(51, 10.0, 20.0).unwrap_err(),
        "Still downloading. Drag it again once it is here"
    );
    assert!(s.requests().is_empty(), "one download");

    // In the cache: the copy comes from there, then drags at once.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 50,
        bytes: bytes.clone(),
    });
    assert_eq!(media.drag_file(50, 10.0, 20.0), Ok(media::Drag::Later));
    let downloads = |r: Vec<Request>| -> Vec<Request> {
        r.into_iter()
            .filter(|r| matches!(r, Request::Download { .. }))
            .collect()
    };
    assert_eq!(
        downloads(s.requests()),
        [Request::Download {
            id: 50,
            keep: false
        }]
    );
    assert!(
        media.transfers.borrow().get(50).is_none(),
        "a drag adds nothing to the downloads list"
    );
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 50,
        bytes: bytes.clone(),
    });
    let Ok(media::Drag::Now(path)) = media.drag_file(50, 10.0, 20.0) else {
        panic!("the copy is ready");
    };
    assert!(path.starts_with(media::open_dir()));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(downloads(s.requests()).is_empty(), "the copy is reused");

    // Too large, restricted and gone files never drag.
    assert!(
        media
            .drag_file(52, 0.0, 0.0)
            .unwrap_err()
            .contains("Save them instead")
    );
    media.restrict(50, true);
    assert_eq!(
        media.drag_file(50, 0.0, 0.0).unwrap_err(),
        media::RESTRICTED
    );
    media.restrict(50, false);
    s.apply(Update::DownloadFailed {
        chat: backend::MIRA.into(),
        id: 51,
        reason: "The file is no longer on the server".into(),
        gone: true,
    });
    assert_eq!(
        media.drag_file(51, 0.0, 0.0).unwrap_err(),
        "This file is no longer available"
    );
    media.forget(50);
    assert!(!path.exists(), "the copy leaves with its message");
}
