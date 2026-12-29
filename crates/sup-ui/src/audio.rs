//! Voice notes and audio files. WhatsApp voice notes are Opus in an Ogg
//! container: a small Ogg reader feeds libopus. Other
//! formats (WAV, MP3, Vorbis) go through rodio's decoders. Decoding runs on
//! a worker thread; playback runs through rodio on the default output.
//! [`Stretch`] changes speed without changing pitch.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

/// Decoded audio, interleaved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pcm {
    pub samples: Vec<f32>,
    pub channels: u16,
    pub rate: u32,
}

impl Pcm {
    pub fn duration(&self) -> Duration {
        if self.channels == 0 || self.rate == 0 {
            return Duration::ZERO;
        }
        let frames = self.samples.len() as u64 / self.channels as u64;
        Duration::from_nanos(frames * 1_000_000_000 / self.rate as u64)
    }
}

/// Decode a voice note or audio file.
pub fn decode(bytes: &[u8]) -> Result<Pcm, String> {
    if bytes.starts_with(b"OggS") {
        let packets = ogg_packets(bytes)?;
        if packets.first().is_some_and(|p| p.starts_with(b"OpusHead")) {
            return decode_opus(&packets);
        }
    }
    decode_other(bytes)
}

/// The packets of the first logical stream in an Ogg file.
pub fn ogg_packets(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let bad = || "This audio file is damaged".to_string();
    let mut packets = vec![];
    let mut current: Vec<u8> = vec![];
    let mut serial = None;
    let mut pos = 0;
    while pos < bytes.len() {
        let page = bytes.get(pos..).ok_or_else(bad)?;
        if page.len() < 27 || &page[..4] != b"OggS" {
            return Err(bad());
        }
        let page_serial = u32::from_le_bytes(page[14..18].try_into().map_err(|_| bad())?);
        let count = page[26] as usize;
        let lacing = page.get(27..27 + count).ok_or_else(bad)?;
        let body_len: usize = lacing.iter().map(|&l| l as usize).sum();
        let body = page
            .get(27 + count..27 + count + body_len)
            .ok_or_else(bad)?;
        pos += 27 + count + body_len;
        if *serial.get_or_insert(page_serial) != page_serial {
            continue;
        }
        let mut offset = 0;
        for &len in lacing {
            current.extend_from_slice(&body[offset..offset + len as usize]);
            offset += len as usize;
            if len < 255 {
                packets.push(std::mem::take(&mut current));
            }
        }
    }
    Ok(packets)
}

fn decode_opus(packets: &[Vec<u8>]) -> Result<Pcm, String> {
    let bad = || "This voice note is damaged".to_string();
    let head = packets.first().ok_or_else(bad)?;
    if head.len() < 19 {
        return Err(bad());
    }
    let channels = head[9].clamp(1, 2) as usize;
    let pre_skip = u16::from_le_bytes([head[10], head[11]]) as usize;
    let gain = i16::from_le_bytes([head[16], head[17]]);
    // libopus, the reference decoder, also encodes Sup's own voice notes.
    let layout = if channels == 2 {
        opus::Channels::Stereo
    } else {
        opus::Channels::Mono
    };
    let mut decoder = opus::Decoder::new(48_000, layout).map_err(|_| bad())?;
    // The longest Opus packet is 120 ms: 5760 samples per channel at 48 kHz.
    let mut frame = vec![0f32; 5760 * channels];
    let mut samples = Vec::new();
    let (mut decoded, mut lost) = (0usize, 0usize);
    // The second packet holds tags. Audio starts with the third.
    for packet in packets.iter().skip(2) {
        let n = match decoder.decode_float(packet, &mut frame, false) {
            Ok(n) => {
                decoded += 1;
                n
            }
            // A packet that does not decode is treated as lost, as phones
            // do: libopus fills the gap instead of failing the whole note.
            Err(_) => {
                lost += 1;
                decoder.decode_float(&[], &mut frame, false).unwrap_or(0)
            }
        };
        samples.extend_from_slice(&frame[..n * channels]);
    }
    if decoded == 0 && lost > 0 {
        return Err(bad());
    }
    samples.drain(..(pre_skip * channels).min(samples.len()));
    if gain != 0 {
        let factor = 10f32.powf(gain as f32 / (20.0 * 256.0));
        samples.iter_mut().for_each(|s| *s *= factor);
    }
    Ok(Pcm {
        samples,
        channels: channels as u16,
        rate: 48_000,
    })
}

