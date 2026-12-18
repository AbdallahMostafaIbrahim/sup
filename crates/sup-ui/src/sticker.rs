//! Making WhatsApp stickers on this PC: from image files and from the
//! editor. A sticker is a 512 by 512 WebP with a transparent margin where
//! the picture is not square.
//!
//! Limits. From whatsapp-rust's `sticker_pack.rs`: stickers are 512 by 512
//! WebP. Its abprops leave non-square sending off, with a maximum aspect
//! ratio of 1.0. From WhatsApp's public sticker guidelines, not the
//! protocol sources: a static sticker stays under 100 KB and an animated
//! one under 500 KB. Sup keeps all of these.
//!
//! Static files are tried lossless first, then lossy at falling quality
//! until they fit. Animated GIF and WebP files keep up to [`MAX_FRAMES`]
//! frames; Sup writes the animated container itself, because the WebP
//! encoder writes single images.

use image::{AnimationDecoder, RgbaImage, imageops};
use std::io::Cursor;

/// The sticker's edge in pixels.
pub const EDGE: u32 = 512;
/// The largest static sticker, in bytes.
pub const STATIC_LIMIT: usize = 100 * 1024;
/// The largest animated sticker, in bytes.
pub const ANIMATED_LIMIT: usize = 500 * 1024;
/// Frames an animated sticker keeps. Longer animations drop frames evenly.
pub const MAX_FRAMES: usize = 48;
/// The shortest frame WhatsApp's guidelines allow, in milliseconds.
const MIN_FRAME_MS: u32 = 8;
/// Lossy qualities tried in turn when a sticker is too large.
const QUALITIES: [u8; 7] = [90, 80, 70, 60, 50, 40, 30];
/// Files larger than this are refused before decoding.
const MAX_INPUT: usize = 30 * 1024 * 1024;

/// A finished sticker file.
#[derive(Clone, Debug)]
pub struct Made {
    pub bytes: Vec<u8>,
    pub animated: bool,
}

/// A sticker from an image file: PNG, JPEG, WebP or GIF. Animated GIF and
/// WebP stay animated. Runs off the UI thread.
pub fn from_file(name: &str, bytes: &[u8]) -> Result<Made, String> {
    if bytes.len() > MAX_INPUT {
        return Err(format!("{name} is larger than 30 MB"));
    }
    if let Some(frames) = frames(bytes) {
        return animated(&frames).map_err(|e| format!("{name}: {e}"));
    }
    let image = crate::edit::decode(bytes).map_err(|_| format!("{name} is not an image"))?;
    still(&image.into_rgba8()).map_err(|e| format!("{name}: {e}"))
}

/// A static sticker from pixels, such as the editor's render.
pub fn still(image: &RgbaImage) -> Result<Made, String> {
    let canvas = square(image);
    let bytes = encode_fitting(&canvas, STATIC_LIMIT)?;
    Ok(Made {
        bytes,
        animated: false,
    })
}

/// The picture fitted into a transparent 512 by 512 square, centered.
pub fn square(image: &RgbaImage) -> RgbaImage {
    let (w, h) = image.dimensions();
    let scale = EDGE as f32 / w.max(h).max(1) as f32;
    let (fw, fh) = (
        ((w as f32 * scale).round() as u32).clamp(1, EDGE),
        ((h as f32 * scale).round() as u32).clamp(1, EDGE),
    );
    let fitted = if (fw, fh) == (w, h) {
        image.clone()
    } else {
        imageops::resize(image, fw, fh, imageops::FilterType::Lanczos3)
    };
    let mut canvas = RgbaImage::new(EDGE, EDGE);
    imageops::overlay(
        &mut canvas,
        &fitted,
        i64::from((EDGE - fw) / 2),
        i64::from((EDGE - fh) / 2),
    );
    canvas
}

