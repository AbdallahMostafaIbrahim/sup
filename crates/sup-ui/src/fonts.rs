//! Sup's emoji font. Windows draws emoji with Segoe UI Emoji. Sup bundles
//! Noto Color Emoji (SIL OFL 1.1), whose round faces sit closer to
//! WhatsApp's look, and makes it the emoji font for all text: messages,
//! the composer, chat previews, reactions and the picker.
//!
//! WhatsApp's own emoji art belongs to Meta, so Sup does not ship it.
//! Someone who has another emoji font can use it: Settings, Appearance,
//! Emoji copies the file to `emoji.ttf` in the data folder, and Sup loads
//! it at the next start. `SUP_SYSTEM_EMOJI=1` keeps the system's font.
//!
//! A Mac draws emoji with Apple Color Emoji. Skia reads fonts through Core
//! Text there, which leaves Noto's COLRv1 glyphs blank. The user's own font
//! needs pictures in an `sbix` table there.

use slint::fontique_012::fontique;
use std::path::{Path, PathBuf};

/// Noto Color Emoji 2.051 in COLRv1, 4.8 MiB. Skia draws its vector
/// gradients at any size.
#[cfg(not(target_os = "macos"))]
static NOTO: &[u8] = include_bytes!("../../../assets/fonts/NotoColorEmoji.ttf");

/// The largest font file Sup reads.
const MAX: u64 = 128 * 1024 * 1024;

/// Font tables that hold color emoji this system draws.
#[cfg(not(target_os = "macos"))]
const COLOR: &[&[u8]] = &[b"CBDT", b"COLR", b"sbix"];
#[cfg(target_os = "macos")]
const COLOR: &[&[u8]] = &[b"sbix"];

/// Where the user's own emoji font sits.
fn own_path() -> PathBuf {
    sup_platform::data_dir().join("emoji.ttf")
}

/// Whether `bytes` are a font with color emoji this system can draw.
fn usable(bytes: &[u8]) -> bool {
    let tables = usize::from(match bytes.get(4..6) {
        Some(n) => u16::from_be_bytes([n[0], n[1]]),
        None => return false,
    });
    let known = matches!(&bytes[..4], [0, 1, 0, 0] | b"OTTO" | b"true");
    let has = |tag: &[u8]| (0..tables).any(|i| bytes.get(12 + i * 16..16 + i * 16) == Some(tag));
    known && has(b"cmap") && COLOR.iter().any(|t| has(t))
}

fn read(path: &Path) -> Option<Vec<u8>> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > MAX {
        return None;
    }
    std::fs::read(path).ok().filter(|b| usable(b))
}

/// Whether the user set an emoji font of their own.
pub fn own() -> bool {
    own_path().is_file()
}

/// Use the font at `path` from the next start. The error is for the user.
pub fn set_own(path: &Path) -> Result<(), &'static str> {
    let bytes = read(path).ok_or("Sup cannot draw emoji from this font")?;
    let to = own_path();
    let part = to.with_extension("part");
    let saved = std::fs::create_dir_all(sup_platform::data_dir())
        .and_then(|()| std::fs::write(&part, bytes))
        .and_then(|()| std::fs::rename(&part, &to));
    saved.map_err(|_| "Could not save the font")
}

/// Go back to the emoji Sup comes with from the next start.
pub fn clear_own() -> bool {
    std::fs::remove_file(own_path()).is_ok()
}

/// Register the font and put it first for emoji. Call once the platform
/// runs, for example after creating the first window, and before it renders.
pub fn install() {
    if std::env::var_os("SUP_SYSTEM_EMOJI").is_some() {
        return;
    }
    let own = read(&own_path()).is_some_and(|font| {
        #[cfg(target_os = "macos")]
        let font = uncut(font);
        register(fontique::Blob::new(std::sync::Arc::new(font)))
    });
    // A Mac falls back to Apple Color Emoji by itself.
    #[cfg(target_os = "macos")]
    let _ = own;
    #[cfg(not(target_os = "macos"))]
    if !own {
        register(fontique::Blob::new(std::sync::Arc::new(NOTO)));
    }
}

