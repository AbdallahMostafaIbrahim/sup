//! Cells of the coverage table in docs/protocol.md that these tests close:
//! disappearing chats, round videos, sticker saves, albums, forwarded
//! contacts and places, and GIFs sent as video. Synthetic engine updates
//! and files only.

use super::*;
use slint::Model;
use sup_core::rich::{ContactCard, Location, Phone};
use sup_core::{Extra, MediaInfo, MediaKind, Rich};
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
    saves: std::path::PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.saves);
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
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let saves = std::env::temp_dir().join(format!("sup-coverage-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&saves);
    *state.borrow().media.saves.borrow_mut() = saves.join("Sup");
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

    fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn menu(&self, store_id: i64) -> Vec<String> {
        let id = sup_core::MessageId::from_ui(self.row_of(store_id).id).unwrap();
        self.state
            .borrow_mut()
            .open_menu(&self.app, id, 100.0, 100.0, false);
        let entries = self.app.get_menu_entries();
        let out = (0..entries.row_count())
            .map(|i| entries.row_data(i).unwrap().action.to_string())
            .collect();
        self.app.set_modal("".into());
        out
    }

    fn forward_to_group(&self) -> Option<Vec<i64>> {
        let group_row = {
            let chats = self.app.get_forward_chats();
            (0..chats.row_count()).find(|&i| chats.row_data(i).unwrap().name == "Mock group")?
        };
        self.app.invoke_forward_toggle(group_row as i32);
        self.app.invoke_forward_send();
        self.requests().into_iter().find_map(|r| match r {
            Request::Forward { ids, .. } => Some(ids),
            _ => None,
        })
    }
}

fn stored(id: i64, text: &str, media: Option<MediaInfo>) -> sup_store::StoredMessage {
    sup_store::StoredMessage {
        id,
        chat: backend::MIRA.into(),
        remote_id: format!("r{id}"),
        sender: backend::MIRA.into(),
        sender_name: "Mira (mock)".into(),
        text: text.into(),
        ts: 1_765_000_000_000 + id * 1000,
        media,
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

fn photo() -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Photo,
        mime: "image/png".into(),
        size: 2_000,
        width: 640,
        height: 400,
        handle: "h".into(),
        ..Default::default()
    }
}

fn sticker() -> MediaInfo {
    MediaInfo {
        kind: MediaKind::Sticker,
        mime: "image/webp".into(),
        size: 3_000,
        width: 512,
        height: 512,
        handle: "h".into(),
        ..Default::default()
    }
}

#[test]
fn a_disappearing_chat_shows_its_timer_in_the_header_and_details() {
    let s = setup();
    let record = |timer: u32| sup_store::ChatRecord {
        jid: backend::MIRA.into(),
        name: "Mira (mock)".into(),
        timer,
        ..Default::default()
    };
    let mira = s.state.borrow().index_of(backend::MIRA).unwrap();
    s.app.invoke_open_chat(mira as i32);
    s.apply(Update::Chats(vec![record(604_800)]));
    s.state.borrow().render(&s.app);
    assert_eq!(s.app.get_chat_timer(), "Disappearing messages: 7 days");
    s.app.invoke_toggle_info();
    s.app.invoke_details_search();
    assert_eq!(s.app.get_details_timer(), "Disappearing messages: 7 days");
    s.apply(Update::Chats(vec![record(86_400)]));
    s.state.borrow().render(&s.app);
    assert_eq!(s.app.get_details_timer(), "Disappearing messages: 24 hours");
    // Turned off: the line goes.
    s.apply(Update::Chats(vec![record(0)]));
    s.state.borrow().render(&s.app);
    assert_eq!(s.app.get_chat_timer(), "");
    assert_eq!(s.app.get_details_timer(), "");
}

#[test]
fn round_videos_draw_as_circles_and_gifs_keep_their_mark() {
    let s = setup();
    let video = |round: bool, gif: bool| MediaInfo {
        kind: MediaKind::Video,
        mime: "video/mp4".into(),
        size: 50_000,
        duration: 7,
        width: 480,
        height: 480,
        handle: "h".into(),
        round,
        gif,
        ..Default::default()
    };
    history(
        &s,
        vec![
            stored(1, "", Some(video(true, false))),
            stored(2, "", Some(video(false, true))),
            stored(3, "", Some(video(false, false))),
        ],
    );
    let round = s.row_of(1);
    assert!(round.round);
    assert_eq!(round.kind, "video");
    let gif = s.row_of(2);
    assert!(!gif.round);
    assert_eq!(gif.kind, "gif");
    assert!(!s.row_of(3).round);
}

#[test]
fn stickers_save_like_other_files_unless_restricted() {
    let s = setup();
    let mut timed = stored(2, "", Some(sticker()));
    timed.expires_at = Some(sup_protocol::now_ms() + 60_000);
    history(&s, vec![stored(1, "", Some(sticker())), timed]);
    let menu = s.menu(1);
    assert!(menu.iter().any(|a| a == "save"), "{menu:?}");
    assert!(menu.iter().any(|a| a == "save-as"), "{menu:?}");
    s.requests();
    s.app.invoke_action("save".into(), s.row_of(1).id);
    assert!(
        s.requests()
            .contains(&Request::Download { id: 1, keep: true }),
        "a saved sticker is kept"
    );
    let webp = attach::sample_webp(64);
    s.apply(Update::Downloaded {
        chat: backend::MIRA.into(),
        id: 1,
        bytes: webp.clone(),
    });
    let saved: Vec<_> = std::fs::read_dir(s.saves.join("Sup"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(saved[0].extension().and_then(|e| e.to_str()), Some("webp"));
    assert_eq!(std::fs::read(&saved[0]).unwrap(), webp);
    // A disappearing sticker stays in Sup, as other files do.
    s.app.invoke_action("save".into(), s.row_of(2).id);
    assert!(s.requests().is_empty(), "nothing fetched to save");
    assert!(
        s.notices
            .borrow()
            .iter()
            .any(|n| n.as_str() == media::RESTRICTED),
        "{:?}",
        s.notices.borrow()
    );
}

#[test]
fn an_album_selects_forwards_and_saves_every_item() {
    let s = setup();
    history(
        &s,
        (10..15).map(|id| stored(id, "", Some(photo()))).collect(),
    );
    let lead = s.row_of(10);
    assert!(
        lead.tiles.row_count() > 0,
        "five close photos form an album"
    );
    // Selecting the album selects every item.
    s.app.invoke_action("select".into(), lead.id);
    assert_eq!(s.app.get_counts().total, 5);
    assert_eq!(s.app.get_counts().files, 5);
    s.app.invoke_action("forward-selection".into(), 0);
    assert_eq!(s.forward_to_group(), Some(vec![10, 11, 12, 13, 14]));
    // The selection cleared after the forward; one more click clears it
    // again from scratch.
    s.app.invoke_action("select".into(), lead.id);
    assert_eq!(s.app.get_counts().total, 5);
    s.app.invoke_action("select".into(), lead.id);
    assert_eq!(s.app.get_counts().total, 0, "unselecting takes every item");
    // Forward from the album's own menu takes every item too.
    s.app.invoke_action("forward".into(), lead.id);
    assert_eq!(s.forward_to_group(), Some(vec![10, 11, 12, 13, 14]));
    // Download saves every item into the Sup folder.
    s.app.set_modal("".into());
    s.requests();
    s.app.invoke_action("save".into(), lead.id);
    let asked: Vec<i64> = s
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::Download { id, keep: true } => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(asked.len(), 5, "{asked:?}");
    for id in 10..15 {
        s.apply(Update::Downloaded {
            chat: backend::MIRA.into(),
            id,
            bytes: attach::sample_png(32, 20, id as u8),
        });
    }
    let saved = std::fs::read_dir(s.saves.join("Sup")).unwrap().count();
    assert_eq!(saved, 5);
}

#[test]
fn contact_cards_and_static_places_forward_but_live_places_stay() {
    let s = setup();
    let card = ContactCard {
        name: "Synthetic Person".into(),
        phones: vec![Phone {
            number: "+1 555 0100".into(),
            wa: "15550100".into(),
            ..Default::default()
        }],
    };
    let rich = |id: i64, rich: Rich| sup_store::StoredMessage {
        extra: Extra {
            rich: Some(rich),
            ..Default::default()
        },
        ..stored(id, "", None)
    };
    let place = Location {
        lat: 30.0,
        lon: 31.0,
        name: "Synthetic Square".into(),
        ..Default::default()
    };
    history(
        &s,
        vec![
            rich(1, Rich::Contacts(vec![card])),
            rich(2, Rich::Location(place.clone())),
            rich(
                3,
                Rich::Location(Location {
                    live: true,
                    ..place
                }),
            ),
        ],
    );
    for id in [1, 2] {
        s.app.invoke_action("forward".into(), s.row_of(id).id);
        assert_eq!(s.app.get_modal(), "forward", "message {id}");
        assert_eq!(s.forward_to_group(), Some(vec![id]));
        s.app.set_modal("".into());
    }
    s.app.invoke_action("forward".into(), s.row_of(3).id);
    assert_ne!(s.app.get_modal(), "forward", "a live location stays");
}

#[test]
fn animated_gifs_send_as_looping_videos() {
    let frames = |n: u32| {
        let mut out = vec![];
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut out);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for i in 0..n {
                let img = image::RgbaImage::from_fn(63, 41, |x, _| {
                    if x == i * 4 {
                        image::Rgba([255, 0, 0, 255])
                    } else {
                        image::Rgba([0, 0, 255, 255])
                    }
                });
                enc.encode_frame(image::Frame::from_parts(
                    img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                ))
                .unwrap();
            }
        }
        out
    };
    // A still GIF goes as a photo.
    let still = attach::from_bytes("still.gif", frames(1)).unwrap();
    assert_eq!(still.media.kind, MediaKind::Photo);
    let staged = attach::from_bytes("wave.gif", frames(12)).unwrap();
    if !video::supported() {
        // Without Media Foundation it goes as a file and says so.
        assert_eq!(staged.media.kind, MediaKind::Document);
        assert!(staged.meta().starts_with("GIF, sent as a file"));
        return;
    }
    let m = &staged.media;
    assert_eq!(m.kind, MediaKind::Video);
    assert!(m.gif);
    assert_eq!(m.mime, "video/mp4");
    assert!(m.file_name.is_empty());
    // Even sides, as H.264 needs.
    assert_eq!((m.width % 2, m.height % 2), (0, 0));
    assert_eq!(m.duration, 2, "1.2 s rounds up");
    assert_eq!(&m.thumbnail[..2], &[0xFF, 0xD8], "a JPEG thumbnail");
    assert_eq!(&staged.bytes[4..8], b"ftyp", "an MP4");
    assert!(staged.meta().starts_with("GIF"));
    assert!(
        video::poster(&staged.bytes, "video/mp4", 64).is_some(),
        "the video decodes"
    );
    // It goes to the engine as a GIF video.
    let (media, _) = attach::prepare(staged, false).unwrap();
    assert!(media.gif && media.kind == MediaKind::Video);
}
