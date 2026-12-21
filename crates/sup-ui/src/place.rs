//! What Sup keeps per chat between chat switches and restarts, besides the
//! draft text: the cursor and selection, the quoted reply, files waiting in
//! the composer and the reading position. Also the window's size. Values
//! live in the encrypted archive's UI state; this module only formats them.
//!
//! Waiting files are kept as paths to the original files, never as copies.
//! A pasted image has no path, so it does not come back after a restart.

use std::{collections::HashMap, path::PathBuf};

/// Key prefixes, each followed by the chat's address.
pub const DRAFT: &str = "draft:";
pub const COMPOSE: &str = "compose:";
pub const ATTACH: &str = "attach:";
pub const POSITION: &str = "pos:";
/// The window's size and whether it was maximized.
pub const WINDOW: &str = "window";

/// The composer's selection as byte offsets into the shown draft, and the
/// archive ID of the message it replies to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Compose {
    pub anchor: usize,
    pub cursor: usize,
    pub reply: Option<i64>,
}

impl Compose {
    /// Nothing worth keeping: no reply and the cursor at the start of an
    /// empty draft.
    pub fn is_empty(&self) -> bool {
        self.reply.is_none() && self.anchor == 0 && self.cursor == 0
    }

    pub fn encode(&self) -> String {
        let reply = self.reply.map_or("-".to_string(), |r| r.to_string());
        format!("{} {} {reply}", self.anchor, self.cursor)
    }

    pub fn decode(s: &str) -> Option<Self> {
        let mut parts = s.split_whitespace();
        let anchor = parts.next()?.parse().ok()?;
        let cursor = parts.next()?.parse().ok()?;
        let reply = match parts.next()? {
            "-" => None,
            r => Some(r.parse().ok()?),
        };
        Some(Self {
            anchor,
            cursor,
            reply,
        })
    }

    /// Offsets that fit `text`: within it and on character boundaries.
    pub fn fit(&self, text: &str) -> (usize, usize) {
        (boundary(text, self.anchor), boundary(text, self.cursor))
    }
}

/// The largest character boundary in `text` at or before `offset`.
pub fn boundary(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// A reading position: the archive ID of the message at the top of the
/// history and its distance from the top edge in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub store_id: i64,
    pub offset: f32,
}

impl Position {
    pub fn encode(&self) -> String {
        format!("{} {}", self.store_id, self.offset)
    }

    pub fn decode(s: &str) -> Option<Self> {
        let (id, offset) = s.split_once(' ')?;
        let offset: f32 = offset.trim().parse().ok()?;
        Some(Self {
            store_id: id.trim().parse().ok()?,
            offset: if offset.is_finite() { offset } else { 0.0 },
        })
    }
}

/// Waiting files, one path per line.
pub fn encode_paths(files: &[Attached]) -> String {
    files
        .iter()
        .map(|f| {
            let path = f.path.to_string_lossy();
            if f.document {
                format!("{DOCUMENT}{path}")
            } else {
                path.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn decode_paths(s: &str) -> Vec<Attached> {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| match l.strip_prefix(DOCUMENT) {
            Some(path) => Attached {
                path: PathBuf::from(path),
                document: true,
            },
            None => Attached {
                path: PathBuf::from(l),
                document: false,
            },
        })
        .collect()
}

/// A waiting file's path, and whether the user picked it as a document.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub path: PathBuf,
    pub document: bool,
}

/// Marks a path picked as a document. A tab never appears in a Windows
/// path.
const DOCUMENT: &str = "document\t";

/// The window's logical size and whether it was maximized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Window {
    /// Sizes outside this range are ignored, so a broken value cannot hide
    /// the window.
    const MIN: (f32, f32) = (480.0, 360.0);
    const MAX: f32 = 16_384.0;

    pub fn encode(&self) -> String {
        format!(
            "{} {} {}",
            self.width.round(),
            self.height.round(),
            u8::from(self.maximized)
        )
    }

    pub fn decode(s: &str) -> Option<Self> {
        let mut parts = s.split_whitespace();
        let width: f32 = parts.next()?.parse().ok()?;
        let height: f32 = parts.next()?.parse().ok()?;
        let maximized = parts.next()? == "1";
        let fits = |v: f32, min: f32| v.is_finite() && (min..=Self::MAX).contains(&v);
        (fits(width, Self::MIN.0) && fits(height, Self::MIN.1)).then_some(Self {
            width,
            height,
            maximized,
        })
    }
}

/// Everything saved for one chat, before its messages load.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub draft: Option<String>,
    pub compose: Option<Compose>,
    pub attach: Vec<Attached>,
    pub position: Option<Position>,
}

