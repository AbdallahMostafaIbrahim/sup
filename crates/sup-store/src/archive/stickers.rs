//! The sticker library: favorites and the stickers the user added on this
//! PC ("My stickers"). A sticker is known by the SHA-256 of its file, which
//! WhatsApp calls the file hash and uses to sync favorites between devices.
//!
//! Favorites keep their file here, so they survive cache cleanup. A
//! favorite synced from the phone arrives without a file; it downloads
//! once and lands here too.

use super::Archive;
use crate::Result;
use rusqlite::{OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

/// A sticker file to add: from a message, an import or the editor.
#[derive(Clone, Copy)]
pub struct NewSticker<'a> {
    pub bytes: &'a [u8],
    /// How the protocol adapter finds the file on WhatsApp's servers.
    /// Empty for a sticker that never left this PC.
    pub handle: &'a str,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

/// A sticker in the library.
#[derive(Clone, Default, PartialEq)]
pub struct LibrarySticker {
    /// Lowercase hex SHA-256 of the file.
    pub hash: String,
    /// The WebP file. Empty while a synced favorite downloads.
    pub bytes: Vec<u8>,
    pub handle: String,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    /// Added on this PC: imported or made in the editor.
    pub mine: bool,
    /// When it joined My stickers, in Unix milliseconds.
    pub added: i64,
    pub favorite: bool,
    /// When the favorite last changed, here or on the phone.
    pub favorite_ts: i64,
    /// The phone has heard of the latest favorite change.
    pub synced: bool,
}

impl std::fmt::Debug for LibrarySticker {
    // The handle carries the file's key, so it never appears in logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibrarySticker")
            .field("hash", &self.hash)
            .field("bytes", &self.bytes.len())
            .field("handle", &(!self.handle.is_empty()))
            .field("mine", &self.mine)
            .field("favorite", &self.favorite)
            .field("favorite_ts", &self.favorite_ts)
            .field("synced", &self.synced)
            .finish()
    }
}

/// The file hash: lowercase hex SHA-256 of the file.
pub fn file_hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Pack details that sticker apps write into a WebP's EXIF chunk as JSON,
/// the way WhatsApp reads them: `sticker-pack-id`, `sticker-pack-name` and
/// `sticker-pack-publisher`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackInfo {
    pub id: String,
    pub name: String,
    pub publisher: String,
}

/// The pack a WebP sticker names in its EXIF chunk, if any.
pub fn pack_info(webp: &[u8]) -> Option<PackInfo> {
    let exif = chunk(webp, b"EXIF")?;
    let start = exif.iter().position(|&b| b == b'{')?;
    let json = std::str::from_utf8(&exif[start..]).ok().or_else(|| {
        // Some writers pad after the object; keep what decodes.
        let end = exif.iter().rposition(|&b| b == b'}')?;
        std::str::from_utf8(&exif[start..=end]).ok()
    })?;
    let id = json_string(json, "sticker-pack-id").unwrap_or_default();
    let name = json_string(json, "sticker-pack-name").unwrap_or_default();
    let publisher = json_string(json, "sticker-pack-publisher").unwrap_or_default();
    if id.trim().is_empty() && name.trim().is_empty() {
        return None;
    }
    Some(PackInfo {
        id: id.trim().to_owned(),
        name: name.trim().to_owned(),
        publisher: publisher.trim().to_owned(),
    })
}

/// The emojis a WebP sticker names in its EXIF chunk, in order. Sticker
/// apps and WhatsApp's own packs write them next to the pack details.
pub fn sticker_emojis(webp: &[u8]) -> Vec<String> {
    let Some(exif) = chunk(webp, b"EXIF") else {
        return vec![];
    };
    let Some(start) = exif.iter().position(|&b| b == b'{') else {
        return vec![];
    };
    let end = exif
        .iter()
        .rposition(|&b| b == b'}')
        .unwrap_or(exif.len() - 1);
    let Ok(json) = std::str::from_utf8(&exif[start..=end.max(start)]) else {
        return vec![];
    };
    json_strings(json, "emojis")
        .into_iter()
        .map(|e| e.trim().to_owned())
        .filter(|e| !e.is_empty())
        .take(12)
        .collect()
}