fn decode_other(bytes: &[u8]) -> Result<Pcm, String> {
    use rodio::Source;
    // With the length it also reads files whose index is at the end.
    let decoder = rodio::Decoder::builder()
        .with_data(std::io::Cursor::new(bytes.to_vec()))
        .with_byte_len(bytes.len() as u64)
        .with_seekable(true)
        .build()
        .map_err(|_| "This audio format is not supported yet".to_string())?;
    let channels = decoder.channels().get();
    let rate = decoder.sample_rate().get();
    Ok(Pcm {
        samples: decoder.collect(),
        channels,
        rate,
    })
}

/// A short tone as a WAV file, for the synthetic mock voice note and tests.
pub fn tone_wav(seconds: f32, rate: u32) -> Vec<u8> {
    let frames = (seconds * rate as f32) as u32;
    let mut out = Vec::with_capacity(44 + frames as usize * 2);
    let data_len = frames * 2;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let t = i as f32 / rate as f32;
        // Two soft notes with a fade, so it sounds like a chime.
        let pitch = if t < seconds / 2.0 { 523.25 } else { 659.25 };
        let fade = (1.0 - (t % (seconds / 2.0)) / (seconds / 2.0)).max(0.0);
        let v = (t * pitch * std::f32::consts::TAU).sin() * 0.25 * fade;
        out.extend_from_slice(&((v * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}

/// Controls shared between the UI and a playing [`Stretch`]: speed, seeks
/// and the position, counted in source frames actually emitted.
#[derive(Debug)]
pub struct Control {
    /// Source frames behind the newest emitted sample.
    position: AtomicU64,
    /// The playback speed as `f32` bits.
    speed: AtomicU32,
    /// A pending seek, in source frames. `u64::MAX` when none.
    seek: AtomicU64,
}

impl Control {
    pub fn new(at: u64, speed: f32) -> Self {
        Self {
            position: AtomicU64::new(at),
            speed: AtomicU32::new(speed.to_bits()),
            seek: AtomicU64::new(u64::MAX),
        }
    }

    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed.load(Ordering::Relaxed))
    }

    pub fn set_speed(&self, speed: f32) {
        self.speed
            .store(speed.clamp(0.25, 4.0).to_bits(), Ordering::Relaxed);
    }

    /// Jump to source frame `frame`. The stream drops what it built and
    /// fades in at the new place.
    pub fn seek(&self, frame: u64) {
        self.seek.store(frame, Ordering::Relaxed);
        self.position.store(frame, Ordering::Relaxed);
    }

    /// Source frames played so far.
    pub fn frames(&self) -> u64 {
        self.position.load(Ordering::Relaxed)
    }
}

/// Frames in one WSOLA window: 20 ms at 48 kHz.
const WINDOW: usize = 960;
/// Output frames per step: half a window, so Hann windows sum to one.
const HOP: usize = WINDOW / 2;
/// How far a window may shift to line up with the last one: 5 ms.
const TOLERANCE: usize = 240;
/// The fade-in after a start or a seek: 8 ms.
const FADE: usize = 384;

/// Plays audio at any speed without changing its pitch. WSOLA: each window
/// of the source is moved up to 5 ms to line up with the one before it,
/// then windows overlap and add at a fixed hop. At 1x no window moves, and
/// the Hann windows add back to the source exactly.
pub struct Stretch {
    samples: Arc<Vec<f32>>,
    channels: usize,
    rate: u32,
    control: Arc<Control>,
    /// Where the next window starts in the source, before alignment.
    nominal: f64,
    /// Where the last window started after alignment. None after a seek.
    previous: Option<usize>,
    /// Overlap-add accumulator: `WINDOW` frames, interleaved.
    acc: Vec<f32>,
    /// Finished output frames waiting to be read.
    ready: std::collections::VecDeque<f32>,
    /// Source frame for each queued output frame, for the position.
    frame_at: std::collections::VecDeque<u64>,
    /// Output frames left in the current fade-in.
    fade: usize,
    /// Interleaved samples read from the current frame.
    channel: usize,
    done: bool,
    window: Vec<f32>,
}

impl Stretch {
    pub fn new(samples: Arc<Vec<f32>>, channels: u16, rate: u32, control: Arc<Control>) -> Self {
        let start = control.frames();
        // A periodic Hann window: overlapping halves sum to exactly one.
        let window = (0..WINDOW)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos())
            .collect();
        Self {
            samples,
            channels: channels.max(1) as usize,
            rate,
            control,
            nominal: start as f64,
            previous: None,
            acc: vec![0.0; WINDOW * channels.max(1) as usize],
            ready: Default::default(),
            frame_at: Default::default(),
            fade: if start > 0 { FADE } else { 0 },
            channel: 0,
            done: false,
            window,
        }
    }

    fn len(&self) -> usize {
        self.samples.len() / self.channels
    }

    /// A mono view of source frame `i`, or silence past the end.
    fn mono(&self, i: usize) -> f32 {
        let c = self.channels;
        self.samples
            .get(i * c..i * c + c)
            .map_or(0.0, |s| s.iter().sum::<f32>() / c as f32)
    }

    /// The offset within the tolerance where the window best continues
    /// the last one.
    fn align(&self, nominal: usize, natural: usize, speed: f32) -> usize {
        if (speed - 1.0).abs() < 1e-3 {
            return nominal;
        }
        let lo = nominal.saturating_sub(TOLERANCE);
        let hi = (nominal + TOLERANCE).min(self.len().saturating_sub(HOP));
        let mut best = (f32::MIN, nominal.min(hi.max(lo)));
        // Every second offset and sample: plenty for speech, and cheap.
        let mut at = lo;
        while at <= hi {
            let mut sum = 0.0;
            for k in (0..HOP).step_by(2) {
                sum += self.mono(at + k) * self.mono(natural + k);
            }
            if sum > best.0 {
                best = (sum, at);
            }
            at += 2;
        }
        best.1
    }

    /// Apply a pending seek: drop everything built so far and fade in at
    /// the new place, so no old samples play.
    fn take_seek(&mut self) {
        let seek = self.control.seek.swap(u64::MAX, Ordering::Relaxed);
        if seek != u64::MAX {
            self.nominal = seek as f64;
            self.previous = None;
            self.acc.fill(0.0);
            self.ready.clear();
            self.frame_at.clear();
            self.fade = FADE;
            self.channel = 0;
            self.done = false;
        }
    }

    /// Build the next `HOP` output frames. False at the end.
    fn step(&mut self) -> bool {
        let len = self.len();
        let nominal = self.nominal.round() as usize;
        if nominal >= len {
            return false;
        }
        let speed = self.control.speed();
        let start = match self.previous {
            Some(prev) => self.align(nominal, prev + HOP, speed),
            None => nominal,
        };
        let c = self.channels;
        let first = self.previous.is_none();
        for n in 0..WINDOW {
            // The first window after a start or seek has no window before
            // it to meet, so its first half plays at full weight.
            let w = if first && n < HOP {
                1.0
            } else {
                self.window[n]
            };
            for ch in 0..c {
                let s = self
                    .samples
                    .get((start + n) * c + ch)
                    .copied()
                    .unwrap_or(0.0);
                self.acc[n * c + ch] += w * s;
            }
        }
        for n in 0..HOP {
            let at = self.nominal + n as f64 * speed as f64;
            for ch in 0..c {
                self.ready.push_back(self.acc[n * c + ch]);
            }
            self.frame_at.push_back((at as u64).min(len as u64));
        }
        self.acc.copy_within(HOP * c.., 0);
        let tail = self.acc.len() - HOP * c;
        self.acc[tail..].fill(0.0);
        self.previous = Some(start);
        self.nominal += HOP as f64 * speed as f64;
        true
    }
}

