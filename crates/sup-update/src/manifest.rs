//! `sup-update.json`: what one release offers, signed by the release key.
//!
//! ```json
//! {
//!   "schema": 1,
//!   "version": "0.2.0-alpha.1",
//!   "released": "2026-12-20",
//!   "notes": "https://github.com/AbdallahMostafaIbrahim/sup/releases/tag/v0.2.0-alpha.1",
//!   "minimum_version": null,
//!   "installers": {
//!     "offline": {
//!       "file": "Sup-0.2.0-alpha.1-offline-setup.exe",
//!       "size": 13000000,
//!       "sha256": "<64 hex digits>",
//!       "url": "https://github.com/.../Sup-0.2.0-alpha.1-offline-setup.exe"
//!     }
//!   },
//!   "apps": {
//!     "offline-macos-arm64": {
//!       "file": "Sup-0.2.0-alpha.1-offline-macos-arm64.zip",
//!       ...
//!     }
//!   }
//! }
//! ```
//!
//! Mac apps have a field of their own. Sup 0.1.6 and older rejects a
//! manifest whose `installers` name anything but an `.exe`, and skips
//! fields it does not know.
//!
//! `minimum_version`, when set, is the oldest version that may install this
//! release on its own. Older versions offer the release page instead.

use crate::{Error, version};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The manifest format this build reads.
pub const SCHEMA: u32 = 1;
/// The largest installer Sup downloads.
pub const MAX_SIZE: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub version: String,
    /// The release date, `YYYY-MM-DD`.
    pub released: String,
    /// The release page with its notes.
    pub notes: String,
    #[serde(default)]
    pub minimum_version: Option<String>,
    /// Windows installers by flavor: "offline" and "live".
    pub installers: BTreeMap<String, Installer>,
    /// Zipped Mac apps by [`crate::package`], such as "live-macos-arm64".
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub apps: BTreeMap<String, Installer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installer {
    /// The file name, without folders.
    pub file: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
    pub url: String,
}

impl Manifest {
    /// Check the signature over `bytes`, then read them. Nothing in an
    /// unsigned or tampered manifest is looked at.
    pub fn verified(bytes: &[u8], signature: &str, key: &[u8; 32]) -> Result<Self, Error> {
        crate::key::verify(key, bytes, signature)?;
        Self::parse(bytes)
    }

    /// Read and check a manifest. Prefer [`Manifest::verified`].
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let m: Manifest =
            serde_json::from_slice(bytes).map_err(|e| Error::Invalid(format!("manifest: {e}")))?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<(), Error> {
        let bad = |what: &str| Err(Error::Invalid(what.into()));
        if self.schema != SCHEMA {
            return bad("unknown manifest schema");
        }
        if version::parse(&self.version).is_none() {
            return bad("version");
        }
        if let Some(min) = &self.minimum_version
            && version::parse(min).is_none()
        {
            return bad("minimum version");
        }
        if !self.notes.is_empty() && !self.notes.starts_with("https://") {
            return bad("notes link");
        }
        if self.installers.is_empty() && self.apps.is_empty() {
            return bad("no installers");
        }
        if !self.installers.values().all(|i| plain_file_name(&i.file))
            || !self.apps.values().all(|i| app_file_name(&i.file))
        {
            return bad("installer file name");
        }
        for i in self.installers.values().chain(self.apps.values()) {
            if i.size == 0 || i.size > MAX_SIZE {
                return bad("installer size");
            }
            if i.sha256.len() != 64
                || !i
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return bad("installer hash");
            }
            if !(i.url.starts_with("https://") || i.url.starts_with("http://")) {
                return bad("installer link");
            }
        }
        Ok(())
    }

    pub fn version(&self) -> version::Version {
        // Checked in `parse`.
        version::parse(&self.version).unwrap_or_else(|| version::Version::new(0, 0, 0))
    }

    /// The installer or app for a [`crate::package`], if this release has
    /// one.
    pub fn installer(&self, package: &str) -> Option<&Installer> {
        self.installers
            .get(package)
            .or_else(|| self.apps.get(package))
    }

    /// Whether `current` is too old to install this release on its own.
    pub fn needs_manual(&self, current: &version::Version) -> bool {
        self.minimum_version
            .as_deref()
            .and_then(version::parse)
            .is_some_and(|min| min.cmp_precedence(current).is_gt())
    }

    /// The manifest as release tooling writes it: pretty JSON and a final
    /// newline. The signature covers these exact bytes.
    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).unwrap_or_default();
        s.push('\n');
        s
    }
}