/// The EXIF payload sticker apps write: a little-endian TIFF header with
/// one undefined-type entry, tag 0x5741, pointing at the JSON. For tests
/// and synthetic fixtures; Sup's own stickers carry no pack details.
pub fn pack_exif(pack: &PackInfo, emojis: &[&str]) -> Vec<u8> {
    let quote = |s: &str| {
        let mut out = String::from('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    };
    let emojis: Vec<String> = emojis.iter().map(|e| quote(e)).collect();
    let json = format!(
        "{{\"sticker-pack-id\":{},\"sticker-pack-name\":{},\"sticker-pack-publisher\":{},\"emojis\":[{}]}}",
        quote(&pack.id),
        quote(&pack.name),
        quote(&pack.publisher),
        emojis.join(",")
    );
    let mut out = vec![
        0x49, 0x49, 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x41, 0x57, 0x07, 0x00,
    ];
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&[0x16, 0x00, 0x00, 0x00]);
    out.extend_from_slice(json.as_bytes());
    out
}

/// The payload of the first RIFF chunk named `name` in a WebP file.
fn chunk<'a>(webp: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    if webp.len() < 12 || &webp[..4] != b"RIFF" || &webp[8..12] != b"WEBP" {
        return None;
    }
    let mut at = 12;
    while at + 8 <= webp.len() {
        let size = u32::from_le_bytes(webp[at + 4..at + 8].try_into().ok()?) as usize;
        let body = at + 8;
        let end = body.checked_add(size)?;
        if &webp[at..at + 4] == name {
            return webp.get(body..end.min(webp.len()));
        }
        at = end + (size & 1);
    }
    None
}

/// The string value of `key` in a flat JSON object. Enough for the pack
/// fields; anything malformed reads as absent.
fn json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let after = &json[json.find(&needle)? + needle.len()..];
    let after = after.trim_start().strip_prefix(':')?.trim_start();
    read_string(after).map(|(text, _)| text)
}

/// The strings of the array under `key`, such as `"emojis":["a","b"]`.
fn json_strings(json: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\"");
    let Some(at) = json.find(&needle) else {
        return vec![];
    };
    let after = json[at + needle.len()..].trim_start();
    let Some(mut rest) = after
        .strip_prefix(':')
        .map(str::trim_start)
        .and_then(|a| a.strip_prefix('['))
    else {
        return vec![];
    };
    let mut out = vec![];
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if rest.is_empty() || rest.starts_with(']') {
            return out;
        }
        let Some((text, used)) = read_string(rest) else {
            return out;
        };
        out.push(text);
        rest = &rest[used..];
    }
}

/// A JSON string at the start of `text`, and the bytes it took.
fn read_string(text: &str) -> Option<(String, usize)> {
    let body = text.strip_prefix('"')?;
    let mut chars = body.char_indices();
    let mut out = String::new();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, 1 + i + 1)),
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'u' => {
                    let code: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                    let unit = u32::from_str_radix(&code, 16).ok()?;
                    let c = if (0xD800..0xDC00).contains(&unit) {
                        // A surrogate pair: the low half follows as \uXXXX.
                        let rest: String = chars.by_ref().take(6).map(|(_, c)| c).collect();
                        let low = u32::from_str_radix(rest.strip_prefix("\\u")?, 16).ok()?;
                        char::from_u32(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00))?
                    } else {
                        char::from_u32(unit)?
                    };
                    out.push(c);
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

const COLUMNS: &str =
    "hash, bytes, handle, width, height, animated, mine, added, favorite, favorite_ts, synced";

fn row(r: &Row) -> rusqlite::Result<LibrarySticker> {
    Ok(LibrarySticker {
        hash: r.get(0)?,
        bytes: r.get::<_, Option<Vec<u8>>>(1)?.unwrap_or_default(),
        handle: r.get(2)?,
        width: r.get(3)?,
        height: r.get(4)?,
        animated: r.get::<_, i64>(5)? != 0,
        mine: r.get::<_, i64>(6)? != 0,
        added: r.get(7)?,
        favorite: r.get::<_, i64>(8)? != 0,
        favorite_ts: r.get(9)?,
        synced: r.get::<_, i64>(10)? != 0,
    })
}

