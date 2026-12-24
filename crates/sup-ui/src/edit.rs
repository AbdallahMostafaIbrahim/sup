//! The photo editor's model and renderer. Edits live in normalized
//! coordinates of the turned image, so the preview and the sent photo come
//! from the same code at different sizes.
//!
//! Order of work: turn and flip, crop, scale to the size limit, paint
//! (pen strokes and pixelated regions), then text and emoji overlays.

use image::{DynamicImage, RgbaImage, imageops};
use std::{
    borrow::Cow,
    io::Cursor,
    sync::{Mutex, OnceLock},
};
use swash::zeno::{self, PathBuilder};

/// Standard quality: the long edge WhatsApp sends by default.
pub const STANDARD_EDGE: u32 = 1600;
/// HD quality keeps up to this long edge.
pub const HD_EDGE: u32 = 4096;
/// The editor's working copy of a photo.
pub const WORK_EDGE: u32 = 1440;
/// The pill behind text, in units of the font size. `editor.slint` uses
/// the same numbers.
pub const PILL_X: f32 = 0.36;
pub const PILL_Y: f32 = 0.14;
pub const PILL_RADIUS: f32 = 0.32;
/// The smallest crop side, as a share of the long edge.
pub const MIN_CROP: f32 = 0.06;
/// Pixelated blocks per long edge.
const BLOCKS: f32 = 56.0;
const JPEG_STANDARD: u8 = 82;
const JPEG_HD: u8 = 92;

/// A rectangle in normalized coordinates of the turned image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Default for Rect {
    fn default() -> Self {
        Self::FULL
    }
}

impl Rect {
    pub const FULL: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };

    /// The rectangle between two corners, in any order.
    pub fn between(a: [f32; 2], b: [f32; 2]) -> Rect {
        let (x0, x1) = (a[0].min(b[0]).max(0.0), a[0].max(b[0]).min(1.0));
        let (y0, y1) = (a[1].min(b[1]).max(0.0), a[1].max(b[1]).min(1.0));
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Turned 90° counter-clockwise with the image.
    fn turned(self) -> Rect {
        Rect {
            x: self.y,
            y: 1.0 - self.right(),
            w: self.h,
            h: self.w,
        }
    }

    /// Mirrored left to right with the image.
    fn flipped(self) -> Rect {
        Rect {
            x: 1.0 - self.right(),
            ..self
        }
    }
}

fn turn_point(p: [f32; 2]) -> [f32; 2] {
    [p[1], 1.0 - p[0]]
}

fn flip_point(p: [f32; 2]) -> [f32; 2] {
    [1.0 - p[0], p[1]]
}

/// Crop shapes. Landscape shapes turn portrait on a portrait photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Aspect {
    #[default]
    Free,
    Original,
    Square,
    FourThree,
    SixteenNine,
}

impl Aspect {
    pub const ALL: [Aspect; 5] = [
        Aspect::Free,
        Aspect::Original,
        Aspect::Square,
        Aspect::FourThree,
        Aspect::SixteenNine,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Aspect::Free => "free",
            Aspect::Original => "original",
            Aspect::Square => "square",
            Aspect::FourThree => "4:3",
            Aspect::SixteenNine => "16:9",
        }
    }

    pub fn from_key(key: &str) -> Option<Aspect> {
        Self::ALL.into_iter().find(|a| a.key() == key)
    }

    /// Width over height in pixels for a photo of `w` by `h`.
    pub fn ratio(self, w: f32, h: f32) -> Option<f32> {
        let portrait = h > w;
        let landscape = |r: f32| if portrait { 1.0 / r } else { r };
        match self {
            Aspect::Free => None,
            Aspect::Original => Some(w / h),
            Aspect::Square => Some(1.0),
            Aspect::FourThree => Some(landscape(4.0 / 3.0)),
            Aspect::SixteenNine => Some(landscape(16.0 / 9.0)),
        }
    }
}

/// Paint on the photo, applied in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    /// A pen stroke. `width` is a share of the long edge.
    Stroke {
        points: Vec<[f32; 2]>,
        width: f32,
        color: [u8; 4],
    },
    /// A region drawn as large blocks, to hide what is in it.
    Pixelate(Rect),
}

/// Text or an emoji over the photo. `x` and `y` are its center and `size`
/// is the font size as a share of the long edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Overlay {
    pub text: String,
    pub emoji: bool,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub color: [u8; 4],
    pub pill: bool,
}

impl Overlay {
    pub const TEXT_SIZE: f32 = 0.07;
    pub const EMOJI_SIZE: f32 = 0.16;
    pub const MIN_SIZE: f32 = 0.02;
    pub const MAX_SIZE: f32 = 0.6;

    /// The color the glyphs are drawn in. On a pill, black or white,
    /// whichever reads better on the pill's color.
    pub fn ink(&self) -> [u8; 4] {
        if !self.pill {
            return self.color;
        }
        let [r, g, b, _] = self.color.map(f32::from);
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if luma > 150.0 {
            [17, 17, 17, 255]
        } else {
            [255, 255, 255, 255]
        }
    }

    pub fn fill(&self) -> Option<[u8; 4]> {
        self.pill.then_some(self.color)
    }
}

/// Everything done to one photo.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Edits {
    /// Quarter turns counter-clockwise, applied after `flip`.
    pub turns: u8,
    /// Mirrored left to right before turning.
    pub flip: bool,
    pub crop: Rect,
    pub paint: Vec<Paint>,
    pub overlays: Vec<Overlay>,
}

impl Edits {
    pub fn is_empty(&self) -> bool {
        *self == Edits::default()
    }

    /// The size of a `w` by `h` photo after turning.
    pub fn size(&self, w: u32, h: u32) -> (u32, u32) {
        if self.turns % 2 == 1 { (h, w) } else { (w, h) }
    }

    /// Turn 90° counter-clockwise. Crop, paint and overlay positions turn
    /// with the photo; text stays upright.
    pub fn rotate(&mut self) {
        self.turns = (self.turns + 1) % 4;
        self.map(turn_point, Rect::turned);
    }

