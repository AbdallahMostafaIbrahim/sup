//! Privacy mode: chat list previews and pictures stay hidden. Photos and
//! avatars shrink to a few pixels, which Slint scales up into a blur.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{cell::Cell, cell::RefCell, collections::HashMap};

/// Shown in the chat list instead of the last message.
pub const HIDDEN_PREVIEW: &str = "Preview hidden";
/// Longest side of a veiled picture, in pixels.
const VEIL: u32 = 8;

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static VEILED: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
}

pub fn on() -> bool {
    ON.with(Cell::get)
}

/// Turn privacy mode on or off. Returns true when it changed.
pub fn set(on: bool) -> bool {
    let changed = ON.with(|o| o.replace(on)) != on;
    if !on {
        VEILED.with(|v| v.borrow_mut().clear());
    }
    changed
}

/// The picture for `key`, veiled while privacy mode is on.
pub fn picture(key: &str, load: impl FnOnce() -> Image) -> Image {
    if !on() {
        return load();
    }
    if let Some(image) = VEILED.with(|v| v.borrow().get(key).cloned()) {
        return image;
    }
    let image = veil(&load());
    VEILED.with(|v| v.borrow_mut().insert(key.into(), image.clone()));
    image
}

/// Average the image down to at most [`VEIL`] pixels on its longest side.
/// Images Sup cannot read back, such as vector stickers, disappear.
pub fn veil(image: &Image) -> Image {
    let Some(src) = image.to_rgba8() else {
        return Image::default();
    };
    let (w, h) = (src.width(), src.height());
    if w == 0 || h == 0 {
        return Image::default();
    }
    let scale = (w.max(h) as f32 / VEIL as f32).max(1.0);
    let (dw, dh) = (
        ((w as f32 / scale).round() as u32).max(1),
        ((h as f32 / scale).round() as u32).max(1),
    );
    let pixels = src.as_slice();
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(dw, dh);
    for (i, px) in out.make_mut_slice().iter_mut().enumerate() {
        let (ox, oy) = (i as u32 % dw, i as u32 / dw);
        let (x0, x1) = (ox * w / dw, ((ox + 1) * w / dw).max(ox * w / dw + 1));
        let (y0, y1) = (oy * h / dh, ((oy + 1) * h / dh).max(oy * h / dh + 1));
        let mut sum = [0u64; 4];
        for y in y0..y1.min(h) {
            for x in x0..x1.min(w) {
                let p = pixels[(y * w + x) as usize];
                sum[0] += p.r as u64;
                sum[1] += p.g as u64;
                sum[2] += p.b as u64;
                sum[3] += p.a as u64;
            }
        }
        let n = ((y1.min(h) - y0) * (x1.min(w) - x0)).max(1) as u64;
        *px = Rgba8Pixel {
            r: (sum[0] / n) as u8,
            g: (sum[1] / n) as u8,
            b: (sum[2] / n) as u8,
            a: (sum[3] / n) as u8,
        };
    }
    Image::from_rgba8(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn veil_keeps_the_aspect_and_averages_colors() {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(64, 32);
        for (i, px) in buffer.make_mut_slice().iter_mut().enumerate() {
            let v = if i % 2 == 0 { 0 } else { 200 };
            *px = Rgba8Pixel {
                r: v,
                g: v,
                b: v,
                a: 255,
            };
        }
        let veiled = veil(&Image::from_rgba8(buffer));
        assert_eq!((veiled.size().width, veiled.size().height), (8, 4));
        let px = veiled.to_rgba8().unwrap().as_slice()[0];
        assert_eq!((px.r, px.a), (100, 255));
        assert_eq!(veil(&Image::default()).size().width, 0);
    }

    #[test]
    fn pictures_are_veiled_only_while_on() {
        let full = || {
            let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(40, 40);
            b.make_mut_slice().fill(Rgba8Pixel {
                r: 9,
                g: 9,
                b: 9,
                a: 255,
            });
            Image::from_rgba8(b)
        };
        set(false);
        assert_eq!(picture("p", full).size().width, 40);
        assert!(set(true));
        assert_eq!(picture("p", full).size().width, 8);
        assert!(!set(true));
        set(false);
        assert_eq!(picture("p", full).size().width, 40);
    }
}