impl Archive {
    /// Favorites and My stickers, newest change first.
    pub fn sticker_library(&self) -> Result<Vec<LibrarySticker>> {
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM stickers WHERE favorite = 1 OR mine = 1
                 ORDER BY max(added, favorite_ts) DESC, hash"
            ))?
            .query_map([], row)?
            .collect()
        })
    }

    /// One sticker by file hash, whatever its state.
    pub fn sticker(&self, hash: &str) -> Result<Option<LibrarySticker>> {
        self.read(|c| {
            c.prepare_cached(&format!("SELECT {COLUMNS} FROM stickers WHERE hash = ?1"))?
                .query_row([hash], row)
                .optional()
        })
    }

    /// How many favorites and how many of My stickers there are.
    pub fn sticker_counts(&self) -> Result<(usize, usize)> {
        self.read(|c| {
            c.query_row(
                "SELECT coalesce(sum(favorite), 0), coalesce(sum(mine), 0) FROM stickers",
                [],
                |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
            )
        })
    }

    /// Put a file in the library, or fill in what an existing row lacks:
    /// its file, handle and size. Returns the hash.
    fn upsert_sticker(&self, s: &NewSticker) -> Result<String> {
        let hash = file_hash(s.bytes);
        self.write().execute(
            "INSERT INTO stickers (hash, bytes, handle, width, height, animated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(hash) DO UPDATE SET
                 bytes = coalesce(stickers.bytes, excluded.bytes),
                 handle = CASE WHEN stickers.handle = '' THEN excluded.handle ELSE stickers.handle END,
                 width = CASE WHEN stickers.width = 0 THEN excluded.width ELSE stickers.width END,
                 height = CASE WHEN stickers.height = 0 THEN excluded.height ELSE stickers.height END,
                 animated = max(stickers.animated, excluded.animated)",
            params![
                hash,
                s.bytes,
                s.handle,
                s.width,
                s.height,
                s.animated as i64
            ],
        )?;
        Ok(hash)
    }

    /// Add a sticker to My stickers. Returns its hash.
    pub fn add_my_sticker(&self, s: &NewSticker, now: i64) -> Result<String> {
        let hash = self.upsert_sticker(s)?;
        self.write().execute(
            "UPDATE stickers SET mine = 1, added = CASE WHEN mine = 1 THEN added ELSE ?2 END
             WHERE hash = ?1",
            params![hash, now],
        )?;
        Ok(hash)
    }

    /// Take a sticker out of My stickers. A favorite stays a favorite.
    pub fn remove_my_sticker(&self, hash: &str) -> Result<bool> {
        let changed = self.write().execute(
            "UPDATE stickers SET mine = 0 WHERE hash = ?1 AND mine = 1",
            [hash],
        )?;
        self.drop_unused_sticker(hash)?;
        Ok(changed > 0)
    }

    /// Favorite a sticker file from this PC, such as one in a message.
    /// `synced` is false until the phone hears of it. Returns the hash.
    pub fn favorite_sticker_file(&self, s: &NewSticker, ts: i64, synced: bool) -> Result<String> {
        let hash = self.upsert_sticker(s)?;
        self.set_sticker_favorite(&hash, true, ts, synced)?;
        Ok(hash)
    }

    /// Change a sticker's favorite state from this PC or the phone. A
    /// change older than the one stored loses. Returns true when the row
    /// changed. An unknown hash changes nothing.
    pub fn set_sticker_favorite(
        &self,
        hash: &str,
        favorite: bool,
        ts: i64,
        synced: bool,
    ) -> Result<bool> {
        let changed = self.write().execute(
            "UPDATE stickers SET favorite = ?2, favorite_ts = ?3, synced = ?4
             WHERE hash = ?1 AND favorite_ts <= ?3
                 AND (favorite != ?2 OR synced != ?4 OR favorite_ts != ?3)",
            params![hash, favorite as i64, ts, synced as i64],
        )?;
        self.drop_unused_sticker(hash)?;
        Ok(changed > 0)
    }

    /// A favorite change the phone synced. A new favorite gets a row
    /// without a file; the caller downloads it with `handle`. Returns true
    /// when anything changed.
    #[allow(clippy::too_many_arguments)]
    pub fn synced_sticker_favorite(
        &self,
        hash: &str,
        handle: &str,
        width: u32,
        height: u32,
        animated: bool,
        favorite: bool,
        ts: i64,
    ) -> Result<bool> {
        if favorite {
            self.write().execute(
                "INSERT INTO stickers (hash, handle, width, height, animated)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(hash) DO UPDATE SET
                     handle = CASE WHEN stickers.handle = '' THEN excluded.handle ELSE stickers.handle END",
                params![hash, handle, width, height, animated as i64],
            )?;
        }
        self.set_sticker_favorite(hash, favorite, ts, true)
    }

    /// The file of a synced favorite arrived. It must match the hash.
    pub fn set_sticker_bytes(&self, hash: &str, bytes: &[u8]) -> Result<bool> {
        if file_hash(bytes) != hash {
            return Ok(false);
        }
        let changed = self.write().execute(
            "UPDATE stickers SET bytes = ?2 WHERE hash = ?1 AND bytes IS NULL",
            params![hash, bytes],
        )?;
        Ok(changed > 0)
    }

    /// Favorite changes the phone has not heard of yet. Only stickers with
    /// a handle can sync: the phone needs it to fetch the file.
    pub fn unsynced_sticker_favorites(&self) -> Result<Vec<LibrarySticker>> {
        self.read(|c| {
            c.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM stickers WHERE synced = 0 AND handle != ''
                 ORDER BY favorite_ts"
            ))?
            .query_map([], row)?
            .collect()
        })
    }

    /// The phone took the change made at `ts`. A later change stays
    /// unsynced.
    pub fn mark_sticker_synced(&self, hash: &str, ts: i64) -> Result<()> {
        self.write().execute(
            "UPDATE stickers SET synced = 1 WHERE hash = ?1 AND favorite_ts = ?2",
            params![hash, ts],
        )?;
        self.drop_unused_sticker(hash)?;
        Ok(())
    }

    /// A sticker neither mine nor a favorite keeps only its hash and the
    /// time of its last change, so an older change from the phone cannot
    /// bring it back. Its file goes.
    fn drop_unused_sticker(&self, hash: &str) -> Result<()> {
        self.write().execute(
            "UPDATE stickers SET bytes = NULL
             WHERE hash = ?1 AND mine = 0 AND favorite = 0 AND bytes IS NOT NULL",
            [hash],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Key;

    fn archive() -> (tempfile::TempDir, Archive) {
        let root = tempfile::tempdir().unwrap();
        let key = Key::random().unwrap();
        let a = Archive::open(&root.path().join("a.db"), &key, 1).unwrap();
        (root, a)
    }

    fn webp_with(exif: Option<Vec<u8>>) -> Vec<u8> {
        // A RIFF container with a dummy VP8L chunk and optional EXIF.
        let mut body = b"WEBP".to_vec();
        body.extend_from_slice(b"VP8L");
        body.extend_from_slice(&3u32.to_le_bytes());
        body.extend_from_slice(&[1, 2, 3, 0]);
        if let Some(exif) = exif {
            body.extend_from_slice(b"EXIF");
            body.extend_from_slice(&(exif.len() as u32).to_le_bytes());
            body.extend_from_slice(&exif);
            if exif.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    #[test]
    fn pack_details_round_trip_through_exif() {
        let pack = PackInfo {
            id: "com.example.cats".into(),
            name: "قطط \"Cats\"".into(),
            publisher: "Mock Studio".into(),
        };
        let webp = webp_with(Some(pack_exif(&pack, &["😺"])));
        assert_eq!(pack_info(&webp), Some(pack));
        assert_eq!(pack_info(&webp_with(None)), None);
        assert_eq!(pack_info(b"not a webp"), None);
        // An escaped name, as other writers produce it.
        let e = '\\';
        let json = format!(
            "{{\"sticker-pack-id\":\"x1\",\"sticker-pack-name\":\"Caf{e}u00e9 {e}ud83d{e}ude00\"}}"
        );
        let mut exif = vec![0u8; 22];
        exif.extend_from_slice(json.as_bytes());
        let info = pack_info(&webp_with(Some(exif))).unwrap();
        assert_eq!(info.name, "Café 😀");
        assert_eq!(info.publisher, "");
    }

    #[test]
    fn sticker_emojis_come_from_exif() {
        let pack = PackInfo {
            id: "x2".into(),
            name: "Mock pack".into(),
            publisher: String::new(),
        };
        let webp = webp_with(Some(pack_exif(&pack, &["😺", " ❤️ ", ""])));
        assert_eq!(sticker_emojis(&webp), ["😺", "❤️"]);
        assert!(sticker_emojis(&webp_with(None)).is_empty());
        // Escapes and spacing as other writers produce them.
        let e = '\\';
        let json = format!("{{\"emojis\" : [ \"{e}ud83d{e}ude00\" , \"a{e}\"b\" ]}}");
        let mut exif = vec![0u8; 22];
        exif.extend_from_slice(json.as_bytes());
        assert_eq!(sticker_emojis(&webp_with(Some(exif))), ["😀", "a\"b"]);
    }

    #[test]
    fn my_stickers_and_favorites_share_one_row_per_file() {
        let (_root, a) = archive();
        let file = b"sticker-one".to_vec();
        let s = NewSticker {
            bytes: &file,
            handle: "",
            width: 512,
            height: 512,
            animated: false,
        };
        let hash = a.add_my_sticker(&s, 100).unwrap();
        assert_eq!(hash, file_hash(&file));
        assert_eq!(hash.len(), 64);
        // Adding again keeps the first time.
        a.add_my_sticker(&s, 200).unwrap();
        let lib = a.sticker_library().unwrap();
        assert_eq!(lib.len(), 1);
        assert!(lib[0].mine && !lib[0].favorite);
        assert_eq!(lib[0].added, 100);
        assert_eq!(lib[0].bytes, file);
        // Favoriting the same file keeps one row.
        a.favorite_sticker_file(&s, 300, false).unwrap();
        assert_eq!(a.sticker_counts().unwrap(), (1, 1));
        // Out of My stickers, it stays a favorite with its file.
        assert!(a.remove_my_sticker(&hash).unwrap());
        let lib = a.sticker_library().unwrap();
        assert_eq!(lib.len(), 1);
        assert!(lib[0].favorite && !lib[0].mine);
        assert_eq!(lib[0].bytes, file);
        // Unfavorited too, it leaves the library and drops its file.
        assert!(a.set_sticker_favorite(&hash, false, 400, false).unwrap());
        assert!(a.sticker_library().unwrap().is_empty());
        assert!(a.sticker(&hash).unwrap().unwrap().bytes.is_empty());
    }

    #[test]
    fn the_newer_favorite_change_wins_and_sync_state_follows() {
        let (_root, a) = archive();
        let file = b"from-a-chat".to_vec();
        let s = NewSticker {
            bytes: &file,
            handle: "h1",
            width: 512,
            height: 512,
            animated: true,
        };
        let hash = a.favorite_sticker_file(&s, 1_000, false).unwrap();
        let pending = a.unsynced_sticker_favorites().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].animated);
        // The phone accepted it.
        a.mark_sticker_synced(&hash, 1_000).unwrap();
        assert!(a.unsynced_sticker_favorites().unwrap().is_empty());
        // An older unfavorite from the phone loses.
        assert!(
            !a.synced_sticker_favorite(&hash, "h1", 512, 512, true, false, 900)
                .unwrap()
        );
        assert!(a.sticker(&hash).unwrap().unwrap().favorite);
        // A newer one wins and needs no sync back.
        assert!(
            a.synced_sticker_favorite(&hash, "h1", 512, 512, true, false, 2_000)
                .unwrap()
        );
        let row = a.sticker(&hash).unwrap().unwrap();
        assert!(!row.favorite && row.synced);
        // A change made after an unsynced one keeps it pending.
        a.set_sticker_favorite(&hash, true, 3_000, false).unwrap();
        a.mark_sticker_synced(&hash, 2_500).unwrap();
        assert_eq!(a.unsynced_sticker_favorites().unwrap().len(), 1);
        // Stickers without a handle never wait for the phone.
        let local = b"made-here".to_vec();
        a.favorite_sticker_file(
            &NewSticker {
                bytes: &local,
                handle: "",
                width: 512,
                height: 512,
                animated: false,
            },
            4_000,
            false,
        )
        .unwrap();
        assert_eq!(a.unsynced_sticker_favorites().unwrap().len(), 1);
    }

    #[test]
    fn a_favorite_from_the_phone_waits_for_its_file() {
        let (_root, a) = archive();
        let file = b"phone-favorite".to_vec();
        let hash = file_hash(&file);
        assert!(
            a.synced_sticker_favorite(&hash, "remote", 512, 512, false, true, 10)
                .unwrap()
        );
        let lib = a.sticker_library().unwrap();
        assert_eq!(lib.len(), 1);
        assert!(lib[0].bytes.is_empty() && lib[0].synced);
        assert_eq!(lib[0].handle, "remote");
        // A file that does not match the hash is refused.
        assert!(!a.set_sticker_bytes(&hash, b"something else").unwrap());
        assert!(a.set_sticker_bytes(&hash, &file).unwrap());
        assert_eq!(a.sticker_library().unwrap()[0].bytes, file);
        // An unfavorite for a sticker never seen leaves no row.
        assert!(
            !a.synced_sticker_favorite(&"0".repeat(64), "", 0, 0, false, false, 10)
                .unwrap()
        );
        assert!(a.sticker(&"0".repeat(64)).unwrap().is_none());
    }
}
