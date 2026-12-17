//! Auto-download rules, storage reports and moving the media cache.
//!
//! Rules live in the archive as UI state under `storage.`, so the engine
//! reads them at startup before the UI has loaded anything:
//!
//! - `storage.auto.photos`, `.audio`, `.videos` and `.documents`: `always`,
//!   `wifi` or `never`. Wi-Fi means any connection Windows does not mark
//!   as metered.
//! - `storage.exclude.<chat>` = `on`: that chat's media never downloads on
//!   its own.
//! - `storage.budget`: the cache budget in bytes.
//! - `storage.cache-dir`: a custom cache folder. See
//!   [`sup_store::media::DIR_STATE`].
//!
//! Stickers follow the photo rule. Voice notes and audio files share one.

use std::collections::BTreeSet;
use sup_core::MediaKind;
use sup_store::media::{ChatUsage, Usage};

pub const PREFIX: &str = "storage.";
pub const AUTO: &str = "storage.auto.";
pub const EXCLUDE: &str = "storage.exclude.";
pub const BUDGET: &str = "storage.budget";

/// When a kind of file downloads on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auto {
    Always,
    /// Only on connections Windows does not mark as metered.
    WifiOnly,
    Never,
}

impl Auto {
    pub fn as_str(self) -> &'static str {
        match self {
            Auto::Always => "always",
            Auto::WifiOnly => "wifi",
            Auto::Never => "never",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "always" => Some(Auto::Always),
            "wifi" => Some(Auto::WifiOnly),
            "never" => Some(Auto::Never),
            _ => None,
        }
    }

    pub fn allows(self, metered: bool) -> bool {
        match self {
            Auto::Always => true,
            Auto::WifiOnly => !metered,
            Auto::Never => false,
        }
    }
}

/// The four rule groups, as they appear in the state keys.
pub const GROUPS: [&str; 4] = ["photos", "audio", "videos", "documents"];

/// Auto-download rules and the cache budget.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    pub photos: Auto,
    pub audio: Auto,
    pub videos: Auto,
    pub documents: Auto,
    /// Chats whose media never downloads on its own.
    pub excluded: BTreeSet<String>,
    /// The cache budget, when the user changed it.
    pub budget: Option<u64>,
}

impl Default for Rules {
    /// What Sup did before rules existed: photos, stickers and voice notes
    /// download as they scroll into view; videos and documents wait.
    fn default() -> Self {
        Self {
            photos: Auto::Always,
            audio: Auto::Always,
            videos: Auto::Never,
            documents: Auto::Never,
            excluded: BTreeSet::new(),
            budget: None,
        }
    }
}

/// The rule group of a kind.
pub fn group(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Photo | MediaKind::Sticker => "photos",
        MediaKind::Audio | MediaKind::Voice => "audio",
        MediaKind::Video => "videos",
        MediaKind::Document => "documents",
    }
}

/// The kind stored with a cached file, for per-chat usage.
pub fn kind_name(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Photo => "photo",
        MediaKind::Sticker => "sticker",
        MediaKind::Video => "video",
        MediaKind::Audio | MediaKind::Voice => "audio",
        MediaKind::Document => "document",
    }
}

impl Rules {
    pub fn load(states: &[(String, String)]) -> Self {
        let mut rules = Self::default();
        for (k, v) in states {
            rules.apply(k, Some(v));
        }
        rules
    }

    /// Take one saved value. Returns true when it was a storage key.
    pub fn apply(&mut self, key: &str, value: Option<&str>) -> bool {
        if let Some(name) = key.strip_prefix(AUTO) {
            let rule = value.and_then(Auto::parse);
            let default = Self::default();
            let slot = match name {
                "photos" => (&mut self.photos, default.photos),
                "audio" => (&mut self.audio, default.audio),
                "videos" => (&mut self.videos, default.videos),
                "documents" => (&mut self.documents, default.documents),
                _ => return false,
            };
            *slot.0 = rule.unwrap_or(slot.1);
            return true;
        }
        if let Some(chat) = key.strip_prefix(EXCLUDE) {
            if value == Some("on") {
                self.excluded.insert(chat.into());
            } else {
                self.excluded.remove(chat);
            }
            return true;
        }
        if key == BUDGET {
            self.budget = value.and_then(|v| v.parse().ok()).filter(|b| *b > 0);
            return true;
        }
        key.starts_with(PREFIX)
    }

    pub fn rule(&self, group: &str) -> Auto {
        match group {
            "photos" => self.photos,
            "audio" => self.audio,
            "videos" => self.videos,
            _ => self.documents,
        }
    }

    /// Whether a file of `kind` in `chat` may download on its own.
    pub fn allows(&self, kind: MediaKind, chat: &str, metered: bool) -> bool {
        !self.excluded.contains(chat) && self.rule(group(kind)).allows(metered)
    }
}

/// One chat's share of the cache.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatReport {
    pub chat: String,
    pub name: String,
    pub usage: ChatUsage,
}

/// What Sup keeps on disk, for Settings → Storage and Diagnostics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The archive file and its log.
    pub archive_bytes: u64,
    pub cache: Usage,
    /// The cache file and its log on disk.
    pub cache_file_bytes: u64,
    pub budget: u64,
    pub cache_path: String,
    /// Free space on the cache's volume.
    pub free: Option<u64>,
    /// Largest chat first.
    pub chats: Vec<ChatReport>,
    /// Damaged files found since Sup started.
    pub corrupt: u64,
}

/// A file and its write-ahead log, in bytes.
pub fn file_bytes(path: &std::path::Path) -> u64 {
    let size = |p: std::path::PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    size(path.to_path_buf()) + size(wal.into())
}

/// How a cache move went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveState {
    /// Bytes copied of the total.
    Copying {
        done: u64,
        total: u64,
    },
    /// The cache now lives at this file.
    Done(String),
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_default_to_photos_and_voice_only() {
        let r = Rules::default();
        assert!(r.allows(MediaKind::Photo, "a", true));
        assert!(r.allows(MediaKind::Sticker, "a", true));
        assert!(r.allows(MediaKind::Voice, "a", false));
        assert!(!r.allows(MediaKind::Video, "a", false));
        assert!(!r.allows(MediaKind::Document, "a", false));
    }

    #[test]
    fn saved_rules_load_and_bad_values_fall_back() {
        let states = vec![
            ("storage.auto.photos".to_string(), "wifi".to_string()),
            ("storage.auto.videos".into(), "always".into()),
            ("storage.auto.audio".into(), "sometimes".into()),
            ("storage.exclude.g@g.us".into(), "on".into()),
            ("storage.budget".into(), "2147483648".into()),
            ("draft:x".into(), "hi".into()),
        ];
        let r = Rules::load(&states);
        assert_eq!(r.photos, Auto::WifiOnly);
        assert_eq!(r.videos, Auto::Always);
        assert_eq!(r.audio, Auto::Always, "an unknown value keeps the default");
        assert_eq!(r.budget, Some(2 << 30));
        assert!(!r.allows(MediaKind::Photo, "a", true), "metered");
        assert!(r.allows(MediaKind::Photo, "a", false));
        assert!(r.allows(MediaKind::Video, "a", true));
        assert!(
            !r.allows(MediaKind::Video, "g@g.us", false),
            "excluded chat"
        );
        let mut r = r;
        assert!(r.apply("storage.exclude.g@g.us", None));
        assert!(r.allows(MediaKind::Video, "g@g.us", false));
        assert!(r.apply("storage.budget", Some("0")));
        assert_eq!(r.budget, None);
        assert!(!r.apply("settings.privacy", Some("on")));
    }
}
