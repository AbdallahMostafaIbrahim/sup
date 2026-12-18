//! Files waiting to be sent: from the paperclip picker, a paste or a drop.
//! Each one gets a kind, a MIME type and, for photos, a small JPEG
//! thumbnail that travels with the message. Photos also get a working copy
//! for the editor; see `edit.rs`.

use crate::edit;
use std::{path::Path, sync::Arc};
use sup_core::{MediaInfo, MediaKind, file_size, mime_for};

/// The largest file Sup sends. WhatsApp allows more for documents; Sup
/// holds files in memory while it sends them, so it stops here for now.
pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
/// The long edge of the thumbnail sent with a photo.
const THUMB_EDGE: u32 = 96;
/// The long edge of the preview in the attachment tray.
const PREVIEW_EDGE: u32 = 160;

/// A file staged in the composer.
#[derive(Clone)]
pub struct Staged {
    pub media: MediaInfo,
    pub bytes: Vec<u8>,
    /// The tray preview for photos.
    pub preview: Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>,
    /// The editor's upright working copy, for photos.
    pub work: Option<Arc<image::RgbaImage>>,
    /// Edits made in the editor, with undo.
    pub session: edit::Session,
    /// The caption typed in the editor.
    pub caption: String,
    /// The file it came from. Sup keeps this path, not a copy, so the tray
    /// comes back after a restart. None for a pasted image.
    pub source: Option<std::path::PathBuf>,
}

impl Staged {
    /// The tray's second line: kind and size.
    pub fn meta(&self) -> String {
        format!(
            "{}  ·  {}",
            self.media.kind.label(),
            file_size(self.bytes.len() as u64)
        )
    }
}

/// The kind a file is sent as.
pub fn kind_for(name: &str) -> MediaKind {
    match mime_for(name) {
        "image/jpeg" | "image/png" | "image/webp" => MediaKind::Photo,
        "video/mp4" => MediaKind::Video,
        m if m.starts_with("audio/") => MediaKind::Audio,
        _ => MediaKind::Document,
    }
}

/// Read and prepare a file. Runs off the UI thread.
pub fn load(path: &Path) -> Result<Staged, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "File".into());
    let size = std::fs::metadata(path)
        .map_err(|_| format!("Could not read {name}"))?
        .len();
    if size > MAX_BYTES {
        return Err(format!("{name} is larger than 100 MB"));
    }
    let bytes = std::fs::read(path).map_err(|_| format!("Could not read {name}"))?;
    let mut staged = from_bytes(&name, bytes)?;
    staged.source = Some(path.to_path_buf());
    Ok(staged)
}

/// Prepare file contents with a name.
pub fn from_bytes(name: &str, bytes: Vec<u8>) -> Result<Staged, String> {
    if bytes.is_empty() {
        return Err(format!("{name} is empty"));
    }
    let mut kind = kind_for(name);
    let mut media = MediaInfo {
        kind,
        mime: mime_for(name).into(),
        size: bytes.len() as u64,
        file_name: name.into(),
        ..Default::default()
    };
    let mut preview = None;
    let mut work = None;
    if kind == MediaKind::Photo {
        // Upright, as the EXIF orientation says.
        match edit::decode(&bytes) {
            Ok(image) => {
                media.width = image.width();
                media.height = image.height();
                media.thumbnail = jpeg_thumbnail(&image);
                let small = image.thumbnail(PREVIEW_EDGE, PREVIEW_EDGE).to_rgba8();
                preview = Some(slint::SharedPixelBuffer::clone_from_slice(
                    small.as_raw(),
                    small.width(),
                    small.height(),
                ));
                work = Some(Arc::new(edit::working_copy(&image)));
                // Photos carry no file name, as on the phone.
                media.file_name.clear();
            }
            // Not a readable image: send it as a document instead.
            Err(_) => {
                kind = MediaKind::Document;
                media.kind = kind;
                media.mime = "application/octet-stream".into();
            }
        }
    }
    Ok(Staged {
        media,
        bytes,
        preview,
        work,
        session: edit::Session::default(),
        caption: String::new(),
        source: None,
    })
}

/// A preview buffer for an image.
pub fn pixels(image: &image::RgbaImage) -> slint::SharedPixelBuffer<slint::Rgba8Pixel> {
    slint::SharedPixelBuffer::clone_from_slice(image.as_raw(), image.width(), image.height())
}