    /// Mirror left to right. Text stays readable.
    pub fn mirror(&mut self) {
        // flip ∘ turn^t = turn^-t ∘ flip, so the turns reverse.
        self.turns = (4 - self.turns) % 4;
        self.flip = !self.flip;
        self.map(flip_point, Rect::flipped);
    }

    fn map(&mut self, point: fn([f32; 2]) -> [f32; 2], rect: fn(Rect) -> Rect) {
        self.crop = rect(self.crop);
        for p in &mut self.paint {
            match p {
                Paint::Stroke { points, .. } => points.iter_mut().for_each(|q| *q = point(*q)),
                Paint::Pixelate(r) => *r = rect(*r),
            }
        }
        for o in &mut self.overlays {
            [o.x, o.y] = point([o.x, o.y]);
        }
    }

    /// The largest crop of this shape, centered. `w` and `h` are the turned
    /// photo's size.
    pub fn set_aspect(&mut self, aspect: Aspect, w: f32, h: f32) {
        self.crop = match aspect.ratio(w, h) {
            None => Rect::FULL,
            Some(r) => centered(r, w, h),
        };
    }
}

fn centered(ratio: f32, w: f32, h: f32) -> Rect {
    // Normalized width over height for the pixel ratio.
    let n = ratio * h / w;
    let (cw, ch) = if n >= 1.0 { (1.0, 1.0 / n) } else { (n, 1.0) };
    Rect {
        x: (1.0 - cw) / 2.0,
        y: (1.0 - ch) / 2.0,
        w: cw,
        h: ch,
    }
}

/// Parts of the crop frame a drag can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
    Top,
    Right,
    Bottom,
    Left,
    Move,
}

impl Handle {
    fn corner(self) -> bool {
        matches!(
            self,
            Handle::TopLeft | Handle::TopRight | Handle::BottomRight | Handle::BottomLeft
        )
    }

    /// Which edges move: left, top, right, bottom.
    fn edges(self) -> [bool; 4] {
        match self {
            Handle::TopLeft => [true, true, false, false],
            Handle::TopRight => [false, true, true, false],
            Handle::BottomRight => [false, false, true, true],
            Handle::BottomLeft => [true, false, false, true],
            Handle::Top => [false, true, false, false],
            Handle::Right => [false, false, true, false],
            Handle::Bottom => [false, false, false, true],
            Handle::Left => [true, false, false, false],
            Handle::Move => [false; 4],
        }
    }
}

/// The crop handle under a point. `tol` is the grab distance in
/// normalized units on each axis. A locked shape has no edge handles.
pub fn hit_crop(crop: Rect, p: [f32; 2], tol: [f32; 2], locked: bool) -> Option<Handle> {
    let near = |a: f32, b: f32, t: f32| (a - b).abs() <= t;
    let (l, t, r, b) = (crop.x, crop.y, crop.right(), crop.bottom());
    let corners = [
        (Handle::TopLeft, l, t),
        (Handle::TopRight, r, t),
        (Handle::BottomRight, r, b),
        (Handle::BottomLeft, l, b),
    ];
    for (h, x, y) in corners {
        if near(p[0], x, tol[0] * 1.6) && near(p[1], y, tol[1] * 1.6) {
            return Some(h);
        }
    }
    let inside_x = p[0] > l && p[0] < r;
    let inside_y = p[1] > t && p[1] < b;
    if !locked {
        if inside_x && near(p[1], t, tol[1]) {
            return Some(Handle::Top);
        }
        if inside_x && near(p[1], b, tol[1]) {
            return Some(Handle::Bottom);
        }
        if inside_y && near(p[0], l, tol[0]) {
            return Some(Handle::Left);
        }
        if inside_y && near(p[0], r, tol[0]) {
            return Some(Handle::Right);
        }
    }
    (inside_x && inside_y).then_some(Handle::Move)
}

/// The crop after dragging `handle` from `from` to `to`, starting at
/// `start`. `ratio` locks the shape in pixels; `w` and `h` are the turned
/// photo's size.
pub fn drag_crop(
    start: Rect,
    handle: Handle,
    from: [f32; 2],
    to: [f32; 2],
    ratio: Option<f32>,
    w: f32,
    h: f32,
) -> Rect {
    let du = to[0] - from[0];
    let dv = to[1] - from[1];
    let long = w.max(h);
    let min_w = (MIN_CROP * long / w).min(1.0);
    let min_h = (MIN_CROP * long / h).min(1.0);
    if handle == Handle::Move {
        return Rect {
            x: (start.x + du).clamp(0.0, 1.0 - start.w),
            y: (start.y + dv).clamp(0.0, 1.0 - start.h),
            ..start
        };
    }
    match ratio {
        Some(r) if handle.corner() => {
            let [left, top, ..] = handle.edges();
            // The opposite corner stays put.
            let ax = if left { start.right() } else { start.x };
            let ay = if top { start.bottom() } else { start.y };
            let dir_x = if left { -1.0 } else { 1.0 };
            let dir_y = if top { -1.0 } else { 1.0 };
            let cx = if left { start.x } else { start.right() } + du;
            let cy = if top { start.y } else { start.bottom() } + dv;
            // Pixel sizes the pointer asks for, kept on the anchor's side.
            let want_w = ((cx - ax) * dir_x).max(0.0) * w;
            let want_h = ((cy - ay) * dir_y).max(0.0) * h;
            let mut pw = want_w.max(want_h * r);
            let min_px = (min_w * w).max(min_h * h * r);
            pw = pw.max(min_px);
            let avail_w = if left { ax } else { 1.0 - ax } * w;
            let avail_h = if top { ay } else { 1.0 - ay } * h;
            pw = pw.min(avail_w).min(avail_h * r);
            let (nw, nh) = (pw / w, pw / r / h);
            Rect {
                x: if left { ax - nw } else { ax },
                y: if top { ay - nh } else { ay },
                w: nw,
                h: nh,
            }
        }
        // A locked shape ignores edge handles.
        Some(_) => start,
        None => {
            let [l, t, r, b] = handle.edges();
            let mut x0 = start.x;
            let mut y0 = start.y;
            let mut x1 = start.right();
            let mut y1 = start.bottom();
            if l {
                x0 = (x0 + du).clamp(0.0, x1 - min_w);
            }
            if r {
                x1 = (x1 + du).clamp(x0 + min_w, 1.0);
            }
            if t {
                y0 = (y0 + dv).clamp(0.0, y1 - min_h);
            }
            if b {
                y1 = (y1 + dv).clamp(y0 + min_h, 1.0);
            }
            Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            }
        }
    }
}

