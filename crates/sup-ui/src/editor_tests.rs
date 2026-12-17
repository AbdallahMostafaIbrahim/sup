//! The photo editor, driven through its view like a user would: stage,
//! edit and send through a logging backend. Rendering runs inline in tests.

use super::*;
use slint::{Model, SharedString};
use sup_core::MediaKind;
use sup_engine::Request;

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
    app.show().unwrap();
    Setup { app, state, log }
}

impl Setup {
    fn view(&self) -> EditorView<'_> {
        self.app.global::<EditorView>()
    }

    fn stage(&self, name: &str, bytes: Vec<u8>) {
        let chat = self.state.borrow().current;
        let item = attach::from_bytes(name, bytes);
        self.state.borrow_mut().staged_done(&self.app, chat, item);
    }

    fn act(&self, action: &str) {
        self.view().invoke_act(action.into());
    }

    fn pointer(&self, kind: &str, u: f32, v: f32) {
        self.view().invoke_pointer(kind.into(), u, v, 0.02, 0.02);
    }

    fn key(&self, text: &str, ctrl: bool, shift: bool) {
        self.view().invoke_key(text.into(), ctrl, shift, false);
    }

    fn overlays(&self) -> Vec<EditOverlay> {
        let m = self.view().get_overlays();
        (0..m.row_count()).filter_map(|i| m.row_data(i)).collect()
    }

    fn sent(&self) -> Vec<(sup_core::MediaInfo, Vec<u8>, String, Option<String>)> {
        std::mem::take(&mut *self.log.borrow_mut())
            .into_iter()
            .filter_map(|r| match r {
                Request::SendMedia {
                    media,
                    bytes,
                    caption,
                    quote,
                    ..
                } => Some((media, bytes, caption, quote)),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn stage_edit_and_send_two_photos() {
    let s = setup();
    s.stage("beach.png", attach::sample_png(800, 600, 9));
    assert_eq!(s.app.get_modal(), "editor", "a photo opens the editor");
    let base = s.view().get_base().size();
    assert_eq!((base.width, base.height), (800, 600));
    assert!(s.view().get_photo());

    // Crop: drag the right edge to the middle.
    s.act("tool:crop");
    assert_eq!(s.view().get_tool(), "crop");
    s.pointer("down", 1.0, 0.5);
    s.pointer("move", 0.5, 0.5);
    s.pointer("up", 0.5, 0.5);
    assert!((s.view().get_crop_w() - 0.5).abs() < 1e-4);
    s.key(
        &SharedString::from(slint::platform::Key::Return),
        false,
        false,
    );
    assert_eq!(s.view().get_tool(), "", "Enter finishes cropping");

    // Rotate: the 400 by 600 crop turns to 600 by 400.
    s.key("r", false, false);
    let base = s.view().get_base().size();
    assert_eq!((base.width, base.height), (600, 800));

    // Draw a stroke, undo it with Ctrl+Z and bring it back.
    s.key("d", false, false);
    assert_eq!(s.view().get_tool(), "draw");
    s.pointer("down", 0.3, 0.3);
    s.pointer("move", 0.4, 0.35);
    assert!(
        s.view().get_live_path().starts_with("M "),
        "the stroke draws live"
    );
    s.pointer("move", 0.5, 0.4);
    s.pointer("up", 0.5, 0.4);
    assert!(s.view().get_live_path().is_empty());
    assert!(s.view().get_can_undo());
    s.key("z", true, false);
    s.key("z", true, false);
    s.key("z", true, false);
    assert!(!s.view().get_can_undo(), "back to the start");
    s.key("Z", true, true);
    s.key("Z", true, true);
    s.key("Z", true, true);
    assert!(!s.view().get_can_redo());

    // Text: type Arabic and English, then finish with Enter.
    s.act("tool:text");
    assert_eq!(s.view().get_editing(), 0);
    s.view().invoke_text_edited("Hi مرحبا 👋".into());
    s.act("text-done");
    let o = s.overlays();
    assert_eq!(o.len(), 1);
    assert_eq!(o[0].text, "Hi مرحبا 👋");
    assert_eq!(s.view().get_editing(), -1);
    assert_eq!(s.view().get_tool(), "");
    // An empty text overlay goes away.
    s.act("tool:text");
    s.act("text-done");
    assert_eq!(s.overlays().len(), 1);

    // An emoji sticker, then move and delete it with the keyboard.
    s.key("e", false, false);
    assert_eq!(s.view().get_picker(), "sticker");
    s.view().invoke_pick("🎉".into());
    assert_eq!(s.overlays().len(), 2);
    assert_eq!(s.view().get_selected(), 1);
    let x = s.overlays()[1].x;
    s.key(
        &SharedString::from(slint::platform::Key::RightArrow),
        false,
        false,
    );
    assert!((s.overlays()[1].x - x - 0.01).abs() < 1e-4);
    s.key(
        &SharedString::from(slint::platform::Key::Delete),
        false,
        false,
    );
    assert_eq!(s.overlays().len(), 1);

    // New text starts at the crop's center: the crop is now the bottom
    // half of the turned photo. Drag it toward the crop's top-left.
    let o = &s.overlays()[0];
    assert!((o.x - 0.5).abs() < 1e-4 && (o.y - 0.75).abs() < 1e-4);
    s.view().invoke_overlay(0, "down".into(), 0.5, 0.75);
    s.view().invoke_overlay(0, "move".into(), 0.3, 0.6);
    s.view().invoke_overlay(0, "up".into(), 0.3, 0.6);
    let o = &s.overlays()[0];
    assert!((o.x - 0.3).abs() < 1e-4 && (o.y - 0.6).abs() < 1e-4);

    s.view().set_caption("Beach day — يوم الشاطئ 🏖️".into());

    // A second photo joins the strip with its own caption and edits.
    s.stage("second.png", attach::sample_png(320, 240, 80));
    assert_eq!(s.view().get_items().row_count(), 2);
    assert_eq!(s.view().get_current(), 0, "the open photo stays");
    s.act("select:1");
    assert_eq!(s.view().get_caption(), "");
    assert!(s.overlays().is_empty(), "edits are per photo");
    s.view().set_caption("Second".into());
    s.act("select:0");
    assert_eq!(s.view().get_caption(), "Beach day — يوم الشاطئ 🏖️");
    assert!(s.view().get_items().row_data(0).unwrap().edited);
    assert!(!s.view().get_items().row_data(1).unwrap().edited);

    // Enter sends both, in order, each with its caption.
    s.key(
        &SharedString::from(slint::platform::Key::Return),
        false,
        false,
    );
    assert_eq!(s.app.get_modal(), "");
    let sent = s.sent();
    assert_eq!(sent.len(), 2);
    let (media, bytes, caption, _) = &sent[0];
    assert_eq!(media.kind, MediaKind::Photo);
    assert_eq!(media.mime, "image/jpeg");
    assert_eq!((media.width, media.height), (600, 400));
    assert_eq!(caption, "Beach day — يوم الشاطئ 🏖️");
    assert!(!media.thumbnail.is_empty());
    assert_eq!(media.size, bytes.len() as u64);
    let photo = image::load_from_memory(bytes).unwrap().to_rgb8();
    assert_eq!(photo.dimensions(), (600, 400));
    // White glyphs near (0.3, 0.6) of the turned photo: 180, 80 in the crop.
    let near_text = (150..210)
        .flat_map(|x| (60..100).map(move |y| (x, y)))
        .filter(|&(x, y)| photo.get_pixel(x, y).0.iter().all(|&c| c > 235))
        .count();
    assert!(near_text > 10, "the text is in the sent photo");
    let (media, _, caption, _) = &sent[1];
    assert_eq!((media.width, media.height), (320, 240));
    assert_eq!(caption, "Second");
    assert_eq!(s.app.get_attachments().row_count(), 0);
}

#[test]
fn esc_asks_before_dropping_edits() {
    let s = setup();
    s.stage("a.png", attach::sample_png(200, 100, 0));
    // Without edits, Esc closes at once.
    s.act("escape");
    assert_eq!(s.app.get_modal(), "");
    assert_eq!(s.app.get_attachments().row_count(), 0);

    s.stage("a.png", attach::sample_png(200, 100, 0));
    s.act("rotate");
    s.act("tool:crop");
    // Esc leaves the tool first, then asks.
    s.act("escape");
    assert_eq!(s.view().get_tool(), "");
    assert!(!s.view().get_confirm());
    s.act("escape");
    assert!(s.view().get_confirm());
    s.act("keep");
    assert!(!s.view().get_confirm());
    assert_eq!(s.app.get_modal(), "editor");
    // The app's Esc goes through the editor too.
    s.app.invoke_dismiss();
    assert!(s.view().get_confirm());
    s.act("discard");
    assert_eq!(s.app.get_modal(), "");
    assert_eq!(s.app.get_attachments().row_count(), 0);
    assert!(s.sent().is_empty());
}

#[test]
fn switching_chats_keeps_files_in_the_tray() {
    let s = setup();
    s.app.set_draft("Draft text".into());
    s.stage("a.png", attach::sample_png(200, 100, 0));
    // The draft captions the first photo; closing keeps it in the composer.
    assert_eq!(s.view().get_caption(), "Draft text");
    s.act("hd");
    assert!(s.view().get_hd());
    s.state.borrow_mut().hide_editor(&s.app);
    assert_eq!(s.app.get_modal(), "");
    assert_eq!(s.app.get_attachments().row_count(), 1);
    // A click on the tray photo opens it again.
    s.app.invoke_open_attachment(0);
    assert_eq!(s.app.get_modal(), "editor");
    assert!(s.view().get_hd(), "HD stays on for the session");
    // Removing the last photo closes the editor.
    s.act("remove:0");
    assert_eq!(s.app.get_modal(), "");
    assert_eq!(s.app.get_attachments().row_count(), 0);
}

#[test]
fn hd_keeps_large_photos_and_standard_shrinks_them() {
    let s = setup();
    s.stage("big.png", attach::sample_png(2400, 1200, 3));
    // The editor works on a smaller copy.
    let base = s.view().get_base().size();
    assert_eq!(base.width, edit::WORK_EDGE);
    s.act("send");
    let sent = s.sent();
    assert_eq!((sent[0].0.width, sent[0].0.height), (1600, 800));
    s.stage("big.png", attach::sample_png(2400, 1200, 3));
    s.key("h", false, false);
    s.act("send");
    let sent = s.sent();
    assert_eq!((sent[0].0.width, sent[0].0.height), (2400, 1200));
}
