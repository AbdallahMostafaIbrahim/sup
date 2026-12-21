//! Recording voice notes, auto-play and stickers, with synthetic audio and
//! synthetic engine updates. No microphone, no speaker and no network.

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
}

fn setup() -> Setup {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let state = bind(&app, Inbox::with_chats(backend::mock_chats()));
    let log = Rc::new(RefCell::new(vec![]));
    state.borrow_mut().set_backend(Box::new(Log(log.clone())));
    state.borrow_mut().voice.source = inbox::VoiceSource::Synthetic;
    app.show().unwrap();
    Setup { app, state, log }
}

impl Setup {
    fn voice(&self, action: &str) {
        self.app.invoke_voice(action.into());
    }

    fn feed(&self, seconds: f32) {
        self.state.borrow_mut().voice_feed(seconds);
        self.state.borrow_mut().voice_tick(&self.app);
    }

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn apply(&self, u: Update) {
        self.state.borrow_mut().apply(&self.app, u);
    }

    fn sent_media(&self) -> Vec<(MediaInfo, Vec<u8>, Option<String>)> {
        self.requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::SendMedia {
                    media,
                    bytes,
                    quote,
                    ..
                } => Some((media, bytes, quote)),
                _ => None,
            })
            .collect()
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

fn voice_info(seconds: u32) -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Voice,
        mime: "audio/ogg; codecs=opus".into(),
        duration: seconds,
        waveform: (0..64).map(|i| (i * 7 % 101) as u8).collect(),
        handle: "h".into(),
        ..Default::default()
    }
}

fn sticker_info(animated: bool) -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Sticker,
        mime: "image/webp".into(),
        width: 256,
        height: 256,
        animated,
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
fn a_clicked_recording_sends_an_opus_voice_note_with_its_waveform() {
    let s = setup();
    s.voice("click");
    assert_eq!(s.app.get_recording().phase, "recording");
    assert!(!s.app.get_recording().hold);
    s.feed(2.6);
    let rec = s.app.get_recording();
    assert_eq!(rec.time, "0:02");
    assert_eq!(rec.levels.row_count(), inbox_voice_bars());
    assert!((0..rec.levels.row_count()).any(|i| rec.levels.row_data(i).unwrap() > 0.2));
    s.requests();
    s.voice("send");
    assert_eq!(s.app.get_recording().phase, "");
    let sent = s.sent_media();
    assert_eq!(sent.len(), 1);
    let (media, bytes, quote) = &sent[0];
    assert_eq!(media.kind, MediaKind::Voice);
    assert_eq!(media.mime, "audio/ogg; codecs=opus");
    assert_eq!(media.duration, 3);
    assert_eq!(media.waveform.len(), 64);
    assert_eq!(media.size, bytes.len() as u64);
    assert!(bytes.starts_with(b"OggS"));
    assert_eq!(quote, &None);
    // What goes out decodes back to the recorded length.
    let pcm = audio::decode(bytes).unwrap();
    assert!(pcm.duration() >= std::time::Duration::from_millis(2600));
}

fn inbox_voice_bars() -> usize {
    48
}

#[test]
fn holding_records_a_quick_press_locks_and_sliding_cancels() {
    let s = setup();
    // A quick press and release keeps recording, unlocked.
    s.voice("down");
    assert!(s.app.get_recording().hold);
    s.voice("up");
    let rec = s.app.get_recording();
    assert_eq!((rec.phase.as_str(), rec.hold), ("recording", false));
    s.voice("cancel");
    assert_eq!(s.app.get_recording().phase, "");

    // Sliding left while held cancels and sends nothing.
    s.voice("down");
    s.feed(2.0);
    s.voice("slide:-40");
    assert_eq!(s.app.get_recording().phase, "recording");
    s.voice("slide:-140");
    assert_eq!(s.app.get_recording().phase, "");
    assert_eq!(s.app.get_notice(), "Voice message cancelled");

    // A held release under a second says how to record.
    s.requests();
    s.voice("down");
    std::thread::sleep(std::time::Duration::from_millis(400));
    s.feed(0.5);
    s.voice("up");
    assert_eq!(s.app.get_recording().phase, "");
    assert_eq!(s.app.get_notice(), "Hold to record, release to send");
    assert!(s.sent_media().is_empty());
}

