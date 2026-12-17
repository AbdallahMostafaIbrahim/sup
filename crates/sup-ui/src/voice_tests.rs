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

#[test]
fn the_sticker_tab_lists_favorites_and_sends_a_picked_sticker() {
    let s = setup();
    s.app.invoke_action("emoji".into(), -1);
    let pane = s.app.global::<EmojiPane>();
    pane.set_tab(10);
    s.requests();
    s.state.borrow().emoji_changed(&s.app);
    assert!(matches!(
        s.requests().as_slice(),
        [Request::Stickers { recent: 32, favorites }] if favorites.is_empty()
    ));
    let stickers = s.app.global::<StickerPane>();
    assert!(stickers.get_loading());
    s.apply(Update::Stickers {
        recent: vec![
            stored(7, sticker_info(false)),
            stored(8, sticker_info(true)),
        ],
        favorites: vec![],
    });
    assert!(!stickers.get_loading());
    assert_eq!(stickers.get_recent().row_count(), 2);
    assert!(stickers.get_recent().row_data(1).unwrap().animated);
    // The image arrives through the prefetch, like a row's.
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: attach::sample_webp(128),
    });
    assert_eq!(
        stickers
            .get_recent()
            .row_data(0)
            .unwrap()
            .image
            .size()
            .width,
        128
    );
    // Starring moves it to favorites and saves the list.
    s.requests();
    stickers.invoke_favorite(7);
    let saved = s.requests();
    assert!(saved.iter().any(|r| matches!(r,
        Request::SaveState { key, value: Some(v) } if key == "stickers.favorites" && v == "mock-mira@s.whatsapp.net\tr7")));
    // Picking sends it as a WebP sticker.
    stickers.invoke_pick(7);
    assert_eq!(s.app.get_modal(), "");
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 7,
        bytes: attach::sample_webp(128),
    });
    let sent = s.sent_media();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.kind, MediaKind::Sticker);
    assert_eq!(sent[0].0.mime, "image/webp");
    assert!(sent[0].1.starts_with(b"RIFF"));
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
    s.app.invoke_action("sticker-favorite".into(), id.ui());
    assert_eq!(s.app.get_notice(), "Added to favorites");
    let entries = s.state.borrow().menu_entries_for(id);
    assert!(entries.iter().any(|a| a == "sticker-unfavorite"));

    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 5,
        bytes: attach::sample_animated_webp(96, 6),
    });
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
fn animated_webp_decodes_into_fitted_frames() {
    let a = media::animation(&attach::sample_animated_webp(256, 12), 120).unwrap();
    assert_eq!(a.step_ms, 80);
    let still = attach::sample_webp(64);
    assert!(media::animation(&still, 120).is_none());
    assert!(media::animation(b"not webp", 120).is_none());
}
