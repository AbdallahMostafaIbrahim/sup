//! Recording voice notes. A microphone feeds a [`Recorder`] through cpal,
//! which rodio already links. [`finish`] turns the take into what WhatsApp
//! sends: Ogg Opus, mono, 16 kHz, with a 64-value waveform. libopus does
//! the encoding through the `opus` crate (BSD-3-Clause); the Ogg pages are
//! written here.
//!
//! The recorder does not care where samples come from. Tests and the
//! screenshot stages push synthetic audio with [`Recorder::fake`].

use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

/// WhatsApp voice notes are 16 kHz mono.
pub const RATE: u32 = 16_000;
/// 20 ms of audio at [`RATE`], one Opus packet.
const FRAME: usize = 320;
/// Values in a WhatsApp waveform.
pub const WAVE_POINTS: usize = 64;
/// The level meter adds a bar this often.
const LEVEL_STEP: Duration = Duration::from_millis(60);
/// Recording stops here. WhatsApp allows longer notes, but a quarter of an
/// hour of raw audio is already about 170 MB at 48 kHz.
pub const MAX_SECONDS: u32 = 15 * 60;
/// Shorter notes are dropped, as in WhatsApp.
pub const MIN_SECONDS: f32 = 1.0;
/// Opus bit rate. WhatsApp's own notes run near this.
const BITRATE: i32 = 24_000;

/// A microphone: an ID to save and a name to show.
#[derive(Clone, Debug, PartialEq)]
pub struct Mic {
    pub id: String,
    pub name: String,
}

/// The microphones Windows knows about, the default first.
pub fn microphones() -> Vec<Mic> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let mut mics: Vec<(bool, Mic)> = host
        .input_devices()
        .map(|list| {
            list.filter_map(|d| {
                let id = d.id().ok()?;
                let name = d
                    .description()
                    .map(|n| n.name().to_owned())
                    .unwrap_or_else(|_| d.to_string());
                let other = Some(&id) != default.as_ref();
                Some((
                    other,
                    Mic {
                        id: id.to_string(),
                        name,
                    },
                ))
            })
            .collect()
        })
        .unwrap_or_default();
    // Stable, so Windows' order holds after the default.
    mics.sort_by_key(|(other, _)| *other);
    mics.dedup_by(|a, b| a.1.id == b.1.id);
    mics.into_iter().map(|(_, m)| m).collect()
}

/// What one recording has collected so far.
#[derive(Default)]
struct Take {
    /// Mono samples at `rate`.
    samples: Vec<f32>,
    rate: u32,
    paused: bool,
    /// Loudness per [`LEVEL_STEP`], 0 to 1, for the live meter.
    levels: Vec<f32>,
    peak: f32,
    counted: usize,
    /// The device failed after it started, for example when unplugged.
    error: Option<String>,
    /// The take reached [`MAX_SECONDS`].
    full: bool,
}

impl Take {
    /// Add interleaved samples with `channels` channels.
    fn push(&mut self, data: &[f32], channels: usize) {
        if self.paused || self.full {
            return;
        }
        let step = (self.rate as f32 * LEVEL_STEP.as_secs_f32()) as usize;
        for frame in data.chunks(channels.max(1)) {
            let s = frame.iter().sum::<f32>() / frame.len() as f32;
            self.samples.push(s);
            self.peak = self.peak.max(s.abs());
            self.counted += 1;
            if self.counted >= step.max(1) {
                self.levels.push(level(self.peak));
                self.peak = 0.0;
                self.counted = 0;
            }
        }
        if self.samples.len() >= (MAX_SECONDS * self.rate) as usize {
            self.samples.truncate((MAX_SECONDS * self.rate) as usize);
            self.full = true;
        }
    }
}

/// A peak amplitude on a scale that suits speech: quiet talk still moves
/// the bars and loud talk does not pin them.
fn level(peak: f32) -> f32 {
    if peak <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * peak.log10();
    ((db + 50.0) / 50.0).clamp(0.0, 1.0)
}