impl Saved {
    pub fn is_empty(&self) -> bool {
        self.draft.is_none()
            && self.compose.is_none()
            && self.attach.is_empty()
            && self.position.is_none()
    }
}

/// Group saved UI values by chat address.
pub fn collect(values: &[(String, String)]) -> HashMap<String, Saved> {
    let mut out: HashMap<String, Saved> = HashMap::new();
    for (key, value) in values {
        if let Some(jid) = key.strip_prefix(DRAFT) {
            out.entry(jid.into()).or_default().draft = Some(value.clone());
        } else if let Some(jid) = key.strip_prefix(COMPOSE) {
            out.entry(jid.into()).or_default().compose = Compose::decode(value);
        } else if let Some(jid) = key.strip_prefix(ATTACH) {
            out.entry(jid.into()).or_default().attach = decode_paths(value);
        } else if let Some(jid) = key.strip_prefix(POSITION) {
            out.entry(jid.into()).or_default().position = Position::decode(value);
        }
    }
    out.retain(|_, s| !s.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_round_trips_and_fits_the_text() {
        let c = Compose {
            anchor: 2,
            cursor: 9,
            reply: Some(41),
        };
        assert_eq!(Compose::decode(&c.encode()), Some(c));
        let none = Compose { reply: None, ..c };
        assert_eq!(Compose::decode(&none.encode()), Some(none));
        assert_eq!(Compose::decode("x 1 -"), None);
        assert_eq!(Compose::decode("1 2"), None);
        // "مر" is four bytes: offset 3 falls inside the second letter.
        let text = "مرحبا";
        let fit = Compose {
            anchor: 3,
            cursor: 99,
            reply: None,
        }
        .fit(text);
        assert_eq!(fit, (2, text.len()));
        assert!(Compose::default().is_empty());
    }

    #[test]
    fn positions_paths_and_window_round_trip() {
        let p = Position {
            store_id: 1234,
            offset: -18.5,
        };
        assert_eq!(Position::decode(&p.encode()), Some(p));
        assert_eq!(Position::decode("12 NaN").unwrap().offset, 0.0);
        assert_eq!(Position::decode("nope"), None);
        let paths = vec![
            Attached {
                path: PathBuf::from(r"C:\Files\report one.pdf"),
                document: false,
            },
            Attached {
                path: PathBuf::from(r"D:\صور\photo.jpg"),
                document: true,
            },
        ];
        assert_eq!(decode_paths(&encode_paths(&paths)), paths);
        assert!(decode_paths("").is_empty());
        let w = Window {
            width: 1180.0,
            height: 760.0,
            maximized: true,
        };
        assert_eq!(Window::decode(&w.encode()), Some(w));
        assert_eq!(Window::decode("20 20 0"), None, "too small to see");
        assert_eq!(Window::decode("inf 700 0"), None);
    }

    #[test]
    fn saved_values_group_by_chat() {
        let values = vec![
            ("draft:a@s".to_string(), "hello".to_string()),
            ("compose:a@s".into(), "1 3 7".into()),
            ("attach:a@s".into(), "C:\\x.txt".into()),
            ("pos:b@s".into(), "55 12".into()),
            ("compose:c@s".into(), "broken".into()),
            ("selected".into(), "a@s".into()),
        ];
        let saved = collect(&values);
        assert_eq!(saved.len(), 2, "a broken value saves nothing");
        let a = &saved["a@s"];
        assert_eq!(a.draft.as_deref(), Some("hello"));
        assert_eq!(a.compose.unwrap().reply, Some(7));
        assert_eq!(
            a.attach,
            vec![Attached {
                path: PathBuf::from("C:\\x.txt"),
                document: false
            }]
        );
        assert_eq!(saved["b@s"].position.unwrap().store_id, 55);
    }
}
