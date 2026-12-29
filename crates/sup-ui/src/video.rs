//! The in-app video player.
//!
//! - Windows Media Foundation decodes the file from memory, or VideoToolbox
//!   and AudioToolbox on macOS. The decrypted bytes never touch the disk.
//! - Two worker threads read the file: one turns video frames into RGBA,
//!   the other turns sound into float samples. Each has its own reader, so
//!   neither waits on the other's place in the file.
//! - Sound plays through rodio. The samples it has taken are the clock, and
//!   frames show when the clock reaches them. Without sound (GIFs, silent
//!   videos, no output device) a wall clock takes over.
//! - The viewer's `Player` global shows the state. A timer moves frames to
//!   it while playing and stops when paused.

use crate::{App, Player};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};
use std::{
    cell::RefCell,
    collections::VecDeque,
    num::NonZero,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

#[cfg(windows)]
mod mf;
#[cfg(target_os = "macos")]
#[path = "video/av.rs"]
mod mf;
#[cfg(target_os = "macos")]
mod mp4;

/// Bytes of decoded frames kept ahead of the clock.
const FRAME_BUDGET: usize = 96 << 20;
/// Seconds of decoded sound kept ahead of the clock.
const SOUND_AHEAD: u32 = 2;
/// Controls hide after the pointer rests this long during playback.
const CHROME_IDLE: Duration = Duration::from_millis(2500);
/// The frame timer's period. Frames show within half of it.
const TICK: Duration = Duration::from_millis(8);
pub const SPEEDS: [f32; 4] = [0.5, 1.0, 1.5, 2.0];

/// The visible part of a decoded frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Rows of a locked 32-bit frame, top to bottom.
pub struct Plane<'a> {
    data: &'a [u8],
    pitch: usize,
    flipped: bool,
    height: usize,
}

impl<'a> Plane<'a> {
    pub fn new(data: &'a [u8], pitch: usize, flipped: bool, height: usize) -> Self {
        Self {
            data,
            pitch,
            flipped,
            height,
        }
    }

    /// Row `y` from its first byte to the end of the buffer.
    fn row(&self, y: usize) -> &[u8] {
        let line = if self.flipped { self.height - 1 - y } else { y };
        &self.data[line * self.pitch..]
    }
}

/// Turn the visible part of a BGRX frame into upright RGBA. `rotation` is
/// in clockwise degrees.
pub fn to_rgba(plane: &Plane, crop: Crop, rotation: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let (cw, ch) = (crop.width as usize, crop.height as usize);
    let turned = rotation == 90 || rotation == 270;
    let (ow, oh) = if turned { (ch, cw) } else { (cw, ch) };
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(ow as u32, oh as u32);
    let pixel = |sx: usize, sy: usize| {
        let row = plane.row(crop.y as usize + sy);
        let i = (crop.x as usize + sx) * 4;
        Rgba8Pixel {
            r: row[i + 2],
            g: row[i + 1],
            b: row[i],
            a: 255,
        }
    };
    let dst = out.make_mut_slice();
    if rotation == 0 {
        for y in 0..oh {
            let row = &plane.row(crop.y as usize + y)[crop.x as usize * 4..][..cw * 4];
            for (d, s) in dst[y * ow..(y + 1) * ow]
                .iter_mut()
                .zip(row.as_chunks::<4>().0)
            {
                *d = Rgba8Pixel {
                    r: s[2],
                    g: s[1],
                    b: s[0],
                    a: 255,
                };
            }
        }
        return out;
    }
    for oy in 0..oh {
        for ox in 0..ow {
            let (sx, sy) = match rotation {
                90 => (oy, ch - 1 - ox),
                180 => (cw - 1 - ox, ch - 1 - oy),
                _ => (cw - 1 - oy, ox),
            };
            dst[oy * ow + ox] = pixel(sx, sy);
        }
    }
    out
}

/// "1:05", or "1:02:03" past an hour.
pub fn clock_text(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn speed_text(speed: f32) -> String {
    format!("{speed}x")
}

pub struct Frame {
    pub at: Duration,
    pub pixels: SharedPixelBuffer<Rgba8Pixel>,
}

/// The picture size after cropping and turning, and the file's length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub duration: Duration,
}

#[derive(Default)]
struct State {
    frames: VecDeque<Frame>,
    sound: VecDeque<f32>,
    frame_cap: usize,
    sound_cap: usize,
    /// Each seek starts a new epoch. Workers drop what they decoded before it.
    epoch: u64,
    /// Where this epoch starts.
    base: Duration,
    /// The latest decoded timestamp.
    head: Duration,
    info: Option<Info>,
    /// `None` until the sound worker has looked. `Some(None)` means silent.
    audio: Option<Option<(u16, u32)>>,
    video_done: bool,
    audio_done: bool,
    /// Nobody listens: the sound worker stops.
    no_sound: bool,
    error: Option<String>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    /// Mirrors `State::epoch` for the audio callback.
    epoch: AtomicU64,
    /// Samples handed to the output since the epoch began.
    delivered: AtomicU64,
    stop: AtomicBool,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A snapshot of the workers' progress.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub error: Option<String>,
    pub info: Option<Info>,
    pub audio: Option<Option<(u16, u32)>>,
    pub head: Duration,
    pub video_done: bool,
    pub audio_done: bool,
    pub frames: usize,
    pub samples: usize,
}

/// Decodes one file on two worker threads. Dropping it stops them.
pub struct Decoder {
    shared: Arc<Shared>,
}