/// A recording in progress. Dropping it stops the microphone.
pub struct Recorder {
    take: Arc<Mutex<Take>>,
    stop: Option<mpsc::Sender<()>>,
}

impl Recorder {
    /// Start recording from the microphone with ID `mic`, or from the
    /// default one. Fails with a sentence to show the user.
    pub fn open(mic: Option<&str>) -> Result<Self, String> {
        let take = Arc::new(Mutex::new(Take::default()));
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready, started) = mpsc::channel::<Result<(), String>>();
        let shared = take.clone();
        let mic = mic.map(str::to_owned);
        std::thread::Builder::new()
            .name("sup-mic".into())
            .spawn(move || {
                // The stream lives and dies on this thread, as WASAPI wants.
                match capture(mic.as_deref(), shared) {
                    Ok(stream) => {
                        let _ = ready.send(Ok(()));
                        let _ = stopped.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e));
                    }
                }
            })
            .map_err(|_| "Could not start recording".to_string())?;
        match started.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                take,
                stop: Some(stop),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("The microphone did not respond. Try again".into()),
        }
    }

    /// A recorder with no device. Samples arrive through [`Recorder::push`].
    pub fn fake(rate: u32) -> Self {
        Self {
            take: Arc::new(Mutex::new(Take {
                rate,
                ..Default::default()
            })),
            stop: None,
        }
    }

    fn take(&self) -> std::sync::MutexGuard<'_, Take> {
        self.take.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Add mono samples, as a device would.
    pub fn push(&self, samples: &[f32]) {
        self.take().push(samples, 1);
    }

    pub fn set_paused(&self, paused: bool) {
        self.take().paused = paused;
    }

    /// How much audio has been kept.
    pub fn elapsed(&self) -> Duration {
        let t = self.take();
        if t.rate == 0 {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(t.samples.len() as f64 / t.rate as f64)
    }

    /// The last `n` meter levels, oldest first, padded with silence.
    pub fn levels(&self, n: usize) -> Vec<f32> {
        let t = self.take();
        let tail = &t.levels[t.levels.len().saturating_sub(n)..];
        let mut out = vec![0.0; n - tail.len()];
        out.extend_from_slice(tail);
        out
    }

    /// Why the device stopped, once.
    pub fn error(&self) -> Option<String> {
        self.take().error.take()
    }

    pub fn full(&self) -> bool {
        self.take().full
    }

    /// The audio so far, resampled to [`RATE`]. Recording goes on.
    pub fn snapshot(&self) -> Vec<f32> {
        let t = self.take();
        resample(&t.samples, t.rate, RATE)
    }

    /// Stop the microphone and keep the audio, at [`RATE`].
    pub fn finish(mut self) -> Vec<f32> {
        self.stop.take();
        let t = std::mem::take(&mut *self.take());
        resample(&t.samples, t.rate, RATE)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Dropping the sender wakes the device thread, which closes it.
        self.stop.take();
    }
}