impl Iterator for Stretch {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        // Seeks apply between frames, never inside one.
        if self.channel == 0 {
            self.take_seek();
        }
        if self.ready.is_empty() && (self.done || !self.step()) {
            self.done = true;
            return None;
        }
        let sample = self.ready.pop_front()?;
        if self.channel == 0
            && let Some(frame) = self.frame_at.pop_front()
        {
            self.control.position.store(frame, Ordering::Relaxed);
        }
        let gain = if self.fade > 0 {
            1.0 - self.fade as f32 / FADE as f32
        } else {
            1.0
        };
        self.channel += 1;
        if self.channel == self.channels {
            self.channel = 0;
            self.fade = self.fade.saturating_sub(1);
        }
        Some(sample * gain)
    }
}

impl rodio::Source for Stretch {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        std::num::NonZero::new(self.channels as u16).expect("channels")
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        std::num::NonZero::new(self.rate).expect("rate")
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Stretch `samples` to play at `speed` without a pitch change, as one
/// buffer, for tests.
#[cfg(test)]
pub fn stretch(samples: &[f32], channels: u16, rate: u32, speed: f32) -> Vec<f32> {
    let control = Arc::new(Control::new(0, speed));
    Stretch::new(Arc::new(samples.to_vec()), channels, rate, control).collect()
}

/// Audio output. It opens the default device on first use.
#[derive(Default)]
pub struct Speaker {
    sink: Option<rodio::MixerDeviceSink>,
    player: Option<rodio::Player>,
    control: Option<Arc<Control>>,
    rate: u32,
}

impl Speaker {
    fn player(&mut self) -> Result<&rodio::Player, String> {
        if self.player.is_none() {
            let mut sink = rodio::DeviceSinkBuilder::open_default_sink()
                .map_err(|_| "No audio output is available".to_string())?;
            sink.log_on_drop(false);
            self.player = Some(rodio::Player::connect_new(sink.mixer()));
            self.sink = Some(sink);
        }
        Ok(self.player.as_ref().expect("player"))
    }