#[test]
fn pausing_previews_the_take_and_resuming_records_more() {
    let s = setup();
    s.voice("click");
    s.feed(3.0);
    s.voice("pause");
    let rec = s.app.get_recording();
    assert_eq!(rec.phase, "preview");
    assert_eq!(rec.time, "0:03");
    assert_eq!(rec.levels.row_count(), 48);
    s.voice("seek:0.5");
    let rec = s.app.get_recording();
    assert!((rec.progress - 0.5).abs() < 0.01, "{}", rec.progress);
    assert_eq!(rec.time, "0:01");
    // Resuming adds to the same take.
    s.voice("resume");
    assert_eq!(s.app.get_recording().phase, "recording");
    s.feed(5.0);
    s.voice("toggle");
    assert_eq!(s.app.get_recording().phase, "preview");
    s.requests();
    s.voice("send");
    let sent = s.sent_media();
    assert_eq!(sent[0].0.duration, 5);
    // Delete drops a take without sending.
    s.voice("click");
    s.feed(2.0);
    s.voice("pause");
    s.voice("delete");
    assert_eq!(s.app.get_recording().phase, "");
    assert!(s.sent_media().is_empty());
}

#[test]
fn a_take_waits_in_its_chat_and_replies_carry_the_quote() {
    let s = setup();
    history(&s, vec![stored(1, voice_info(4))]);
    let row = {
        let st = s.state.borrow();
        let c = st.chats[st.current].borrow();
        c.by_store_id(1).unwrap()
    };
    s.app.invoke_action("reply".into(), row.ui());
    s.voice("click");
    s.feed(2.0);
    // Another chat: the take pauses and hides.
    s.state.borrow_mut().open(&s.app, 1);
    assert_eq!(s.app.get_recording().phase, "");
    s.voice("click");
    let notice = s.app.get_notice();
    assert!(
        notice.contains("A voice message is waiting in Mira"),
        "{notice}"
    );
    assert_eq!(s.state.borrow().current, 1);
    // Back again: the preview waits.
    s.state.borrow_mut().open(&s.app, 0);
    assert_eq!(s.app.get_recording().phase, "preview");
    s.requests();
    s.voice("send");
    let sent = s.sent_media();
    assert_eq!(sent[0].2.as_deref(), Some("r1"));
}

