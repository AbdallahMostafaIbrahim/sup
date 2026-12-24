//! Find the video samples of an MP4 or QuickTime file in memory.
//!
//! AVFoundation only reads video from files and web servers. Sup keeps
//! decrypted video off the disk, so on macOS it reads the sample tables
//! itself and hands each compressed frame to VideoToolbox.
//!
//! The file comes from other people. Every read is checked, table sizes
//! are bounded by the file's size and nothing here panics on bad input.
//! Fragmented files (`moof`), which WhatsApp does not send, are refused.

use std::time::Duration;

/// Bytes with checked big-endian reads.
#[derive(Clone, Copy)]
struct Data<'a>(&'a [u8]);

impl<'a> Data<'a> {
    fn take<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.0.get(at..at.checked_add(N)?)?.try_into().ok()
    }
    fn u16(&self, at: usize) -> Option<u16> {
        self.take(at).map(u16::from_be_bytes)
    }
    fn u32(&self, at: usize) -> Option<u32> {
        self.take(at).map(u32::from_be_bytes)
    }
    fn u64(&self, at: usize) -> Option<u64> {
        self.take(at).map(u64::from_be_bytes)
    }

    /// The boxes inside, as type and body. Stops at the first broken one.
    fn boxes(self) -> impl Iterator<Item = ([u8; 4], Data<'a>)> {
        let mut at = 0usize;
        std::iter::from_fn(move || {
            let kind = self.take::<4>(at.checked_add(4)?)?;
            let (head, size) = match self.u32(at)? {
                // Zero runs to the end, one keeps the size after the type.
                0 => (8, self.0.len() - at),
                1 => (16, usize::try_from(self.u64(at + 8)?).ok()?),
                n => (8, n as usize),
            };
            let end = at.checked_add(size)?;
            let body = self.0.get(at + head..end)?;
            at = end;
            Some((kind, Data(body)))
        })
    }

    fn child(self, kind: &[u8; 4]) -> Option<Data<'a>> {
        self.boxes().find(|(k, _)| k == kind).map(|(_, b)| b)
    }

    /// The entries of a full box's table: `skip` bytes of version, flags
    /// and other fields, a count, then rows of `width` bytes.
    fn table(self, skip: usize, width: usize) -> Option<impl Iterator<Item = Data<'a>>> {
        let count = self.u32(skip)? as usize;
        let rows = self.0.get(skip + 4..)?;
        let rows = rows.get(..count.checked_mul(width)?)?;
        Some(rows.chunks_exact(width).map(Data))
    }
}

/// One compressed frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub offset: usize,
    pub size: usize,
    /// When it shows, from the start of the video.
    pub at: Duration,
    pub length: Duration,
    /// Decoding can start here.
    pub key: bool,
}

/// The first video track.
#[derive(Clone, Debug)]
pub struct Track {
    /// The sample description, size and type included.
    pub entry: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Clockwise degrees: 0, 90, 180 or 270.
    pub rotation: u32,
    /// Frames in the order they decode.
    pub packets: Vec<Packet>,
    pub duration: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Not an MP4, or one this reader does not support.
    Unsupported,
    NoVideo,
}

