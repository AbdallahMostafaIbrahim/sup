//! The photo editor between picking and sending. `edit.rs` holds the model
//! and renderer, `ui/editor.slint` the view. Pointer positions arrive in
//! shares of the turned photo, so all geometry lives here and in edit.rs.

use super::{Inbox, PREPARED};
use crate::{
    App, EditItem, EditOverlay, EditorView,
    attach::{self, Staged},
    edit::{self, Aspect, Edits, Handle, Overlay, Paint, Rect},
};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use sup_core::MediaKind;
use sup_engine::Request;

/// Pen and text colors: white, black, red, orange, yellow, green, blue
/// and purple.
pub const COLORS: [[u8; 4]; 8] = [
    [255, 255, 255, 255],
    [17, 17, 17, 255],
    [242, 67, 61, 255],
    [255, 159, 10, 255],
    [255, 214, 10, 255],
    [48, 209, 88, 255],
    [10, 132, 255, 255],
    [191, 90, 242, 255],
];
/// Pen widths as shares of the long edge.
pub const WIDTHS: [f32; 3] = [0.004, 0.009, 0.018];
/// Arrow keys move overlays and the crop by this share; Shift moves more.
const NUDGE: f32 = 0.01;
const NUDGE_FAR: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    None,
    Crop,
    Draw,
    Text,
    Pixelate,
}

impl Tool {
    fn key(self) -> &'static str {
        match self {
            Tool::None => "",
            Tool::Crop => "crop",
            Tool::Draw => "draw",
            Tool::Text => "text",
            Tool::Pixelate => "pixelate",
        }
    }
}

/// A pointer drag in progress.
#[derive(Clone, Debug)]
enum Gesture {
    Stroke(Vec<[f32; 2]>),
    Region([f32; 2], [f32; 2]),
    Crop {
        handle: Handle,
        from: [f32; 2],
        start: Rect,
    },
    Move {
        i: usize,
        from: [f32; 2],
        start: [f32; 2],
    },
    Resize {
        i: usize,
        from: f32,
        start: f32,
    },
}

#[derive(Default)]
pub struct Editor {
    pub open: bool,
    index: usize,
    tool: Tool,
    /// HD quality. Kept for the session, like WhatsApp.
    pub hd: bool,
    color: usize,
    width: usize,
    pill: bool,
    aspect: Aspect,
    selected: Option<usize>,
    editing: Option<usize>,
    gesture: Option<Gesture>,
    /// The edits when a gesture or text edit started, for one undo step.
    before: Option<Edits>,
    /// "", "sticker" or "caption".
    picker: &'static str,
    confirm: bool,
    /// The composer draft when the editor opened. It prefills the first
    /// caption; closing keeps it in the composer.
    draft: String,
    /// What the shown base was rendered from: file, turns, flip and paint.
    base_for: Option<(usize, u8, bool, Vec<Paint>)>,
    overlays: Option<Rc<VecModel<EditOverlay>>>,
    focus: i32,
    /// Making a sticker: one picture, a square crop, saved to My stickers.
    pub sticker: bool,
    /// The square crop is this account's profile photo, not a sticker.
    /// Settings opens again when it is saved or dropped.
    pub avatar: bool,
    /// The chat's own tray while the editor makes a sticker. It comes
    /// back when the sticker is saved or dropped.
    stash: Option<Vec<Staged>>,
}

impl Editor {
    pub fn new() -> Self {
        Self {
            width: 1,
            ..Default::default()
        }
    }
}

fn color(c: [u8; 4]) -> slint::Color {
    slint::Color::from_argb_u8(c[3], c[0], c[1], c[2])
}

/// A strip tile: the tray preview with the photo's turns, crop and paint.
fn thumb(s: &Staged) -> Image {
    let Some(preview) = &s.preview else {
        return Image::default();
    };
    let edits = &s.session.edits;
    if edits.turns == 0 && !edits.flip && edits.crop == Rect::FULL && edits.paint.is_empty() {
        return Image::from_rgba8(preview.clone());
    }
    let Some(small) = image::RgbaImage::from_raw(
        preview.width(),
        preview.height(),
        preview.as_bytes().to_vec(),
    ) else {
        return Image::from_rgba8(preview.clone());
    };
    let target = edit::Target {
        limit: preview.width().max(preview.height()),
        crop: true,
        overlays: false,
    };
    Image::from_rgba8(attach::pixels(&edit::render(&small, edits, target)))
}

fn dist(a: [f32; 2], b: [f32; 2], w: f32, h: f32) -> f32 {
    ((a[0] - b[0]) * w).hypot((a[1] - b[1]) * h)
}

