//! Rewrites emoji fonts that store each emoji as one big picture.
//!
//! Such a font (tables `CBDT` and `CBLC`) looks rough in Sup: the renderer
//! shrinks a 160 px picture to 18 px and skips most of its pixels.
//! [`sharpen`] adds small copies of every picture, filtered once and well,
//! at the sizes Sup draws. The renderer then picks the closest copy.
//!
//! A Mac does not draw `CBDT` at all. [`to_sbix`] moves the pictures into
//! an `sbix` table, which it does draw.
//!
//! The formats: <https://learn.microsoft.com/typography/opentype/spec/cbdt>,
//! `cblc`, `sbix` and `otff` beside it. A font this module cannot read comes
//! back as `None`. Nothing here trusts an offset from the file.

use image::{RgbaImage, imageops::FilterType};
use std::{borrow::Cow, collections::BTreeMap, io::Cursor};

/// Pixels per em of the small copies. Message text is 15 px, menus 20, the
/// picker 22, and messages of one to three emoji 34 to 46.
const SIZES: &[u8] = &[15, 20, 22, 32, 46];
/// The copies a Mac gets. Its screens draw two pixels per point.
const MAC_SIZES: &[u8] = &[20, 32, 48];
/// From this size on, a picture keeps 256 colors. That halves the file and
/// does not show.
const PALETTE: u8 = 32;
/// Core Text can place a picture a little outside its glyph's box, and Skia
/// cuts it off there. A Mac's boxes get this much clear space above and
/// below, as a part of the em.
const ROOM: f32 = 1.0 / 16.0;
/// The family name of the fonts [`to_sbix`] makes.
const NAME: &str = "Sup Picture Emoji";
/// A font with a strike this small already draws well.
const SMALL: u8 = 40;

/// Borrowed from the font until something replaces one.
type Tables<'a> = BTreeMap<[u8; 4], Cow<'a, [u8]>>;

/// One emoji's picture. The bearings go from the glyph's origin to the
/// picture's top left corner, in pixels, up being positive.
#[derive(Clone, Debug, PartialEq)]
struct Picture {
    glyph: u16,
    width: u8,
    height: u8,
    left: i8,
    top: i8,
    advance: u8,
    png: Vec<u8>,
}

/// The pictures of one size.
#[derive(Clone, Debug, PartialEq)]
struct Strike {
    ppem: u8,
    /// Ascender, descender and widest advance.
    line: [i8; 3],
    pictures: Vec<Picture>,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    let b = b.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    let b = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn split(font: &[u8]) -> Option<Tables<'_>> {
    (0..usize::from(u16_at(font, 4)?))
        .map(|i| {
            let record = 12 + i * 16;
            let tag: [u8; 4] = font.get(record..record + 4)?.try_into().ok()?;
            let (at, len) = (u32_at(font, record + 8)?, u32_at(font, record + 12)?);
            Some((tag, font.get(at..at.checked_add(len)?)?.into()))
        })
        .collect()
}