/// The message to send for a staged file: photos go through the editor's
/// renderer, which applies the edits, keeps the size limit and strips EXIF.
/// Other files go as they are. Runs off the UI thread.
pub fn prepare(item: Staged, hd: bool) -> Result<(MediaInfo, Vec<u8>), String> {
    if item.media.kind != MediaKind::Photo || item.work.is_none() {
        return Ok((item.media, item.bytes));
    }
    let out = edit::export(&item.bytes, &item.session.edits, hd)?;
    let media = MediaInfo {
        kind: MediaKind::Photo,
        mime: if out.png { "image/png" } else { "image/jpeg" }.into(),
        size: out.bytes.len() as u64,
        width: out.width,
        height: out.height,
        thumbnail: jpeg_thumbnail(&image::DynamicImage::ImageRgba8(out.image)),
        ..Default::default()
    };
    Ok((media, out.bytes))
}

/// A pasted image: RGBA pixels from the clipboard, sent as PNG.
pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Staged, String> {
    let image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "The pasted image could not be read".to_string())?;
    let mut png = std::io::Cursor::new(vec![]);
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| "The pasted image could not be read".to_string())?;
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    from_bytes(&format!("Pasted {stamp}.png"), png.into_inner())
}

fn jpeg_thumbnail(image: &image::DynamicImage) -> Vec<u8> {
    let small = image.thumbnail(THUMB_EDGE, THUMB_EDGE).to_rgb8();
    let mut out = std::io::Cursor::new(vec![]);
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 60);
    match small.write_with_encoder(encoder) {
        Ok(()) => out.into_inner(),
        Err(_) => vec![],
    }
}

/// A synthetic photo for mock mode and tests: a soft gradient.
pub fn sample_png(width: u32, height: u32, hue: u8) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        let fx = x as f32 / width as f32;
        let fy = y as f32 / height as f32;
        image::Rgb([
            (40.0 + 180.0 * fx) as u8 ^ hue,
            (60.0 + 120.0 * fy) as u8,
            (150.0 + 80.0 * (1.0 - fx)) as u8,
        ])
    });
    let mut out = std::io::Cursor::new(vec![]);
    let _ = image::DynamicImage::ImageRgb8(image).write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

/// A synthetic sticker for mock mode and tests: a WebP circle.
pub fn sample_webp(edge: u32) -> Vec<u8> {
    let c = edge as f32 / 2.0;
    let image = image::RgbaImage::from_fn(edge, edge, |x, y| {
        let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
        if d < c * 0.9 {
            image::Rgba([255, 204, 77, 255])
        } else {
            image::Rgba([0, 0, 0, 0])
        }
    });
    let mut out = vec![];
    let _ = image::codecs::webp::WebPEncoder::new_lossless(&mut out).encode(
        image.as_raw(),
        edge,
        edge,
        image::ExtendedColorType::Rgba8,
    );
    out
}

/// A synthetic sticker that names a pack in its EXIF chunk, as sticker
/// apps write it: a rounded square in `color` with a darker dot.
pub fn sample_pack_sticker(edge: u32, color: [u8; 3], pack: &sup_store::PackInfo) -> Vec<u8> {
    let c = edge as f32 / 2.0;
    let image = image::RgbaImage::from_fn(edge, edge, |x, y| {
        let (dx, dy) = ((x as f32 - c).abs(), (y as f32 - c).abs());
        let corner = ((dx - c * 0.55).max(0.0).powi(2) + (dy - c * 0.55).max(0.0).powi(2)).sqrt();
        let dot = ((x as f32 - c * 1.25).powi(2) + (y as f32 - c * 0.8).powi(2)).sqrt();
        if dot < c * 0.16 {
            image::Rgba([color[0] / 3, color[1] / 3, color[2] / 3, 255])
        } else if corner < c * 0.3 && dx < c * 0.85 && dy < c * 0.85 {
            image::Rgba([color[0], color[1], color[2], 255])
        } else {
            image::Rgba([0, 0, 0, 0])
        }
    });
    let mut out = vec![];
    let mut encoder = image_webp::WebPEncoder::new(&mut out);
    encoder.set_exif_metadata(sup_store::pack_exif(pack, &["🙂"]));
    let _ = encoder.encode(image.as_raw(), edge, edge, image_webp::ColorType::Rgba8);
    out
}