/// One photo's edits with undo and redo.
#[derive(Clone, Debug, Default)]
pub struct Session {
    pub edits: Edits,
    undo: Vec<Edits>,
    redo: Vec<Edits>,
}

const UNDO_LIMIT: usize = 100;

impl Session {
    /// Record `before` as an undo step if the edits changed since.
    pub fn commit(&mut self, before: Edits) {
        if before == self.edits {
            return;
        }
        self.undo.push(before);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Change the edits as one undo step.
    pub fn change(&mut self, f: impl FnOnce(&mut Edits)) {
        let before = self.edits.clone();
        f(&mut self.edits);
        self.commit(before);
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.edits, prev));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.edits, next));
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

// --- Decoding -------------------------------------------------------------

/// Decode a photo and stand it upright with its EXIF orientation. The
/// decoded pixels carry no metadata, so re-encoding them strips EXIF,
/// including GPS.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    use image::ImageDecoder;
    let fail = |_| "The photo could not be read".to_string();
    let mut decoder = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "The photo could not be read".to_string())?
        .into_decoder()
        .map_err(fail)?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(fail)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// The editor's working copy: upright and at most [`WORK_EDGE`] long.
pub fn working_copy(image: &DynamicImage) -> RgbaImage {
    if image.width().max(image.height()) > WORK_EDGE {
        image.thumbnail(WORK_EDGE, WORK_EDGE).to_rgba8()
    } else {
        image.to_rgba8()
    }
}

// --- Rendering ------------------------------------------------------------

/// What to render.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    /// The longest output edge.
    pub limit: u32,
    /// Apply the crop. The editor shows the whole photo while cropping.
    pub crop: bool,
    /// Draw text and emoji. The editor draws them live instead.
    pub overlays: bool,
}

/// This account's photo: `edits` applied to an image file, as a JPEG.
/// Without edits, the middle square.
pub fn avatar(bytes: &[u8], edits: Option<&Edits>) -> Result<Vec<u8>, String> {
    let image = decode(bytes)?.into_rgba8();
    let mut middle = Edits::default();
    middle.set_aspect(Aspect::Square, image.width() as f32, image.height() as f32);
    let target = Target {
        limit: crate::inbox::PHOTO_EDGE,
        crop: true,
        overlays: true,
    };
    let out = render(&image, edits.unwrap_or(&middle), target);
    let rgb = DynamicImage::ImageRgba8(out).to_rgb8();
    let mut jpeg = Cursor::new(vec![]);
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90);
    rgb.write_with_encoder(encoder)
        .map_err(|_| "The photo could not be prepared".to_string())?;
    Ok(jpeg.into_inner())
}

/// Turn and flip pixels as the edits say.
pub fn orient(image: &RgbaImage, turns: u8, flip: bool) -> RgbaImage {
    let flipped;
    let source = if flip {
        flipped = imageops::flip_horizontal(image);
        &flipped
    } else {
        image
    };
    match turns % 4 {
        1 => imageops::rotate270(source),
        2 => imageops::rotate180(source),
        3 => imageops::rotate90(source),
        _ => source.clone(),
    }
}

/// The crop in pixels: x, y, width and height, at least one pixel.
pub fn pixel_rect(r: Rect, w: u32, h: u32) -> (u32, u32, u32, u32) {
    let x0 = (r.x * w as f32).round().clamp(0.0, w as f32 - 1.0) as u32;
    let y0 = (r.y * h as f32).round().clamp(0.0, h as f32 - 1.0) as u32;
    let x1 = (r.right() * w as f32)
        .round()
        .clamp(x0 as f32 + 1.0, w as f32) as u32;
    let y1 = (r.bottom() * h as f32)
        .round()
        .clamp(y0 as f32 + 1.0, h as f32) as u32;
    (x0, y0, x1 - x0, y1 - y0)
}

/// The size of the output for a crop of `cw` by `ch` pixels.
pub fn fit_limit(cw: u32, ch: u32, limit: u32) -> (u32, u32) {
    let long = cw.max(ch);
    if long <= limit {
        return (cw, ch);
    }
    let s = limit as f32 / long as f32;
    let scale = |v: u32| ((v as f32 * s).round() as u32).clamp(1, limit);
    (scale(cw), scale(ch))
}

/// Maps normalized coordinates of the turned photo to output pixels.
#[derive(Clone, Copy, Debug)]
struct Map {
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    sx: f32,
    sy: f32,
    /// The turned photo's long edge in output pixels.
    long: f32,
}

impl Map {
    fn point(&self, p: [f32; 2]) -> (f32, f32) {
        (
            (p[0] * self.w - self.ox) * self.sx,
            (p[1] * self.h - self.oy) * self.sy,
        )
    }
}