/// Open the device and stream its samples into `take`.
fn capture(mic: Option<&str>, take: Arc<Mutex<Take>>) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    #[cfg(target_os = "macos")]
    crate::mac::microphone()?;
    let host = cpal::default_host();
    let device = match mic {
        Some(id) => id
            .parse::<cpal::DeviceId>()
            .ok()
            .and_then(|id| host.device_by_id(&id))
            .or_else(|| host.default_input_device()),
        None => host.default_input_device(),
    }
    .ok_or_else(|| "No microphone found. Connect one and try again".to_string())?;
    let config = device.default_input_config().map_err(explain)?;
    let channels = config.channels() as usize;
    take.lock().unwrap_or_else(|e| e.into_inner()).rate = config.sample_rate();
    let format = config.sample_format();
    let config = config.config();
    macro_rules! build {
        ($t:ty) => {{
            let take = take.clone();
            let failed = take.clone();
            device.build_input_stream::<$t, _, _>(
                config,
                move |data: &[$t], _| {
                    let floats: Vec<f32> = data
                        .iter()
                        .map(|&s| <f32 as cpal::FromSample<$t>>::from_sample_(s))
                        .collect();
                    take.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(&floats, channels);
                },
                move |e| {
                    if matches!(
                        e.kind(),
                        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
                    ) {
                        failed.lock().unwrap_or_else(|e| e.into_inner()).error =
                            Some("The microphone disconnected".into());
                    }
                },
                None,
            )
        }};
    }
    let stream = match format {
        cpal::SampleFormat::F32 => build!(f32),
        cpal::SampleFormat::I16 => build!(i16),
        cpal::SampleFormat::I32 => build!(i32),
        cpal::SampleFormat::U16 => build!(u16),
        cpal::SampleFormat::U8 => build!(u8),
        cpal::SampleFormat::I8 => build!(i8),
        _ => return Err("This microphone's audio format is not supported".into()),
    }
    .map_err(explain)?;
    stream.play().map_err(explain)?;
    Ok(stream)
}

/// A device error as a sentence for the user.
fn explain(e: cpal::Error) -> String {
    match e.kind() {
        cpal::ErrorKind::PermissionDenied => "Windows blocked the microphone. Allow desktop apps \
             to use it in Settings, Privacy and security, Microphone"
            .into(),
        cpal::ErrorKind::DeviceBusy => "Another app is using the microphone".into(),
        cpal::ErrorKind::DeviceNotAvailable => {
            "The microphone is not available. Check that it is connected".into()
        }
        _ => "Could not open the microphone".into(),
    }
}

/// Resample mono audio. Going down, each output sample averages the input
/// it covers, which keeps speech clean without a filter design. Going up,
/// samples are interpolated.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || from == 0 || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let len = (input.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let start = i as f64 * ratio;
        if ratio > 1.0 {
            let (a, b) = (start as usize, ((start + ratio) as usize).min(input.len()));
            let span = &input[a..b.max(a + 1).min(input.len())];
            out.push(span.iter().sum::<f32>() / span.len().max(1) as f32);
        } else {
            let a = start as usize;
            let t = (start - a as f64) as f32;
            let next = input.get(a + 1).copied().unwrap_or(input[a]);
            out.push(input[a] * (1.0 - t) + next * t);
        }
    }
    out
}

/// WhatsApp's waveform: the loudness of 64 equal slices, scaled so the
/// loudest is 100.
pub fn waveform(pcm: &[f32]) -> Vec<u8> {
    if pcm.is_empty() {
        return vec![0; WAVE_POINTS];
    }
    let slices: Vec<f32> = (0..WAVE_POINTS)
        .map(|i| {
            let a = i * pcm.len() / WAVE_POINTS;
            let b = ((i + 1) * pcm.len() / WAVE_POINTS)
                .max(a + 1)
                .min(pcm.len());
            let part = &pcm[a.min(pcm.len() - 1)..b];
            part.iter().map(|s| s.abs()).sum::<f32>() / part.len() as f32
        })
        .collect();
    let loudest = slices.iter().copied().fold(0.0, f32::max);
    if loudest <= 1e-6 {
        return vec![0; WAVE_POINTS];
    }
    slices
        .iter()
        .map(|s| (s / loudest * 100.0).round() as u8)
        .collect()
}

/// A finished voice note, ready to send.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Note {
    /// Ogg Opus.
    pub bytes: Vec<u8>,
    pub seconds: u32,
    pub waveform: Vec<u8>,
}

/// Encode audio at [`RATE`] as a voice note.
pub fn finish(pcm: &[f32]) -> Result<Note, String> {
    let seconds = (pcm.len() as f32 / RATE as f32).round().max(1.0) as u32;
    Ok(Note {
        bytes: encode(pcm)?,
        seconds,
        waveform: waveform(pcm),
    })
}