/// A synthetic animated WebP sticker: a mint disc with a dot circling it,
/// `frames` frames of 80 ms. Each frame is a lossless VP8L image inside an
/// ANMF chunk.
pub fn sample_animated_webp(edge: u32, frames: u32) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, tag: &[u8], data: &[u8]) {
        out.extend_from_slice(tag);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
    }
    let u24 = |v: u32| v.to_le_bytes()[..3].to_vec();
    let c = edge as f32 / 2.0;
    let mut body = b"WEBP".to_vec();
    let mut vp8x = vec![0x10 | 0x02, 0, 0, 0];
    vp8x.extend(u24(edge - 1));
    vp8x.extend(u24(edge - 1));
    chunk(&mut body, b"VP8X", &vp8x);
    chunk(&mut body, b"ANIM", &[0, 0, 0, 0, 0, 0]);
    for f in 0..frames {
        let angle = f as f32 / frames as f32 * std::f32::consts::TAU;
        let (dx, dy) = (c + angle.cos() * c * 0.62, c + angle.sin() * c * 0.62);
        let image = image::RgbaImage::from_fn(edge, edge, |x, y| {
            let (x, y) = (x as f32, y as f32);
            let d = ((x - c).powi(2) + (y - c).powi(2)).sqrt();
            let dot = ((x - dx).powi(2) + (y - dy).powi(2)).sqrt();
            if dot < c * 0.2 {
                image::Rgba([255, 214, 102, 255])
            } else if d < c * 0.85 {
                image::Rgba([98, 223, 185, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        let mut still = vec![];
        let _ = image::codecs::webp::WebPEncoder::new_lossless(&mut still).encode(
            image.as_raw(),
            edge,
            edge,
            image::ExtendedColorType::Rgba8,
        );
        // The still file is RIFF, size, WEBP, then one VP8L chunk.
        let vp8l = still.get(12..).unwrap_or_default();
        let mut anmf = vec![];
        anmf.extend(u24(0));
        anmf.extend(u24(0));
        anmf.extend(u24(edge - 1));
        anmf.extend(u24(edge - 1));
        anmf.extend(u24(80));
        anmf.push(0x02);
        anmf.extend_from_slice(vp8l);
        chunk(&mut body, b"ANMF", &anmf);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

/// A JPEG thumbnail of image bytes, for synthetic messages.
pub fn thumbnail_of(bytes: &[u8]) -> Vec<u8> {
    image::load_from_memory(bytes)
        .map(|i| jpeg_thumbnail(&i))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photos_get_size_thumbnail_and_preview() {
        let staged = from_bytes("beach.PNG", sample_png(400, 300, 0)).unwrap();
        assert_eq!(staged.media.kind, MediaKind::Photo);
        assert_eq!((staged.media.width, staged.media.height), (400, 300));
        assert_eq!(
            &staged.media.thumbnail[..2],
            &[0xFF, 0xD8],
            "a JPEG thumbnail"
        );
        assert!(staged.media.file_name.is_empty());
        let preview = staged.preview.unwrap();
        assert_eq!(preview.width().max(preview.height()), 160);
    }

    #[test]
    fn other_files_go_as_documents_audio_or_video() {
        let doc = from_bytes("تقرير Q3.pdf", b"%PDF-1.4".to_vec()).unwrap();
        assert_eq!(doc.media.kind, MediaKind::Document);
        assert_eq!(doc.media.file_name, "تقرير Q3.pdf");
        assert_eq!(doc.media.mime, "application/pdf");
        assert!(doc.meta().starts_with("Document"));
        assert_eq!(kind_for("clip.mp4"), MediaKind::Video);
        assert_eq!(kind_for("song.mp3"), MediaKind::Audio);
        // A broken image goes as a document.
        let broken = from_bytes("fake.jpg", b"not a jpeg".to_vec()).unwrap();
        assert_eq!(broken.media.kind, MediaKind::Document);
        assert!(from_bytes("empty.txt", vec![]).is_err());
    }

    #[test]
    fn pasted_pixels_become_a_png_photo() {
        let staged = from_rgba(2, 2, vec![255; 16]).unwrap();
        assert_eq!(staged.media.kind, MediaKind::Photo);
        assert_eq!(staged.media.mime, "image/png");
        assert!(from_rgba(3, 3, vec![0; 4]).is_err());
        let sticker = sample_webp(64);
        assert_eq!(&sticker[..4], b"RIFF");
        assert!(crate::media::pixels(&sticker, 512).is_some());
    }
}
