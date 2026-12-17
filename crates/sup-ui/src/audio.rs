//! Voice notes and audio files. WhatsApp voice notes are Opus in an Ogg
//! container: a small Ogg reader feeds the pure Rust `opus-decoder`. Other
//! formats (WAV, MP3, Vorbis) go through rodio's decoders. Decoding runs on
//! a worker thread; playback runs through rodio on the default output.

use std::time::Duration;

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
    let mut decoder = opus_decoder::OpusDecoder::new(48_000, channels).map_err(|_| bad())?;
    // The longest Opus packet is 120 ms: 5760 samples per channel at 48 kHz.
    let mut frame = vec![0f32; 5760 * channels];
    let mut samples = Vec::new();
    // The second packet holds tags. Audio starts with the third.
    for packet in packets.iter().skip(2) {
        let n = decoder
            .decode_float(packet, &mut frame, false)
            .map_err(|_| bad())?;
        samples.extend_from_slice(&frame[..n * channels]);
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
    let decoder = rodio::Decoder::try_from(std::io::Cursor::new(bytes.to_vec()))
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

/// Audio output. It opens the default device on first use.
#[derive(Default)]
pub struct Speaker {
    sink: Option<rodio::MixerDeviceSink>,
    player: Option<rodio::Player>,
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

    /// Start `pcm` from `at` at `speed`, replacing whatever played.
    pub fn play(&mut self, pcm: &Pcm, at: Duration, speed: f32) -> Result<(), String> {
        let (Some(channels), Some(rate)) = (
            std::num::NonZero::new(pcm.channels),
            std::num::NonZero::new(pcm.rate),
        ) else {
            return Err("This audio file is empty".into());
        };
        let player = self.player()?;
        player.clear();
        player.append(rodio::buffer::SamplesBuffer::new(
            channels,
            rate,
            pcm.samples.clone(),
        ));
        player.set_speed(speed);
        if !at.is_zero() {
            let _ = player.try_seek(at);
        }
        player.play();
        Ok(())
    }

    pub fn pause(&self) {
        if let Some(p) = &self.player {
            p.pause();
        }
    }

    pub fn seek(&self, at: Duration) {
        if let Some(p) = &self.player {
            let _ = p.try_seek(at);
        }
    }

    pub fn set_speed(&self, speed: f32) {
        if let Some(p) = &self.player {
            p.set_speed(speed);
        }
    }

    pub fn stop(&self) {
        if let Some(p) = &self.player {
            p.clear();
        }
    }

    pub fn position(&self) -> Duration {
        self.player
            .as_ref()
            .map(rodio::Player::get_pos)
            .unwrap_or_default()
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
}