impl Decoder {
    /// Start decoding. `sound` is false for GIFs, which play muted.
    pub fn open(bytes: Vec<u8>, mime: &str, sound: bool) -> Decoder {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                frame_cap: 3,
                audio: (!sound).then_some(None),
                audio_done: !sound,
                ..Default::default()
            }),
            wake: Condvar::new(),
            epoch: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let bytes = Arc::new(bytes);
        let spawn = |name: &str, work: fn(&Shared, &[u8], &str)| {
            let (worker, bytes, mime) = (shared.clone(), bytes.clone(), mime.to_string());
            let started = std::thread::Builder::new()
                .name(name.into())
                .spawn(move || work(&worker, &bytes, &mime));
            if started.is_err() {
                shared.lock().error = Some("Sup could not start the video player".into());
            }
        };
        spawn("sup-video", video_worker);
        if sound {
            spawn("sup-video-sound", sound_worker);
        }
        Decoder { shared }
    }

    pub fn status(&self) -> Status {
        let s = self.shared.lock();
        Status {
            error: s.error.clone(),
            info: s.info,
            audio: s.audio,
            head: s.head,
            video_done: s.video_done,
            audio_done: s.audio_done,
            frames: s.frames.len(),
            samples: s.sound.len(),
        }
    }

    /// Jump to `at`. Queued frames and sound are dropped.
    pub fn seek(&self, at: Duration) {
        let mut s = self.shared.lock();
        s.frames.clear();
        s.sound.clear();
        s.epoch += 1;
        s.base = at;
        s.head = at;
        s.video_done = false;
        s.audio_done = s.audio == Some(None) || s.no_sound;
        self.shared.epoch.store(s.epoch, Relaxed);
        self.shared.delivered.store(0, Relaxed);
        drop(s);
        self.shared.wake.notify_all();
    }

    /// The newest frame due at `now`. Older due frames are skipped.
    pub fn due(&self, now: Duration) -> Option<Frame> {
        let mut s = self.shared.lock();
        let mut last = None;
        while s.frames.front().is_some_and(|f| f.at <= now) {
            last = s.frames.pop_front();
        }
        drop(s);
        if last.is_some() {
            self.shared.wake.notify_all();
        }
        last
    }

    /// The next frame, due or not. Shows the picture after a paused seek.
    pub fn first(&self) -> Option<Frame> {
        let frame = self.shared.lock().frames.pop_front();
        self.shared.wake.notify_all();
        frame
    }

    /// The sound worker stops: there is no output to play it.
    pub fn drop_sound(&self) {
        let mut s = self.shared.lock();
        s.no_sound = true;
        s.audio_done = true;
        s.sound.clear();
        drop(s);
        self.shared.wake.notify_all();
    }

    /// The media time of the last sample handed to the output.
    pub fn sound_clock(&self, channels: u16, rate: u32) -> Duration {
        let base = self.shared.lock().base;
        let samples = self.shared.delivered.load(Relaxed);
        base + Duration::from_secs_f64(samples as f64 / (channels as f64 * rate as f64))
    }

    /// A rodio source that plays the decoded sound.
    pub fn feed(&self, channels: u16, rate: u32) -> Feed {
        Feed {
            shared: self.shared.clone(),
            chunk: Vec::with_capacity(4096),
            pos: 0,
            silent: false,
            epoch: self.shared.epoch.load(Relaxed),
            channels: NonZero::new(channels).unwrap_or(NonZero::<u16>::MIN),
            rate: NonZero::new(rate).unwrap_or(NonZero::<u32>::MIN),
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        self.shared.wake.notify_all();
    }
}

/// Wait while a worker has nothing to do. Returns the epoch and its start
/// when a seek happened, or `None` to stop.
fn idle(
    shared: &Shared,
    epoch: u64,
    busy: impl Fn(&State) -> bool,
) -> Option<Option<(u64, Duration)>> {
    let mut s = shared.lock();
    loop {
        if shared.stop.load(Relaxed) {
            return None;
        }
        if s.epoch != epoch {
            return Some(Some((s.epoch, s.base)));
        }
        if !busy(&s) {
            return Some(None);
        }
        s = shared
            .wake
            .wait_timeout(s, Duration::from_millis(100))
            .map(|(s, _)| s)
            .unwrap_or_else(|e| e.into_inner().0);
    }
}

fn report(shared: &Shared, reason: String) {
    let mut s = shared.lock();
    if s.error.is_none() {
        s.error = Some(reason);
    }
}

/// A still for a video's bubble and the filmstrip: the frame at about one
/// second, or halfway through a shorter clip, fitted within `edge`.
#[cfg(any(windows, target_os = "macos"))]
pub fn poster(bytes: &[u8], mime: &str, edge: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let reader = mf::Reader::open(bytes, mime, mf::Kind::Video).ok()??;
    let mut format = reader.video_format().ok()?;
    let target = Duration::from_secs(1).min(reader.duration() / 2);
    if !target.is_zero() {
        reader.seek(target).ok()?;
    }
    let mut first = None;
    // A seek lands on the keyframe before the target; read up to it, but
    // never more than a few seconds of frames.
    for _ in 0..240 {
        match reader.next().ok()? {
            mf::Next::End => break,
            mf::Next::Changed => format = reader.video_format().ok()?,
            mf::Next::Sample(sample) => {
                let reached = sample.at + sample.length.max(Duration::from_millis(1)) > target;
                if first.is_none() || reached {
                    first = sample
                        .plane(&format, |p| to_rgba(p, format.crop, format.rotation))
                        .ok();
                }
                if reached {
                    break;
                }
            }
        }
    }
    let frame = first?;
    let (w, h) = (frame.width(), frame.height());
    if w.max(h) <= edge {
        return Some(frame);
    }
    let image = image::RgbaImage::from_raw(w, h, frame.as_bytes().to_vec())?;
    let small = image::DynamicImage::ImageRgba8(image)
        .thumbnail(edge, edge)
        .to_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        small.as_raw(),
        small.width(),
        small.height(),
    ))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn poster(_: &[u8], _: &str, _: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    None
}

/// Pictures from a video, each with its time.
pub type Stills = Vec<(Duration, SharedPixelBuffer<Rgba8Pixel>)>;

/// Frames of a video at the times in `at`, which must ascend, each with
/// its real time, and the video's length. Times past the end give nothing.
#[cfg(any(windows, target_os = "macos"))]
pub fn stills(
    bytes: &[u8],
    mime: &str,
    at: impl FnOnce(Duration) -> Vec<Duration>,
    edge: u32,
) -> Result<(Stills, Duration), String> {
    let reader = mf::Reader::open(bytes, mime, mf::Kind::Video)?
        .ok_or("This video has no picture to show")?;
    let mut format = reader.video_format()?;
    let length = reader.duration();
    let mut out: Vec<(Duration, SharedPixelBuffer<Rgba8Pixel>)> = vec![];
    for want in at(length) {
        reader.seek(want)?;
        let mut best = None;
        // A seek lands on the keyframe before the time. Keyframes can be
        // ten seconds apart.
        for _ in 0..900 {
            match reader.next()? {
                mf::Next::End => break,
                mf::Next::Changed => format = reader.video_format()?,
                mf::Next::Sample(sample) => {
                    let end = sample.at + sample.length.max(Duration::from_millis(1));
                    let reached = end > want;
                    let near = end + Duration::from_millis(500) > want;
                    // Converting a frame costs more than decoding it, so
                    // only the ones close to the time are kept.
                    if reached || near {
                        best = sample
                            .plane(&format, |p| to_rgba(p, format.crop, format.rotation))
                            .ok()
                            .map(|p| (sample.at, p));
                    }
                    if reached {
                        break;
                    }
                }
            }
        }
        if let Some((time, picture)) = best
            && out.last().is_none_or(|(last, _)| *last != time)
        {
            out.push((time, fit(picture, edge)));
        }
    }
    Ok((out, length))
}

#[cfg(not(any(windows, target_os = "macos")))]
#[allow(clippy::type_complexity)]
pub fn stills(
    _: &[u8],
    _: &str,
    _: impl FnOnce(Duration) -> Vec<Duration>,
    _: u32,
) -> Result<(Stills, Duration), String> {
    Err("Videos need Windows or macOS".into())
}

