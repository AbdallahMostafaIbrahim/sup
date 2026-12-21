//! Files waiting to be sent: from the + menu, a paste or a drop.
//! Each one gets a kind, a MIME type and, for photos, a small JPEG
//! thumbnail that travels with the message. Photos also get a working copy
//! for the editor; see `edit.rs`.

use crate::edit;
use std::{path::Path, sync::Arc};
use sup_core::{MediaInfo, MediaKind, file_size, mime_for};

/// The largest file Sup sends: WhatsApp's limit for documents, 2 GB.
pub const MAX_BYTES: u64 = sup_engine::MAX_SEND_BYTES;
/// Files larger than this stay on disk until they are sent: the tray keeps
/// the path, and the engine streams the file into the cache.
pub const STREAM_BYTES: u64 = 64 * 1024 * 1024;
/// Files larger than this go as documents. Sup's choice, not a WhatsApp
/// rule: a document needs no preview and plays in any app.
pub const MEDIA_MAX_BYTES: u64 = 100 * 1024 * 1024;
/// The long edge of the thumbnail sent with a photo.
const THUMB_EDGE: u32 = 96;
/// The long edge of the preview in the attachment tray.
const PREVIEW_EDGE: u32 = 160;

/// A file staged in the composer.
#[derive(Clone)]
pub struct Staged {
    pub media: MediaInfo,
    /// The file's contents. Empty for a large file, which stays at
    /// `source` until it is sent.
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
        let kind = match self.media.kind {
            MediaKind::Video if self.media.gif => "GIF",
            // This PC could not turn an animated GIF into a video.
            MediaKind::Document if self.media.mime == "image/gif" => "GIF, sent as a file",
            kind => kind.label(),
        };
        format!("{kind}  ·  {}", file_size(self.media.size))
    }

    /// Whether the file stays on disk until it is sent.
    pub fn streamed(&self) -> bool {
        self.bytes.is_empty() && self.source.is_some()
    }
}

/// What goes to the engine: the bytes, or the path of a large file.
pub enum Payload {
    Bytes(Vec<u8>),
    File(std::path::PathBuf),
}

/// Why a file of `size` bytes cannot be sent, if it cannot.
pub fn too_large(name: &str, size: u64) -> Option<String> {
    (size > MAX_BYTES).then(|| format!("{name} is larger than 2 GB, the most WhatsApp sends"))
}

/// Move the item at `from` to `to` in place, as a drag or Alt+arrow in
/// the tray does. Out-of-range indexes change nothing. Returns where the
/// item ended up.
pub fn reorder<T>(items: &mut Vec<T>, from: usize, to: usize) -> Option<usize> {
    if from >= items.len() {
        return None;
    }
    let to = to.min(items.len() - 1);
    let item = items.remove(from);
    items.insert(to, item);
    Some(to)
}

/// The index a tray item dropped with its center at `center` takes: the
/// number of other items whose centers lie before it. `widths` are the
/// items' widths, `gap` the space between them.
pub fn drop_index(widths: &[f32], gap: f32, from: usize, center: f32) -> usize {
    let mut x = 0.0;
    let mut before = 0;
    for (i, w) in widths.iter().enumerate() {
        if i != from && x + w / 2.0 < center {
            before += 1;
        }
        x += w + gap;
    }
    before
}

/// The kind a file is sent as.
pub fn kind_for(name: &str) -> MediaKind {
    match mime_for(name) {
        // An animated GIF goes as a video; see `from_bytes`.
        "image/jpeg" | "image/png" | "image/webp" | "image/gif" => MediaKind::Photo,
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
    if let Some(e) = too_large(&name, size) {
        return Err(e);
    }
    if size == 0 {
        return Err(format!("{name} is empty"));
    }
    if size > STREAM_BYTES {
        return Ok(on_disk(&name, path, size));
    }
    let bytes = std::fs::read(path).map_err(|_| format!("Could not read {name}"))?;
    let mut staged = from_bytes(&name, bytes)?;
    staged.source = Some(path.to_path_buf());
    Ok(staged)
}

/// Read a file to send as a document, whatever it is. A photo or video
/// keeps its bytes and name: no editor, no compression, no conversion.
/// Runs off the UI thread.
pub fn load_document(path: &Path) -> Result<Staged, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "File".into());
    let size = std::fs::metadata(path)
        .map_err(|_| format!("Could not read {name}"))?
        .len();
    if let Some(e) = too_large(&name, size) {
        return Err(e);
    }
    if size == 0 {
        return Err(format!("{name} is empty"));
    }
    if size > STREAM_BYTES {
        let mut staged = on_disk(&name, path, size);
        staged.media.kind = MediaKind::Document;
        return Ok(staged);
    }
    let bytes = std::fs::read(path).map_err(|_| format!("Could not read {name}"))?;
    let mut staged = document_from_bytes(&name, bytes)?;
    staged.source = Some(path.to_path_buf());
    Ok(staged)
}

/// File contents to send as a document. A photo gets a small thumbnail,
/// as WhatsApp shows on an image document.
pub fn document_from_bytes(name: &str, bytes: Vec<u8>) -> Result<Staged, String> {
    if bytes.is_empty() {
        return Err(format!("{name} is empty"));
    }
    let mime = mime_for(name);
    let thumbnail = if mime.starts_with("image/") {
        edit::decode(&bytes)
            .map(|image| jpeg_thumbnail(&image))
            .unwrap_or_default()
    } else {
        vec![]
    };
    Ok(Staged {
        media: MediaInfo {
            kind: MediaKind::Document,
            mime: mime.into(),
            size: bytes.len() as u64,
            file_name: name.into(),
            thumbnail,
            ..Default::default()
        },
        bytes,
        preview: None,
        work: None,
        session: edit::Session::default(),
        caption: String::new(),
        source: None,
    })
}

