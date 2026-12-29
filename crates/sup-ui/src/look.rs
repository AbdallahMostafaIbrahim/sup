//! Files as an assistant sees them: photos, video frames and PDF pages as
//! JPEGs of a size a model reads well, and sound as WAV. It runs on a
//! blocking thread of the MCP server, never on the UI thread.

use crate::{audio, edit, pdf, sticker, video, voice};
use image::{DynamicImage, RgbaImage, imageops::FilterType};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::time::Duration;
use sup_core::{MediaInfo, MediaKind};
use sup_mcp::{Look, Looked, Picture};

/// The longer side of a photo, a page and a frame unless the call says.
const PHOTO: u32 = 1568;
const PAGE: u32 = 1400;
const FRAME: u32 = 768;
/// The longest sound turned into WAV. Two hours are 230 MB.
const SOUND: Duration = Duration::from_secs(2 * 3600);
/// What speech-to-text programs expect.
const RATE: u32 = sup_speech::RATE;

pub fn look(media: &MediaInfo, bytes: &[u8], ask: &Look) -> Result<Looked, String> {
    if pdf::looks_like_pdf(bytes) {
        return pages(bytes, ask);
    }
    if media.kind == MediaKind::Video || media.mime.starts_with("video/") {
        return frames(bytes, &media.mime, ask);
    }
    if media.lottie {
        // A vector animation. Its still is all Sup draws.
        return still(&media.thumbnail, ask);
    }
    if let Some(all) = sticker::frames(bytes) {
        return animation(all, ask);
    }
    still(bytes, ask).map_err(|_| {
        "Sup cannot draw this kind of file. get_media returns it and save_media saves it".into()
    })
}

fn still(bytes: &[u8], ask: &Look) -> Result<Looked, String> {
    let picture = shrink(edit::decode(bytes)?, ask, PHOTO)?;
    Ok(Looked {
        pictures: vec![picture],
        ..Default::default()
    })
}