/// `ticks` of a clock that runs at `scale` per second.
fn time(ticks: i64, scale: u32) -> Duration {
    let nanos = ticks.max(0) as u128 * 1_000_000_000 / scale.max(1) as u128;
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// A header's timescale and duration, from `mvhd` or `mdhd`.
fn clock(header: Data) -> Option<(u32, u64)> {
    if header.0.first()? == &1 {
        Some((header.u32(20)?, header.u64(24)?))
    } else {
        Some((header.u32(12)?, header.u32(16)? as u64))
    }
}

pub fn read(bytes: &[u8]) -> Result<Track, Fault> {
    let movie = Data(bytes).child(b"moov").ok_or(Fault::Unsupported)?;
    if movie.child(b"mvex").is_some() {
        return Err(Fault::Unsupported);
    }
    let length = movie.child(b"mvhd").and_then(clock);
    let duration = length.map_or(Duration::ZERO, |(scale, d)| time(d as i64, scale));
    movie
        .boxes()
        .filter(|(kind, _)| kind == b"trak")
        .map(|(_, t)| t)
        .find(|t| {
            let handler = t.child(b"mdia").and_then(|m| m.child(b"hdlr"));
            handler.and_then(|h| h.take::<4>(8)) == Some(*b"vide")
        })
        .ok_or(Fault::NoVideo)
        .and_then(|t| track(t, bytes.len(), duration).ok_or(Fault::Unsupported))
}

fn track(trak: Data, file: usize, duration: Duration) -> Option<Track> {
    let media = trak.child(b"mdia")?;
    let (scale, _) = clock(media.child(b"mdhd")?)?;
    let table = media.child(b"minf")?.child(b"stbl")?;

    // The first sample description. Its visual fields start with 6
    // reserved bytes, an index and 16 bytes of zeros.
    let descriptions = Data(table.child(b"stsd")?.0.get(8..)?);
    let size = descriptions.u32(0)? as usize;
    let entry = descriptions.0.get(..size)?;
    let (width, height) = (Data(entry).u16(32)? as u32, Data(entry).u16(34)? as u32);
    if width == 0 || height == 0 {
        return None;
    }

    let sizes = sizes(table.child(b"stsz")?, file)?;
    let count = sizes.len();
    let offsets = offsets(table, &sizes, file)?;

    // Decode times are sums of durations; `ctts` moves each to when it
    // shows. An edit list may start the video after the first frames.
    let mut lengths = Vec::with_capacity(count);
    for run in table.child(b"stts")?.table(4, 8)? {
        let n = (run.u32(0)? as usize).min(count - lengths.len());
        lengths.extend(std::iter::repeat_n(run.u32(4)?, n));
    }
    let last = lengths.last().copied().unwrap_or(1);
    lengths.resize(count, last);
    let mut shifts = Vec::with_capacity(count);
    if let Some(runs) = table.child(b"ctts").and_then(|c| c.table(4, 8)) {
        for run in runs {
            let n = (run.u32(0)? as usize).min(count - shifts.len());
            // Signed in version 1. Files with version 0 rely on it too.
            shifts.extend(std::iter::repeat_n(run.u32(4)? as i32, n));
        }
    }
    shifts.resize(count, 0);
    let edit = trak
        .child(b"edts")
        .and_then(|e| e.child(b"elst"))
        .and_then(start_of_edit)
        .unwrap_or(0);

    let mut key = vec![true; count];
    if let Some(syncs) = table.child(b"stss").and_then(|s| s.table(4, 4)) {
        key.fill(false);
        for row in syncs {
            // Numbered from one.
            if let Some(k) = (row.u32(0)? as usize)
                .checked_sub(1)
                .and_then(|i| key.get_mut(i))
            {
                *k = true;
            }
        }
        // Decoding starts at the first frame whatever the table says.
        if let Some(first) = key.first_mut() {
            *first = true;
        }
    }

    let mut decode = 0i64;
    let packets: Vec<Packet> = (0..count)
        .map(|i| {
            let at = decode.saturating_add(shifts[i] as i64).saturating_sub(edit);
            decode = decode.saturating_add(lengths[i] as i64);
            Packet {
                offset: offsets[i],
                size: sizes[i],
                at: time(at, scale),
                length: time(lengths[i] as i64, scale),
                key: key[i],
            }
        })
        .collect();
    let end = packets.iter().map(|p| p.at + p.length).max()?;
    Some(Track {
        entry: entry.to_vec(),
        width,
        height,
        rotation: rotation(trak.child(b"tkhd")?)?,
        packets,
        duration: if duration.is_zero() { end } else { duration },
    })
}

/// Every sample's size. Each needs room in the file, which bounds them.
fn sizes(stsz: Data, file: usize) -> Option<Vec<usize>> {
    let count = stsz.u32(8)? as usize;
    match stsz.u32(4)? as usize {
        0 => stsz
            .table(8, 4)?
            .map(|r| r.u32(0).map(|n| n as usize))
            .collect(),
        fixed => (count.checked_mul(fixed)? <= file).then(|| vec![fixed; count]),
    }
    .filter(|s| !s.is_empty())
}

/// Where each sample starts, from the chunk tables.
fn offsets(table: Data, sizes: &[usize], file: usize) -> Option<Vec<usize>> {
    let chunks: Vec<u64> = match table.child(b"stco") {
        Some(t) => t
            .table(4, 4)?
            .map(|r| r.u32(0).map(u64::from))
            .collect::<Option<_>>()?,
        None => table
            .child(b"co64")?
            .table(4, 8)?
            .map(|r| r.u64(0))
            .collect::<Option<_>>()?,
    };
    // Runs of (first chunk, samples per chunk), chunks numbered from one.
    let runs: Vec<(usize, usize)> = table
        .child(b"stsc")?
        .table(4, 12)?
        .map(|r| Some((r.u32(0)? as usize, r.u32(4)? as usize)))
        .collect::<Option<_>>()?;
    let mut out = Vec::with_capacity(sizes.len());
    let mut run = 0;
    for (i, start) in chunks.iter().enumerate() {
        while runs.get(run + 1).is_some_and(|r| r.0 <= i + 1) {
            run += 1;
        }
        let mut at = usize::try_from(*start).ok()?;
        for _ in 0..runs.get(run)?.1 {
            let Some(size) = sizes.get(out.len()) else {
                return Some(out);
            };
            out.push(at);
            at = at.checked_add(*size)?;
            if at > file {
                return None;
            }
        }
    }
    (out.len() == sizes.len()).then_some(out)
}

/// The media time where the first real edit starts.
fn start_of_edit(elst: Data) -> Option<i64> {
    let wide = elst.0.first()? == &1;
    elst.table(4, if wide { 20 } else { 12 })?
        .map(|row| {
            if wide {
                row.u64(8).map(|t| t as i64)
            } else {
                row.u32(4).map(|t| t as i32 as i64)
            }
        })
        // -1 marks an empty edit, a pause before the video.
        .find(|t| t.is_none_or(|t| t >= 0))
        .flatten()
}

/// The turn in the track header's matrix. Phones record sideways and keep
/// the turn there.
fn rotation(tkhd: Data) -> Option<u32> {
    let at = if tkhd.0.first()? == &1 { 52 } else { 40 };
    let m = |i: usize| tkhd.u32(at + i * 4).map(|v| (v as i32).signum());
    Some(match (m(0)?, m(1)?, m(3)?, m(4)?) {
        (0, 1, -1, 0) => 90,
        (-1, 0, 0, -1) => 180,
        (0, -1, 1, 0) => 270,
        _ => 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
        out.extend(kind);
        out.extend(body);
        out
    }

    fn words(list: &[i64]) -> Vec<u8> {
        list.iter()
            .flat_map(|n| (*n as u32).to_be_bytes())
            .collect()
    }

    /// Four frames in two chunks, decoded 0 3 1 2 and shown a tick late,
    /// which the edit list takes back.
    fn sample(matrix: [i64; 9]) -> Vec<u8> {
        let mut entry = vec![0u8; 78];
        entry[24..28].copy_from_slice(&[0, 64, 0, 48]);
        let stbl = [
            boxed(b"stsd", &[words(&[0, 1]), boxed(b"avc1", &entry)].concat()),
            boxed(b"stts", &words(&[0, 1, 4, 10])),
            boxed(b"ctts", &words(&[0, 3, 1, 10, 1, 30, 2, 0])),
            boxed(b"stss", &words(&[0, 1, 1])),
            boxed(b"stsz", &words(&[0, 0, 4, 3, 4, 5, 6])),
            boxed(b"stsc", &words(&[0, 2, 1, 3, 1, 2, 1, 1])),
            boxed(b"stco", &words(&[0, 2, 8, 20])),
        ]
        .concat();
        let mut hdlr = words(&[0, 0]);
        hdlr.extend(b"vide");
        let mdia = [
            boxed(b"mdhd", &words(&[0, 0, 0, 100, 40, 0])),
            boxed(b"hdlr", &hdlr),
            boxed(b"minf", &boxed(b"stbl", &stbl)),
        ]
        .concat();
        let mut tkhd = vec![0; 40];
        tkhd.extend(words(&matrix));
        let trak = [
            boxed(b"tkhd", &tkhd),
            boxed(b"edts", &boxed(b"elst", &words(&[0, 1, 400, 10, 1]))),
            boxed(b"mdia", &mdia),
        ]
        .concat();
        let moov = [
            boxed(b"mvhd", &words(&[0, 0, 0, 1000, 400])),
            boxed(b"trak", &trak),
        ]
        .concat();
        // The samples sit in the first 32 bytes.
        let mut out = boxed(b"mdat", &[0; 24]);
        out.extend(boxed(b"moov", &moov));
        out
    }

    const UPRIGHT: [i64; 9] = [1, 0, 0, 0, 1, 0, 0, 0, 1];

    #[test]
    fn tables_give_each_frame_its_bytes_and_time() {
        let t = read(&sample(UPRIGHT)).unwrap();
        assert_eq!((t.width, t.height, t.rotation), (64, 48, 0));
        assert_eq!(t.duration, Duration::from_millis(400));
        let at: Vec<_> = t.packets.iter().map(|p| p.at.as_millis()).collect();
        assert_eq!(at, [0, 300, 100, 200]);
        let place: Vec<_> = t.packets.iter().map(|p| (p.offset, p.size)).collect();
        assert_eq!(place, [(8, 3), (11, 4), (15, 5), (20, 6)]);
        let keys: Vec<_> = t.packets.iter().map(|p| p.key).collect();
        assert_eq!(keys, [true, false, false, false]);
    }

    #[test]
    fn the_matrix_gives_the_turn() {
        let turned = |m| read(&sample(m)).unwrap().rotation;
        assert_eq!(turned([0, 1, 0, -1, 0, 0, 0, 0, 1]), 90);
        assert_eq!(turned([-1, 0, 0, 0, -1, 0, 0, 0, 1]), 180);
        assert_eq!(turned([0, -1, 0, 1, 0, 0, 0, 0, 1]), 270);
    }

    /// Damage never panics, reads outside the file or runs away.
    #[test]
    fn damaged_files_fail_quietly() {
        let good = sample(UPRIGHT);
        for cut in 0..good.len() {
            let _ = read(&good[..cut]);
        }
        for i in 0..good.len() {
            for v in [0, 1, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[i] = v;
                if let Ok(t) = read(&bad) {
                    let inside = |p: &Packet| p.offset + p.size <= bad.len();
                    assert!(t.packets.iter().all(inside), "byte {i}");
                }
            }
        }
        assert_eq!(read(b"GIF89a").unwrap_err(), Fault::Unsupported);
        assert_eq!(read(&[]).unwrap_err(), Fault::Unsupported);
        let empty = boxed(b"moov", &boxed(b"mvhd", &words(&[0, 0, 0, 1000, 1])));
        assert_eq!(read(&empty).unwrap_err(), Fault::NoVideo);
    }
}