impl Inbox {
    fn files(&self) -> &[Staged] {
        self.staged
            .get(&self.current)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn file_mut(&mut self) -> Option<&mut Staged> {
        let i = self.editor.index;
        self.staged.get_mut(&self.current)?.get_mut(i)
    }

    /// The current photo's turned size in working pixels.
    fn work_size(&self) -> (f32, f32) {
        self.files()
            .get(self.editor.index)
            .and_then(|s| {
                let work = s.work.as_ref()?;
                let (w, h) = s.session.edits.size(work.width(), work.height());
                Some((w as f32, h as f32))
            })
            .unwrap_or((1.0, 1.0))
    }

    fn edits(&self) -> Option<&Edits> {
        self.files()
            .get(self.editor.index)
            .map(|s| &s.session.edits)
    }

    /// Change the current photo's edits as one undo step.
    fn change(&mut self, f: impl FnOnce(&mut Edits)) {
        if let Some(s) = self.file_mut() {
            s.session.change(f);
        }
    }

    /// Change the edits without an undo step, during a gesture.
    fn live(&mut self, f: impl FnOnce(&mut Edits)) {
        if let Some(s) = self.file_mut() {
            f(&mut s.session.edits);
        }
    }

    /// Record the gesture's undo step.
    fn settle(&mut self) {
        if let Some(before) = self.editor.before.take()
            && let Some(s) = self.file_mut()
        {
            s.session.commit(before);
        }
    }

    fn begin(&mut self) {
        self.editor.before = self.edits().cloned();
    }

    pub fn editor_open(&self) -> bool {
        self.editor.open
    }

    /// Show the editor on file `index` of this chat's staged files.
    pub fn open_editor(&mut self, app: &App, index: usize) {
        let files = self.files();
        if files.is_empty() || !files.iter().any(|s| s.work.is_some()) {
            return;
        }
        let index = index.min(files.len() - 1);
        if !self.editor.open {
            let draft = app.get_draft().trim().to_string();
            // Pen, color and quality carry over from the last time.
            let keep = std::mem::take(&mut self.editor);
            self.editor = Editor {
                open: true,
                hd: keep.hd,
                color: keep.color,
                width: keep.width,
                pill: keep.pill,
                draft: draft.clone(),
                overlays: keep.overlays,
                focus: keep.focus,
                ..Default::default()
            };
            if let Some(first) = self
                .staged
                .get_mut(&self.current)
                .and_then(|v| v.first_mut())
                && first.caption.is_empty()
            {
                first.caption = draft;
            }
            self.open_modal(app, "editor");
        }
        self.editor_show(app, index);
    }

    /// Redraw after files arrive while the editor is open.
    pub fn editor_refresh(&mut self, app: &App) {
        self.editor_render(app);
    }

    /// Open the editor from a photo in the composer tray.
    pub fn open_attachment(&mut self, app: &App, index: usize) {
        self.open_editor(app, index);
    }

    /// Hide the editor but keep the files in the composer tray, as when
    /// switching chats.
    pub fn hide_editor(&mut self, app: &App) {
        if !self.editor.open {
            return;
        }
        self.finish_text(app);
        self.keep_caption(app);
        self.editor.open = false;
        self.editor.gesture = None;
        // A sticker in progress does not wait in the tray.
        self.end_sticker();
        if app.get_modal() == "editor" {
            app.set_modal("".into());
        }
    }

    /// Close the editor and drop its files.
    fn discard_editor(&mut self, app: &App) {
        self.editor.open = false;
        self.editor.confirm = false;
        let avatar = self.editor.avatar;
        if self.editor.sticker {
            self.end_sticker();
        } else {
            self.staged.remove(&self.current);
            self.save_attachments(self.current);
        }
        app.set_modal("".into());
        if avatar {
            self.render(app);
            return self.back_to_account(app);
        }
        self.render(app);
        app.invoke_type_here();
    }

    /// Open the editor on a picture to make a sticker. The chat's tray
    /// steps aside until the sticker is saved or dropped.
    pub fn open_sticker_editor(&mut self, app: &App, file: Staged) {
        if self.editor.open {
            return;
        }
        if file.work.is_none() {
            self.notify(app, "Pick a photo to make a sticker");
            return;
        }
        let stash = self.staged.remove(&self.current);
        self.staged.insert(self.current, vec![file]);
        self.open_editor(app, 0);
        // The composer's text is not a caption for a sticker.
        if let Some(first) = self.file_mut() {
            first.caption.clear();
        }
        self.editor.draft.clear();
        app.global::<EditorView>().set_caption("".into());
        self.editor.sticker = true;
        self.editor.stash = stash;
        self.editor.aspect = Aspect::Square;
        let (w, h) = self.work_size();
        self.live(|e| e.set_aspect(Aspect::Square, w, h));
        self.editor.tool = Tool::Crop;
        self.editor_render(app);
    }

    /// Open the editor on a picture to crop a profile photo. It works like
    /// making a sticker: one picture, cropped square.
    pub(super) fn open_avatar_editor(&mut self, app: &App, file: Staged) {
        if self.editor.open {
            return;
        }
        if file.work.is_none() {
            self.notify(app, "Pick a photo for your profile");
            return;
        }
        self.open_sticker_editor(app, file);
        if self.editor.sticker {
            self.editor.avatar = true;
            app.global::<EditorView>().set_making_avatar(true);
        }
    }

    /// Back to Settings → Account after the profile photo editor.
    fn back_to_account(&self, app: &App) {
        app.set_settings_section(9);
        app.set_modal("settings".into());
    }

    /// Leave sticker making: the chat's tray comes back as it was.
    fn end_sticker(&mut self) {
        if !self.editor.sticker {
            return;
        }
        self.editor.sticker = false;
        self.editor.avatar = false;
        self.staged.remove(&self.current);
        if let Some(tray) = self.editor.stash.take() {
            self.staged.insert(self.current, tray);
        }
    }

    fn keep_caption(&mut self, app: &App) {
        let caption = app.global::<EditorView>().get_caption().to_string();
        if let Some(s) = self.file_mut() {
            s.caption = caption;
        }
    }

    fn editor_show(&mut self, app: &App, index: usize) {
        self.finish_text(app);
        if index != self.editor.index {
            self.keep_caption(app);
        }
        self.editor.index = index;
        self.editor.selected = None;
        self.editor.gesture = None;
        self.editor.before = None;
        if self.files().get(index).is_some_and(|s| s.work.is_none()) {
            self.editor.tool = Tool::None;
        }
        let view = app.global::<EditorView>();
        view.set_caption(
            self.files()
                .get(index)
                .map(|s| s.caption.clone())
                .unwrap_or_default()
                .into(),
        );
        self.editor_render(app);
        self.editor.focus += 1;
        view.set_focus_request(self.editor.focus);
    }

    /// Push the editor's state to the view.
    fn editor_render(&mut self, app: &App) {
        let view = app.global::<EditorView>();
        let files = self.files();
        let Some(file) = files.get(self.editor.index) else {
            return;
        };
        let items: Vec<EditItem> = files
            .iter()
            .map(|s| EditItem {
                thumb: thumb(s),
                photo: s.work.is_some(),
                name: s.media.file_name.as_str().into(),
                edited: !s.session.edits.is_empty(),
            })
            .collect();
        let dirty = files
            .iter()
            .enumerate()
            .any(|(i, s)| !s.session.edits.is_empty() || self.caption_typed(i, &s.caption));
        view.set_items(ModelRc::new(VecModel::from(items)));
        view.set_current(self.editor.index as i32);
        view.set_dirty(dirty);
        view.set_making_sticker(self.editor.sticker);
        view.set_making_avatar(self.editor.avatar);
        view.set_photo(file.work.is_some());
        view.set_file_name(file.media.file_name.as_str().into());
        view.set_file_meta(file.meta().into());
        let edits = file.session.edits.clone();
        view.set_can_undo(file.session.can_undo());
        view.set_can_redo(file.session.can_redo());
        if let Some(work) = file.work.clone() {
            let key = (
                self.editor.index,
                edits.turns,
                edits.flip,
                edits.paint.clone(),
            );
            if self.editor.base_for.as_ref() != Some(&key) {
                let base = edit::render(
                    &work,
                    &edits,
                    edit::Target {
                        limit: edit::WORK_EDGE,
                        crop: false,
                        overlays: false,
                    },
                );
                view.set_base(Image::from_rgba8(attach::pixels(&base)));
                self.editor.base_for = Some(key);
            }
        }
        view.set_crop_x(edits.crop.x);
        view.set_crop_y(edits.crop.y);
        view.set_crop_w(edits.crop.w);
        view.set_crop_h(edits.crop.h);
        self.sync_overlays(app, &edits.overlays);
        view.set_tool(self.editor.tool.key().into());
        view.set_selected(self.editor.selected.map_or(-1, |i| i as i32));
        view.set_editing(self.editor.editing.map_or(-1, |i| i as i32));
        view.set_aspect(self.editor.aspect.key().into());
        view.set_colors(ModelRc::new(VecModel::from(
            COLORS.iter().map(|c| color(*c)).collect::<Vec<_>>(),
        )));
        view.set_color_index(self.editor.color as i32);
        view.set_width_index(self.editor.width as i32);
        view.set_pen_color(color(COLORS[self.editor.color]));
        view.set_pen_width(WIDTHS[self.editor.width]);
        let pill = match self.editor.selected.and_then(|i| edits.overlays.get(i)) {
            Some(o) if !o.emoji => o.pill,
            _ => self.editor.pill,
        };
        view.set_pill(pill);
        view.set_hd(self.editor.hd);
        view.set_picker(self.editor.picker.into());
        view.set_confirm(self.editor.confirm);
        self.show_gesture(app);
    }

    /// Whether caption `i` holds text the user typed, not just the draft.
    fn caption_typed(&self, i: usize, caption: &str) -> bool {
        let caption = caption.trim();
        !caption.is_empty() && !(i == 0 && caption == self.editor.draft)
    }

    /// Overlay rows change in place, so the text being typed keeps focus.
    fn sync_overlays(&mut self, app: &App, overlays: &[Overlay]) {
        let rows: Vec<EditOverlay> = overlays
            .iter()
            .map(|o| EditOverlay {
                text: o.text.as_str().into(),
                emoji: o.emoji,
                x: o.x,
                y: o.y,
                size: o.size,
                ink: color(o.ink()),
                fill: color(o.color),
                pill: o.pill,
            })
            .collect();
        let model = self
            .editor
            .overlays
            .get_or_insert_with(|| Rc::new(VecModel::default()))
            .clone();
        if model.row_count() == rows.len() {
            for (i, row) in rows.into_iter().enumerate() {
                if model.row_data(i).as_ref() != Some(&row) {
                    model.set_row_data(i, row);
                }
            }
        } else {
            model.set_vec(rows);
        }
        app.global::<EditorView>()
            .set_overlays(ModelRc::from(model as Rc<dyn Model<Data = EditOverlay>>));
    }

    /// The stroke or region being drawn.
    fn show_gesture(&self, app: &App) {
        let view = app.global::<EditorView>();
        let (w, h) = self.work_size();
        match &self.editor.gesture {
            Some(Gesture::Stroke(points)) if points.len() > 1 => {
                let mut path = String::new();
                for (i, p) in points.iter().enumerate() {
                    let cmd = if i == 0 { 'M' } else { 'L' };
                    path.push_str(&format!("{cmd} {:.1} {:.1} ", p[0] * w, p[1] * h));
                }
                view.set_live_path(path.into());
                view.set_region(false);
            }
            Some(Gesture::Region(a, b)) => {
                let r = Rect::between(*a, *b);
                view.set_region(true);
                view.set_region_x(r.x);
                view.set_region_y(r.y);
                view.set_region_w(r.w);
                view.set_region_h(r.h);
                view.set_live_path("".into());
            }
            _ => {
                view.set_live_path("".into());
                view.set_region(false);
            }
        }
    }

    /// The editor's buttons and commands.
    pub fn editor_act(&mut self, app: &App, action: &str) {
        if !self.editor.open {
            return;
        }
        let (w, h) = self.work_size();
        let (verb, arg) = action.split_once(':').unwrap_or((action, ""));
        let n = arg.parse::<usize>().ok();
        // A sticker has one square picture: no quality, other files,
        // caption or other shapes.
        let tray_only = matches!(verb, "hd" | "select" | "remove" | "add" | "picker");
        if self.editor.sticker && (tray_only || (verb == "aspect" && arg != "square")) {
            return;
        }
        match verb {
            "escape" => {
                if !self.editor.picker.is_empty() {
                    self.editor.picker = "";
                    self.editor.focus += 1;
                } else if self.editor.confirm {
                    self.editor.confirm = false;
                } else if self.editor.editing.is_some() {
                    self.finish_text(app);
                } else if self.editor.gesture.take().is_some() {
                    if let Some(before) = self.editor.before.take() {
                        self.live(|e| *e = before);
                    }
                } else if self.editor.selected.take().is_some() {
                } else if self.editor.tool != Tool::None {
                    self.editor.tool = Tool::None;
                } else {
                    return self.editor_act(app, "cancel");
                }
            }
            "cancel" => {
                self.finish_text(app);
                self.keep_caption(app);
                // A sticker starts with its square crop; only changes count.
                let dirty = if self.editor.sticker {
                    self.files().iter().any(|s| s.session.can_undo())
                } else {
                    self.files().iter().enumerate().any(|(i, s)| {
                        !s.session.edits.is_empty() || self.caption_typed(i, &s.caption)
                    })
                };
                if dirty {
                    self.editor.confirm = true;
                } else {
                    return self.discard_editor(app);
                }
            }
            "discard" => return self.discard_editor(app),
            "keep" => {
                self.editor.confirm = false;
                self.editor.focus += 1;
            }
            "tool" => {
                self.finish_text(app);
                let tool = match arg {
                    "crop" => Tool::Crop,
                    "draw" => Tool::Draw,
                    "text" => Tool::Text,
                    "pixelate" => Tool::Pixelate,
                    "emoji" => {
                        self.editor.picker = if self.editor.picker == "sticker" {
                            ""
                        } else {
                            self.emoji.open(&app.global());
                            "sticker"
                        };
                        return self.editor_render(app);
                    }
                    _ => Tool::None,
                };
                if self
                    .files()
                    .get(self.editor.index)
                    .is_none_or(|s| s.work.is_none())
                {
                    return;
                }
                self.editor.selected = None;
                self.editor.tool = if self.editor.tool == tool {
                    Tool::None
                } else {
                    tool
                };
                if self.editor.tool == Tool::Text {
                    let c = self.edits().map(|e| e.crop).unwrap_or_default();
                    self.add_text(app, [c.x + c.w / 2.0, c.y + c.h / 2.0]);
                }
            }
            "rotate" => self.change(Edits::rotate),
            "flip" => self.change(Edits::mirror),
            "undo" | "redo" => {
                self.finish_text(app);
                if let Some(s) = self.file_mut() {
                    if verb == "undo" {
                        s.session.undo();
                    } else {
                        s.session.redo();
                    }
                }
                let count = self.edits().map_or(0, |e| e.overlays.len());
                self.editor.selected = self.editor.selected.filter(|&i| i < count);
            }
            "hd" => {
                self.editor.hd = !self.editor.hd;
                self.notify(
                    app,
                    if self.editor.hd {
                        "HD quality: up to 4096 px"
                    } else {
                        "Standard quality: up to 1600 px"
                    },
                );
            }
            "aspect" => {
                let Some(aspect) = Aspect::from_key(arg) else {
                    return;
                };
                self.editor.aspect = aspect;
                self.change(|e| e.set_aspect(aspect, w, h));
            }
            "crop-reset" if self.editor.sticker => {
                self.change(|e| e.set_aspect(Aspect::Square, w, h));
            }
            "crop-reset" => {
                self.editor.aspect = Aspect::Free;
                self.change(|e| e.crop = Rect::FULL);
            }
            "color" => {
                let Some(c) = n.filter(|&c| c < COLORS.len()) else {
                    return;
                };
                self.editor.color = c;
                if let Some(i) = self.editor.selected.or(self.editor.editing) {
                    self.change(|e| {
                        if let Some(o) = e.overlays.get_mut(i).filter(|o| !o.emoji) {
                            o.color = COLORS[c];
                        }
                    });
                }
            }
            "width" => {
                if let Some(i) = n.filter(|&i| i < WIDTHS.len()) {
                    self.editor.width = i;
                }
            }
            "pill" => {
                let target = self.editor.selected.or(self.editor.editing);
                let current = target
                    .and_then(|i| self.edits()?.overlays.get(i))
                    .filter(|o| !o.emoji)
                    .map(|o| o.pill);
                let pill = !current.unwrap_or(self.editor.pill);
                self.editor.pill = pill;
                if let Some(i) = target {
                    self.change(|e| {
                        if let Some(o) = e.overlays.get_mut(i).filter(|o| !o.emoji) {
                            o.pill = pill;
                        }
                    });
                }
            }
            "select" => {
                if let Some(i) = n.filter(|&i| i < self.files().len()) {
                    return self.editor_show(app, i);
                }
            }
            "remove" => {
                let Some(i) = n.filter(|&i| i < self.files().len()) else {
                    return;
                };
                self.finish_text(app);
                self.keep_caption(app);
                if let Some(v) = self.staged.get_mut(&self.current) {
                    v.remove(i);
                }
                self.save_attachments(self.current);
                self.editor.base_for = None;
                let left = self.files().len();
                if left == 0 || !self.files().iter().any(|s| s.work.is_some()) {
                    // Only documents left: they wait in the composer tray.
                    self.hide_editor(app);
                    self.render(app);
                    app.invoke_type_here();
                    return;
                }
                let next = if self.editor.index > i {
                    self.editor.index - 1
                } else {
                    self.editor.index.min(left - 1)
                };
                self.editor.index = usize::MAX;
                return self.editor_show(app, next);
            }
            "add" => {
                let Some(paths) = rfd::FileDialog::new()
                    .add_filter("Photos and files", &["*"])
                    .add_filter("Photos", &["jpg", "jpeg", "png", "webp"])
                    .pick_files()
                else {
                    return;
                };
                for path in paths {
                    self.attach_path(app, &path);
                }
            }
            "send" => return self.editor_send(app),
            "delete" => {
                if let Some(i) = self.editor.selected.take() {
                    self.change(|e| {
                        if i < e.overlays.len() {
                            e.overlays.remove(i);
                        }
                    });
                }
            }
            "text-done" => self.finish_text(app),
            "picker" => {
                self.finish_text(app);
                self.editor.picker = if self.editor.picker == "caption" {
                    ""
                } else {
                    self.emoji.open(&app.global());
                    "caption"
                };
            }
            "picker-close" => {
                self.editor.picker = "";
                self.editor.focus += 1;
            }
            _ => return,
        }
        self.editor_render(app);
        app.global::<EditorView>()
            .set_focus_request(self.editor.focus);
    }

    fn add_text(&mut self, app: &App, at: [f32; 2]) {
        let o = Overlay {
            text: String::new(),
            emoji: false,
            x: at[0],
            y: at[1],
            size: Overlay::TEXT_SIZE,
            color: COLORS[self.editor.color],
            pill: self.editor.pill,
        };
        self.begin();
        let mut index = 0;
        self.live(|e| {
            e.overlays.push(o);
            index = e.overlays.len() - 1;
        });
        self.editor.editing = Some(index);
        self.editor.selected = Some(index);
        self.editor_render(app);
    }

    /// Typed text goes into the overlay as it changes.
    pub fn editor_text(&mut self, app: &App, text: &str) {
        let Some(i) = self.editor.editing else {
            return;
        };
        let text = text.replace(['\n', '\r'], " ");
        self.live(|e| {
            if let Some(o) = e.overlays.get_mut(i) {
                o.text = text;
            }
        });
        let overlays = self.edits().map(|e| e.overlays.clone()).unwrap_or_default();
        self.sync_overlays(app, &overlays);
    }

    /// Stop typing into an overlay. Empty text goes away.
    fn finish_text(&mut self, app: &App) {
        let Some(i) = self.editor.editing.take() else {
            return;
        };
        let empty = self
            .edits()
            .and_then(|e| e.overlays.get(i))
            .is_none_or(|o| o.text.trim().is_empty());
        if empty {
            self.live(|e| {
                if i < e.overlays.len() {
                    e.overlays.remove(i);
                }
            });
            self.editor.selected = None;
        }
        self.settle();
        if self.editor.tool == Tool::Text {
            self.editor.tool = Tool::None;
        }
        self.editor.focus += 1;
        app.global::<EditorView>()
            .set_focus_request(self.editor.focus);
    }

    /// Pointer input on the canvas, for the current tool.
    pub fn editor_pointer(&mut self, app: &App, kind: &str, p: [f32; 2], tol: [f32; 2]) {
        if !self.editor.open
            || self
                .files()
                .get(self.editor.index)
                .is_none_or(|s| s.work.is_none())
        {
            return;
        }
        let (w, h) = self.work_size();
        let ratio = self.editor.aspect.ratio(w, h);
        match kind {
            "down" => {
                if self.editor.editing.is_some() {
                    self.finish_text(app);
                    return self.editor_render(app);
                }
                self.editor.selected = None;
                match self.editor.tool {
                    Tool::Crop => {
                        let crop = self.edits().map(|e| e.crop).unwrap_or_default();
                        if let Some(handle) = edit::hit_crop(crop, p, tol, ratio.is_some()) {
                            self.begin();
                            self.editor.gesture = Some(Gesture::Crop {
                                handle,
                                from: p,
                                start: crop,
                            });
                        }
                    }
                    Tool::Draw => {
                        self.begin();
                        self.editor.gesture = Some(Gesture::Stroke(vec![p]));
                    }
                    Tool::Pixelate => {
                        self.begin();
                        self.editor.gesture = Some(Gesture::Region(p, p));
                    }
                    Tool::Text => {
                        let crop = self.edits().map(|e| e.crop).unwrap_or_default();
                        let inside = p[0] >= crop.x
                            && p[0] <= crop.right()
                            && p[1] >= crop.y
                            && p[1] <= crop.bottom();
                        if inside {
                            return self.add_text(app, p);
                        }
                    }
                    Tool::None => {}
                }
            }
            "move" => match &mut self.editor.gesture {
                Some(Gesture::Stroke(points)) => {
                    // Skip points closer than about a screen pixel.
                    let last = *points.last().expect("a stroke starts with a point");
                    let step = (tol[0] / 14.0).min(tol[1] / 14.0) * w.max(h);
                    if dist(last, p, w, h) >= step.max(0.5) {
                        points.push([p[0].clamp(-0.05, 1.05), p[1].clamp(-0.05, 1.05)]);
                    }
                }
                Some(Gesture::Region(_, b)) => *b = p,
                Some(Gesture::Crop {
                    handle,
                    from,
                    start,
                }) => {
                    let crop = edit::drag_crop(*start, *handle, *from, p, ratio, w, h);
                    self.live(|e| e.crop = crop);
                }
                _ => return,
            },
            "up" => match self.editor.gesture.take() {
                Some(Gesture::Stroke(points)) => {
                    let (width, color) = (WIDTHS[self.editor.width], COLORS[self.editor.color]);
                    self.live(|e| {
                        e.paint.push(Paint::Stroke {
                            points,
                            width,
                            color,
                        })
                    });
                    self.settle();
                }
                Some(Gesture::Region(a, b)) => {
                    let r = Rect::between(a, b);
                    // Ignore clicks: a region needs a few pixels each way.
                    if r.w * w >= 6.0 && r.h * h >= 6.0 {
                        self.live(|e| e.paint.push(Paint::Pixelate(r)));
                    }
                    self.settle();
                }
                Some(Gesture::Crop { .. }) => self.settle(),
                _ => {}
            },
            _ => return,
        }
        self.editor_render(app);
    }

    /// Pointer input on a text or emoji overlay.
    pub fn editor_overlay(&mut self, app: &App, i: usize, kind: &str, p: [f32; 2]) {
        let Some(o) = self.edits().and_then(|e| e.overlays.get(i)).cloned() else {
            return;
        };
        let (w, h) = self.work_size();
        match kind {
            "down" => {
                if self.editor.editing.is_some_and(|e| e != i) {
                    self.finish_text(app);
                }
                self.editor.selected = Some(i);
                self.begin();
                self.editor.gesture = Some(Gesture::Move {
                    i,
                    from: p,
                    start: [o.x, o.y],
                });
            }
            "resize" => {
                self.editor.selected = Some(i);
                self.begin();
                let from = dist([o.x, o.y], p, w, h).max(1.0);
                self.editor.gesture = Some(Gesture::Resize {
                    i,
                    from,
                    start: o.size,
                });
            }
            "move" => match self.editor.gesture.clone() {
                Some(Gesture::Move { i, from, start }) => {
                    let x = (start[0] + p[0] - from[0]).clamp(0.0, 1.0);
                    let y = (start[1] + p[1] - from[1]).clamp(0.0, 1.0);
                    self.live(|e| {
                        if let Some(o) = e.overlays.get_mut(i) {
                            (o.x, o.y) = (x, y);
                        }
                    });
                }
                Some(Gesture::Resize { i, from, start }) => {
                    let now = dist([o.x, o.y], p, w, h);
                    let size = (start * now / from).clamp(Overlay::MIN_SIZE, Overlay::MAX_SIZE);
                    self.live(|e| {
                        if let Some(o) = e.overlays.get_mut(i) {
                            o.size = size;
                        }
                    });
                }
                _ => return,
            },
            "up" => {
                self.editor.gesture = None;
                self.settle();
            }
            "edit" if !o.emoji => {
                self.editor.selected = Some(i);
                self.editor.editing = Some(i);
                self.begin();
            }
            "grow" | "shrink" => {
                let f = if kind == "grow" { 1.1 } else { 1.0 / 1.1 };
                self.editor.selected = Some(i);
                self.change(|e| {
                    if let Some(o) = e.overlays.get_mut(i) {
                        o.size = (o.size * f).clamp(Overlay::MIN_SIZE, Overlay::MAX_SIZE);
                    }
                });
            }
            _ => return,
        }
        self.editor_render(app);
    }

    /// An emoji from the editor's picker: a sticker on the photo, or text in
    /// the caption.
    pub fn editor_pick(&mut self, app: &App, emoji: &str) {
        self.emoji.used(emoji);
        if self.backend.is_some() {
            let saved = self.emoji.saved();
            self.ask(
                app,
                Request::SaveState {
                    key: "emoji.recent".into(),
                    value: Some(saved),
                },
            );
        }
        let view = app.global::<EditorView>();
        if self.editor.picker == "caption" {
            view.set_caption(format!("{}{emoji}", view.get_caption()).into());
        } else {
            let crop = self.edits().map(|e| e.crop).unwrap_or_default();
            // New stickers step away from each other, so they don't stack.
            let count = self.edits().map_or(0, |e| e.overlays.len()) as f32;
            let shift = (count % 5.0) * 0.04;
            let o = Overlay {
                text: emoji.into(),
                emoji: true,
                x: crop.x + crop.w * (0.5 + shift).min(0.9),
                y: crop.y + crop.h * (0.5 + shift).min(0.9),
                size: Overlay::EMOJI_SIZE,
                color: [255, 255, 255, 255],
                pill: false,
            };
            let mut index = 0;
            self.change(|e| {
                e.overlays.push(o);
                index = e.overlays.len() - 1;
            });
            self.editor.selected = Some(index);
        }
        self.editor.picker = "";
        self.editor.focus += 1;
        self.editor_render(app);
        view.set_focus_request(self.editor.focus);
    }

    /// Keys while the editor has focus.
    pub fn editor_key(&mut self, app: &App, text: &str, ctrl: bool, shift: bool, alt: bool) {
        use slint::platform::Key;
        let key = |k: Key| text == SharedString::from(k).as_str();
        let lower = text.to_lowercase();
        let (w, h) = self.work_size();
        if ctrl && !alt {
            match lower.as_str() {
                "z" if shift => self.editor_act(app, "redo"),
                "z" => self.editor_act(app, "undo"),
                "y" => self.editor_act(app, "redo"),
                _ if key(Key::Return) => self.editor_act(app, "send"),
                _ => {}
            }
            return;
        }
        if alt {
            return;
        }
        let step = if shift { NUDGE_FAR } else { NUDGE };
        let arrow = if key(Key::LeftArrow) {
            Some([-step, 0.0])
        } else if key(Key::RightArrow) {
            Some([step, 0.0])
        } else if key(Key::UpArrow) {
            Some([0.0, -step])
        } else if key(Key::DownArrow) {
            Some([0.0, step])
        } else {
            None
        };
        if let Some(d) = arrow {
            if let Some(i) = self.editor.selected {
                self.change(|e| {
                    if let Some(o) = e.overlays.get_mut(i) {
                        o.x = (o.x + d[0]).clamp(0.0, 1.0);
                        o.y = (o.y + d[1]).clamp(0.0, 1.0);
                    }
                });
            } else if self.editor.tool == Tool::Crop {
                self.change(|e| {
                    let c = e.crop;
                    e.crop.x = (c.x + d[0]).clamp(0.0, 1.0 - c.w);
                    e.crop.y = (c.y + d[1]).clamp(0.0, 1.0 - c.h);
                });
            } else {
                let files = self.files().len();
                let next = if d[0] < 0.0 || d[1] < 0.0 {
                    self.editor.index.saturating_sub(1)
                } else {
                    (self.editor.index + 1).min(files.saturating_sub(1))
                };
                if next != self.editor.index {
                    return self.editor_show(app, next);
                }
                return;
            }
            return self.editor_render(app);
        }
        if key(Key::PageUp) || key(Key::PageDown) {
            let files = self.files().len();
            let next = if key(Key::PageUp) {
                self.editor.index.saturating_sub(1)
            } else {
                (self.editor.index + 1).min(files.saturating_sub(1))
            };
            return self.editor_show(app, next);
        }
        if key(Key::Delete) || key(Key::Backspace) {
            return self.editor_act(app, "delete");
        }
        if key(Key::Return) {
            if self.editor.tool == Tool::Crop {
                return self.editor_act(app, "tool:crop");
            }
            if let Some(i) = self.editor.selected
                && self
                    .edits()
                    .and_then(|e| e.overlays.get(i))
                    .is_some_and(|o| !o.emoji)
            {
                return self.editor_overlay(app, i, "edit", [0.0, 0.0]);
            }
            return self.editor_act(app, "send");
        }
        if key(Key::Tab) || key(Key::Backtab) {
            // Tab walks through the overlays.
            let count = self.edits().map_or(0, |e| e.overlays.len());
            if count > 0 {
                let back = shift || key(Key::Backtab);
                self.editor.selected = Some(match self.editor.selected {
                    None if back => count - 1,
                    None => 0,
                    Some(i) if back => (i + count - 1) % count,
                    Some(i) => (i + 1) % count,
                });
                self.editor_render(app);
            }
            return;
        }
        if let Some(i) = self.editor.selected
            && (text == "+" || text == "=" || text == "-")
        {
            let kind = if text == "-" { "shrink" } else { "grow" };
            return self.editor_overlay(app, i, kind, [0.0, 0.0]);
        }
        let digit = text.parse::<usize>().ok().filter(|d| (1..=9).contains(d));
        match (lower.as_str(), digit) {
            (_, Some(d)) if self.editor.tool == Tool::Crop => {
                if let Some(a) = Aspect::ALL.get(d - 1) {
                    self.editor_act(app, &format!("aspect:{}", a.key()));
                }
            }
            (_, Some(d)) if matches!(self.editor.tool, Tool::Draw | Tool::Text) => {
                if d <= COLORS.len() {
                    self.editor_act(app, &format!("color:{}", d - 1));
                }
            }
            ("[", _) => {
                let i = self.editor.width.saturating_sub(1);
                self.editor_act(app, &format!("width:{i}"));
            }
            ("]", _) => {
                let i = (self.editor.width + 1).min(WIDTHS.len() - 1);
                self.editor_act(app, &format!("width:{i}"));
            }
            ("c", _) => self.editor_act(app, "tool:crop"),
            ("d", _) => self.editor_act(app, "tool:draw"),
            ("t", _) => self.editor_act(app, "tool:text"),
            ("e", _) => self.editor_act(app, "tool:emoji"),
            ("p", _) => self.editor_act(app, "tool:pixelate"),
            ("r", _) => self.editor_act(app, "rotate"),
            ("f", _) => self.editor_act(app, "flip"),
            ("h", _) => self.editor_act(app, "hd"),
            ("b", _) if self.editor.tool == Tool::Text || self.editor.selected.is_some() => {
                self.editor_act(app, "pill")
            }
            _ => {}
        }
        let _ = (w, h);
    }

    /// Paste an image into the editor from the caption field.
    pub fn editor_paste(&mut self, app: &App) -> bool {
        self.paste_image(app)
    }

    /// Send every file in the editor, each with its own caption.
    fn editor_send(&mut self, app: &App) {
        self.finish_text(app);
        self.keep_caption(app);
        if self.editor.sticker {
            let file = self
                .staged
                .get_mut(&self.current)
                .and_then(|v| (!v.is_empty()).then(|| v.remove(0)));
            self.editor.open = false;
            let avatar = self.editor.avatar;
            self.end_sticker();
            app.set_modal("".into());
            if let Some(file) = file {
                if avatar {
                    self.save_avatar(app, file);
                } else {
                    self.save_edited_sticker(app, file);
                }
            }
            self.render(app);
            if avatar {
                return self.back_to_account(app);
            }
            app.invoke_type_here();
            return;
        }
        if self.live_blocked(app) {
            return;
        }
        let taken = self.staged.remove(&self.current);
        self.save_attachments(self.current);
        let Some(items) = taken.filter(|s| !s.is_empty()) else {
            return;
        };
        self.editor.open = false;
        app.set_modal("".into());
        let quote = {
            let c = self.chat();
            c.reply
                .and_then(|id| c.get(id))
                .and_then(|m| m.remote_id.clone())
        };
        let captions: Vec<String> = items.iter().map(|s| s.caption.trim().to_string()).collect();
        self.send_staged(app, items, captions, quote);
        {
            let mut c = self.chat();
            c.reply = None;
            c.draft.clear();
        }
        self.save_draft(self.current);
        app.set_draft("".into());
        self.render(app);
        app.invoke_type_here();
    }

    /// Prepare staged files off the UI thread, in order, and send each one.
    /// Photos are rendered with their edits, sized for the quality and
    /// stripped of EXIF. The quote goes with the first file.
    pub(super) fn send_staged(
        &mut self,
        app: &App,
        items: Vec<Staged>,
        captions: Vec<String>,
        quote: Option<String>,
    ) {
        let jid = self.chats[self.current].borrow().jid.clone();
        let hd = self.editor.hd;
        let photos = items
            .iter()
            .filter(|s| s.media.kind == MediaKind::Photo)
            .count();
        let jobs: Vec<_> = items
            .into_iter()
            .zip(captions)
            .enumerate()
            .map(|(i, (item, caption))| (item, caption, if i == 0 { quote.clone() } else { None }))
            .collect();
        let run = move |(item, caption, quote): (Staged, String, Option<String>)| {
            attach::prepare(item, hd).map(|(media, payload)| match payload {
                attach::Payload::Bytes(bytes) => Request::SendMedia {
                    chat: jid.clone(),
                    media,
                    bytes,
                    caption,
                    quote,
                },
                attach::Payload::File(path) => Request::SendFile {
                    chat: jid.clone(),
                    media,
                    path,
                    caption,
                    quote,
                },
            })
        };
        if self.media.inline.get() {
            for job in jobs {
                let result = run(job);
                self.prepared(app, result);
            }
            return;
        }
        if photos > 1 {
            self.notify(app, &format!("Preparing {photos} photos"));
        }
        std::thread::spawn(move || {
            for job in jobs {
                let result = run(job);
                let _ = slint::invoke_from_event_loop(move || {
                    PREPARED.with(|f| {
                        if let Some(f) = &*f.borrow() {
                            f(result);
                        }
                    });
                });
            }
        });
    }

    /// A prepared file: send it, or say why it could not go.
    pub fn prepared(&mut self, app: &App, result: Result<Request, String>) {
        match result {
            Ok(request) => self.ask(app, request),
            Err(e) => self.notify(app, &format!("{e}. It was not sent")),
        }
    }
}