/// Lossless when it fits, else the best lossy quality that fits.
fn encode_fitting(canvas: &RgbaImage, limit: usize) -> Result<Vec<u8>, String> {
    let lossless = encode(canvas, None)?;
    if lossless.len() <= limit {
        return Ok(lossless);
    }
    for q in QUALITIES {
        let lossy = encode(canvas, Some(q))?;
        if lossy.len() <= limit {
            return Ok(lossy);
        }
    }
    Err(format!("it stays over {} KB as a sticker", limit / 1024))
}

/// One WebP image: lossless, or lossy at a quality.
fn encode(canvas: &RgbaImage, quality: Option<u8>) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    let mut encoder = image_webp::WebPEncoder::new(&mut out);
    if let Some(q) = quality {
        let mut params = image_webp::EncoderParams::default();
        params.use_lossy = true;
        params.lossy_quality = q;
        encoder.set_params(params);
    }
    encoder
        .encode(
            canvas.as_raw(),
            canvas.width(),
            canvas.height(),
            image_webp::ColorType::Rgba8,
        )
        .map_err(|_| "it could not be encoded".to_string())?;
    Ok(out)
}

/// The frames of an animated GIF or WebP, with their delays in
/// milliseconds. None for a still image.
pub(crate) fn frames(bytes: &[u8]) -> Option<Vec<(RgbaImage, u32)>> {
    let decoded: Vec<image::Frame> = if bytes.starts_with(b"GIF8") {
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
        decoder
            .into_frames()
            .take(600)
            .collect::<Result<_, _>>()
            .ok()?
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
        if !decoder.has_animation() {
            return None;
        }
        decoder
            .into_frames()
            .take(600)
            .collect::<Result<_, _>>()
            .ok()?
    } else {
        return None;
    };
    if decoded.len() < 2 {
        return None;
    }
    Some(
        decoded
            .into_iter()
            .map(|f| {
                let (n, d) = f.delay().numer_denom_ms();
                let ms = (n / d.max(1)).max(MIN_FRAME_MS);
                (f.into_buffer(), ms)
            })
            .collect(),
    )
}

/// Keep at most [`MAX_FRAMES`] frames, adding the delays of the ones left
/// out to the frame before them, so the animation keeps its length.
fn thin(frames: &[(RgbaImage, u32)]) -> Vec<(&RgbaImage, u32)> {
    let n = frames.len();
    if n <= MAX_FRAMES {
        return frames.iter().map(|(f, d)| (f, *d)).collect();
    }
    let mut out: Vec<(&RgbaImage, u32)> = vec![];
    for (i, (f, d)) in frames.iter().enumerate() {
        let slot = i * MAX_FRAMES / n;
        if out.len() <= slot {
            out.push((f, *d));
        } else if let Some(last) = out.last_mut() {
            last.1 += d;
        }
    }
    out
}

/// An animated sticker from decoded frames.
fn animated(frames: &[(RgbaImage, u32)]) -> Result<Made, String> {
    let frames: Vec<(RgbaImage, u32)> = thin(frames)
        .into_iter()
        .map(|(f, d)| (square(f), d))
        .collect();
    let mut last = Err("it could not be encoded".to_string());
    for q in QUALITIES {
        let bytes = animation(&frames, q)?;
        if bytes.len() <= ANIMATED_LIMIT {
            return Ok(Made {
                bytes,
                animated: true,
            });
        }
        last = Err(format!(
            "it stays over {} KB as an animated sticker",
            ANIMATED_LIMIT / 1024
        ));
    }
    last
}

fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(tag);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

fn u24(v: u32) -> [u8; 3] {
    let b = v.to_le_bytes();
    [b[0], b[1], b[2]]
}

/// The image chunks of a single-image WebP file: ALPH and VP8, or VP8L.
fn image_chunks(file: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut at = 12;
    while at + 8 <= file.len() {
        let size =
            u32::from_le_bytes([file[at + 4], file[at + 5], file[at + 6], file[at + 7]]) as usize;
        let end = (at + 8 + size).min(file.len());
        let tag = &file[at..at + 4];
        if tag == b"ALPH" || tag == b"VP8 " || tag == b"VP8L" {
            out.extend_from_slice(&file[at..end]);
            if size % 2 == 1 {
                out.push(0);
            }
        }
        at = end + (size & 1);
    }
    out
}