/// Core Text adds the offset of an `sbix` picture to its glyph's box but
/// reports the box without it, and Skia cuts the picture off there. Move
/// each offset into the box: the picture stays in place and shows whole.
#[cfg(any(target_os = "macos", test))]
fn uncut(mut font: Vec<u8>) -> Vec<u8> {
    fn u16_at(font: &[u8], at: usize) -> Option<usize> {
        let b = font.get(at..at + 2)?;
        Some(u16::from_be_bytes([b[0], b[1]]).into())
    }
    fn i16_at(font: &[u8], at: usize) -> Option<i32> {
        u16_at(font, at).map(|v| i32::from(v as u16 as i16))
    }
    fn u32_at(font: &[u8], at: usize) -> Option<usize> {
        Some(u16_at(font, at)? << 16 | u16_at(font, at + 2)?)
    }
    fn table(font: &[u8], tag: &[u8]) -> Option<usize> {
        let records = (0..u16_at(font, 4)?).map(|i| 12 + i * 16);
        let mut found = records.filter(|&at| font.get(at..at + 4) == Some(tag));
        u32_at(font, found.next()? + 8)
    }
    /// The vertical edits for glyph `g`: a place and its new value.
    fn edits(font: &[u8], g: usize) -> Option<Vec<(usize, i32)>> {
        let (head, sbix) = (table(font, b"head")?, table(font, b"sbix")?);
        let (loca, glyf) = (table(font, b"loca")?, table(font, b"glyf")?);
        let start = |g: usize| match u16_at(font, head + 50)? {
            0 => Some(u16_at(font, loca + g * 2)? * 2),
            _ => u32_at(font, loca + g * 4),
        };
        // An empty glyph has no box.
        let outline = start(g).filter(|&at| start(g + 1) > Some(at))?;
        let em = u16_at(font, head + 18)? as f32;
        let mut out = vec![];
        let mut shift = None;
        for i in 0..u32_at(font, sbix + 4)? {
            let strike = sbix + u32_at(font, sbix + 8 + i * 4)?;
            let (at, end) = (
                u32_at(font, strike + 4 + g * 4)?,
                u32_at(font, strike + 8 + g * 4)?,
            );
            if at >= end {
                continue;
            }
            let units = em / u16_at(font, strike)?.max(1) as f32;
            let offset = i16_at(font, strike + at + 2)?;
            let shift = *shift.get_or_insert((offset as f32 * units).round());
            out.push((strike + at + 2, offset - (shift / units).round() as i32));
        }
        // The lowest and the highest edge of the box.
        for edge in [glyf + outline + 4, glyf + outline + 8] {
            out.push((edge, i16_at(font, edge)? + shift? as i32));
        }
        Some(out)
    }
    let glyphs = table(&font, b"maxp").and_then(|at| u16_at(&font, at + 4));
    for g in 0..glyphs.unwrap_or(0) {
        for (at, value) in edits(&font, g).unwrap_or_default() {
            font[at..at + 2].copy_from_slice(&(value as i16).to_be_bytes());
        }
    }
    font
}

fn register(font: fontique::Blob<u8>) -> bool {
    let mut collection = slint::fontique_012::shared_collection();
    let fonts = collection.register_fonts(font, None);
    let ids: Vec<fontique::FamilyId> = fonts.iter().map(|(id, _)| *id).collect();
    if ids.is_empty() {
        return false;
    }
    // Parley asks for the emoji family for every emoji cluster, and the
    // emoji script's fallbacks for anything the text font lacks.
    collection.set_generic_families(fontique::GenericFamily::Emoji, ids.iter().copied());
    let emoji = fontique::FallbackKey::new(fontique::Script::from_bytes(*b"Zsye"), None);
    let mut chain = ids.clone();
    chain.extend(collection.fallback_families(emoji));
    chain.dedup();
    collection.set_fallbacks(emoji, chain.into_iter());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(tables: &[&[u8; 4]]) -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0];
        out.extend((tables.len() as u16).to_be_bytes());
        out.extend([0; 6]);
        for t in tables {
            out.extend(*t);
            out.extend([0; 12]);
        }
        out
    }

    #[test]
    fn a_picture_below_the_baseline_moves_its_box_along() {
        let words = |w: &[i16]| w.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>();
        let mut head = [0; 27];
        head[9] = 1000; // Units per em.
        // One glyph with a box from 0 to 1200, and a picture of 100 px per
        // em that starts 25 px under the baseline.
        let tables = [
            (b"head", words(&head)),
            (b"maxp", words(&[0, 0, 1])),
            (b"loca", words(&[0, 5])),
            (b"glyf", words(&[1, 0, 0, 1200, 1200])),
            (
                b"sbix",
                words(&[1, 1, 0, 1, 0, 12, 100, 72, 0, 12, 0, 20, 0, -25, 0, 0]),
            ),
        ];
        let mut out = vec![0, 1, 0, 0, 0, tables.len() as u8, 0, 0, 0, 0, 0, 0];
        let mut at = 12 + tables.len() * 16;
        for (tag, data) in &tables {
            out.extend(*tag);
            out.extend([0; 4]);
            out.extend((at as u32).to_be_bytes());
            out.extend((data.len() as u32).to_be_bytes());
            at += data.len();
        }
        let start = out.len();
        out.extend(tables.iter().flat_map(|(_, data)| data.clone()));
        let read = |font: &[u8], at: usize| i16::from_be_bytes([font[at], font[at + 1]]);
        let glyf = start + 54 + 6 + 4;
        let picture = glyf + 10 + 12 + 12;
        assert_eq!(read(&out, picture + 2), -25);
        let done = uncut(out.clone());
        assert_eq!((read(&done, glyf + 4), read(&done, glyf + 8)), (-250, 950));
        assert_eq!(read(&done, picture + 2), 0);
        assert_eq!(uncut(done.clone()), done, "a second pass changes nothing");
        // A file cut short stays as it is instead of failing.
        for len in 0..out.len() {
            uncut(out[..len].to_vec());
        }
    }

    #[test]
    fn only_fonts_with_color_pictures_are_usable() {
        assert!(usable(&font(&[b"cmap", b"sbix"])));
        assert!(!usable(&font(&[b"cmap", b"glyf"])), "no pictures");
        assert!(!usable(&font(&[b"sbix"])), "no characters");
        assert!(!usable(b"PK\x03\x04 a zip file"));
        assert!(!usable(b""));
        #[cfg(not(target_os = "macos"))]
        assert!(usable(NOTO));
    }
}