    /// A second player on the same output, for video sound beside voice
    /// notes.
    pub fn connect(&mut self) -> Result<rodio::Player, String> {
        self.player()?;
        let sink = self.sink.as_ref().ok_or("No audio output is available")?;
        Ok(rodio::Player::connect_new(sink.mixer()))
    }

    /// Start `pcm` from `at` at `speed`, replacing whatever played. Speed
    /// keeps the pitch.
    pub fn play(&mut self, pcm: &Pcm, at: Duration, speed: f32) -> Result<(), String> {
        if pcm.channels == 0 || pcm.rate == 0 {
            return Err("This audio file is empty".into());
        }
        let frame = (at.as_secs_f64() * pcm.rate as f64) as u64;
        let control = Arc::new(Control::new(frame, speed));
        let source = Stretch::new(
            Arc::new(pcm.samples.clone()),
            pcm.channels,
            pcm.rate,
            control.clone(),
        );
        let player = self.player()?;
        player.clear();
        player.append(source);
        player.play();
        self.control = Some(control);
        self.rate = pcm.rate;
        Ok(())
    }

    pub fn pause(&self) {
        if let Some(p) = &self.player {
            p.pause();
        }
    }

    /// Jump within what plays. The stream fades in at the new place.
    pub fn seek(&self, at: Duration) {
        if let Some(c) = &self.control {
            c.seek((at.as_secs_f64() * self.rate as f64) as u64);
        }
    }

    pub fn set_speed(&self, speed: f32) {
        if let Some(c) = &self.control {
            c.set_speed(speed);
        }
    }

    pub fn stop(&mut self) {
        if let Some(p) = &self.player {
            p.clear();
        }
        self.control = None;
    }

    /// Where playback is in the source, from the frames emitted so far at
    /// whatever speeds they played.
    pub fn position(&self) -> Duration {
        match &self.control {
            Some(c) if self.rate > 0 => {
                Duration::from_secs_f64(c.frames() as f64 / self.rate as f64)
            }
            _ => Duration::ZERO,
        }
    }