pub fn render(work: &RgbaImage, edits: &Edits, target: Target) -> RgbaImage {
    let turned = orient(work, edits.turns, edits.flip);
    let (w, h) = turned.dimensions();
    let (cx, cy, cw, ch) = if target.crop {
        pixel_rect(edits.crop, w, h)
    } else {
        (0, 0, w, h)
    };
    let mut out = if (cx, cy, cw, ch) == (0, 0, w, h) {
        turned
    } else {
        imageops::crop_imm(&turned, cx, cy, cw, ch).to_image()
    };
    let (ow, oh) = fit_limit(cw, ch, target.limit);
    if (ow, oh) != (cw, ch) {
        out = imageops::resize(&out, ow, oh, imageops::FilterType::CatmullRom);
    }
    let sx = ow as f32 / cw as f32;
    let sy = oh as f32 / ch as f32;
    let map = Map {
        ox: cx as f32,
        oy: cy as f32,
        w: w as f32,
        h: h as f32,
        sx,
        sy,
        long: w.max(h) as f32 * sx.min(sy),
    };
    for p in &edits.paint {
        match p {
            Paint::Stroke {
                points,
                width,
                color,
            } => stroke(&mut out, &map, points, width * map.long, *color),
            Paint::Pixelate(r) => pixelate(&mut out, &map, *r),
        }
    }
    if target.overlays {
        for o in &edits.overlays {
            draw_overlay(&mut out, &map, o);
        }
    }
    out
}

/// Source-over with straight alpha. `cover` scales the source alpha.
fn blend(dst: &mut image::Rgba<u8>, src: [u8; 4], cover: f32) {
    let a = src[3] as f32 / 255.0 * cover;
    if a <= 0.0 {
        return;
    }
    let da = dst[3] as f32 / 255.0;
    let out_a = a + da * (1.0 - a);
    for c in 0..3 {
        let v = (src[c] as f32 * a + dst[c] as f32 * da * (1.0 - a)) / out_a;
        dst[c] = v.round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_a * 255.0).round() as u8;
}

/// Blend a coverage mask placed at `left`, `top` in one color.
fn blend_mask(
    img: &mut RgbaImage,
    mask: &[u8],
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    color: [u8; 4],
) {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    for my in 0..height as i32 {
        let y = top + my;
        if y < 0 || y >= ih {
            continue;
        }
        for mx in 0..width as i32 {
            let x = left + mx;
            if x < 0 || x >= iw {
                continue;
            }
            let c = mask[(my * width as i32 + mx) as usize];
            if c > 0 {
                blend(
                    img.get_pixel_mut(x as u32, y as u32),
                    color,
                    c as f32 / 255.0,
                );
            }
        }
    }
}

fn fill_path(img: &mut RgbaImage, path: &[zeno::Command], style: zeno::Style, color: [u8; 4]) {
    let (mask, p) = zeno::Mask::new(path).style(style).render();
    blend_mask(img, &mask, p.left, p.top, p.width, p.height, color);
}

fn stroke(img: &mut RgbaImage, map: &Map, points: &[[f32; 2]], width: f32, color: [u8; 4]) {
    let Some(first) = points.first() else {
        return;
    };
    let mut path: Vec<zeno::Command> = vec![];
    let (x, y) = map.point(*first);
    if points.len() == 1 {
        // A tap leaves a dot.
        path.add_circle((x, y), width / 2.0);
        fill_path(img, &path, zeno::Fill::NonZero.into(), color);
        return;
    }
    path.move_to((x, y));
    for p in &points[1..] {
        path.line_to(map.point(*p));
    }
    let mut style = zeno::Stroke::new(width.max(0.5));
    style.cap(zeno::Cap::Round).join(zeno::Join::Round);
    fill_path(img, &path, style.into(), color);
}

/// Fill each block of the grid inside `r` with its average color. The grid
/// starts at the photo's corner, so cropping does not move it.
fn pixelate(img: &mut RgbaImage, map: &Map, r: Rect) {
    let block = (map.long / BLOCKS).round().max(4.0);
    let (x0, y0) = map.point([r.x, r.y]);
    let (x1, y1) = map.point([r.right(), r.bottom()]);
    let (gx, gy) = map.point([0.0, 0.0]);
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let x0 = x0.round().clamp(0.0, iw) as i64;
    let x1 = x1.round().clamp(0.0, iw) as i64;
    let y0 = y0.round().clamp(0.0, ih) as i64;
    let y1 = y1.round().clamp(0.0, ih) as i64;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let b = block as i64;
    let (gx, gy) = (gx.round() as i64, gy.round() as i64);
    let first = |v: i64, g: i64| g + (v - g).div_euclid(b) * b;
    let mut by = first(y0, gy);
    while by < y1 {
        let (ya, yb) = (by.max(y0), (by + b).min(y1));
        let mut bx = first(x0, gx);
        while bx < x1 {
            let (xa, xb) = (bx.max(x0), (bx + b).min(x1));
            let mut sum = [0u64; 4];
            for y in ya..yb {
                for x in xa..xb {
                    let p = img.get_pixel(x as u32, y as u32);
                    for c in 0..4 {
                        sum[c] += p[c] as u64;
                    }
                }
            }
            let n = ((xb - xa) * (yb - ya)).max(1) as u64;
            let avg = image::Rgba(sum.map(|s| (s / n) as u8));
            for y in ya..yb {
                for x in xa..xb {
                    img.put_pixel(x as u32, y as u32, avg);
                }
            }
            bx += b;
        }
        by += b;
    }
}

// --- Text -----------------------------------------------------------------

/// Fonts and shaping, shared by every render. Slint lays text out with the
/// same parley and swash code and the same system fonts, so the preview's
/// text matches the sent photo's.
struct Fonts {
    font: parley::FontContext,
    layout: parley::LayoutContext<()>,
    scale: swash::scale::ScaleContext,
    /// The default font's natural line height over its size, as Slint
    /// computes it.
    ratio: Option<Option<f32>>,
}

fn fonts() -> &'static Mutex<Fonts> {
    static FONTS: OnceLock<Mutex<Fonts>> = OnceLock::new();
    FONTS.get_or_init(|| {
        Mutex::new(Fonts {
            font: parley::FontContext::new(),
            layout: parley::LayoutContext::new(),
            scale: swash::scale::ScaleContext::new(),
            ratio: None,
        })
    })
}

const FAMILIES: [parley::style::FontFamilyName<'static>; 2] = [
    parley::style::FontFamilyName::Generic(parley::style::GenericFamily::SystemUi),
    parley::style::FontFamilyName::Generic(parley::style::GenericFamily::SansSerif),
];