/// An animated WebP: VP8X, ANIM, then one full-canvas ANMF per frame.
fn animation(frames: &[(RgbaImage, u32)], quality: u8) -> Result<Vec<u8>, String> {
    let mut body = b"WEBP".to_vec();
    let mut vp8x = vec![0x10 | 0x02, 0, 0, 0];
    vp8x.extend(u24(EDGE - 1));
    vp8x.extend(u24(EDGE - 1));
    chunk(&mut body, b"VP8X", &vp8x);
    // A transparent background, looping forever.
    chunk(&mut body, b"ANIM", &[0, 0, 0, 0, 0, 0]);
    for (frame, ms) in frames {
        let still = encode(frame, Some(quality))?;
        let mut anmf = vec![];
        anmf.extend(u24(0));
        anmf.extend(u24(0));
        anmf.extend(u24(EDGE - 1));
        anmf.extend(u24(EDGE - 1));
        anmf.extend(u24((*ms).min(0xFF_FFFF)));
        // Replace the canvas each frame, without blending.
        anmf.push(0x02);
        anmf.extend(image_chunks(&still));
        chunk(&mut body, b"ANMF", &anmf);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(w: u32, h: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                ((x ^ y) & 0xff) as u8,
            ])
        });
        let mut out = Cursor::new(vec![]);
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn gif(frames: u32) -> Vec<u8> {
        let mut out = vec![];
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut out);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for i in 0..frames {
                let img = RgbaImage::from_fn(64, 40, |x, _| {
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
    }

    #[test]
    fn a_wide_photo_becomes_a_square_sticker_under_the_limit() {
        let made = from_file("wide.png", &photo(1600, 900)).unwrap();
        assert!(!made.animated);
        assert!(made.bytes.len() <= STATIC_LIMIT, "{}", made.bytes.len());
        let back = image::load_from_memory(&made.bytes).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (EDGE, EDGE));
        // The margin above and below a wide picture is transparent.
        assert_eq!(back.get_pixel(256, 2)[3], 0);
        assert!(back.get_pixel(256, 256)[3] > 200);
    }

    #[test]
    fn a_noisy_photo_falls_back_to_lossy_quality() {
        // Noise defeats lossless compression.
        let mut seed = 7u32;
        let image = RgbaImage::from_fn(EDGE, EDGE, |_, _| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let b = seed.to_le_bytes();
            image::Rgba([b[1], b[2], b[3], 255])
        });
        let made = still(&image).unwrap();
        assert!(made.bytes.len() <= STATIC_LIMIT);
        assert!(made.bytes.windows(4).any(|w| w == b"VP8 "), "lossy");
    }

    #[test]
    fn gifs_stay_animated_and_decode_back() {
        let made = from_file("wave.gif", &gif(6)).unwrap();
        assert!(made.animated);
        assert!(made.bytes.len() <= ANIMATED_LIMIT);
        let a = crate::media::animation(&made.bytes, 128).unwrap();
        assert_eq!(a.step_ms, 100);
        let decoder =
            image::codecs::webp::WebPDecoder::new(Cursor::new(made.bytes.as_slice())).unwrap();
        assert!(decoder.has_animation());
        assert_eq!(decoder.into_frames().count(), 6);
    }

    #[test]
    fn long_animations_keep_their_length_with_fewer_frames() {
        let frames: Vec<(RgbaImage, u32)> = (0..100).map(|_| (RgbaImage::new(4, 4), 10)).collect();
        let kept = thin(&frames);
        assert_eq!(kept.len(), MAX_FRAMES);
        assert_eq!(kept.iter().map(|(_, d)| d).sum::<u32>(), 1000);
    }

    #[test]
    fn non_images_are_refused_by_name() {
        let e = from_file("notes.txt", b"hello").unwrap_err();
        assert!(e.contains("notes.txt"), "{e}");
    }
}
