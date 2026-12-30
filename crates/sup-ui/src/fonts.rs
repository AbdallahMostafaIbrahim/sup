//! Sup's emoji font. Windows draws emoji with Segoe UI Emoji. Sup bundles
//! Noto Color Emoji (SIL OFL 1.1), whose round faces sit closer to
//! WhatsApp's look, and makes it the emoji font for all text: messages,
//! the composer, chat previews, reactions and the picker.
//!
//! WhatsApp's own emoji art belongs to Meta, so Sup does not ship it.
//! Settings, Appearance, Emoji downloads a font of it from the project that
//! makes it, or takes a file the user has. Either becomes `emoji.ttf` in the
//! data folder, and Sup loads it at the next start. `SUP_SYSTEM_EMOJI=1`
//! keeps the system's font.
//!
//! A Mac draws emoji with Apple Color Emoji. Skia reads fonts through Core
//! Text there, which leaves Noto's COLRv1 glyphs blank. The user's own font
//! needs pictures in an `sbix` table there.
//!
//! A font of big pictures is rewritten first, so that they look smooth when
//! small and a Mac can draw them. See [`crate::bitmap_font`]. It takes a few
//! seconds, on a thread of its own.

use crate::{App, Looks, bitmap_font};
use slint::{ComponentHandle, fontique_012::fontique};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use sup_core::file_size;
use sup_update::{Error, fetch::Client, manifest::Installer};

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

/// A font is being downloaded or prepared.
static BUSY: AtomicBool = AtomicBool::new(false);
/// The user wants that to end.
static STOP: AtomicBool = AtomicBool::new(false);

thread_local! {
    static UI: RefCell<Option<slint::Weak<App>>> = const { RefCell::new(None) };
}

/// WhatsApp's emoji as a font, at a fixed version. The project draws them
/// from WhatsApp for Android and hosts the file itself.
fn whatsapp() -> Installer {
    const RELEASES: &str = "https://github.com/dmlls/whatsapp-emoji-linux/releases/download";
    Installer {
        file: "WhatsAppEmoji.ttf".into(),
        size: 28_770_116,
        sha256: "3fe48f40e7418110b7e394a19556aa8b5512be027e896448df4b552b173acd73".into(),
        url: format!("{RELEASES}/2.26.35.74-1/WhatsAppEmoji.ttf"),
    }
}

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
    std::fs::read(path).ok()
}

/// Whether Sup should rewrite this font before it draws with it.
fn unfinished(font: &[u8]) -> bool {
    if cfg!(target_os = "macos") {
        !usable(font) && bitmap_font::has(font, b"CBDT")
    } else {
        bitmap_font::rough(font)
    }
}

/// The font as this system draws it best, or `None` if it cannot.
fn prepare(font: Vec<u8>) -> Option<Vec<u8>> {
    let better = match unfinished(&font) {
        true if cfg!(target_os = "macos") => bitmap_font::to_sbix(&font),
        true => bitmap_font::sharpen(&font),
        false => None,
    };
    Some(better.unwrap_or(font)).filter(|f| usable(f))
}

/// What Settings calls the font.
fn kind(font: &[u8]) -> &'static str {
    if bitmap_font::is_named(font, "WhatsAppEmoji") {
        "whatsapp"
    } else {
        "own"
    }
}

/// Prepare `font` and use it from the next start. The error is for the user.
fn save(font: Vec<u8>) -> Result<&'static str, String> {
    let font = prepare(font).ok_or("Sup cannot draw emoji from this font")?;
    if STOP.load(Ordering::Relaxed) {
        return Err(String::new());
    }
    let to = own_path();
    let part = to.with_extension("part");
    std::fs::create_dir_all(sup_platform::data_dir())
        .and_then(|()| std::fs::write(&part, &font))
        .and_then(|()| std::fs::rename(&part, &to))
        .map_err(|_| "Could not save the font")?;
    Ok(kind(&font))
}

/// Tell Settings what happens. Works on any thread.
fn show(busy: bool, note: String, font: Option<&'static str>) {
    let _ = slint::invoke_from_event_loop(move || {
        let app = UI.with(|u| u.borrow().as_ref().and_then(slint::Weak::upgrade));
        let Some(app) = app else { return };
        let looks = app.global::<Looks>();
        looks.set_emoji_busy(busy);
        looks.set_emoji_note(note.into());
        if let Some(font) = font {
            looks.set_emoji_font(font.into());
        }
    });
}