#[test]
fn voice_rows_draw_the_senders_waveform() {
    let s = setup();
    history(&s, vec![stored(1, voice_info(4))]);
    let rows = s.app.get_messages();
    let row = (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .find(|r| r.kind == "voice")
        .unwrap();
    assert_eq!(row.wave.row_count(), 32);
    // Bar 1 covers values 14 and 21: the louder one, as a fraction.
    assert!((row.wave.row_data(1).unwrap() - 0.21).abs() < 0.001);
}

#[test]
fn the_next_voice_note_in_a_row_plays_after_one_ends() {
    let s = setup();
    let text = sup_store::StoredMessage {
        text: "between".into(),
        media: None,
        ..stored(3, voice_info(1))
    };
    history(
        &s,
        vec![
            stored(1, voice_info(2)),
            stored(2, voice_info(3)),
            text,
            stored(4, voice_info(2)),
        ],
    );
    let media = s.state.borrow().media.clone();
    assert_eq!(s.state.borrow().next_voice(1), Some(2));
    assert_eq!(
        s.state.borrow().next_voice(2),
        None,
        "a text breaks the row"
    );
    s.requests();
    media.ended(1);
    assert_eq!(s.requests(), [Request::Download { id: 2, keep: false }]);
    assert!(media.played(1));
    // A note played already is skipped.
    media.ended(2);
    media.ended(1);
    assert!(s.requests().is_empty());
    // Nothing plays, so the bar stays hidden.
    s.state.borrow().render_now_playing(&s.app);
    assert!(!s.app.get_now_playing().show);
}

fn library(bytes: Vec<u8>, favorite: bool, mine: bool) -> sup_store::LibrarySticker {
    sup_store::LibrarySticker {
        hash: sup_store::file_hash(&bytes),
        bytes,
        width: 512,
        height: 512,
        favorite,
        mine,
        favorite_ts: 1,
        added: 1,
        synced: true,
        ..Default::default()
    }
}

/// Section titles and the keys of each section's stickers.
fn sticker_sections(s: &Setup) -> Vec<(String, Vec<String>)> {
    let rows = s.app.global::<StickerPane>().get_rows();
    let mut out: Vec<(String, Vec<String>)> = vec![];
    for r in (0..rows.row_count()).filter_map(|i| rows.row_data(i)) {
        if !r.title.is_empty() {
            out.push((r.title.to_string(), vec![]));
        } else if let Some(last) = out.last_mut() {
            last.1.extend(
                (0..r.cells.row_count())
                    .filter_map(|c| r.cells.row_data(c))
                    .map(|c| c.key.to_string()),
            );
        }
    }
    out
}

fn sticker_cell(s: &Setup, key: &str) -> crate::StickerCell {
    let rows = s.app.global::<StickerPane>().get_rows();
    (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .flat_map(|r| {
            (0..r.cells.row_count())
                .filter_map(|c| r.cells.row_data(c))
                .collect::<Vec<_>>()
        })
        .find(|c| c.key == key)
        .unwrap()
}

#[test]
fn the_sticker_tab_lists_sections_and_sends_a_picked_sticker() {
    let s = setup();
    // A favorite saved before the library moves into it once.
    s.state.borrow_mut().apply(
        &s.app,
        Update::State(vec![(
            "stickers.favorites".into(),
            "mock-mira@s.whatsapp.net\tr3".into(),
        )]),
    );
    s.app.invoke_action("emoji".into(), -1);
    let pane = s.app.global::<EmojiPane>();
    pane.set_tab(10);
    s.requests();
    s.state.borrow_mut().emoji_changed(&s.app);
    let asked = s.requests();
    assert!(asked.iter().any(|r| matches!(r,
        Request::Stickers { recent: 32, legacy } if legacy == &[("mock-mira@s.whatsapp.net".to_string(), "r3".to_string())])));
    assert!(asked.iter().any(|r| matches!(r,
        Request::SaveState { key, value: None } if key == "stickers.favorites")));
    let stickers = s.app.global::<StickerPane>();
    assert!(stickers.get_loading());
    let pack = sup_store::PackInfo {
        id: "p1".into(),
        name: "Cats".into(),
        publisher: "Mock".into(),
    };
    s.apply(Update::Stickers {
        recent: vec![
            stored(7, sticker_info(false)),
            stored(8, sticker_info(true)),
        ],
        packs: vec![sup_engine::StickerPack {
            info: pack,
            stickers: vec![stored(8, sticker_info(true))],
        }],
        hashes: vec![],
    });
    let favorite = library(attach::sample_webp(96), true, false);
    let mine = sup_store::LibrarySticker {
        animated: true,
        ..library(attach::sample_animated_webp(96, 4), false, true)
    };
    s.apply(Update::StickerLibrary(vec![favorite.clone(), mine.clone()]));
    assert!(!stickers.get_loading());
    let fav_key = format!("s:{}", favorite.hash);
    let mine_key = format!("s:{}", mine.hash);
    assert_eq!(
        sticker_sections(&s),
        [
            ("Favorites".to_string(), vec![fav_key.clone()]),
            (
                "Recent".to_string(),
                vec!["m:7".to_string(), "m:8".to_string()]
            ),
            ("My stickers".to_string(), vec![mine_key.clone()]),
            ("Cats · Mock".to_string(), vec!["m:8".to_string()]),
        ]
    );
    assert_eq!(stickers.get_count(), 5);
    assert!(sticker_cell(&s, "m:8").animated);
    // Library stickers decode for their tiles; animated ones play.
    assert_eq!(sticker_cell(&s, &fav_key).image.size().width, 96);
    assert!(sticker_cell(&s, &fav_key).favorite);
    assert_eq!(sticker_cell(&s, &mine_key).frames.row_count(), 4);
    assert!(sticker_cell(&s, &mine_key).mine);
    // A message sticker's image arrives through the prefetch, like a row's.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: attach::sample_webp(128),
    });
    assert_eq!(sticker_cell(&s, "m:7").image.size().width, 128);
    // Arrows move by column; rows of headers are skipped.
    assert_eq!(stickers.invoke_step(0, 0, 1), 1);
    assert_eq!(stickers.invoke_step(1, 1, 0), 2);
    assert_eq!(stickers.invoke_step(2, 0, 1), 3);
    assert_eq!(stickers.invoke_row_of(3), 5);
    // Starring a message sticker takes its file into the library.
    s.requests();
    stickers.invoke_favorite("m:7".into());
    assert_eq!(s.app.get_notice(), "Added to favorites");
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: attach::sample_webp(128),
    });
    let file = s
        .requests()
        .into_iter()
        .find_map(|r| match r {
            Request::FavoriteStickerFile { file, message } => Some((file, message)),
            _ => None,
        })
        .expect("the file goes to the library");
    assert!(file.0.bytes.starts_with(b"RIFF"));
    assert_eq!(file.1, Some(7), "the engine adds the handle");
    // Shift+Enter on the favorite takes it out; Delete removes My stickers.
    stickers.invoke_act(0, "favorite".into());
    stickers.invoke_act(3, "remove".into());
    stickers.invoke_act(1, "remove".into());
    let asked = s.requests();
    assert!(asked.iter().any(|r| matches!(r,
        Request::FavoriteSticker { hash, favorite: false } if *hash == favorite.hash)));
    assert_eq!(
        asked
            .iter()
            .filter(|r| matches!(r, Request::RemoveSticker(_)))
            .count(),
        1,
        "only My stickers can be removed"
    );
    // Picking a library sticker sends its file at once.
    stickers.invoke_pick(fav_key.as_str().into());
    assert_eq!(s.app.get_modal(), "");
    let sent = s.sent_media();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.kind, MediaKind::Sticker);
    assert_eq!(sent[0].1, favorite.bytes);
    // Picking a message sticker sends its cached file.
    stickers.invoke_pick("m:7".into());
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: attach::sample_webp(128),
    });
    let sent = s.sent_media();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.mime, "image/webp");
    assert!(sent[0].1.starts_with(b"RIFF"));
}