impl Fonts {
    fn build(&mut self, text: &str, size: f32, ratio: Option<f32>) -> parley::Layout<()> {
        let mut b = self.layout.ranged_builder(&mut self.font, text, 1.0, false);
        b.push_default(parley::style::FontFamily::List(Cow::Borrowed(&FAMILIES)));
        b.push_default(parley::StyleProperty::FontSize(size));
        if let Some(r) = ratio {
            b.push_default(parley::StyleProperty::LineHeight(
                parley::style::LineHeight::FontSizeRelative(r),
            ));
        }
        let mut layout = b.build(text);
        layout.break_all_lines(None);
        layout.align(
            parley::Alignment::Center,
            parley::AlignmentOptions::default(),
        );
        layout
    }

    fn line_ratio(&mut self) -> Option<f32> {
        if let Some(r) = self.ratio {
            return r;
        }
        let probe = self.build("A", 16.0, None);
        let ratio = probe.lines().next().and_then(|line| {
            line.runs().next().and_then(|run| {
                let font = run.font();
                let font = swash::FontRef::from_index(font.data.data(), font.index as usize)?;
                let m = font.metrics(&[]);
                (m.units_per_em > 0)
                    .then(|| (m.ascent + m.descent + m.leading) / m.units_per_em as f32)
            })
        });
        self.ratio = Some(ratio);
        ratio
    }

    fn layout(&mut self, text: &str, size: f32) -> parley::Layout<()> {
        let ratio = self.line_ratio();
        self.build(text, size, ratio)
    }
}

/// The size of a text block in pixels at `size`.
#[cfg(test)]
pub fn measure(text: &str, size: f32) -> (f32, f32) {
    let mut f = fonts().lock().unwrap_or_else(|e| e.into_inner());
    let layout = f.layout(text, size);
    (layout.width(), layout.height())
}

fn draw_overlay(img: &mut RgbaImage, map: &Map, o: &Overlay) {
    let size = o.size * map.long;
    if size < 1.0 || o.text.trim().is_empty() {
        return;
    }
    let (cx, cy) = map.point([o.x, o.y]);
    let mut f = fonts().lock().unwrap_or_else(|e| e.into_inner());
    let layout = f.layout(&o.text, size);
    let (w, h) = (layout.width(), layout.height());
    let left = cx - w / 2.0;
    let top = cy - h / 2.0;
    if let Some(fill) = o.fill() {
        let (px, py) = (PILL_X * size, PILL_Y * size);
        let ph = h + 2.0 * py;
        let radius = (PILL_RADIUS * size).min(ph / 2.0);
        let mut path: Vec<zeno::Command> = vec![];
        path.add_round_rect((left - px, top - py), w + 2.0 * px, ph, radius, radius);
        fill_path(img, &path, zeno::Fill::NonZero.into(), fill);
    }
    let ink = o.ink();
    let Fonts { scale, .. } = &mut *f;
    for line in layout.lines() {
        for item in line.items() {
            let parley::PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let r = run.run();
            let font = r.font();
            let Some(font_ref) = swash::FontRef::from_index(font.data.data(), font.index as usize)
            else {
                continue;
            };
            let mut scaler = scale
                .builder(font_ref)
                .size(r.font_size())
                .normalized_coords(r.normalized_coords().iter().map(|c| c.to_bits()))
                .build();
            for g in run.positioned_glyphs() {
                let x = left + g.x;
                let y = (top + g.y).round();
                let fx = x.floor();
                use swash::scale::{Render, Source, StrikeWith, image::Content};
                let mut render = Render::new(&[
                    Source::ColorOutline(0),
                    Source::ColorBitmap(StrikeWith::BestFit),
                    Source::Outline,
                ]);
                render
                    .format(zeno::Format::Alpha)
                    .offset(zeno::Vector::new(x - fx, 0.0))
                    .default_color(ink);
                let Ok(id) = u16::try_from(g.id) else {
                    continue;
                };
                let Some(glyph) = render.render(&mut scaler, id) else {
                    continue;
                };
                let p = glyph.placement;
                let gl = fx as i32 + p.left;
                let gt = y as i32 - p.top;
                match glyph.content {
                    Content::Color => {
                        let straight = matches!(glyph.source, Source::ColorBitmap(_));
                        blend_color(img, &glyph.data, gl, gt, p.width, p.height, straight)
                    }
                    _ => blend_mask(img, &glyph.data, gl, gt, p.width, p.height, ink),
                }
            }
        }
    }
}

/// Blend color glyph pixels. Layers come premultiplied, bitmaps straight.
fn blend_color(
    img: &mut RgbaImage,
    data: &[u8],
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    straight: bool,
) {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    for my in 0..height as i32 {
        let y = top + my;
        if y < 0 || y >= ih {
            continue;
        }
        for mx in 0..width as i32 {
            let x = left + mx;
            if x < 0 || x >= iw {
                continue;
            }
            let i = ((my * width as i32 + mx) * 4) as usize;
            let mut px = [data[i], data[i + 1], data[i + 2], data[i + 3]];
            if px[3] == 0 {
                continue;
            }
            if !straight {
                let a = px[3] as f32 / 255.0;
                for c in px.iter_mut().take(3) {
                    *c = (*c as f32 / a).round().min(255.0) as u8;
                }
            }
            blend(img.get_pixel_mut(x as u32, y as u32), px, 1.0);
        }
    }
}

// --- Export ---------------------------------------------------------------

/// A photo ready to send.
#[derive(Debug)]
pub struct Exported {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// PNG when the photo has transparency, JPEG otherwise.
    pub png: bool,
    pub image: RgbaImage,
}