/// A GIF decoded for its bubble: frames with their start times, the
/// clip's length, and its sound when the file has a sound track.
pub struct GifLoop {
    pub frames: Vec<(Duration, SharedPixelBuffer<Rgba8Pixel>)>,
    pub length: Duration,
    pub sound: Option<crate::audio::Pcm>,
}

/// Sound longer than this is cut. GIFs are short; this bounds memory.
const LOOP_SOUND_MAX: Duration = Duration::from_secs(60);

/// Decode a GIF, which WhatsApp sends as an MP4, into at most `max` frames
/// fitted within `edge`. A longer clip keeps evenly spaced frames. None
/// when it has fewer than two frames or cannot be read.
#[cfg(any(windows, target_os = "macos"))]
pub fn gif_loop(bytes: &[u8], mime: &str, edge: u32, max: usize) -> Option<GifLoop> {
    let reader = mf::Reader::open(bytes, mime, mf::Kind::Video).ok()??;
    let mut format = reader.video_format().ok()?;
    let length = reader.duration();
    let max = max.max(2);
    // Kept frames are at least this far apart.
    let gap = (length / max as u32).max(Duration::from_millis(40));
    let mut frames = vec![];
    let mut next = Duration::ZERO;
    let mut end = Duration::ZERO;
    for _ in 0..5000 {
        match reader.next().ok()? {
            mf::Next::End => break,
            mf::Next::Changed => format = reader.video_format().ok()?,
            mf::Next::Sample(sample) => {
                end = end.max(sample.at + sample.length);
                if sample.at < next && !frames.is_empty() {
                    continue;
                }
                let pixels = sample
                    .plane(&format, |p| to_rgba(p, format.crop, format.rotation))
                    .ok()?;
                frames.push((sample.at, fit(pixels, edge)));
                next = sample.at + gap;
                if frames.len() >= max {
                    break;
                }
            }
        }
    }
    if frames.len() < 2 {
        return None;
    }
    Some(GifLoop {
        frames,
        length: if length.is_zero() { end } else { length },
        sound: sound(bytes, mime, LOOP_SOUND_MAX),
    })
}