fn checksum(b: &[u8]) -> u32 {
    b.chunks(4).fold(0, |sum, c| {
        let mut word = [0; 4];
        word[..c.len()].copy_from_slice(c);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

fn join(mut tables: Tables) -> Option<Vec<u8>> {
    // The font's own checksum counts as zero while it is computed.
    tables.get_mut(b"head")?.to_mut().get_mut(8..12)?.fill(0);
    let n = tables.len() as u16;
    let fit = 1u16 << n.ilog2();
    let mut out = vec![0, 1, 0, 0];
    for v in [n, fit * 16, n.ilog2() as u16, (n - fit) * 16] {
        out.extend(v.to_be_bytes());
    }
    let mut at = 12 + tables.len() * 16;
    let mut head = 0;
    for (tag, data) in &tables {
        if tag == b"head" {
            head = at;
        }
        out.extend(tag);
        out.extend(checksum(data).to_be_bytes());
        out.extend(u32::try_from(at).ok()?.to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        at += data.len().next_multiple_of(4);
    }
    for data in tables.values() {
        out.extend(data.iter());
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let sum = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
    out[head + 8..head + 12].copy_from_slice(&sum.to_be_bytes());
    Some(out)
}

/// The sizes the font holds.
fn sizes(cblc: &[u8]) -> Option<Vec<u8>> {
    (0..u32_at(cblc, 4)?.min(256))
        .map(|i| cblc.get(8 + i * 48 + 45).copied())
        .collect()
}

/// The largest strike.
fn read(tables: &Tables) -> Option<Strike> {
    let (cblc, cbdt) = (tables.get(b"CBLC")?, tables.get(b"CBDT")?);
    let sizes = sizes(cblc)?;
    let (i, &ppem) = sizes.iter().enumerate().max_by_key(|(_, p)| **p)?;
    let record = 8 + i * 48;
    let list = u32_at(cblc, record)?;
    let line = cblc.get(record + 16..record + 19)?;
    let mut pictures = vec![];
    for i in 0..u32_at(cblc, record + 8)? {
        let entry = list.checked_add(i.checked_mul(8)?)?;
        let (first, last) = (u16_at(cblc, entry)?, u16_at(cblc, entry + 2)?);
        let sub = list.checked_add(u32_at(cblc, entry + 4)?)?;
        let (index, format) = (u16_at(cblc, sub)?, u16_at(cblc, sub + 2)?);
        let base = u32_at(cblc, sub + 4)?;
        let offset = |n: usize| match index {
            1 => u32_at(cblc, sub + 8 + n * 4),
            3 => u16_at(cblc, sub + 8 + n * 2).map(usize::from),
            _ => None,
        };
        // Format 18 has metrics for vertical text after the usual five.
        let metrics = match format {
            17 => 5,
            18 => 8,
            _ => return None,
        };
        for (n, glyph) in (first..=last).enumerate() {
            let (at, end) = (offset(n)?, offset(n + 1)?);
            if at >= end {
                continue;
            }
            let b = cbdt.get(base.checked_add(at)?..base.checked_add(end)?)?;
            let len = u32_at(b, metrics)?;
            pictures.push(Picture {
                glyph,
                height: b[0],
                width: b[1],
                left: b[2] as i8,
                top: b[3] as i8,
                advance: b[4],
                png: b
                    .get(metrics + 4..(metrics + 4).checked_add(len)?)?
                    .to_vec(),
            });
        }
    }
    pictures.sort_by_key(|p| p.glyph);
    pictures.dedup_by_key(|p| p.glyph);
    (!pictures.is_empty() && ppem > 0).then_some(Strike {
        ppem,
        line: [line[0] as i8, line[1] as i8, line[2] as i8],
        pictures,
    })
}

/// `picture`, drawn for `from` pixels per em, redrawn for each of `sizes`.
fn shrink(picture: &Picture, from: u8, sizes: &[u8]) -> Option<Vec<Picture>> {
    let mut full = image::load_from_memory_with_format(&picture.png, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    // Weigh colors by their opacity, or the clear pixels around the emoji
    // bleed into its edge.
    for p in full.pixels_mut() {
        let a = u16::from(p[3]);
        for c in 0..3 {
            p[c] = ((u16::from(p[c]) * a + 127) / 255) as u8;
        }
    }
    let small = |to: &u8| redraw(picture, &full, f32::from(*to) / f32::from(from), *to);
    sizes.iter().map(small).collect()
}

/// One small copy. `full` is `picture` with its colors weighed by opacity.
fn redraw(picture: &Picture, full: &RgbaImage, scale: f32, ppem: u8) -> Option<Picture> {
    let side = |v: u32| ((v as f32 * scale).round() as u32).max(1);
    let (width, height) = (side(full.width()), side(full.height()));
    let mut small = image::imageops::resize(full, width, height, FilterType::Lanczos3);
    for p in small.pixels_mut() {
        let a = u16::from(p[3]);
        for c in 0..3 {
            p[c] = (u16::from(p[c]) * 255 + a / 2)
                .checked_div(a)
                .map_or(0, |v| v.min(255) as u8);
        }
    }
    let near = |v: i8| (f32::from(v) * scale).round() as i8;
    Some(Picture {
        glyph: picture.glyph,
        width: width.try_into().ok()?,
        height: height.try_into().ok()?,
        left: near(picture.left),
        top: near(picture.top),
        advance: (f32::from(picture.advance) * scale).round() as u8,
        png: encode(&small, ppem >= PALETTE)?,
    })
}

fn encode(picture: &RgbaImage, palette: bool) -> Option<Vec<u8>> {
    let mut out = vec![];
    let mut png = png::Encoder::new(Cursor::new(&mut out), picture.width(), picture.height());
    png.set_compression(png::Compression::High);
    if palette {
        // The first number is how many pixels it learns from: all of them.
        // It compares colors weighed by opacity. Otherwise a pixel that is
        // almost clear could take a solid color and show as a stray dot.
        // Color 255 is ours: clear pixels must stay fully clear, and the
        // learned colors only get near.
        let mut weighed = picture.clone();
        for p in weighed.pixels_mut() {
            let a = u16::from(p[3]);
            for c in 0..3 {
                p[c] = ((u16::from(p[c]) * a + 127) / 255) as u8;
            }
        }
        let colors = color_quant::NeuQuant::new(1, 255, weighed.as_raw());
        let mut map = colors.color_map_rgba();
        for p in map.chunks_mut(4) {
            let a = u16::from(p[3]);
            for c in &mut p[..3] {
                *c = (u16::from(*c) * 255 + a / 2)
                    .checked_div(a)
                    .map_or(0, |v| v.min(255) as u8);
            }
        }
        map.resize(255 * 4, 0);
        map.extend([0; 4]);
        let index: Vec<u8> = weighed
            .pixels()
            .map(|p| match p[3] {
                0 => 255,
                _ => colors.index_of(&p.0) as u8,
            })
            .collect();
        png.set_color(png::ColorType::Indexed);
        png.set_palette(
            map.chunks(4)
                .flat_map(|c| &c[..3])
                .copied()
                .collect::<Vec<u8>>(),
        );
        png.set_trns(map.chunks(4).map(|c| c[3]).collect::<Vec<u8>>());
        png.write_header().ok()?.write_image_data(&index).ok()?;
    } else {
        png.set_color(png::ColorType::Rgba);
        png.set_filter(png::Filter::Adaptive);
        png.write_header().ok()?.write_image_data(picture).ok()?;
    }
    Some(out)
}

/// Copies of `full` at `sizes`, made on every core but one.
fn copies(full: &Strike, sizes: &[u8]) -> Option<Vec<Strike>> {
    let sizes: Vec<u8> = sizes.iter().copied().filter(|s| *s < full.ppem).collect();
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    let share = full.pictures.len().div_ceil(cores.saturating_sub(1).max(1));
    // By core, then by emoji, then by size.
    let parts: Option<Vec<Vec<Vec<Picture>>>> = std::thread::scope(|scope| {
        let work: Vec<_> = full
            .pictures
            .chunks(share)
            .map(|part| {
                let sizes = &sizes;
                scope.spawn(move || part.iter().map(|p| shrink(p, full.ppem, sizes)).collect())
            })
            .collect();
        work.into_iter().map(|w| w.join().ok()?).collect()
    });
    let mut strikes: Vec<Strike> = sizes
        .iter()
        .map(|&ppem| Strike {
            ppem,
            line: full
                .line
                .map(|v| (f32::from(v) * f32::from(ppem) / f32::from(full.ppem)).round() as i8),
            pictures: vec![],
        })
        .collect();
    for part in parts? {
        for pictures in part {
            for (strike, picture) in strikes.iter_mut().zip(pictures) {
                strike.pictures.push(picture);
            }
        }
    }
    Some(strikes)
}

/// The `CBLC` and `CBDT` tables for `strikes`, smallest first.
fn write(strikes: &[Strike]) -> Option<(Vec<u8>, Vec<u8>)> {
    let version = [0, 3, 0, 0];
    let mut records = vec![];
    let mut lists: Vec<u8> = vec![];
    let mut data = version.to_vec();
    let start = 8 + strikes.len() * 48;
    for strike in strikes {
        let runs: Vec<&[Picture]> = strike
            .pictures
            .chunk_by(|a, b| a.glyph + 1 == b.glyph)
            .collect();
        let mut index = vec![];
        let mut subs: Vec<u8> = vec![];
        for run in &runs {
            index.extend(run.first()?.glyph.to_be_bytes());
            index.extend(run.last()?.glyph.to_be_bytes());
            index.extend(((runs.len() * 8 + subs.len()) as u32).to_be_bytes());
            subs.extend([0, 1, 0, 17]);
            let base = data.len();
            subs.extend(u32::try_from(base).ok()?.to_be_bytes());
            for p in *run {
                subs.extend(((data.len() - base) as u32).to_be_bytes());
                data.extend([p.height, p.width, p.left as u8, p.top as u8, p.advance]);
                data.extend((p.png.len() as u32).to_be_bytes());
                data.extend(&p.png);
            }
            subs.extend(((data.len() - base) as u32).to_be_bytes());
        }
        for v in [start + lists.len(), index.len() + subs.len(), runs.len(), 0] {
            records.extend((v as u32).to_be_bytes());
        }
        // The same line for horizontal and vertical text.
        for _ in 0..2 {
            records.extend(strike.line.map(|v| v as u8));
            records.extend([0; 9]);
        }
        records.extend(strike.pictures.first()?.glyph.to_be_bytes());
        records.extend(strike.pictures.last()?.glyph.to_be_bytes());
        records.extend([strike.ppem, strike.ppem, 32, 1]);
        lists.extend(index);
        lists.extend(subs);
    }
    let mut cblc = version.to_vec();
    cblc.extend((strikes.len() as u32).to_be_bytes());
    cblc.extend(records);
    cblc.extend(lists);
    Some((cblc, data))
}

/// Whether the font has a table named `tag`.
pub fn has(font: &[u8], tag: &[u8; 4]) -> bool {
    split(font).is_some_and(|t| t.contains_key(tag))
}

/// Whether [`sharpen`] would improve this font: it has pictures in `CBDT`,
/// and none is small.
pub fn rough(font: &[u8]) -> bool {
    split(font).is_some_and(|t| {
        let sizes = t.get(b"CBLC").and_then(|c| sizes(c)).unwrap_or_default();
        t.contains_key(b"CBDT") && !sizes.is_empty() && sizes.iter().all(|p| *p > SMALL)
    })
}

/// The font with small copies of its pictures added.
pub fn sharpen(font: &[u8]) -> Option<Vec<u8>> {
    let mut tables = split(font)?;
    let full = read(&tables)?;
    let mut strikes = copies(&full, SIZES)?;
    strikes.push(full);
    let (cblc, cbdt) = write(&strikes)?;
    tables.insert(*b"CBLC", cblc.into());
    tables.insert(*b"CBDT", cbdt.into());
    join(tables)
}

/// The font with its pictures in an `sbix` table, for a Mac.
pub fn to_sbix(font: &[u8]) -> Option<Vec<u8>> {
    let mut tables = split(font)?;
    let full = read(&tables)?;
    let mut strikes = copies(&full, MAC_SIZES)?;
    strikes.push(full);
    let maxp = tables.get(b"maxp")?;
    let glyphs = usize::from(u16_at(maxp, 4)?);
    let em = f32::from(u16_at(tables.get(b"head")?, 18)?);

    let mut sbix = vec![0, 1, 0, 1];
    sbix.extend((strikes.len() as u32).to_be_bytes());
    let mut data: Vec<u8> = vec![];
    for strike in &strikes {
        let at = 8 + strikes.len() * 4 + data.len();
        sbix.extend(u32::try_from(at).ok()?.to_be_bytes());
        data.extend(u16::from(strike.ppem).to_be_bytes());
        data.extend(72u16.to_be_bytes());
        // Lift the picture by the room its box has below it.
        let lift = (ROOM * f32::from(strike.ppem)).round() as i16;
        let mut pictures = strike.pictures.iter().peekable();
        let mut body: Vec<u8> = vec![];
        let first = 4 + (glyphs + 1) * 4;
        for g in 0..glyphs {
            data.extend(((first + body.len()) as u32).to_be_bytes());
            if let Some(p) = pictures.next_if(|p| usize::from(p.glyph) == g) {
                body.extend([0; 2]);
                body.extend(lift.to_be_bytes());
                body.extend(b"png ");
                body.extend(&p.png);
            }
        }
        data.extend(((first + body.len()) as u32).to_be_bytes());
        data.extend(body);
    }
    sbix.extend(data);

    // Core Text places a picture by its glyph's box, so each gets an
    // outline of two points in opposite corners. It has no area to fill.
    let (mut glyf, mut loca) = (vec![], vec![]);
    let full = strikes.last()?;
    let unit = em / f32::from(full.ppem);
    let mut pictures = full.pictures.iter().peekable();
    for g in 0..glyphs {
        loca.extend((glyf.len() as u32).to_be_bytes());
        let Some(p) = pictures.next_if(|p| usize::from(p.glyph) == g) else {
            continue;
        };
        let units = |v: i32| (v as f32 * unit).round() as i16;
        let (left, top) = (i32::from(p.left), i32::from(p.top));
        let (x0, x1) = (units(left), units(left + i32::from(p.width)));
        let room = (ROOM * em).round() as i16;
        let y0 = units(top - i32::from(p.height)).saturating_sub(room);
        let y1 = units(top).saturating_add(room);
        for v in [1, x0, y0, x1, y1, 1, 0] {
            glyf.extend(v.to_be_bytes());
        }
        // Two points on the curve, then where each lies from the last.
        glyf.extend([1, 1]);
        for v in [x0, x1 - x0, y0, y1 - y0] {
            glyf.extend(v.to_be_bytes());
        }
    }
    loca.extend((glyf.len() as u32).to_be_bytes());

    let mut limits = vec![0, 1, 0, 0];
    limits.extend((glyphs as u16).to_be_bytes());
    // Two points and one contour at most, and one zone.
    for v in [2u16, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0] {
        limits.extend(v.to_be_bytes());
    }
    tables.insert(*b"maxp", limits.into());
    // Offsets in `loca` take four bytes.
    let head = tables.get_mut(b"head")?.to_mut();
    head.get_mut(50..52)?.copy_from_slice(&[0, 1]);
    // These fonts call themselves Apple Color Emoji so that apps pick them.
    // On a Mac that name is taken.
    if let Some(name) = tables.get(b"name").and_then(|n| rename(n)) {
        tables.insert(*b"name", name.into());
    }
    tables.insert(*b"glyf", glyf.into());
    tables.insert(*b"loca", loca.into());
    tables.insert(*b"sbix", sbix.into());
    tables.remove(b"CBDT");
    tables.remove(b"CBLC");
    join(tables)
}

/// Each string of a `name` table: its record's first eight bytes and its
/// text as stored.
fn names(table: &[u8]) -> Option<Vec<([u8; 8], &[u8])>> {
    let text = usize::from(u16_at(table, 4)?);
    (0..usize::from(u16_at(table, 2)?))
        .map(|i| {
            let record = 6 + i * 12;
            let len = usize::from(u16_at(table, record + 8)?);
            let at = text + usize::from(u16_at(table, record + 10)?);
            Some((
                table.get(record..record + 8)?.try_into().ok()?,
                table.get(at..at + len)?,
            ))
        })
        .collect()
}

/// Whether [`to_sbix`] made this font.
#[cfg(any(target_os = "macos", test))]
pub fn rebuilt(font: &[u8]) -> bool {
    let family: Vec<u8> = NAME.encode_utf16().flat_map(u16::to_be_bytes).collect();
    split(font)
        .and_then(|t| {
            let names = names(t.get(b"name")?)?;
            Some(names.iter().any(|(_, text)| *text == family))
        })
        .unwrap_or(false)
}

/// The table with another family name and full name.
fn rename(table: &[u8]) -> Option<Vec<u8>> {
    let names = names(table)?;
    let mut out = vec![0, 0];
    out.extend((names.len() as u16).to_be_bytes());
    out.extend(((6 + names.len() * 12) as u16).to_be_bytes());
    let mut text: Vec<u8> = vec![];
    for (record, old) in names {
        // Family, full name and typographic family. Only the old Mac
        // platform, 1, stores one byte per letter.
        let new = match (record[7], record[1]) {
            (1 | 4 | 16, 1) => NAME.as_bytes().to_vec(),
            (1 | 4 | 16, _) => NAME.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            _ => old.to_vec(),
        };
        out.extend(record);
        out.extend((new.len() as u16).to_be_bytes());
        out.extend(u16::try_from(text.len()).ok()?.to_be_bytes());
        text.extend(new);
    }
    out.extend(text);
    Some(out)
}

/// Whether the font's own name for itself is `name`, its PostScript name.
pub fn is_named(font: &[u8], name: &str) -> bool {
    let wide: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
    split(font)
        .as_ref()
        .and_then(|t| names(t.get(b"name")?))
        .is_some_and(|names| {
            names
                .iter()
                .any(|(r, text)| r[6..] == [0, 6] && (*text == name.as_bytes() || *text == wide))
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A font whose glyphs 2, 3 and 5 are discs of 160 px for 136 px per
    /// em, as WhatsApp's are. Glyph 5 stands for U+1F600.
    pub(crate) fn font() -> Vec<u8> {
        let words = |w: &[u16]| w.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>();
        let disc = |color: [u8; 3]| {
            RgbaImage::from_fn(160, 160, |x, y| {
                let (dx, dy) = (x as f32 - 79.5, y as f32 - 79.5);
                let a = if dx.hypot(dy) < 78.0 { 255 } else { 0 };
                image::Rgba([color[0], color[1], color[2], a])
            })
        };
        let picture = |glyph, color| Picture {
            glyph,
            width: 160,
            height: 160,
            left: 0,
            top: 126,
            advance: 160,
            png: encode(&disc(color), false).unwrap(),
        };
        let strike = Strike {
            ppem: 136,
            line: [126, -33, -96],
            pictures: vec![
                picture(2, [255, 0, 0]),
                picture(3, [0, 255, 0]),
                picture(5, [255, 200, 0]),
            ],
        };
        let (cblc, cbdt) = write(&[strike]).unwrap();
        let mut head = vec![0; 27];
        head[0] = 1;
        head[9] = 2048;
        let wide = |s: &str| {
            s.encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<u8>>()
        };
        let (family, script) = (wide("Apple Color Emoji"), wide("WhatsAppEmoji"));
        let mut name = words(&[0, 2, 30]);
        name.extend(words(&[3, 1, 0x409, 1, family.len() as u16, 0]));
        let at = family.len() as u16;
        name.extend(words(&[3, 1, 0x409, 6, script.len() as u16, at]));
        name.extend(family);
        name.extend(script);
        // One group of format 12: U+1F600 is glyph 5.
        let mut cmap = words(&[0, 1, 3, 10, 0, 12, 12, 0, 0, 28, 0, 0, 0, 1]);
        cmap.extend(words(&[1, 0xF600, 1, 0xF600, 0, 5]));
        let mut hhea = words(&[1, 0, 1900, 0, 0]);
        hhea[6..8].copy_from_slice(&(-500i16).to_be_bytes());
        hhea.extend(words(&[2400, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1]));
        let tables = [
            (*b"CBLC", cblc),
            (*b"CBDT", cbdt),
            (*b"head", words(&head)),
            (
                *b"maxp",
                words(&[1, 0, 6, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]),
            ),
            (*b"hhea", hhea),
            (*b"hmtx", words(&[2400, 0, 0, 0, 0, 0, 0])),
            (*b"name", name),
            (*b"cmap", cmap),
        ];
        join(tables.into_iter().map(|(t, b)| (t, b.into())).collect()).unwrap()
    }

    /// Glyph 5 as swash, which reads both formats on its own, draws it.
    fn draw(font: &[u8], size: f32) -> swash::scale::image::Image {
        use swash::scale::{Render, ScaleContext, Source, StrikeWith};
        let font = swash::FontRef::from_index(font, 0).expect("a font swash can read");
        let glyph = font.charmap().map('\u{1F600}');
        assert_eq!(glyph, 5);
        let mut context = ScaleContext::new();
        let mut scaler = context.builder(font).size(size).build();
        Render::new(&[Source::ColorBitmap(StrikeWith::ExactSize)])
            .render(&mut scaler, glyph)
            .expect("a picture at this exact size")
    }

    #[test]
    fn a_big_picture_gets_smooth_small_copies() {
        let font = font();
        assert!(rough(&font));
        let sharp = sharpen(&font).unwrap();
        assert!(!rough(&sharp), "once is enough");
        for size in [15, 20, 22, 32, 46, 136] {
            let side = (160.0 * f32::from(size as u8) / 136.0).round() as u32;
            let image = draw(&sharp, size as f32);
            assert_eq!(
                (image.placement.width, image.placement.height),
                (side, side)
            );
            let dot = |x: u32, y: u32| {
                let at = ((y * side + x) * 4) as usize;
                <[u8; 4]>::try_from(&image.data[at..at + 4]).unwrap()
            };
            assert_eq!(dot(0, 0)[3], 0, "the corner stays clear at {size}");
            let middle = dot(side / 2, side / 2);
            let near = |a: u8, b: u8| a.abs_diff(b) < 8;
            assert!(near(middle[0], 255) && near(middle[1], 200) && near(middle[2], 0));
            assert_eq!(middle[3], 255);
            let soft = image.data.chunks(4).filter(|p| (30..225).contains(&p[3]));
            let soft = soft.count();
            assert!((size == 136) == (soft == 0), "{soft} soft pixels at {size}");
        }
    }

    #[test]
    fn the_original_pictures_stay_as_they_were() {
        let font = font();
        let before = read(&split(&font).unwrap()).unwrap();
        assert_eq!(before.pictures.len(), 3);
        let sharp = sharpen(&font).unwrap();
        let sharp = split(&sharp).unwrap();
        assert_eq!(read(&sharp).unwrap(), before);
        assert_eq!(sizes(&sharp[b"CBLC"]).unwrap(), [15, 20, 22, 32, 46, 136]);
    }

    #[test]
    fn a_mac_gets_the_pictures_in_its_own_table() {
        let font = to_sbix(&font()).unwrap();
        let tables = split(&font).unwrap();
        assert!(!tables.contains_key(b"CBDT") && !tables.contains_key(b"CBLC"));
        for size in [20.0, 32.0, 48.0, 136.0] {
            let side = (160.0 * size / 136.0f32).round() as u32;
            assert_eq!(draw(&font, size).placement.width, side);
        }
        // Glyph 5's box: 160 px wide from the origin, 126 px above the
        // baseline and 34 px below, in 2048 units per 136 px, with 128
        // units of room at both ends.
        let start = u32_at(&tables[b"loca"], 5 * 4).unwrap();
        let edge = |i: usize| u16_at(&tables[b"glyf"], start + i * 2).unwrap() as i16;
        assert_eq!([edge(1), edge(2), edge(3), edge(4)], [0, -640, 2409, 2025]);
        assert_eq!(checksum(&font), 0xB1B0_AFBA, "the whole font adds up");
    }

    #[test]
    fn an_almost_clear_pixel_stays_almost_clear() {
        // A disc of many colors with a faint, bright ring around it.
        let picture = RgbaImage::from_fn(56, 56, |x, y| {
            let far = (x as f32 - 27.5).hypot(y as f32 - 27.5);
            match far {
                _ if far < 24.0 => image::Rgba([x as u8 * 4, y as u8 * 4, 90, 255]),
                _ if far < 26.0 => image::Rgba([255, 255, 255, 4]),
                _ => image::Rgba([0; 4]),
            }
        });
        let png = encode(&picture, true).unwrap();
        let out = image::load_from_memory(&png).unwrap().into_rgba8();
        for (old, new) in picture.pixels().zip(out.pixels()) {
            assert!(old[3].abs_diff(new[3]) < 16, "{old:?} became {new:?}");
        }
    }

    #[test]
    fn a_mac_font_drops_apples_name_and_keeps_its_own() {
        let old = font();
        assert!(is_named(&old, "WhatsAppEmoji"));
        assert!(!is_named(&old, "Apple Color Emoji"), "that is its family");
        let new = to_sbix(&old).unwrap();
        assert!(is_named(&new, "WhatsAppEmoji"));
        let tables = split(&new).unwrap();
        let family = names(&tables[b"name"]).unwrap()[0].1.to_vec();
        let wide: Vec<u8> = "Sup Picture Emoji"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        assert_eq!(family, wide);
    }

    #[test]
    fn a_broken_font_is_refused() {
        let font = font();
        assert!(sharpen(b"").is_none());
        assert!(!rough(b"not a font at all, only words"));
        // Cut the file, or damage a byte of the tables that hold offsets.
        for len in (0..font.len()).step_by(997) {
            assert!(sharpen(&font[..len]).is_none());
        }
        for at in 0..400 {
            let mut bad = font.clone();
            bad[at] ^= 0xFF;
            let _ = (rough(&bad), is_named(&bad, "x"));
            if let Some(tables) = split(&bad) {
                let _ = read(&tables);
            }
        }
    }
}