#[test]
fn imported_files_become_my_stickers() {
    let s = setup();
    let dir = std::env::temp_dir().join(format!("sup-sticker-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("wide.png");
    std::fs::write(&png, attach::sample_png(900, 500, 20)).unwrap();
    let bad = dir.join("notes.png");
    std::fs::write(&bad, b"not a picture").unwrap();
    s.requests();
    s.state.borrow_mut().make_stickers(
        &s.app,
        vec![("wide.png".into(), png), ("notes.png".into(), bad)],
    );
    let files = s
        .requests()
        .into_iter()
        .find_map(|r| match r {
            Request::AddStickers(f) => Some(f),
            _ => None,
        })
        .expect("stickers go to the library");
    assert_eq!(files.len(), 1);
    assert!(files[0].bytes.len() <= crate::sticker::STATIC_LIMIT);
    assert_eq!((files[0].width, files[0].height), (512, 512));
    assert!(s.app.get_notice().contains("could not be used"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_editor_makes_a_square_sticker_and_gives_the_tray_back() {
    let s = setup();
    let tray = attach::from_bytes("tray.png", attach::sample_png(300, 200, 5)).unwrap();
    {
        let mut st = s.state.borrow_mut();
        let current = st.current;
        st.staged.insert(current, vec![tray]);
    }
    let picture = attach::from_bytes("Picture.png", attach::sample_png(1200, 800, 60)).unwrap();
    s.state.borrow_mut().open_sticker_editor(&s.app, picture);
    assert_eq!(s.app.get_modal(), "editor");
    let view = s.app.global::<crate::EditorView>();
    assert!(view.get_making_sticker());
    assert_eq!(view.get_aspect(), "square");
    assert!((view.get_crop_w() * 1200.0 - view.get_crop_h() * 800.0).abs() < 2.0);
    // Tray actions do nothing while making a sticker.
    view.invoke_act("hd".into());
    assert!(!view.get_hd());
    view.invoke_act("aspect:free".into());
    assert_eq!(view.get_aspect(), "square");
    s.requests();
    view.invoke_act("send".into());
    assert_eq!(s.app.get_modal(), "");
    let files = s
        .requests()
        .into_iter()
        .find_map(|r| match r {
            Request::AddStickers(f) => Some(f),
            _ => None,
        })
        .expect("the sticker goes to My stickers");
    let image = image::load_from_memory(&files[0].bytes).unwrap();
    assert_eq!((image.width(), image.height()), (512, 512));
    // The chat's own tray is back, untouched.
    let st = s.state.borrow();
    let back = st.staged.get(&st.current).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].media.width, 300);
}

#[test]
fn sticker_messages_offer_favorites_and_animated_ones_get_frames() {
    let s = setup();
    history(&s, vec![stored(5, sticker_info(true))]);
    let id = {
        let st = s.state.borrow();
        let c = st.chats[st.current].borrow();
        c.by_store_id(5).unwrap()
    };
    let entries = s.state.borrow().menu_entries_for(id);
    assert!(entries.iter().any(|a| a == "sticker-favorite"));
    s.requests();
    s.app.invoke_action("sticker-favorite".into(), id.ui());
    assert_eq!(s.app.get_notice(), "Added to favorites");

    let file = attach::sample_animated_webp(96, 6);
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 5,
        bytes: file.clone(),
    });
    assert!(
        s.requests()
            .iter()
            .any(|r| matches!(r, Request::FavoriteStickerFile { file: f, .. } if f.bytes == file))
    );
    // The engine answers with the library; the menu follows it.
    s.apply(Update::StickerLibrary(vec![library(
        file.clone(),
        true,
        false,
    )]));
    let entries = s.state.borrow().menu_entries_for(id);
    assert!(entries.iter().any(|a| a == "sticker-unfavorite"));
    s.app.invoke_action("sticker-unfavorite".into(), id.ui());
    assert!(s.requests().iter().any(|r| matches!(r,
        Request::FavoriteSticker { favorite: false, hash } if *hash == sup_store::file_hash(&file))));

    let rows = s.app.get_messages();
    let row = (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .find(|r| r.kind == "sticker")
        .unwrap();
    assert_eq!(row.frames.row_count(), 6, "80 ms frames on an 80 ms clock");
    assert_eq!(row.frame_ms, 80);
    assert!(row.picture.size().width > 0, "the first frame shows too");
}

#[test]
fn a_sticker_click_opens_its_sheet_and_plays_its_sound() {
    let s = setup();
    let loud = MediaInfo {
        sound: "sound-handle".into(),
        ..sticker_info(false)
    };
    history(&s, vec![stored(6, loud)]);
    let id = {
        let st = s.state.borrow();
        let c = st.chats[st.current].borrow();
        c.by_store_id(6).unwrap()
    };
    let rows = s.app.get_messages();
    let row = (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .find(|r| r.kind == "sticker")
        .unwrap();
    assert!(row.sound, "the bubble shows the sticker has sound");
    let pack = sup_store::PackInfo {
        id: "p9".into(),
        name: "Mock cats".into(),
        publisher: "Sup test".into(),
    };
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 6,
        bytes: attach::sample_pack_sticker(128, [200, 120, 80], &pack),
    });
    let entries = s.state.borrow().menu_entries_for(id);
    assert!(entries.iter().any(|a| a == "sticker-info"));
    s.requests();
    s.app.invoke_action("sticker-info".into(), id.ui());
    assert_eq!(s.app.get_modal(), "sticker");
    let sheet = s.app.get_sticker_sheet();
    assert_eq!(
        (
            sheet.pack.as_str(),
            sheet.publisher.as_str(),
            sheet.emojis.as_str()
        ),
        ("Mock cats", "Sup test", "🙂")
    );
    assert!(sheet.sound && !sheet.animated && !sheet.favorite);
    assert!(sheet.picture.size().width > 0);
    // Opening it plays the sound, which downloads the first time.
    assert!(
        s.requests()
            .iter()
            .any(|r| matches!(r, Request::StickerSound(6)))
    );
    s.apply(Update::StickerSound {
        id: 6,
        sound: Ok(crate::audio::tone_wav(0.5, 8_000)),
    });
    s.app.invoke_action("sticker-sheet-sound".into(), -1);
    assert!(
        !s.requests()
            .iter()
            .any(|r| matches!(r, Request::StickerSound(_))),
        "it plays from memory"
    );
    // A failed download says why.
    s.state.borrow().media.play_sticker_sound(7);
    s.apply(Update::StickerSound {
        id: 7,
        sound: Err("Sticker sounds need a connection".into()),
    });
    assert_eq!(s.app.get_notice(), "Sticker sounds need a connection");

    // The sheet adds the sticker to favorites.
    s.app.invoke_action("sticker-sheet-favorite".into(), -1);
    assert!(s.app.get_sticker_sheet().favorite);
    assert_eq!(s.app.get_notice(), "Added to favorites");
}

#[test]
fn animated_webp_decodes_into_fitted_frames() {
    let a = media::animation(&attach::sample_animated_webp(256, 12), 120).unwrap();
    assert_eq!(a.step_ms, 80);
    let still = attach::sample_webp(64);
    assert!(media::animation(&still, 120).is_none());
    assert!(media::animation(b"not webp", 120).is_none());
}