/// The sound track of a file up to `max`, or None when it has none.
#[cfg(any(windows, target_os = "macos"))]
pub fn sound(bytes: &[u8], mime: &str, max: Duration) -> Option<crate::audio::Pcm> {
    let reader = mf::Reader::open(bytes, mime, mf::Kind::Audio).ok()??;
    let (channels, rate) = reader.audio_format().ok()?;
    let cap = channels as usize * rate as usize * max.as_secs() as usize;
    let mut samples = vec![];
    while samples.len() < cap {
        match reader.next() {
            Ok(mf::Next::Sample(sample)) => samples.extend(sample.floats().ok()?),
            Ok(mf::Next::Changed) => {}
            Ok(mf::Next::End) | Err(_) => break,
        }
    }
    samples.truncate(cap);
    // A track of silence plays as none.
    if samples.iter().all(|s| s.abs() < 1e-4) {
        return None;
    }
    Some(crate::audio::Pcm {
        samples,
        channels,
        rate,
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn sound(_: &[u8], _: &str, _: Duration) -> Option<crate::audio::Pcm> {
    None
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn gif_loop(_: &[u8], _: &str, _: u32, _: usize) -> Option<GifLoop> {
    None
}

/// A frame fitted within `edge` on its long side.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn fit(frame: SharedPixelBuffer<Rgba8Pixel>, edge: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let (w, h) = (frame.width(), frame.height());
    if w.max(h) <= edge {
        return frame;
    }
    let Some(image) = image::RgbaImage::from_raw(w, h, frame.as_bytes().to_vec()) else {
        return frame;
    };
    let scale = edge as f32 / w.max(h) as f32;
    let small = image::imageops::resize(
        &image,
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
        image::imageops::FilterType::Triangle,
    );
    SharedPixelBuffer::clone_from_slice(small.as_raw(), small.width(), small.height())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn video_worker(shared: &Shared, _: &[u8], _: &str) {
    report(shared, "Video playback in Sup needs Windows".into());
}

#[cfg(not(any(windows, target_os = "macos")))]
fn sound_worker(shared: &Shared, _: &[u8], _: &str) {
    let mut s = shared.lock();
    s.audio = Some(None);
    s.audio_done = true;
}

#[cfg(any(windows, target_os = "macos"))]
fn video_worker(shared: &Shared, bytes: &[u8], mime: &str) {
    let reader = match mf::Reader::open(bytes, mime, mf::Kind::Video) {
        Ok(Some(r)) => r,
        Ok(None) => return report(shared, "This file has no picture".into()),
        Err(e) => return report(shared, e),
    };
    let mut format = match reader.video_format() {
        Ok(f) => f,
        Err(e) => return report(shared, e),
    };
    let size = |f: &mf::VideoFormat| match f.rotation {
        90 | 270 => (f.crop.height, f.crop.width),
        _ => (f.crop.width, f.crop.height),
    };
    {
        let (width, height) = size(&format);
        let mut s = shared.lock();
        s.info = Some(Info {
            width,
            height,
            duration: reader.duration(),
        });
        s.frame_cap = (FRAME_BUDGET / (width as usize * height as usize * 4).max(1)).clamp(3, 30);
    }
    let mut epoch = 0;
    let mut skip = Duration::ZERO;
    loop {
        match idle(shared, epoch, |s| {
            s.video_done || s.frames.len() >= s.frame_cap
        }) {
            None => return,
            Some(Some((e, at))) => {
                epoch = e;
                skip = at;
                if let Err(e) = reader.seek(at) {
                    return report(shared, e);
                }
                continue;
            }
            Some(None) => {}
        }
        match reader.next() {
            Err(e) => return report(shared, e),
            Ok(mf::Next::End) => {
                let mut s = shared.lock();
                if s.epoch == epoch {
                    s.video_done = true;
                }
            }
            Ok(mf::Next::Changed) => match reader.video_format() {
                Ok(f) => format = f,
                Err(e) => return report(shared, e),
            },
            Ok(mf::Next::Sample(sample)) => {
                // A seek lands on the keyframe before the target. Frames
                // that end before it are decoded but never converted.
                if sample.at + sample.length.max(Duration::from_millis(1)) <= skip {
                    continue;
                }
                let pixels =
                    match sample.plane(&format, |p| to_rgba(p, format.crop, format.rotation)) {
                        Ok(p) => p,
                        Err(e) => return report(shared, e),
                    };
                let mut s = shared.lock();
                if s.epoch == epoch {
                    s.head = s.head.max(sample.at + sample.length);
                    s.frames.push_back(Frame {
                        at: sample.at,
                        pixels,
                    });
                }
            }
        }
        shared.wake.notify_all();
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn sound_worker(shared: &Shared, bytes: &[u8], mime: &str) {
    let silent = |shared: &Shared| {
        let mut s = shared.lock();
        s.audio = Some(None);
        s.audio_done = true;
    };
    // A track that cannot be decoded plays as a silent video.
    let Ok(Some(reader)) = mf::Reader::open(bytes, mime, mf::Kind::Audio) else {
        return silent(shared);
    };
    let Ok((channels, rate)) = reader.audio_format() else {
        return silent(shared);
    };
    {
        let mut s = shared.lock();
        s.audio = Some(Some((channels, rate)));
        s.sound_cap = channels as usize * rate as usize * SOUND_AHEAD as usize;
    }
    let mut epoch = 0;
    let mut skip = Duration::ZERO;
    loop {
        match idle(shared, epoch, |s| {
            s.no_sound || s.audio_done || s.sound.len() >= s.sound_cap
        }) {
            None => return,
            Some(Some((e, at))) => {
                epoch = e;
                skip = at;
                if reader.seek(at).is_err() {
                    return silent(shared);
                }
                continue;
            }
            Some(None) => {}
        }
        if shared.lock().no_sound {
            return;
        }
        match reader.next() {
            Err(_) => {
                shared.lock().audio_done = true;
            }
            Ok(mf::Next::End) => {
                let mut s = shared.lock();
                if s.epoch == epoch {
                    s.audio_done = true;
                }
            }
            Ok(mf::Next::Changed) => {}
            Ok(mf::Next::Sample(sample)) => {
                let Ok(mut floats) = sample.floats() else {
                    continue;
                };
                if sample.at < skip {
                    let frames = ((skip - sample.at).as_secs_f64() * rate as f64) as usize;
                    floats.drain(..(frames * channels as usize).min(floats.len()));
                }
                let mut s = shared.lock();
                if s.epoch == epoch {
                    s.sound.extend(floats);
                }
            }
        }
        shared.wake.notify_all();
    }
}

/// Decoded sound for rodio. When the decoder falls behind it plays silence
/// without counting it, so the clock waits too.
pub struct Feed {
    shared: Arc<Shared>,
    chunk: Vec<f32>,
    pos: usize,
    silent: bool,
    epoch: u64,
    channels: NonZero<u16>,
    rate: NonZero<u32>,
}

impl Feed {
    fn refill(&mut self) {
        self.chunk.clear();
        self.pos = 0;
        let channels = self.channels.get() as usize;
        let mut s = self.shared.lock();
        if s.epoch == self.epoch {
            let n = s.sound.len().min(4096) / channels * channels;
            self.chunk.extend(s.sound.drain(..n));
        }
        drop(s);
        self.shared.wake.notify_all();
        self.silent = self.chunk.is_empty();
        if self.silent {
            // Whole frames keep the channels in step.
            self.chunk.resize(channels * 64, 0.0);
        }
    }
}

impl Iterator for Feed {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.shared.stop.load(Relaxed) {
            return None;
        }
        let epoch = self.shared.epoch.load(Relaxed);
        if epoch != self.epoch {
            self.epoch = epoch;
            self.chunk.clear();
            self.pos = 0;
        }
        if self.pos >= self.chunk.len() {
            self.refill();
        }
        let sample = self.chunk[self.pos];
        self.pos += 1;
        if !self.silent {
            self.shared.delivered.fetch_add(1, Relaxed);
        }
        Some(sample)
    }
}

impl rodio::Source for Feed {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Where playback is. With sound it follows the samples played; without
/// sound it follows the wall clock.
struct Clock {
    sound: Option<(u16, u32)>,
    base: Duration,
    since: Option<Instant>,
    speed: f32,
}

impl Clock {
    fn now(&self, decoder: &Decoder) -> Duration {
        match self.sound {
            Some((channels, rate)) => decoder.sound_clock(channels, rate),
            None => {
                self.base
                    + self
                        .since
                        .map(|t| t.elapsed().mul_f32(self.speed))
                        .unwrap_or_default()
            }
        }
    }

    /// Follow the wall clock from `now`.
    fn follow_wall(&mut self, now: Duration, playing: bool) {
        self.sound = None;
        self.base = now;
        self.since = playing.then(Instant::now);
    }
}

struct Session {
    id: i64,
    gif: bool,
    decoder: Decoder,
    player: Option<rodio::Player>,
    clock: Clock,
    duration: Duration,
    ready: bool,
    playing: bool,
    ended: bool,
    /// Show the next frame even while paused, after a seek or on open.
    show_next: bool,
    /// The last time text, so the UI updates once a second.
    shown_time: String,
}

impl Session {
    fn now(&self) -> Duration {
        let now = self.clock.now(&self.decoder);
        if self.duration.is_zero() {
            now
        } else {
            now.min(self.duration)
        }
    }
}

/// The video the viewer shows.
struct View {
    app: slint::Weak<App>,
    /// The video waiting for its file: store ID and GIF flag.
    pending: Option<(i64, bool)>,
    session: Option<Session>,
    speaker: crate::audio::Speaker,
    timer: Timer,
    volume: f32,
    muted: bool,
    speed: f32,
    moved: Instant,
    fullscreen: bool,
    /// A GIF paused because the window hid. It loops again on return.
    held: bool,
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View {
        app: Default::default(),
        pending: None,
        session: None,
        speaker: Default::default(),
        timer: Timer::default(),
        volume: 1.0,
        muted: false,
        speed: 1.0,
        moved: Instant::now(),
        fullscreen: false,
        held: false,
    });
    /// Tests play without an output device.
    static SILENT: std::cell::Cell<bool> = const { std::cell::Cell::new(cfg!(test)) };
}

fn with_view<R>(f: impl FnOnce(&mut View) -> R) -> R {
    VIEW.with(|v| f(&mut v.borrow_mut()))
}

/// Wire the viewer's player controls. `act` runs viewer actions that need
/// the inbox: "save" and "open-file".
pub fn install(app: &App, act: impl Fn(&str) + 'static) {
    with_view(|v| v.app = app.as_weak());
    let p = app.global::<Player>();
    p.set_volume(1.0);
    p.set_speed(speed_text(1.0).into());
    p.on_toggle(|| with_view(View::toggle));
    p.on_seek(|f| with_view(|v| v.seek_fraction(f)));
    p.on_seek_by(|s| with_view(|v| v.seek_by(s)));
    p.on_volume_to(|x| with_view(|v| v.set_volume(x)));
    p.on_volume_by(|d| with_view(|v| v.set_volume(v.volume + d)));
    p.on_mute(|| with_view(|v| v.set_muted(!v.muted)));
    p.on_next_speed(|d| with_view(|v| v.step_speed(d)));
    p.on_toggle_fullscreen(|| with_view(|v| v.set_fullscreen(!v.fullscreen)));
    p.on_wake(|| with_view(View::wake));
    let act = std::rc::Rc::new(act);
    let save = act.clone();
    p.on_save(move || save("save"));
    p.on_external(move || act("open-file"));
}

/// The viewer moved to video `id`. It shows a spinner until [`load`].
pub fn begin(app: &App, id: i64, gif: bool) {
    with_view(|v| {
        v.app = app.as_weak();
        v.end_session();
        v.pending = Some((id, gif));
        v.moved = Instant::now();
    });
    let p = app.global::<Player>();
    p.set_video(true);
    p.set_gif(gif);
    p.set_state("loading".into());
    p.set_error("".into());
    p.set_has_frame(false);
    p.set_frame(Image::default());
    p.set_playing(false);
    p.set_ended(false);
    p.set_played(0.0);
    p.set_buffered(0.0);
    p.set_time(clock_text(Duration::ZERO).into());
    p.set_total("".into());
    p.set_chrome(true);
}

/// Whether the viewer waits for video `id`'s file.
pub fn wants(id: i64) -> bool {
    with_view(|v| v.pending.is_some_and(|(p, _)| p == id))
}

/// The file for video `id` arrived. Decoding starts and playback follows.
pub fn load(id: i64, bytes: Vec<u8>, mime: &str) {
    with_view(|v| {
        let Some((pending, gif)) = v.pending else {
            return;
        };
        if pending != id {
            return;
        }
        v.pending = None;
        v.session = Some(Session {
            id,
            gif,
            decoder: Decoder::open(bytes, mime, !gif),
            player: None,
            clock: Clock {
                sound: None,
                base: Duration::ZERO,
                since: None,
                speed: if gif { 1.0 } else { v.speed },
            },
            duration: Duration::ZERO,
            ready: false,
            playing: false,
            ended: false,
            show_next: true,
            shown_time: String::new(),
        });
        v.run_timer();
    });
}

/// Video `id` cannot play. The viewer offers the system player.
pub fn fail(app: &App, id: i64, reason: &str) {
    let mine = with_view(|v| {
        let mine = v.pending.is_some_and(|(p, _)| p == id)
            || v.session.as_ref().is_some_and(|s| s.id == id);
        if mine {
            v.pending = None;
            v.end_session();
        }
        mine
    });
    if mine {
        show_error(app, reason);
    }
}

fn show_error(app: &App, reason: &str) {
    let p = app.global::<Player>();
    p.set_state("error".into());
    p.set_error(crate::os::text(reason).into());
    p.set_playing(false);
    p.set_chrome(true);
}

/// The viewer closed or moved to a photo. Full screen stays for the
/// photo; [`leave_fullscreen`] ends it when the viewer closes.
pub fn close(app: &App) {
    with_view(|v| {
        v.pending = None;
        v.end_session();
    });
    let p = app.global::<Player>();
    p.set_video(false);
    p.set_gif(false);
    p.set_state("".into());
    p.set_has_frame(false);
    p.set_frame(Image::default());
    p.set_playing(false);
    p.set_chrome(true);
}

/// Release the audio device while its Windows worker can still join.
/// The thread-local viewer otherwise outlives the event loop.
pub fn shutdown() {
    with_view(|v| {
        v.pending = None;
        v.end_session();
        v.speaker = Default::default();
    });
}

/// Pause the video, as when the window hides.
pub fn pause() {
    with_view(|v| {
        let Some(s) = v.session.as_mut().filter(|s| s.playing) else {
            return;
        };
        View::pause(s);
        if let Some(app) = v.app() {
            let p = app.global::<Player>();
            p.set_playing(false);
            p.set_chrome(true);
        }
    });
}

/// The window hid or came back. A GIF stops looping while nobody can see
/// it and goes on from there. Videos keep playing: their sound still counts.
pub fn set_hidden(hidden: bool) {
    with_view(|v| {
        let Some(s) = v.session.as_mut().filter(|s| s.gif && s.ready) else {
            v.held = false;
            return;
        };
        if hidden && s.playing {
            View::pause(s);
            v.held = true;
        } else if !hidden && v.held {
            v.held = false;
            View::play(s);
            v.run_timer();
        }
    });
}

/// Leave fullscreen without closing the viewer.
pub fn leave_fullscreen(app: &App) {
    with_view(|v| v.set_fullscreen_on(app, false));
}

/// Whether a video is open or loading.
pub fn active() -> bool {
    with_view(|v| v.pending.is_some() || v.session.is_some())
}

impl View {
    fn app(&self) -> Option<App> {
        self.app.upgrade()
    }

    fn end_session(&mut self) {
        if let Some(s) = self.session.take()
            && let Some(player) = s.player
        {
            player.stop();
        }
        self.timer.stop();
    }

    fn run_timer(&self) {
        if !self.timer.running() {
            self.timer.start(TimerMode::Repeated, TICK, || {
                with_view(View::tick);
            });
        }
    }

    fn tick(&mut self) {
        let Some(app) = self.app() else {
            return self.end_session();
        };
        let Some(s) = self.session.as_mut() else {
            self.timer.stop();
            return;
        };
        let status = s.decoder.status();
        let p = app.global::<Player>();
        if let Some(e) = status.error {
            self.end_session();
            return show_error(&app, &e);
        }
        if !s.ready {
            let (Some(info), Some(audio)) = (status.info, status.audio) else {
                return;
            };
            s.ready = true;
            s.duration = info.duration;
            if let Some((channels, rate)) = audio {
                let player = if SILENT.with(|c| c.get()) {
                    Err(String::new())
                } else {
                    self.speaker.connect()
                };
                match player {
                    Ok(player) => {
                        player.append(s.decoder.feed(channels, rate));
                        player.set_speed(s.clock.speed);
                        player.set_volume(if self.muted {
                            0.0
                        } else {
                            self.volume * self.volume
                        });
                        player.pause();
                        s.player = Some(player);
                        s.clock.sound = Some((channels, rate));
                    }
                    // No output device: the picture plays alone.
                    Err(_) => s.decoder.drop_sound(),
                }
            }
            p.set_state("ready".into());
            p.set_total(clock_text(info.duration).into());
            p.set_seconds(info.duration.as_secs_f32());
            // Videos start playing as they open, as in WhatsApp.
            Self::play(s);
            p.set_playing(true);
            self.moved = Instant::now();
        }
        let mut now = s.now();
        // The sound ended before the picture: the wall clock takes over.
        if s.clock.sound.is_some() && status.audio_done && status.samples == 0 && s.playing {
            s.clock.follow_wall(now, true);
            now = s.now();
        }
        let frame = if s.playing {
            s.decoder.due(now)
        } else if s.show_next {
            s.decoder.first()
        } else {
            None
        };
        if let Some(frame) = frame {
            s.show_next = false;
            let image = Image::from_rgba8(frame.pixels);
            p.set_frame(if crate::privacy::on() {
                crate::privacy::veil(&image)
            } else {
                image
            });
            p.set_has_frame(true);
        }
        let finished = (!s.duration.is_zero() && now >= s.duration)
            || (status.video_done
                && status.frames == 0
                && (status.audio_done || s.clock.sound.is_none()));
        if s.playing && finished && status.info.is_some() {
            if s.gif {
                Self::seek_session(s, Duration::ZERO);
                now = Duration::ZERO;
            } else {
                Self::pause(s);
                s.ended = true;
                p.set_playing(false);
                p.set_ended(true);
                p.set_chrome(true);
            }
        }
        let total = s.duration.as_secs_f32().max(0.001);
        p.set_played((now.as_secs_f32() / total).clamp(0.0, 1.0));
        p.set_buffered((status.head.max(now).as_secs_f32() / total).clamp(0.0, 1.0));
        let time = clock_text(now);
        if time != s.shown_time {
            p.set_time(time.as_str().into());
            s.shown_time = time;
        }
        if s.playing && !s.gif && self.moved.elapsed() >= CHROME_IDLE && !p.get_over_controls() {
            p.set_chrome(false);
        }
        if !s.playing && !s.show_next {
            self.timer.stop();
        }
    }

    fn play(s: &mut Session) {
        if s.ended {
            s.ended = false;
            Self::seek_session(s, Duration::ZERO);
        }
        s.playing = true;
        match &s.player {
            Some(player) if s.clock.sound.is_some() => player.play(),
            _ => s.clock.since = Some(Instant::now()),
        }
    }

    fn pause(s: &mut Session) {
        let now = s.now();
        s.playing = false;
        if let Some(player) = &s.player {
            player.pause();
        }
        if s.clock.sound.is_none() {
            s.clock.base = now;
            s.clock.since = None;
        }
    }

    fn seek_session(s: &mut Session, at: Duration) {
        let at = if s.duration.is_zero() {
            at
        } else {
            at.min(s.duration)
        };
        s.decoder.seek(at);
        s.clock.base = at;
        s.clock.since = s.playing.then(Instant::now);
        // A seek after the sound ended brings the sound clock back.
        if s.clock.sound.is_none()
            && let Some(player) = &s.player
            && let Some(Some(format)) = s.decoder.status().audio
        {
            s.clock.sound = Some(format);
            if s.playing {
                player.play();
            }
        }
        s.show_next = true;
        s.ended = false;
    }

    fn toggle(&mut self) {
        let Some(app) = self.app() else { return };
        let Some(s) = self.session.as_mut().filter(|s| s.ready) else {
            return;
        };
        if s.playing {
            Self::pause(s);
        } else {
            Self::play(s);
        }
        let (playing, now) = (s.playing, s.now());
        let total = s.duration.as_secs_f32().max(0.001);
        let p = app.global::<Player>();
        p.set_playing(playing);
        p.set_played((now.as_secs_f32() / total).clamp(0.0, 1.0));
        p.set_ended(false);
        p.set_chrome(true);
        self.moved = Instant::now();
        self.run_timer();
    }

    fn seek_to(&mut self, at: Duration) {
        let Some(app) = self.app() else { return };
        let Some(s) = self.session.as_mut().filter(|s| s.ready && !s.gif) else {
            return;
        };
        Self::seek_session(s, at);
        let total = s.duration.as_secs_f32().max(0.001);
        let p = app.global::<Player>();
        p.set_played((at.as_secs_f32() / total).clamp(0.0, 1.0));
        p.set_time(clock_text(at).into());
        p.set_ended(false);
        p.set_chrome(true);
        self.moved = Instant::now();
        self.run_timer();
    }

    fn seek_fraction(&mut self, fraction: f32) {
        let Some(duration) = self.session.as_ref().map(|s| s.duration) else {
            return;
        };
        self.seek_to(duration.mul_f32(fraction.clamp(0.0, 1.0)));
    }

    fn seek_by(&mut self, seconds: f32) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let now = s.now().as_secs_f32();
        self.seek_to(Duration::from_secs_f32((now + seconds).max(0.0)));
    }

    fn apply_volume(&self) {
        if let Some(player) = self.session.as_ref().and_then(|s| s.player.as_ref()) {
            player.set_volume(if self.muted {
                0.0
            } else {
                self.volume * self.volume
            });
        }
        if let Some(app) = self.app() {
            let p = app.global::<Player>();
            p.set_volume(self.volume);
            p.set_muted(self.muted);
        }
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        // Raising the volume unmutes; dragging it to zero mutes.
        self.muted = self.volume == 0.0;
        self.apply_volume();
        self.wake();
    }

    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if !muted && self.volume == 0.0 {
            self.volume = 0.5;
        }
        self.apply_volume();
        self.wake();
    }

    fn step_speed(&mut self, delta: i32) {
        let at = SPEEDS
            .iter()
            .position(|&s| (s - self.speed).abs() < 0.01)
            .unwrap_or(1) as i32;
        // A click (delta 0) cycles; keys move up or down and stop at the ends.
        let next = if delta == 0 {
            (at + 1) % SPEEDS.len() as i32
        } else {
            (at + delta).clamp(0, SPEEDS.len() as i32 - 1)
        };
        self.speed = SPEEDS[next as usize];
        if let Some(s) = self.session.as_mut().filter(|s| !s.gif) {
            let now = s.now();
            if s.clock.sound.is_none() {
                s.clock.base = now;
                s.clock.since = s.playing.then(Instant::now);
            }
            s.clock.speed = self.speed;
            if let Some(player) = &s.player {
                player.set_speed(self.speed);
            }
        }
        if let Some(app) = self.app() {
            app.global::<Player>()
                .set_speed(speed_text(self.speed).into());
        }
        self.wake();
    }

    fn set_fullscreen_on(&mut self, app: &App, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            app.window().set_fullscreen(on);
        }
        app.global::<Player>().set_fullscreen(on);
    }

    fn set_fullscreen(&mut self, on: bool) {
        if let Some(app) = self.app() {
            self.set_fullscreen_on(&app, on);
        }
        self.wake();
    }

    fn wake(&mut self) {
        self.moved = Instant::now();
        if let Some(app) = self.app() {
            let p = app.global::<Player>();
            if !p.get_chrome() {
                p.set_chrome(true);
            }
        }
    }
}

/// Paint a synthetic frame as BGRX: a dusk gradient, a mint disc that
/// crosses the frame and a progress line. Nothing personal.
fn synthetic_frame(n: u32, frames: u32, width: u32, height: u32, out: &mut [u8]) {
    let t = n as f32 / frames.max(1) as f32;
    let (cx, cy, r) = (
        width as f32 * (0.15 + 0.7 * t),
        height as f32 * 0.5 + (t * 12.0).sin() * height as f32 * 0.12,
        height as f32 * 0.16,
    );
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            let v = y as f32 / height as f32;
            let h = x as f32 / width as f32;
            let (mut red, mut green, mut blue) = (
                12.0 + 40.0 * v + 30.0 * h,
                22.0 + 50.0 * v,
                30.0 + 60.0 * (1.0 - v) + 20.0 * h,
            );
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            if d < r {
                (red, green, blue) = (110.0, 231.0, 196.0);
            } else if d < r + 1.5 {
                let k = (r + 1.5 - d) / 1.5;
                red += (110.0 - red) * k;
                green += (231.0 - green) * k;
                blue += (196.0 - blue) * k;
            }
            if y >= height - 6 && (x as f32) < width as f32 * t {
                (red, green, blue) = (233.0, 237.0, 239.0);
            }
            out[i] = blue as u8;
            out[i + 1] = green as u8;
            out[i + 2] = red as u8;
            out[i + 3] = 255;
        }
    }
}