const RESTART: &str = "Restart Sup to see the change";

/// Run `job` on a thread, unless one runs already. It returns the font now
/// in place, or what to tell the user.
fn start(job: impl FnOnce() -> Result<&'static str, String> + Send + 'static) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    STOP.store(false, Ordering::Relaxed);
    show(true, "Preparing the font".into(), None);
    std::thread::spawn(move || {
        let done = job();
        BUSY.store(false, Ordering::Release);
        match done {
            Ok(font) => show(false, RESTART.into(), Some(font)),
            Err(why) => show(false, why, None),
        }
    });
}

/// Use the font at `path` from the next start.
pub fn choose(path: PathBuf) {
    start(move || save(read(&path).ok_or("Could not read the font")?));
}

/// Download WhatsApp's emoji and use them from the next start.
pub fn fetch() {
    start(|| {
        let file = whatsapp();
        let dir = download_dir();
        let mut shown = u64::MAX;
        let path = Client::plain()
            .download_until(&file, &dir, &STOP, &mut |got, total| {
                let percent = got * 100 / total.max(1);
                if percent != shown {
                    shown = percent;
                    let (got, total) = (file_size(got), file_size(total));
                    show(true, format!("Downloading: {got} of {total}"), None);
                }
            })
            .map_err(|e| match e {
                Error::Stopped => String::new(),
                Error::Io(_) => "Could not save the font".into(),
                e => e.to_string(),
            })?;
        show(true, "Preparing the font".into(), None);
        let font = read(&path).ok_or("Could not read the font")?;
        let done = save(font);
        let _ = std::fs::remove_dir_all(dir);
        done
    });
}

fn download_dir() -> PathBuf {
    sup_platform::data_dir().join("emoji-download")
}

/// End the work [`fetch`] or [`choose`] started. A download goes on from
/// there the next time.
pub fn stop() {
    STOP.store(true, Ordering::Relaxed);
}

/// Go back to the emoji Sup comes with from the next start.
pub fn clear_own() {
    if BUSY.load(Ordering::Acquire) {
        return;
    }
    let _ = std::fs::remove_dir_all(download_dir());
    match std::fs::remove_file(own_path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            show(false, "Could not delete the font".into(), None);
        }
        _ => show(false, RESTART.into(), Some("")),
    }
}

/// Register the font and put it first for emoji. Call once the platform
/// runs, for example after creating the first window, and before it renders.
pub fn install(app: &App) {
    UI.with(|u| *u.borrow_mut() = Some(app.as_weak()));
    let own = read(&own_path());
    if let Some(font) = &own {
        app.global::<Looks>().set_emoji_font(kind(font).into());
        // A font from before Sup rewrote them, or one put there by hand.
        if unfinished(font) {
            start(|| save(read(&own_path()).ok_or("Could not read the font")?));
        }
    }
    if std::env::var_os("SUP_SYSTEM_EMOJI").is_some() {
        return;
    }
    let own = own.filter(|f| usable(f)).is_some_and(|font| {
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
/// The boxes of a font that Sup rebuilt already have room for theirs.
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
    if bitmap_font::rebuilt(&font) {
        return font;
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
    fn a_font_of_big_pictures_is_rewritten_once() {
        let font = bitmap_font::tests::font();
        assert!(unfinished(&font));
        let ready = prepare(font).unwrap();
        assert!(usable(&ready) && !unfinished(&ready));
        assert_eq!(kind(&ready), "whatsapp");
        assert_eq!(prepare(ready.clone()).unwrap(), ready);
        // A rebuilt font's boxes already hold their pictures.
        let mac = bitmap_font::to_sbix(&bitmap_font::tests::font()).unwrap();
        assert_eq!(uncut(mac.clone()), mac);
        assert!(prepare(b"no font".to_vec()).is_none());
    }

    #[test]
    fn the_download_is_pinned() {
        let file = whatsapp();
        assert!(file.url.starts_with("https://github.com/"));
        assert!(file.url.ends_with(&file.file));
        assert_eq!(file.sha256.len(), 64);
        assert!(sup_update::manifest::safe_file_name(&file.file));
        assert_eq!(file_size(file.size), "27.4 MB", "Settings says 27 MB");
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