/// Whether a staged file was picked as a document although it would
/// otherwise go as a photo, video or audio. Restoring the tray after a
/// restart keeps that choice.
pub fn picked_as_document(item: &Staged) -> bool {
    item.media.kind == MediaKind::Document && kind_for(&item.media.file_name) != MediaKind::Document
}

/// A large file kept on disk. It gets no preview; one over
/// [`MEDIA_MAX_BYTES`] goes as a document.
fn on_disk(name: &str, path: &Path, size: u64) -> Staged {
    let mut kind = kind_for(name);
    if kind == MediaKind::Photo || size > MEDIA_MAX_BYTES {
        kind = MediaKind::Document;
    }
    Staged {
        media: MediaInfo {
            kind,
            mime: mime_for(name).into(),
            size,
            file_name: name.into(),
            ..Default::default()
        },
        bytes: vec![],
        preview: None,
        work: None,
        session: edit::Session::default(),
        caption: String::new(),
        source: Some(path.to_path_buf()),
    }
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
    // An animated GIF goes as WhatsApp sends it: a looping MP4. When this
    // PC cannot make one, it goes as a file.
    if media.mime == "image/gif"
        && let Some(frames) = crate::sticker::frames(&bytes)
    {
        return Ok(match crate::video::gif_to_mp4(&frames) {
            Ok(video) => {
                let first = image::DynamicImage::ImageRgba8(video.first);
                let small = first.thumbnail(PREVIEW_EDGE, PREVIEW_EDGE).to_rgba8();
                Staged {
                    media: MediaInfo {
                        kind: MediaKind::Video,
                        mime: "video/mp4".into(),
                        size: video.bytes.len() as u64,
                        duration: video.seconds,
                        width: video.width,
                        height: video.height,
                        thumbnail: jpeg_thumbnail(&first),
                        gif: true,
                        ..Default::default()
                    },
                    bytes: video.bytes,
                    preview: Some(pixels(&small)),
                    work: None,
                    session: edit::Session::default(),
                    caption: String::new(),
                    source: None,
                }
            }
            Err(_) => Staged {
                media: MediaInfo {
                    kind: MediaKind::Document,
                    ..media
                },
                bytes,
                preview: None,
                work: None,
                session: edit::Session::default(),
                caption: String::new(),
                source: None,
            },
        });
    }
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
pub fn prepare(item: Staged, hd: bool) -> Result<(MediaInfo, Payload), String> {
    if item.streamed() {
        let path = item.source.unwrap_or_default();
        // The file may have changed since it was added.
        let size = std::fs::metadata(&path)
            .map_err(|_| format!("{} is no longer there", item.media.file_name))?
            .len();
        if let Some(e) = too_large(&item.media.file_name, size) {
            return Err(e);
        }
        let mut media = item.media;
        media.size = size;
        return Ok((media, Payload::File(path)));
    }
    if item.media.kind != MediaKind::Photo || item.work.is_none() {
        return Ok((item.media, Payload::Bytes(item.bytes)));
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
    Ok((media, Payload::Bytes(out.bytes)))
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

#[cfg(test)]
mod stream_tests {
    use super::*;

    #[test]
    fn large_files_stay_on_disk_and_the_limit_is_two_gigabytes() {
        let dir = std::env::temp_dir().join(format!("sup-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let small = dir.join("notes.pdf");
        std::fs::write(&small, b"%PDF-1.4 synthetic").unwrap();
        let s = load(&small).unwrap();
        assert!(!s.streamed() && !s.bytes.is_empty());
        // A sparse-free large file would take real disk space, so the
        // limit is checked on its own.
        assert!(too_large("big.mp4", MAX_BYTES).is_none());
        assert_eq!(
            too_large("big.mp4", MAX_BYTES + 1).unwrap(),
            "big.mp4 is larger than 2 GB, the most WhatsApp sends"
        );
        let big = on_disk("clip.mp4", &small, MEDIA_MAX_BYTES + 1);
        assert!(big.streamed());
        assert_eq!(
            big.media.kind,
            MediaKind::Document,
            "large media goes as a document"
        );
        assert_eq!(
            big.meta(),
            format!("Document  ·  {}", file_size(MEDIA_MAX_BYTES + 1))
        );
        let video = on_disk("clip.mp4", &small, STREAM_BYTES + 1);
        assert_eq!(video.media.kind, MediaKind::Video);
        // Sending reads the size again and passes the path, not the bytes.
        let (media, payload) = prepare(video, true).unwrap();
        assert_eq!(media.size, 18);
        assert!(matches!(payload, Payload::File(p) if p == small));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_tray_reorders_by_index_and_by_drop_position() {
        let mut items = vec!['a', 'b', 'c', 'd'];
        assert_eq!(reorder(&mut items, 0, 2), Some(2));
        assert_eq!(items, ['b', 'c', 'a', 'd']);
        assert_eq!(reorder(&mut items, 3, 99), Some(3), "clamped to the end");
        assert_eq!(reorder(&mut items, 9, 0), None);
        // Two photos and a document: 64, 64 and 196 px wide, 8 px apart.
        let widths = [64.0, 64.0, 196.0];
        assert_eq!(drop_index(&widths, 8.0, 0, 32.0), 0, "dropped where it was");
        assert_eq!(
            drop_index(&widths, 8.0, 0, 110.0),
            1,
            "past the second photo"
        );
        assert_eq!(drop_index(&widths, 8.0, 0, 300.0), 2, "past the document");
        assert_eq!(
            drop_index(&widths, 8.0, 2, 10.0),
            0,
            "the document to the front"
        );
    }
}