/// The first synthetic frame as a PNG, for posters and thumbnails.
pub fn sample_poster(width: u32, height: u32) -> Vec<u8> {
    let mut bgrx = vec![0u8; (width * height * 4) as usize];
    synthetic_frame(0, 1, width, height, &mut bgrx);
    let rgb: Vec<u8> = bgrx
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[2], p[1], p[0]])
        .collect();
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = image::RgbImage::from_raw(width, height, rgb)
        .map(|img| img.write_to(&mut out, image::ImageFormat::Png));
    out.into_inner()
}

/// An animated GIF as WhatsApp sends one: a silent H.264 MP4 that the
/// recipient loops muted, with `gifPlayback` set on the message.
pub struct GifVideo {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The length, rounded up to whole seconds.
    pub seconds: u32,
    /// The first frame, for the thumbnail and the tray.
    pub first: image::RgbaImage,
}

/// The long edge of a GIF sent as video.
const GIF_EDGE: u32 = 640;
/// Frames per second of a GIF sent as video.
const GIF_FPS: u32 = 25;
/// The longest GIF Sup turns into a video. Longer ones go as files.
const GIF_MAX_SECONDS: f32 = 120.0;

/// Turn GIF frames, each with its delay in milliseconds, into an MP4.
/// Delays under 20 ms play as 100 ms, as browsers play them. The frames
/// are fitted within [`GIF_EDGE`] with even sides, as H.264 needs, and
/// drawn over white. The MP4 sink needs a file, so the video passes
/// through `%TEMP%\Sup\synthetic` and is deleted once read.
#[cfg(any(windows, target_os = "macos"))]
pub fn gif_to_mp4(frames: &[(image::RgbaImage, u32)]) -> Result<GifVideo, String> {
    let (first, _) = frames.first().ok_or("The GIF has no frames")?;
    let (fw, fh) = first.dimensions();
    if fw == 0 || fh == 0 {
        return Err("The GIF has no picture".into());
    }
    let scale = (GIF_EDGE as f32 / fw.max(fh) as f32).min(1.0);
    let even = |n: u32| (((n as f32 * scale).round() as u32).max(16) + 1) & !1;
    let (width, height) = (even(fw), even(fh));
    let delays: Vec<u32> = frames
        .iter()
        .map(|(_, d)| if *d < 20 { 100 } else { *d })
        .collect();
    let total: u32 = delays.iter().sum();
    let seconds = total as f32 / 1000.0;
    if seconds > GIF_MAX_SECONDS {
        return Err("The GIF is too long to send as a video".into());
    }
    // When each frame starts, in milliseconds.
    let starts: Vec<u32> = delays
        .iter()
        .scan(0, |at, d| {
            let start = *at;
            *at += d;
            Some(start)
        })
        .collect();
    let fitted = |i: usize, out: &mut [u8]| {
        let (frame, _) = &frames[i];
        let image = if frame.dimensions() == (width, height) {
            std::borrow::Cow::Borrowed(frame)
        } else {
            std::borrow::Cow::Owned(image::imageops::resize(
                frame,
                width,
                height,
                image::imageops::FilterType::Triangle,
            ))
        };
        for (px, bgrx) in image.pixels().zip(out.as_chunks_mut::<4>().0) {
            let [r, g, b, a] = px.0;
            let over = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
            *bgrx = [over(b), over(g), over(r), 255];
        }
    };
    let mut shown = None;
    let bytes = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                mf::write_mp4(
                    &mf::Synthetic {
                        width,
                        height,
                        fps: GIF_FPS,
                        seconds: seconds.max(1.0 / GIF_FPS as f32),
                        sound: false,
                    },
                    // The writer keeps the last picture, so a frame that
                    // lasts draws once.
                    |n, out| {
                        let at = n * 1000 / GIF_FPS;
                        let i = starts.partition_point(|&s| s <= at).saturating_sub(1);
                        if shown != Some(i) {
                            fitted(i, out);
                            shown = Some(i);
                        }
                    },
                )
            })
            .join()
            .unwrap_or_else(|_| Err("The GIF could not be turned into a video".into()))
    })?;
    Ok(GifVideo {
        bytes,
        width,
        height,
        seconds: seconds.ceil().max(1.0) as u32,
        first: first.clone(),
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn gif_to_mp4(_: &[(image::RgbaImage, u32)]) -> Result<GifVideo, String> {
    Err("Sending GIFs as videos needs Windows Media Foundation".into())
}

/// A synthetic MP4 with H.264 video and, when `sound` is set, AAC sound.
#[cfg(any(windows, target_os = "macos"))]
pub fn sample_mp4(width: u32, height: u32, seconds: f32, sound: bool) -> Result<Vec<u8>, String> {
    let fps = 24;
    let frames = (seconds * fps as f32).round() as u32;
    // COM starts in the multithreaded mode on the writing thread. The UI
    // thread needs the single-threaded mode for drag and drop.
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                mf::write_mp4(
                    &mf::Synthetic {
                        width,
                        height,
                        fps,
                        seconds,
                        sound,
                    },
                    |n, out| synthetic_frame(n, frames, width, height, out),
                )
            })
            .join()
            .unwrap_or_else(|_| Err("The synthetic video writer stopped".into()))
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn sample_mp4(_: u32, _: u32, _: f32, _: bool) -> Result<Vec<u8>, String> {
    Err("Synthetic videos need Windows Media Foundation".into())
}

/// Whether this PC can decode video. Tests skip without it.
#[cfg(test)]
pub fn supported() -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        mf::available()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// Screenshots: hold the viewer in its loading state.
pub fn stage_loading(app: &App) {
    with_view(|v| {
        v.pending = None;
        v.end_session();
    });
    app.global::<Player>().set_has_frame(false);
    app.global::<Player>().set_state("loading".into());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A BGRX frame where each pixel encodes its own position.
    fn frame(w: usize, h: usize, pitch: usize) -> Vec<u8> {
        let mut out = vec![0u8; pitch * h];
        for y in 0..h {
            for x in 0..w {
                let i = y * pitch + x * 4;
                out[i..i + 4].copy_from_slice(&[x as u8, y as u8, 7, 0]);
            }
        }
        out
    }

    fn at(img: &SharedPixelBuffer<Rgba8Pixel>, x: usize, y: usize) -> (u8, u8) {
        let p = img.as_slice()[y * img.width() as usize + x];
        // Blue held x and green held y; they land in b and g.
        (p.b, p.g)
    }

    #[test]
    fn frames_convert_crop_and_turn_upright() {
        let data = frame(6, 4, 32);
        let plane = Plane::new(&data, 32, false, 4);
        let full = Crop {
            x: 0,
            y: 0,
            width: 6,
            height: 4,
        };
        let img = to_rgba(&plane, full, 0);
        assert_eq!((img.width(), img.height()), (6, 4));
        let p = img.as_slice()[0];
        assert_eq!((p.r, p.a), (7, 255));
        assert_eq!(at(&img, 5, 3), (5, 3));
        // The aperture drops padding on the right and bottom.
        let crop = Crop {
            x: 1,
            y: 1,
            width: 4,
            height: 2,
        };
        let img = to_rgba(&plane, crop, 0);
        assert_eq!((img.width(), img.height()), (4, 2));
        assert_eq!(at(&img, 0, 0), (1, 1));
        // A clockwise quarter turn puts the bottom-left pixel at the top left.
        let img = to_rgba(&plane, full, 90);
        assert_eq!((img.width(), img.height()), (4, 6));
        assert_eq!(at(&img, 0, 0), (0, 3));
        assert_eq!(at(&img, 3, 0), (0, 0));
        let img = to_rgba(&plane, full, 180);
        assert_eq!(at(&img, 0, 0), (5, 3));
        let img = to_rgba(&plane, full, 270);
        assert_eq!((img.width(), img.height()), (4, 6));
        assert_eq!(at(&img, 0, 0), (5, 0));
        // Bottom-up buffers read in display order.
        let flipped = Plane::new(&data, 32, true, 4);
        assert_eq!(at(&to_rgba(&flipped, full, 0), 0, 0), (0, 3));
    }

    #[test]
    fn times_read_like_a_player() {
        assert_eq!(clock_text(Duration::from_secs(0)), "0:00");
        assert_eq!(clock_text(Duration::from_millis(65_900)), "1:05");
        assert_eq!(clock_text(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(speed_text(1.5), "1.5x");
        assert_eq!(speed_text(1.0), "1x");
    }

    const TIMEOUT: Duration = Duration::from_secs(30);
    fn until(decoder: &Decoder, ok: impl Fn(&Status) -> bool) -> Status {
        let start = Instant::now();
        loop {
            let s = decoder.status();
            assert!(s.error.is_none(), "{:?}", s.error);
            if ok(&s) {
                return s;
            }
            assert!(
                start.elapsed() < TIMEOUT,
                "decoder timed out with {} frames and {} samples",
                s.frames,
                s.samples
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn gifs_decode_into_a_short_loop_with_their_sound() {
        if !supported() {
            eprintln!("Media Foundation is missing; skipped");
            return;
        }
        let silent = sample_mp4(640, 360, 2.0, false).expect("synthetic MP4");
        let g = gif_loop(&silent, "video/mp4", 320, 24).expect("frames");
        assert!(
            g.frames.len() >= 2 && g.frames.len() <= 24,
            "{}",
            g.frames.len()
        );
        assert_eq!((g.frames[0].1.width(), g.frames[0].1.height()), (320, 180));
        assert!(g.frames.windows(2).all(|w| w[0].0 < w[1].0), "in order");
        assert!(g.length > Duration::from_millis(1900), "{:?}", g.length);
        assert!(g.sound.is_none(), "no sound track");

        let loud = sample_mp4(320, 180, 1.0, true).expect("synthetic MP4");
        let g = gif_loop(&loud, "video/mp4", 320, 64).expect("frames");
        let sound = g.sound.expect("a sound track");
        assert!(
            sound.duration() > Duration::from_millis(800),
            "{:?}",
            sound.duration()
        );
    }

    #[test]
    fn synthetic_mp4_decodes_seeks_and_feeds_sound() {
        if !supported() {
            eprintln!("Media Foundation is missing; skipped");
            return;
        }
        let mp4 = sample_mp4(320, 180, 2.0, true).expect("synthetic MP4");
        assert_eq!(&mp4[4..8], b"ftyp");
        let decoder = Decoder::open(mp4.clone(), "video/mp4", true);
        let s = until(&decoder, |s| {
            s.info.is_some() && s.audio.is_some() && s.frames >= 3
        });
        let info = s.info.expect("video info");
        assert_eq!((info.width, info.height), (320, 180));
        assert!(
            info.duration > Duration::from_millis(1900)
                && info.duration < Duration::from_millis(2200),
            "{:?}",
            info.duration
        );
        let (channels, rate) = s.audio.flatten().expect("an AAC track");
        assert_eq!((channels, rate), (2, 48_000));
        // Frames come in order, and the first one is the synthetic picture.
        let first = decoder.first().expect("a frame");
        // Media Foundation's encoder may start the first frame one frame in.
        assert!(first.at <= Duration::from_millis(50), "{:?}", first.at);
        assert_eq!((first.pixels.width(), first.pixels.height()), (320, 180));
        let corner = first.pixels.as_slice()[0];
        assert!(
            corner.b > corner.r,
            "the dusk gradient starts blue: {corner:?}"
        );
        let later = decoder.due(Duration::from_millis(100)).expect("due frames");
        assert!(later.at > first.at && later.at <= Duration::from_millis(100));
        // Sound flows into the feed and moves the clock.
        let mut feed = decoder.feed(channels, rate);
        until(&decoder, |s| s.samples >= 9600);
        let pulled: Vec<f32> = (&mut feed).take(9600).collect();
        assert!(
            pulled.iter().any(|v| v.abs() > 0.01),
            "the chime is audible"
        );
        let clock = decoder.sound_clock(channels, rate);
        assert!(
            clock >= Duration::from_millis(99) && clock <= Duration::from_millis(101),
            "{clock:?}"
        );
        // A seek drops what was queued and lands near the target.
        decoder.seek(Duration::from_millis(1500));
        assert_eq!(
            decoder.sound_clock(channels, rate),
            Duration::from_millis(1500)
        );
        until(&decoder, |s| s.frames >= 1);
        let after = decoder.first().expect("a frame after the seek");
        assert!(
            after.at + Duration::from_millis(50) >= Duration::from_millis(1500),
            "{:?}",
            after.at
        );
        // The picture runs out at the end of the file.
        let s = until(&decoder, |s| s.video_done);
        assert!(s.video_done);
        drop(decoder);
        // Without sound, the decoder never looks for a track.
        let silent = Decoder::open(mp4, "video/mp4", false);
        let s = until(&silent, |s| s.info.is_some());
        assert_eq!(s.audio, Some(None));
        // Garbage reports an error instead of hanging.
        let broken = Decoder::open(b"not a video".to_vec(), "video/mp4", true);
        let start = Instant::now();
        while broken.status().error.is_none() && start.elapsed() < TIMEOUT {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(broken.status().error.is_some());
    }
}