/// Encode mono audio at [`RATE`] as Ogg Opus, 20 ms per packet.
pub fn encode(pcm: &[f32]) -> Result<Vec<u8>, String> {
    let fail = |_| "Could not encode the voice message".to_string();
    let mut encoder =
        opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).map_err(fail)?;
    encoder
        .set_bitrate(opus::Bitrate::Bits(BITRATE))
        .map_err(fail)?;
    // Granule positions count 48 kHz samples, whatever the input rate.
    let scale = (48_000 / RATE) as u64;
    let lookahead = encoder.get_lookahead().map_err(fail)?.max(0) as usize;
    let pre_skip = lookahead as u64 * scale;
    // The encoder holds back `lookahead` samples, so silence pushes the
    // last of the voice out. The end granule trims it again.
    let total = pcm.len();
    let pcm: Vec<f32> = pcm
        .iter()
        .copied()
        .chain(std::iter::repeat_n(0.0, lookahead))
        .collect();
    let pcm = pcm.as_slice();
    let mut ogg = OggWriter::new(0x5375_7056);
    ogg.page(&[&opus_head(pre_skip as u16)], 0, true, false);
    ogg.page(&[&opus_tags()], 0, false, false);
    let frames = pcm.len().div_ceil(FRAME).max(1);
    let end = pre_skip + total as u64 * scale;
    let mut packet = vec![0u8; 1500];
    let mut chunk = vec![0f32; FRAME];
    let mut page: Vec<Vec<u8>> = vec![];
    // One page per second keeps pages small and seeking cheap.
    let per_page = 50;
    for i in 0..frames {
        let part = &pcm[(i * FRAME).min(pcm.len())..((i + 1) * FRAME).min(pcm.len())];
        chunk.fill(0.0);
        chunk[..part.len()].copy_from_slice(part);
        let n = encoder.encode_float(&chunk, &mut packet).map_err(fail)?;
        page.push(packet[..n].to_vec());
        let last = i + 1 == frames;
        if page.len() == per_page || last {
            let granule = if last {
                end
            } else {
                pre_skip + ((i + 1) * FRAME) as u64 * scale
            };
            let refs: Vec<&[u8]> = page.iter().map(Vec::as_slice).collect();
            ogg.page(&refs, granule, false, last);
            page.clear();
        }
    }
    Ok(ogg.out)
}

fn opus_head(pre_skip: u16) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.push(1);
    head.push(1);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    head
}

fn opus_tags() -> Vec<u8> {
    let vendor = b"Sup";
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes());
    tags
}

/// Writes one logical Ogg stream. See RFC 3533.
struct OggWriter {
    out: Vec<u8>,
    serial: u32,
    sequence: u32,
}

impl OggWriter {
    fn new(serial: u32) -> Self {
        Self {
            out: vec![],
            serial,
            sequence: 0,
        }
    }

    /// Write whole packets as one page. Packets here stay well under the
    /// 255 lacing values a page allows.
    fn page(&mut self, packets: &[&[u8]], granule: u64, first: bool, last: bool) {
        let mut lacing = vec![];
        for p in packets {
            let mut left = p.len();
            while left >= 255 {
                lacing.push(255u8);
                left -= 255;
            }
            lacing.push(left as u8);
        }
        debug_assert!(lacing.len() <= 255);
        let start = self.out.len();
        self.out.extend_from_slice(b"OggS");
        self.out.push(0);
        self.out
            .push(if first { 0x02 } else { 0 } | if last { 0x04 } else { 0 });
        self.out.extend_from_slice(&granule.to_le_bytes());
        self.out.extend_from_slice(&self.serial.to_le_bytes());
        self.out.extend_from_slice(&self.sequence.to_le_bytes());
        self.out.extend_from_slice(&0u32.to_le_bytes());
        self.out.push(lacing.len() as u8);
        self.out.extend_from_slice(&lacing);
        for p in packets {
            self.out.extend_from_slice(p);
        }
        let crc = ogg_crc(&self.out[start..]);
        self.out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
        self.sequence += 1;
    }
}