    pub fn finished(&self) -> bool {
        self.player.as_ref().is_none_or(rodio::Player::empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One Ogg page holding `packets`.
    fn page(serial: u32, seq: u32, packets: &[&[u8]], continued: bool) -> Vec<u8> {
        let mut lacing = vec![];
        let mut body = vec![];
        for p in packets {
            let mut left = p.len();
            while left >= 255 {
                lacing.push(255u8);
                left -= 255;
            }
            lacing.push(left as u8);
            body.extend_from_slice(p);
        }
        let mut out = b"OggS".to_vec();
        out.push(0);
        out.push(if continued { 1 } else { 0 });
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.push(lacing.len() as u8);
        out.extend_from_slice(&lacing);
        out.extend_from_slice(&body);
        out
    }

    fn opus_head(channels: u8, pre_skip: u16) -> Vec<u8> {
        let mut head = b"OpusHead".to_vec();
        head.push(1);
        head.push(channels);
        head.extend_from_slice(&pre_skip.to_le_bytes());
        head.extend_from_slice(&48_000u32.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes());
        head.push(0);
        head
    }

    #[test]
    fn ogg_reader_joins_long_packets_and_skips_other_streams() {
        let long = vec![7u8; 600];
        let mut file = page(1, 0, &[b"first", &long], false);
        file.extend(page(2, 0, &[b"other stream"], false));
        file.extend(page(1, 1, &[b"last"], false));
        let packets = ogg_packets(&file).unwrap();
        assert_eq!(packets, [b"first".to_vec(), long, b"last".to_vec()]);
        assert!(ogg_packets(b"OggS\0broken").is_err());
        let mut cut = page(1, 0, &[b"abc"], false);
        cut.truncate(cut.len() - 1);
        assert!(ogg_packets(&cut).is_err());
    }

    #[test]
    fn opus_voice_notes_decode_with_pre_skip() {
        // Empty 20 ms CELT frames decode as concealment: silence of the
        // right length, which is enough to check framing and pre-skip.
        let frames: Vec<&[u8]> = vec![&[0xF8]; 10];
        let mut file = page(9, 0, &[&opus_head(1, 312)], false);
        file.extend(page(9, 1, &[b"OpusTags\0\0\0\0\0\0\0\0"], false));
        file.extend(page(9, 2, &frames, false));
        let pcm = decode(&file).unwrap();
        assert_eq!((pcm.channels, pcm.rate), (1, 48_000));
        assert_eq!(pcm.samples.len(), 10 * 960 - 312);
        assert!(pcm.duration() < Duration::from_millis(200));
        assert!(decode(&page(9, 0, &[b"OpusHead"], false)).is_err());
    }

    #[test]
    fn wav_decodes_through_rodio() {
        let pcm = decode(&tone_wav(0.5, 16_000)).unwrap();
        assert_eq!((pcm.channels, pcm.rate), (1, 16_000));
        assert_eq!(pcm.samples.len(), 8000);
        assert_eq!(pcm.duration(), Duration::from_millis(500));
        assert!(pcm.samples.iter().any(|s| s.abs() > 0.1));
        assert!(decode(b"not audio").is_err());
    }

    fn tone(seconds: f32, rate: u32, hz: f32) -> Vec<f32> {
        (0..(seconds * rate as f32) as usize)
            .map(|i| (i as f32 / rate as f32 * hz * std::f32::consts::TAU).sin() * 0.5)
            .collect()
    }

    /// Zero crossings per second, which follow the pitch.
    fn crossings(s: &[f32], rate: u32) -> f32 {
        let n = s
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        n as f32 / (s.len() as f32 / rate as f32)
    }

    #[test]
    fn stretching_shortens_the_note_and_keeps_the_pitch() {
        let input = tone(2.0, 48_000, 300.0);
        for speed in [1.5f32, 2.0] {
            let out = stretch(&input, 1, 48_000, speed);
            let want = input.len() as f32 / speed;
            let slack = (HOP * 2) as f32;
            assert!(
                (out.len() as f32 - want).abs() <= slack,
                "{speed}x: {} frames, want {want}",
                out.len()
            );
            let pitch = crossings(&out[HOP..out.len() - HOP], 48_000);
            assert!(
                (pitch - 600.0).abs() < 15.0,
                "{speed}x: {pitch} crossings/s"
            );
        }
        // Stereo keeps its frames together.
        let stereo: Vec<f32> = input.iter().flat_map(|&s| [s, -s]).collect();
        let out = stretch(&stereo, 2, 48_000, 2.0);
        assert_eq!(out.len() % 2, 0);
        assert!(out.chunks(2).all(|f| (f[0] + f[1]).abs() < 1e-4));
    }

    #[test]
    fn normal_speed_plays_the_source_unchanged() {
        let input = tone(0.5, 48_000, 440.0);
        let out = stretch(&input, 1, 48_000, 1.0);
        assert!(out.len() >= input.len());
        let worst = input
            .iter()
            .zip(&out)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-4, "{worst}");
    }

    #[test]
    fn the_position_counts_source_frames_at_each_speed() {
        let samples = Arc::new(tone(4.0, 48_000, 200.0));
        let control = Arc::new(Control::new(0, 1.0));
        let mut s = Stretch::new(samples, 1, 48_000, control.clone());
        // One second at 1x is one second of source.
        s.by_ref().take(48_000).for_each(drop);
        let at = control.frames() as i64;
        assert!((at - 48_000).abs() <= 2, "{at}");
        // One more second of output at 2x covers two seconds of source.
        control.set_speed(2.0);
        s.by_ref().take(48_000).for_each(drop);
        let at = control.frames() as i64;
        assert!((at - 48_000 * 3).abs() <= HOP as i64 * 2, "{at}");
        // A seek moves the position at once and the stream follows.
        control.seek(24_000);
        assert_eq!(control.frames(), 24_000);
        control.set_speed(1.0);
        s.by_ref().take(4_800).for_each(drop);
        let at = control.frames() as i64;
        assert!((at - 28_800).abs() <= 2, "{at}");
    }

    #[test]
    fn a_seek_fades_in_without_old_samples() {
        let samples = Arc::new(vec![0.8f32; 96_000]);
        let control = Arc::new(Control::new(0, 1.0));
        let mut s = Stretch::new(samples, 1, 48_000, control.clone());
        s.by_ref().take(1_000).for_each(drop);
        control.seek(50_000);
        let after: Vec<f32> = s.by_ref().take(FADE + 10).collect();
        assert!(after[0].abs() < 0.01, "starts silent: {}", after[0]);
        assert!(
            after.windows(2).all(|w| w[1] >= w[0] - 1e-6),
            "rises smoothly"
        );
        assert!((after[FADE + 5] - 0.8).abs() < 1e-4);
    }
}