/// A name like `Sup-0.2.0-live-setup.exe`: no folders, no drive, no dots
/// that climb.
pub fn plain_file_name(name: &str) -> bool {
    name.ends_with(".exe") && safe_file_name(name)
}

/// The same rules for a zipped Mac app.
pub fn app_file_name(name: &str) -> bool {
    name.ends_with(".zip") && safe_file_name(name)
}

/// The same rules for a file that is not an installer.
pub fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
        && !name.contains("..")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn sample() -> Manifest {
        let mut installers = BTreeMap::new();
        for flavor in ["offline", "live"] {
            installers.insert(
                flavor.to_string(),
                Installer {
                    file: format!("Sup-0.2.0-alpha.1-{flavor}-setup.exe"),
                    size: 1234,
                    sha256: "ab".repeat(32),
                    url: format!("https://github.com/AbdallahMostafaIbrahim/sup/releases/download/v0.2.0-alpha.1/Sup-0.2.0-alpha.1-{flavor}-setup.exe"),
                },
            );
        }
        Manifest {
            schema: 1,
            version: "0.2.0-alpha.1".into(),
            released: "2026-12-20".into(),
            notes: "https://github.com/AbdallahMostafaIbrahim/sup/releases/tag/v0.2.0-alpha.1"
                .into(),
            minimum_version: None,
            installers,
            apps: BTreeMap::new(),
        }
    }

    /// The entry for a Mac app in a release like [`sample`].
    fn app() -> Installer {
        Installer {
            file: "Sup-0.2.0-alpha.1-live-macos-arm64.zip".into(),
            ..sample().installers["live"].clone()
        }
    }

    #[test]
    fn mac_apps_stay_out_of_the_field_older_copies_check() {
        let mut m = sample();
        assert!(!m.to_json().contains("apps"));
        m.apps.insert("live-macos-arm64".into(), app());
        let json = m.to_json();
        let back = Manifest::parse(json.as_bytes()).unwrap();
        assert_eq!(back.installer("live-macos-arm64"), Some(&app()));
        assert!(back.installer("offline-macos-arm64").is_none());
        assert!(back.installer("live").unwrap().file.ends_with(".exe"));
        // What 0.1.6 checks: every file under `installers` is an .exe.
        let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
        for i in raw["installers"].as_object().unwrap().values() {
            assert!(i["file"].as_str().unwrap().ends_with(".exe"));
        }
        // Neither kind of file passes as the other.
        m.installers.insert("live".into(), app());
        assert!(Manifest::parse(m.to_json().as_bytes()).is_err());
        let mut m = sample();
        m.apps.insert("x".into(), m.installers["live"].clone());
        assert!(Manifest::parse(m.to_json().as_bytes()).is_err());
        // The other checks cover apps too.
        let mut m = sample();
        m.apps.insert("x".into(), Installer { size: 0, ..app() });
        assert!(Manifest::parse(m.to_json().as_bytes()).is_err());
    }

    #[test]
    fn a_manifest_round_trips_through_its_json() {
        let m = sample();
        let back = Manifest::parse(m.to_json().as_bytes()).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.installer("live").unwrap().size, 1234);
        assert!(back.installer("other").is_none());
        assert_eq!(back.version(), version::parse("0.2.0-alpha.1").unwrap());
        // Unknown fields from a newer tool are ignored.
        let extra = m.to_json().replacen('{', "{\"future\": true,", 1);
        assert_eq!(Manifest::parse(extra.as_bytes()).unwrap(), m);
    }

    #[test]
    fn bad_manifests_are_rejected() {
        type Change = Box<dyn Fn(&mut Manifest)>;
        let cases: Vec<(&str, Change)> = vec![
            ("schema", Box::new(|m| m.schema = 2)),
            ("version", Box::new(|m| m.version = "soon".into())),
            (
                "minimum",
                Box::new(|m| m.minimum_version = Some("x".into())),
            ),
            (
                "notes",
                Box::new(|m| m.notes = "javascript:alert(1)".into()),
            ),
            ("empty", Box::new(|m| m.installers.clear())),
            (
                "climb",
                Box::new(|m| m.installers.get_mut("live").unwrap().file = "..\\sup.exe".into()),
            ),
            (
                "folder",
                Box::new(|m| m.installers.get_mut("live").unwrap().file = "a/b.exe".into()),
            ),
            (
                "not exe",
                Box::new(|m| m.installers.get_mut("live").unwrap().file = "setup.bat".into()),
            ),
            (
                "size",
                Box::new(|m| m.installers.get_mut("live").unwrap().size = 0),
            ),
            (
                "huge",
                Box::new(|m| m.installers.get_mut("live").unwrap().size = MAX_SIZE + 1),
            ),
            (
                "hash",
                Box::new(|m| m.installers.get_mut("live").unwrap().sha256 = "AB".repeat(32)),
            ),
            (
                "link",
                Box::new(|m| m.installers.get_mut("live").unwrap().url = "file:///C:/x.exe".into()),
            ),
        ];
        for (name, change) in cases {
            let mut m = sample();
            change(&mut m);
            assert!(
                matches!(
                    Manifest::parse(m.to_json().as_bytes()),
                    Err(Error::Invalid(_))
                ),
                "{name}"
            );
        }
        assert!(Manifest::parse(b"not json").is_err());
    }

    #[test]
    fn signed_manifests_verify_and_tampered_ones_do_not() {
        let (private, public) = crate::key::generate().unwrap();
        let bytes = sample().to_json();
        let sig = crate::key::sign(&private, bytes.as_bytes()).unwrap();
        assert_eq!(
            Manifest::verified(bytes.as_bytes(), &sig, &public).unwrap(),
            sample()
        );
        // One changed byte: a different hash for the same file.
        let tampered = bytes.replacen(&"ab".repeat(32), &"cd".repeat(32), 1);
        assert_eq!(
            Manifest::verified(tampered.as_bytes(), &sig, &public),
            Err(Error::Signature)
        );
        // Reformatting changes the bytes, so the signature no longer holds.
        let compact = serde_json::to_string(&sample()).unwrap();
        assert_eq!(
            Manifest::verified(compact.as_bytes(), &sig, &public),
            Err(Error::Signature)
        );
        let (_, stranger) = crate::key::generate().unwrap();
        assert_eq!(
            Manifest::verified(bytes.as_bytes(), &sig, &stranger),
            Err(Error::Signature)
        );
    }

    #[test]
    fn a_minimum_version_asks_older_builds_for_a_manual_install() {
        let mut m = sample();
        let v = |s| version::parse(s).unwrap();
        assert!(!m.needs_manual(&v("0.1.0")));
        m.minimum_version = Some("0.1.5".into());
        assert!(m.needs_manual(&v("0.1.0")));
        assert!(!m.needs_manual(&v("0.1.5")));
        assert!(!m.needs_manual(&v("0.2.0-alpha.0")));
    }

    #[test]
    fn file_names_stay_in_the_updates_folder() {
        assert!(plain_file_name("Sup-0.2.0-alpha.1+b5-live-setup.exe"));
        for bad in [
            "",
            ".exe",
            "..exe",
            "a..b.exe",
            "C:sup.exe",
            "a\\b.exe",
            "a/b.exe",
            "sup.exe.txt",
            "sup .exe",
        ] {
            assert!(!plain_file_name(bad), "{bad}");
        }
    }
}