/// Ogg's CRC-32: polynomial 0x04C11DB7, no reflection, starting at zero.
fn ogg_crc(bytes: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut r = (i as u32) << 24;
            for _ in 0..8 {
                r = if r & 0x8000_0000 != 0 {
                    (r << 1) ^ 0x04C1_1DB7
                } else {
                    r << 1
                };
            }
            *slot = r;
        }
        t
    });
    bytes.iter().fold(0u32, |crc, &b| {
        (crc << 8) ^ table[((crc >> 24) as u8 ^ b) as usize]
    })
}

/// Spread a 64-value waveform, or any list of levels, over `n` bars.
pub fn bars(levels: &[f32], n: usize) -> Vec<f32> {
    if levels.is_empty() || n == 0 {
        return vec![0.0; n];
    }
    (0..n)
        .map(|i| {
            let a = i * levels.len() / n;
            let b = ((i + 1) * levels.len() / n).max(a + 1).min(levels.len());
            levels[a..b].iter().copied().fold(0.0, f32::max)
        })
        .collect()
}

/// A synthetic voice: a tone with a syllable rhythm, for tests, the mock
/// server and screenshots. Never a recording of anyone.
pub fn synthetic_speech(seconds: f32, rate: u32, seed: u32) -> Vec<f32> {
    let n = (seconds * rate as f32) as usize;
    let pitch = 150.0 + (seed % 5) as f32 * 30.0;
    (0..n)
        .map(|i| {
            let t = i as f32 / rate as f32;
            // Syllables about four times a second, with pauses between words.
            let syllable = ((t * 4.3 + seed as f32 * 0.37).sin() * 0.5 + 0.5).powf(1.6);
            let word = if (t * 0.9 + seed as f32).sin() > -0.55 {
                1.0
            } else {
                0.08
            };
            let voice = (t * pitch * std::f32::consts::TAU).sin() * 0.6
                + (t * pitch * 2.0 * std::f32::consts::TAU).sin() * 0.25
                + (t * pitch * 3.0 * std::f32::consts::TAU).sin() * 0.1;
            voice * syllable * word * 0.5
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_encode_as_ogg_opus_that_decodes_to_the_same_length() {
        let pcm = synthetic_speech(2.5, RATE, 1);
        let note = finish(&pcm).unwrap();
        assert_eq!(note.seconds, 3);
        assert_eq!(note.waveform.len(), WAVE_POINTS);
        assert_eq!(note.waveform.iter().max(), Some(&100));
        assert!(&note.bytes[..4] == b"OggS");
        // 24 kb/s for 2.5 s is about 7.5 kB.
        assert!(note.bytes.len() < 12_000, "{} bytes", note.bytes.len());
        let packets = crate::audio::ogg_packets(&note.bytes).unwrap();
        assert!(packets[0].starts_with(b"OpusHead"));
        assert!(packets[1].starts_with(b"OpusTags"));
        assert!(packets.len() >= 2 + pcm.len().div_ceil(FRAME));
        let decoded = crate::audio::decode(&note.bytes).unwrap();
        assert_eq!((decoded.channels, decoded.rate), (1, 48_000));
        let want = Duration::from_secs_f32(2.5);
        let got = decoded.duration();
        assert!(
            got >= want && got < want + Duration::from_millis(25),
            "{got:?}"
        );
        // The decoded voice is not silence.
        let loud = decoded.samples.iter().map(|s| s.abs()).fold(0.0, f32::max);
        assert!(loud > 0.1, "{loud}");
    }

    #[test]
    fn every_page_carries_a_valid_crc_and_the_last_ends_the_stream() {
        let note = encode(&synthetic_speech(3.2, RATE, 2)).unwrap();
        let mut pos = 0;
        let mut pages = 0;
        let mut last_flags = 0;
        while pos < note.len() {
            let page = &note[pos..];
            let count = page[26] as usize;
            let body: usize = page[27..27 + count].iter().map(|&l| l as usize).sum();
            let len = 27 + count + body;
            let mut copy = page[..len].to_vec();
            let crc = u32::from_le_bytes(copy[22..26].try_into().unwrap());
            copy[22..26].fill(0);
            assert_eq!(ogg_crc(&copy), crc, "page {pages}");
            assert_eq!(u32::from_le_bytes(page[18..22].try_into().unwrap()), pages);
            last_flags = page[5];
            pos += len;
            pages += 1;
        }
        assert_eq!(note[5], 0x02, "the first page begins the stream");
        assert_eq!(last_flags, 0x04, "the last page ends it");
        // A known CRC: "OggS" alone.
        assert_eq!(ogg_crc(b"OggS"), 0x5FB0_A94F);
    }

    #[test]
    fn resampling_keeps_length_and_pitch() {
        let input: Vec<f32> = (0..48_000)
            .map(|i| (i as f32 / 48_000.0 * 440.0 * std::f32::consts::TAU).sin())
            .collect();
        let out = resample(&input, 48_000, RATE);
        assert_eq!(out.len(), 16_000);
        // Zero crossings: 880 per second for 440 Hz.
        let crossings = out
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        assert!((870..=890).contains(&crossings), "{crossings}");
        assert_eq!(resample(&[0.5; 8], 8_000, RATE).len(), 16);
        assert_eq!(resample(&[], 44_100, RATE), Vec::<f32>::new());
    }

    #[test]
    fn waveforms_scale_to_the_loudest_slice() {
        let mut pcm = vec![0.0f32; 6400];
        pcm[..100].fill(0.5);
        pcm[6300..].fill(0.25);
        let w = waveform(&pcm);
        assert_eq!(w.len(), 64);
        assert_eq!((w[0], w[63]), (100, 50));
        assert!(w[1..63].iter().all(|&v| v == 0));
        assert_eq!(waveform(&[0.0; 10]), vec![0; 64]);
        assert_eq!(waveform(&[]), vec![0; 64]);
        assert_eq!(bars(&[0.1, 0.9, 0.3, 0.2], 2), [0.9, 0.3]);
        assert_eq!(bars(&[0.4], 3), [0.4, 0.4, 0.4]);
    }

    #[test]
    fn the_recorder_pauses_meters_and_stops_at_the_limit() {
        let rec = Recorder::fake(48_000);
        rec.push(&synthetic_speech(1.0, 48_000, 3));
        assert_eq!(rec.elapsed(), Duration::from_secs(1));
        rec.set_paused(true);
        rec.push(&[0.5; 48_000]);
        assert_eq!(
            rec.elapsed(),
            Duration::from_secs(1),
            "paused audio is dropped"
        );
        rec.set_paused(false);
        let levels = rec.levels(40);
        assert_eq!(levels.len(), 40);
        assert!(levels.iter().any(|&l| l > 0.3));
        assert_eq!(rec.snapshot().len(), 16_000);
        let pcm = rec.finish();
        assert_eq!(pcm.len(), 16_000);

        let long = Recorder::fake(1_000);
        long.push(&vec![0.1; (MAX_SECONDS as usize + 5) * 1_000]);
        assert!(long.full());
        assert_eq!(long.elapsed(), Duration::from_secs(MAX_SECONDS as u64));
    }

    #[test]
    fn levels_follow_loudness() {
        assert_eq!(level(0.0), 0.0);
        assert_eq!(level(1.0), 1.0);
        assert!(level(0.05) > 0.2 && level(0.05) < level(0.3));
    }
}
