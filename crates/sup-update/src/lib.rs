//! Updates from the public GitHub repository's releases.
//!
//! Each release carries `sup-update.json`, a small manifest that names the
//! installer of each flavor with its size and SHA-256, and
//! `sup-update.json.sig`, an Ed25519 signature over the manifest's exact
//! bytes. Sup trusts only the public key built into it ([`key`]).
//!
//! The flow: [`feed`] picks the newest release that is newer than the
//! running version, [`manifest`] checks its signature, [`fetch`] downloads
//! the installer and checks its size and hash, and [`install`] runs it
//! silently. [`schedule`] decides when to check, and [`worker`] runs all of
//! it on a background thread. [`state`] keeps the user's choice and the
//! last install attempt on disk.
//!
//! Requests carry a plain `Sup/<version>` user agent and nothing else that
//! identifies the user or the account.

pub mod feed;
pub mod fetch;
pub mod install;
pub mod key;
pub mod manifest;
pub mod schedule;
pub mod state;
pub mod version;
pub mod worker;

/// The repository whose releases Sup updates from.
pub const REPO: &str = "AbdallahMostafaIbrahim/sup";
/// The release list, newest first, pre-releases included.
pub const FEED: &str =
    "https://api.github.com/repos/AbdallahMostafaIbrahim/sup/releases?per_page=20";
/// The manifest asset's name in each release.
pub const MANIFEST: &str = "sup-update.json";
/// The signature asset's name in each release.
pub const SIGNATURE: &str = "sup-update.json.sig";

/// Why a check, download or install did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The request did not complete: no connection, a timeout or a reset.
    Network(String),
    /// The server answered with this HTTP status.
    Status(u16),
    /// The manifest's signature does not match the built-in key.
    Signature,
    /// A file's size or hash differs from the signed manifest.
    Mismatch(String),
    /// A response or manifest could not be read.
    Invalid(String),
    /// A local file could not be read or written.
    Io(String),
    /// The caller stopped the download.
    Stopped,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Network(e) => write!(f, "Could not reach GitHub ({e})"),
            Error::Status(403 | 429) => write!(f, "GitHub asked Sup to wait"),
            Error::Status(code) => write!(f, "GitHub answered {code}"),
            Error::Signature => write!(f, "The update's signature did not match"),
            Error::Mismatch(what) => write!(f, "The download did not match the release ({what})"),
            Error::Invalid(what) => write!(f, "The release could not be read ({what})"),
            Error::Io(e) => write!(f, "Could not save the update ({e})"),
            Error::Stopped => write!(f, "The download was stopped"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.kind().to_string())
    }
}

/// The installer flavor of this build: "live" or "offline".
pub fn flavor(live: bool) -> &'static str {
    if live { "live" } else { "offline" }
}