/// Cut out the part asked for, fit it and encode it. A cut-out is drawn
/// from full size, so it shows more than the whole picture did.
fn shrink(image: DynamicImage, ask: &Look, edge: u32) -> Result<Picture, String> {
    let image = match ask.crop {
        None => image,
        Some([x, y, w, h]) => {
            let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
            let (left, top) = ((x * iw) as u32, (y * ih) as u32);
            let wide = ((w * iw).round() as u32).min(image.width().saturating_sub(left));
            let tall = ((h * ih).round() as u32).min(image.height().saturating_sub(top));
            if wide == 0 || tall == 0 {
                return Err("The crop lies outside the picture".into());
            }
            image.crop_imm(left, top, wide, tall)
        }
    };
    let edge = ask.edge.unwrap_or(edge);
    let image = if image.width().max(image.height()) > edge {
        image.resize(edge, edge, FilterType::Triangle)
    } else {
        image
    };
    // JPEG has no transparency, so stickers go on white.
    let rgba = image.into_rgba8();
    let mut flat = image::RgbImage::new(rgba.width(), rgba.height());
    for (to, from) in flat.pixels_mut().zip(rgba.pixels()) {
        let a = u32::from(from[3]);
        for c in 0..3 {
            to[c] = ((u32::from(from[c]) * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    let mut jpeg = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82)
        .encode_image(&flat)
        .map_err(|_| "Sup could not encode this picture".to_string())?;
    Ok(Picture {
        jpeg,
        width: flat.width(),
        height: flat.height(),
        ..Default::default()
    })
}

fn image(pixels: &SharedPixelBuffer<Rgba8Pixel>) -> Result<DynamicImage, String> {
    RgbaImage::from_raw(pixels.width(), pixels.height(), pixels.as_bytes().to_vec())
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| "Sup could not read this picture".into())
}

/// `n` times, each in the middle of its share of the part asked for.
fn times(ask: &Look, length: f64) -> Result<Vec<f64>, String> {
    let to = ask.to.unwrap_or(length).min(length);
    if ask.from > to || (ask.from >= to && length > 0.0) {
        return Err(format!(
            "This part is empty. The whole length is {length:.1} seconds"
        ));
    }
    let share = (to - ask.from) / ask.frames as f64;
    Ok((0..ask.frames)
        .map(|i| ask.from + share * (i as f64 + 0.5))
        .collect())
}

fn frames(bytes: &[u8], mime: &str, ask: &Look) -> Result<Looked, String> {
    let mut wrong = None;
    let at = |length: Duration| match times(ask, length.as_secs_f64()) {
        Ok(list) => list.into_iter().map(Duration::from_secs_f64).collect(),
        Err(e) => {
            wrong = Some(e);
            vec![]
        }
    };
    // Cropping needs the whole frame.
    let edge = if ask.crop.is_some() {
        u32::MAX
    } else {
        ask.edge.unwrap_or(FRAME)
    };
    let (list, length) = video::stills(bytes, mime, at, edge)?;
    if let Some(e) = wrong {
        return Err(e);
    }
    if list.is_empty() {
        return Err("Sup could not read this video".into());
    }
    let mut pictures = vec![];
    for (at, pixels) in list {
        pictures.push(Picture {
            at: Some(at.as_secs_f64()),
            ..shrink(image(&pixels)?, ask, FRAME)?
        });
    }
    Ok(Looked {
        pictures,
        seconds: Some(length.as_secs_f64()),
        pages: None,
    })
}

/// Frames of an animated sticker or GIF file, which are small.
fn animation(all: Vec<(RgbaImage, u32)>, ask: &Look) -> Result<Looked, String> {
    let length = all.iter().map(|(_, ms)| f64::from(*ms)).sum::<f64>() / 1000.0;
    let mut want = times(ask, length)?.into_iter().peekable();
    let (mut pictures, mut at) = (vec![], 0.0);
    for (frame, ms) in all {
        let end = at + f64::from(ms) / 1000.0;
        let mut wanted = false;
        while want.next_if(|t| *t < end).is_some() {
            wanted = true;
        }
        if wanted {
            pictures.push(Picture {
                at: Some(at),
                ..shrink(DynamicImage::ImageRgba8(frame), ask, FRAME)?
            });
        }
        at = end;
    }
    Ok(Looked {
        pictures,
        seconds: Some(length),
        pages: None,
    })
}

fn pages(bytes: &[u8], ask: &Look) -> Result<Looked, String> {
    // Draw larger when only a part is kept, so its text stays sharp. The
    // drawing is at most twice as tall as it is wide.
    let edge = ask.edge.unwrap_or(PAGE);
    let zoom = ask.crop.map_or(1.0, |[_, _, w, h]| w.max(h).recip());
    let width = (f64::from(edge) * zoom).min(5000.0) as u32;
    let (mut pictures, mut count) = (vec![], None);
    for at in (ask.page - 1..).take(ask.pages) {
        if count.is_some_and(|n| at >= n) {
            break;
        }
        let Some((pixels, n)) = pdf::page(bytes, at as u32, width) else {
            if pictures.is_empty() {
                return Err("Sup could not draw this page. The PDF may be damaged, need a password or have fewer pages".into());
            }
            break;
        };
        count = Some(n as usize);
        pictures.push(Picture {
            page: Some(at + 1),
            ..shrink(image(&pixels)?, ask, PAGE)?
        });
    }
    Ok(Looked {
        pictures,
        seconds: None,
        pages: count,
    })
}

/// A voice note, audio file or video's sound as 16 kHz mono.
pub fn sound(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let system = || video::sound(bytes, "video/mp4", SOUND);
    let own = || audio::decode(bytes).ok();
    // Sup's own decoder stops early in a file that also has pictures.
    let sound = if bytes.get(4..8) == Some(b"ftyp") {
        system().or_else(own)
    } else {
        own().or_else(system)
    }
    .ok_or("Sup found no sound it can read in this file")?;
    let channels = usize::from(sound.channels.max(1));
    let mono: Vec<f32> = sound
        .samples
        .chunks_exact(channels)
        .map(|f| f.iter().sum::<f32>() / channels as f32)
        .collect();
    Ok(voice::resample(&mono, sound.rate, RATE))
}

/// The same sound as a WAV file.
pub fn wav(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mono = sound(bytes)?;
    let size = mono.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    // PCM, one channel, 16 bits.
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    for s in mono {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(kind: MediaKind, mime: &str) -> MediaInfo {
        MediaInfo {
            kind,
            mime: mime.into(),
            ..Default::default()
        }
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        // Left half red, right half blue.
        let image = RgbaImage::from_fn(w, h, |x, _| {
            image::Rgba(if x < w / 2 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            })
        });
        let mut out = std::io::Cursor::new(vec![]);
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn photos_shrink_and_a_crop_keeps_its_part() {
        let photo = info(MediaKind::Photo, "image/png");
        let bytes = png(3000, 1500);
        let all = look(&photo, &bytes, &Look::default()).unwrap();
        let p = &all.pictures[0];
        assert_eq!((p.width, p.height), (1568, 784));
        let ask = Look {
            crop: Some([0.5, 0.0, 0.5, 0.5]),
            ..Default::default()
        };
        let part = look(&photo, &bytes, &ask).unwrap();
        let p = &part.pictures[0];
        assert_eq!((p.width, p.height), (1500, 750));
        let seen = image::load_from_memory(&p.jpeg).unwrap().to_rgb8();
        let [r, _, b] = seen.get_pixel(700, 300).0;
        assert!(b > 200 && r < 60, "the right half is blue");
        let outside = Look {
            crop: Some([1.0, 0.0, 0.5, 0.5]),
            ..Default::default()
        };
        assert!(look(&photo, &bytes, &outside).is_err());
        assert!(look(&photo, b"no picture", &Look::default()).is_err());
    }

    #[test]
    fn stickers_and_pages_become_pictures() {
        let sticker = info(MediaKind::Sticker, "image/webp");
        let bytes = crate::attach::sample_animated_webp(64, 8);
        let ask = Look {
            frames: 4,
            ..Default::default()
        };
        let seen = look(&sticker, &bytes, &ask).unwrap();
        assert_eq!(seen.pictures.len(), 4);
        assert!(seen.pictures.is_sorted_by(|a, b| a.at < b.at));

        let paper = info(MediaKind::Document, "application/pdf");
        if cfg!(any(windows, target_os = "macos")) {
            let seen = look(&paper, &pdf::sample_pdf(), &Look::default()).unwrap();
            assert_eq!((seen.pages, seen.pictures.len()), (Some(1), 1));
            assert_eq!(seen.pictures[0].page, Some(1));
            let past = Look {
                page: 2,
                ..Default::default()
            };
            assert!(look(&paper, &pdf::sample_pdf(), &past).is_err());
        }
    }

    #[test]
    fn frames_spread_over_the_part_asked_for() {
        let ask = Look {
            frames: 2,
            from: 2.0,
            to: Some(6.0),
            ..Default::default()
        };
        assert_eq!(times(&ask, 10.0).unwrap(), [3.0, 5.0]);
        assert!(times(&ask, 1.0).is_err());
        if !video::supported() {
            return;
        }
        let clip = video::sample_mp4(320, 180, 2.0, false).unwrap();
        let film = info(MediaKind::Video, "video/mp4");
        let ask = Look {
            frames: 4,
            ..Default::default()
        };
        let seen = look(&film, &clip, &ask).unwrap();
        assert_eq!(seen.pictures.len(), 4);
        for (p, want) in seen.pictures.iter().zip([0.25, 0.75, 1.25, 1.75]) {
            assert!((p.at.unwrap() - want).abs() < 0.2, "{:?}", p.at);
        }
    }

    #[test]
    fn sound_becomes_wav_for_speech_programs() {
        let out = wav(&audio::tone_wav(1.0, 44_100)).unwrap();
        let back = audio::decode(&out).unwrap();
        assert_eq!((back.channels, back.rate), (1, RATE));
        assert!((back.duration().as_secs_f64() - 1.0).abs() < 0.01);
        assert!(wav(b"silence").is_err());
    }

    #[test]
    fn phone_recordings_and_videos_keep_their_speed() {
        // One second of a 440 Hz tone, 16 kHz mono, with the index at the
        // end of the file, as phones write it.
        let tone = include_bytes!("../tests/data/tone-16k.m4a");
        let seconds = |s: &[f32]| s.len() as f64 / f64::from(RATE);
        let pitch = |s: &[f32]| {
            let ups = s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            ups as f64 / seconds(s)
        };
        let played = audio::decode(tone).unwrap();
        assert_eq!((played.channels, played.rate), (1, RATE));
        assert!((pitch(&played.samples) - 440.0).abs() < 60.0);
        if !video::supported() {
            return;
        }
        let heard = sound(tone).unwrap();
        assert!((seconds(&heard) - 1.0).abs() < 0.3, "{}", seconds(&heard));
        assert!((pitch(&heard) - 440.0).abs() < 60.0, "{}", pitch(&heard));
        let film = video::sample_mp4(320, 180, 2.0, true).unwrap();
        let heard = sound(&film).unwrap();
        assert!((seconds(&heard) - 2.0).abs() < 0.3, "{}", seconds(&heard));
    }
}