/// Render a photo at full quality and encode it. Standard quality keeps
/// [`STANDARD_EDGE`] on the long edge and HD keeps [`HD_EDGE`]. Runs off the
/// UI thread.
pub fn export(original: &[u8], edits: &Edits, hd: bool) -> Result<Exported, String> {
    let image = decode(original)?;
    let alpha = image.color().has_alpha();
    let rgba = image.into_rgba8();
    let limit = if hd { HD_EDGE } else { STANDARD_EDGE };
    let out = render(
        &rgba,
        edits,
        Target {
            limit,
            crop: true,
            overlays: true,
        },
    );
    let png = alpha && out.pixels().any(|p| p[3] < 255);
    let mut bytes = Cursor::new(vec![]);
    let failed = |_| "The photo could not be saved".to_string();
    if png {
        out.write_to(&mut bytes, image::ImageFormat::Png)
            .map_err(failed)?;
    } else {
        let rgb = DynamicImage::ImageRgba8(out.clone()).to_rgb8();
        let quality = if hd { JPEG_HD } else { JPEG_STANDARD };
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
        rgb.write_with_encoder(encoder).map_err(failed)?;
    }
    Ok(Exported {
        bytes: bytes.into_inner(),
        width: out.width(),
        height: out.height(),
        png,
        image: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn rect_close(a: Rect, b: Rect) -> bool {
        close(a.x, b.x) && close(a.y, b.y) && close(a.w, b.w) && close(a.h, b.h)
    }

    /// A photo with a red top-left quarter, so turns are easy to see.
    fn marked(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            if x < w / 2 && y < h / 2 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        })
    }

    fn full() -> Target {
        Target {
            limit: 10_000,
            crop: true,
            overlays: true,
        }
    }

    #[test]
    fn turning_moves_pixels_and_coordinates_together() {
        let work = marked(40, 20);
        let mut e = Edits::default();
        e.rotate();
        let out = render(&work, &e, full());
        // Counter-clockwise: the red top-left quarter ends bottom-left.
        assert_eq!(out.dimensions(), (20, 40));
        assert_eq!(out.get_pixel(2, 38)[0], 255);
        assert_eq!(out.get_pixel(2, 2)[0], 0);
        // A point at the old top-right corner goes to the top-left.
        assert_eq!(turn_point([1.0, 0.0]), [0.0, 0.0]);
        // Four turns come back to the start.
        e.crop = Rect {
            x: 0.1,
            y: 0.2,
            w: 0.3,
            h: 0.4,
        };
        let start = e.clone();
        for _ in 0..4 {
            e.rotate();
        }
        assert_eq!(e.turns, start.turns);
        assert!(rect_close(e.crop, start.crop));
        // Flipping twice is a no-op; flip after a turn reverses the turn.
        e.mirror();
        e.mirror();
        assert!(rect_close(e.crop, start.crop) && e.turns == start.turns && !e.flip);
    }

    #[test]
    fn turned_and_mirrored_output_matches_mapped_edits() {
        // A pen dot drawn before turning stays on the same photo detail.
        let work = marked(60, 40);
        let mut e = Edits::default();
        e.paint.push(Paint::Stroke {
            points: vec![[0.25, 0.25]],
            width: 0.1,
            color: [0, 255, 0, 255],
        });
        e.mirror();
        e.rotate();
        let out = render(&work, &e, full());
        let mut green = (0.0, 0.0, 0.0);
        for (x, y, p) in out.enumerate_pixels() {
            if p[1] > 200 && p[0] < 50 {
                green.0 += x as f32;
                green.1 += y as f32;
                green.2 += 1.0;
            }
        }
        // Mirror moves the red quarter right; the turn brings it top-left.
        let (gx, gy) = (green.0 / green.2, green.1 / green.2);
        let [u, v] = turn_point(flip_point([0.25, 0.25]));
        assert!((gx - u * 40.0).abs() < 1.5 && (gy - v * 60.0).abs() < 1.5);
        assert_eq!(out.dimensions(), (40, 60));
        assert_eq!(out.get_pixel(2, 2)[0], 255, "the red quarter is top-left");
        assert_eq!(out.get_pixel(18, 15)[0], 255, "the dot sits on red");
        assert_eq!(out.get_pixel(38, 58)[0], 0);
    }

    #[test]
    fn crop_shapes_and_drags() {
        let mut e = Edits::default();
        e.set_aspect(Aspect::Square, 400.0, 200.0);
        assert!(rect_close(
            e.crop,
            Rect {
                x: 0.25,
                y: 0.0,
                w: 0.5,
                h: 1.0
            }
        ));
        // 16:9 on a portrait photo turns portrait.
        assert!(close(
            Aspect::SixteenNine.ratio(900.0, 1600.0).unwrap(),
            9.0 / 16.0
        ));
        e.set_aspect(Aspect::SixteenNine, 900.0, 1600.0);
        let (cw, ch) = (e.crop.w * 900.0, e.crop.h * 1600.0);
        assert!((cw / ch - 9.0 / 16.0).abs() < 1e-3);
        e.set_aspect(Aspect::Free, 1.0, 1.0);
        assert_eq!(e.crop, Rect::FULL);

        // Free: a corner moves two edges and stops at the photo's border.
        let r = drag_crop(
            Rect::FULL,
            Handle::TopLeft,
            [0.0, 0.0],
            [0.2, -0.5],
            None,
            100.0,
            100.0,
        );
        assert!(rect_close(
            r,
            Rect {
                x: 0.2,
                y: 0.0,
                w: 0.8,
                h: 1.0
            }
        ));
        // Edges stop at the smallest size.
        let r = drag_crop(
            Rect::FULL,
            Handle::Right,
            [1.0, 0.5],
            [-3.0, 0.5],
            None,
            100.0,
            100.0,
        );
        assert!(close(r.w, MIN_CROP));
        // Moving keeps the size inside the photo.
        let small = Rect {
            x: 0.1,
            y: 0.1,
            w: 0.5,
            h: 0.5,
        };
        let r = drag_crop(small, Handle::Move, [0.3, 0.3], [0.9, 0.0], None, 1.0, 1.0);
        assert!(rect_close(
            r,
            Rect {
                x: 0.5,
                y: 0.0,
                w: 0.5,
                h: 0.5
            }
        ));
        // Locked: a corner keeps the pixel ratio and the opposite corner.
        let r = drag_crop(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 0.5,
                h: 1.0,
            },
            Handle::BottomRight,
            [0.5, 1.0],
            [0.3, 0.4],
            Some(1.0),
            400.0,
            200.0,
        );
        assert!(close(r.x, 0.0) && close(r.y, 0.0));
        assert!((r.w * 400.0 - r.h * 200.0).abs() < 1e-3, "{r:?}");
        assert!(r.w < 0.5);
        // Locked shapes ignore edge handles.
        assert_eq!(
            drag_crop(
                small,
                Handle::Right,
                [0.6, 0.3],
                [0.9, 0.3],
                Some(1.0),
                1.0,
                1.0
            ),
            small
        );
        // Hit tests: corners first, edges only when free, then inside.
        let tol = [0.02, 0.02];
        assert_eq!(
            hit_crop(small, [0.1, 0.1], tol, false),
            Some(Handle::TopLeft)
        );
        assert_eq!(
            hit_crop(small, [0.3, 0.6], tol, false),
            Some(Handle::Bottom)
        );
        assert_eq!(hit_crop(small, [0.3, 0.6], tol, true), None);
        assert_eq!(hit_crop(small, [0.3, 0.3], tol, true), Some(Handle::Move));
        assert_eq!(hit_crop(small, [0.9, 0.9], tol, false), None);
    }

    #[test]
    fn crop_applies_in_pixels() {
        let work = marked(100, 80);
        let mut e = Edits {
            crop: Rect {
                x: 0.0,
                y: 0.0,
                w: 0.5,
                h: 0.5,
            },
            ..Default::default()
        };
        let out = render(&work, &e, full());
        assert_eq!(out.dimensions(), (50, 40));
        assert!(out.pixels().all(|p| p[0] == 255), "only the red quarter");
        // While cropping, the editor sees the whole photo.
        let whole = render(
            &work,
            &e,
            Target {
                crop: false,
                ..full()
            },
        );
        assert_eq!(whole.dimensions(), (100, 80));
        // A crop turns with the photo.
        e.rotate();
        let out = render(&work, &e, full());
        assert_eq!(out.dimensions(), (40, 50));
        assert!(out.pixels().all(|p| p[0] == 255));
    }

    #[test]
    fn standard_and_hd_limits() {
        assert_eq!(fit_limit(4000, 3000, STANDARD_EDGE), (1600, 1200));
        assert_eq!(fit_limit(3000, 4000, STANDARD_EDGE), (1200, 1600));
        assert_eq!(fit_limit(6000, 4000, HD_EDGE), (4096, 2731));
        assert_eq!(
            fit_limit(1200, 900, STANDARD_EDGE),
            (1200, 900),
            "no upscaling"
        );
        assert_eq!(fit_limit(9000, 10, STANDARD_EDGE), (1600, 2));
        let big = crate::attach::sample_png(2400, 1800, 0);
        let standard = export(&big, &Edits::default(), false).unwrap();
        assert_eq!((standard.width, standard.height), (1600, 1200));
        assert!(!standard.png);
        assert_eq!(&standard.bytes[..2], &[0xFF, 0xD8], "JPEG");
        let hd = export(&big, &Edits::default(), true).unwrap();
        assert_eq!((hd.width, hd.height), (2400, 1800), "HD keeps the size");
        // A crop shrinks the photo before the limit applies.
        let e = Edits {
            crop: Rect {
                x: 0.0,
                y: 0.0,
                w: 0.5,
                h: 0.5,
            },
            ..Default::default()
        };
        let cropped = export(&big, &e, false).unwrap();
        assert_eq!((cropped.width, cropped.height), (1200, 900));
    }

    /// TIFF EXIF with orientation 6 (turn 90° clockwise) and a GPS block.
    fn exif_with_gps() -> Vec<u8> {
        let mut t = vec![];
        t.extend_from_slice(b"MM\0\x2a\0\0\0\x08");
        // IFD0: two entries.
        t.extend_from_slice(&2u16.to_be_bytes());
        // Orientation, SHORT, 1, value 6.
        t.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]);
        // GPS IFD pointer, LONG, 1, offset 38.
        t.extend_from_slice(&[0x88, 0x25, 0, 4, 0, 0, 0, 1, 0, 0, 0, 38]);
        t.extend_from_slice(&0u32.to_be_bytes());
        // GPS IFD at 38: GPSLatitudeRef "N".
        t.extend_from_slice(&1u16.to_be_bytes());
        t.extend_from_slice(&[0, 1, 0, 2, 0, 0, 0, 2, b'N', 0, 0, 0]);
        t.extend_from_slice(&0u32.to_be_bytes());
        t
    }

    fn jpeg_with_exif(w: u32, h: u32) -> Vec<u8> {
        use image::ImageEncoder;
        let img = image::RgbImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                image::Rgb([250, 10, 10])
            } else {
                image::Rgb([10, 10, 250])
            }
        });
        let mut out = vec![];
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95);
        enc.set_exif_metadata(exif_with_gps()).unwrap();
        enc.write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    fn has(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn exif_orientation_applies_and_metadata_goes() {
        let original = jpeg_with_exif(64, 32);
        assert!(has(&original, b"Exif\0\0"), "the test photo has EXIF");
        let upright = decode(&original).unwrap();
        // Orientation 6: the 64 by 32 photo stands 32 by 64, red on top.
        assert_eq!((upright.width(), upright.height()), (32, 64));
        let rgba = upright.to_rgba8();
        assert!(rgba.get_pixel(16, 4)[0] > 200);
        assert!(rgba.get_pixel(16, 60)[2] > 200);
        let sent = export(&original, &Edits::default(), false).unwrap();
        assert_eq!((sent.width, sent.height), (32, 64));
        assert!(!has(&sent.bytes, b"Exif"), "no EXIF segment");
        assert!(!has(&sent.bytes, b"MM\0\x2a"), "no TIFF block");
        // The sent photo reads back upright with no orientation left.
        let back = decode(&sent.bytes).unwrap();
        assert_eq!((back.width(), back.height()), (32, 64));
    }

    #[test]
    fn transparency_keeps_png() {
        let clear = RgbaImage::from_fn(20, 20, |x, _| image::Rgba([0, 0, 0, (x * 10) as u8]));
        let mut png = Cursor::new(vec![]);
        clear.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let out = export(png.get_ref(), &Edits::default(), false).unwrap();
        assert!(out.png);
        assert_eq!(&out.bytes[1..4], b"PNG");
        // An opaque PNG goes as JPEG.
        let opaque = crate::attach::sample_png(20, 20, 0);
        assert!(!export(&opaque, &Edits::default(), false).unwrap().png);
    }

    fn bounds(
        img: &RgbaImage,
        f: impl Fn(&image::Rgba<u8>) -> bool,
    ) -> Option<(u32, u32, u32, u32)> {
        let mut b: Option<(u32, u32, u32, u32)> = None;
        for (x, y, p) in img.enumerate_pixels() {
            if f(p) {
                b = Some(match b {
                    None => (x, y, x, y),
                    Some((a, c, d, e)) => (a.min(x), c.min(y), d.max(x), e.max(y)),
                });
            }
        }
        b
    }

    #[test]
    fn strokes_and_pixelated_regions_land_where_drawn() {
        let black = RgbaImage::from_pixel(200, 100, image::Rgba([0, 0, 0, 255]));
        let e = Edits {
            paint: vec![Paint::Stroke {
                points: vec![[0.25, 0.5], [0.75, 0.5]],
                width: 0.05,
                color: [255, 255, 255, 255],
            }],
            ..Default::default()
        };
        let out = render(&black, &e, full());
        // 0.05 of the 200 px long edge is 10 px wide, with round caps.
        let (x0, y0, x1, y1) = bounds(&out, |p| p[0] > 128).unwrap();
        assert!(
            (x0 as i32 - 45).abs() <= 1 && (x1 as i32 - 154).abs() <= 1,
            "{x0}..{x1}"
        );
        assert!(
            (y0 as i32 - 45).abs() <= 1 && (y1 as i32 - 54).abs() <= 1,
            "{y0}..{y1}"
        );

        // Pixelate a half-white photo across the edge: blocks average.
        let half = RgbaImage::from_fn(112, 112, |x, _| {
            if x % 2 == 0 {
                image::Rgba([255, 255, 255, 255])
            } else {
                image::Rgba([0, 0, 0, 255])
            }
        });
        let e = Edits {
            paint: vec![Paint::Pixelate(Rect {
                x: 0.0,
                y: 0.0,
                w: 0.5,
                h: 0.5,
            })],
            ..Default::default()
        };
        let out = render(&half, &e, full());
        let p = out.get_pixel(10, 10);
        assert!((120..=135).contains(&p[0]), "averaged stripes, got {p:?}");
        assert_eq!(out.get_pixel(60, 60)[0], 255, "outside stays sharp");
        assert_eq!(out.get_pixel(61, 60)[0], 0);
    }

    #[test]
    fn overlays_land_at_their_position() {
        let black = RgbaImage::from_pixel(400, 300, image::Rgba([0, 0, 0, 255]));
        let o = Overlay {
            text: "Hi مرحبا".into(),
            emoji: false,
            x: 0.3,
            y: 0.6,
            size: 0.08,
            color: [255, 214, 10, 255],
            pill: true,
        };
        let e = Edits {
            overlays: vec![o.clone()],
            ..Default::default()
        };
        let out = render(&black, &e, full());
        let (x0, y0, x1, y1) = bounds(&out, |p| p[0] > 200 && p[1] > 150 && p[2] < 80).unwrap();
        let (cx, cy) = ((x0 + x1) as f32 / 2.0, (y0 + y1) as f32 / 2.0);
        assert!(
            (cx - 120.0).abs() <= 2.0,
            "pill centered at x 120, got {cx}"
        );
        assert!(
            (cy - 180.0).abs() <= 2.0,
            "pill centered at y 180, got {cy}"
        );
        // Its size follows the text block and the pill padding.
        let size = 0.08 * 400.0;
        let (w, h) = measure(&o.text, size);
        assert!(w > size, "the text has width");
        let want_w = w + 2.0 * PILL_X * size;
        let want_h = h + 2.0 * PILL_Y * size;
        assert!(((x1 - x0) as f32 - want_w).abs() <= 3.0);
        assert!(((y1 - y0) as f32 - want_h).abs() <= 3.0);
        // The text inside is dark ink on the yellow pill.
        assert_eq!(o.ink(), [17, 17, 17, 255]);
        let inside = out
            .enumerate_pixels()
            .filter(|(x, y, p)| *x > x0 && *x < x1 && *y > y0 && *y < y1 && p[0] < 60 && p[1] < 60)
            .count();
        assert!(inside > 20, "glyphs are drawn");
        // Overlays scale with the output: half size, same place.
        let small = render(
            &black,
            &e,
            Target {
                limit: 200,
                ..full()
            },
        );
        let (a, b, c, d) = bounds(&small, |p| p[0] > 200 && p[1] > 150 && p[2] < 80).unwrap();
        assert!((((a + c) as f32 / 2.0) - 60.0).abs() <= 2.0);
        assert!((((b + d) as f32 / 2.0) - 90.0).abs() <= 2.0);
    }

    #[test]
    fn undo_and_redo_walk_the_session() {
        let mut s = Session::default();
        assert!(!s.can_undo());
        s.change(Edits::rotate);
        s.change(Edits::mirror);
        // A change that changes nothing is not an undo step.
        s.change(|_| {});
        assert!(s.undo());
        assert_eq!(s.edits.turns, 1);
        assert!(!s.edits.flip);
        assert!(s.undo());
        assert!(s.edits.is_empty());
        assert!(!s.undo());
        assert!(s.redo() && s.redo());
        assert!(s.edits.flip);
        assert!(!s.redo());
        // A new change after undo clears redo.
        s.undo();
        s.change(Edits::rotate);
        assert!(!s.can_redo());
    }
}
