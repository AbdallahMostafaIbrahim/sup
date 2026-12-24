//! macOS integration behind the same interfaces as the Windows code.
//!
//! AppKit objects belong to the main thread. Sup's UI thread is the main
//! thread, so most calls check for it and do nothing elsewhere.

pub mod drag;
pub mod files;
pub mod hello;
pub mod keys;
pub mod location;
pub mod menu;
pub mod socket;
pub mod system;
pub mod toast;
pub mod tray;

use objc2_foundation::NSBundle;
use std::{fs::File, os::fd::AsRawFd, path::Path};

/// Whether this process runs from an app bundle with an identifier.
/// Notifications and the login item need one: outside a bundle, Apple's
/// frameworks raise an exception instead of failing.
pub fn bundled() -> bool {
    let bundle = NSBundle::mainBundle();
    bundle.bundleIdentifier().is_some() && bundle.bundlePath().to_string().ends_with(".app")
}

/// A string from the bundle's Info.plist.
pub fn info(key: &str) -> Option<String> {
    use objc2_foundation::NSString;
    if !bundled() {
        return None;
    }
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str(key))?
        .downcast::<NSString>()
        .ok()
        .map(|s| s.to_string())
}

/// Whether some process holds the lock on `file`. It only asks: taking the
/// lock to find out could make a Sup that starts right now give up.
pub(crate) fn locked(file: &Path) -> bool {
    let Ok(file) = File::open(file) else {
        return false;
    };
    // SAFETY: zero is a valid bit pattern for this plain struct, and means
    // the whole file.
    let mut ask: libc::flock = unsafe { std::mem::zeroed() };
    ask.l_type = libc::F_WRLCK as _;
    ask.l_whence = libc::SEEK_SET as _;
    // SAFETY: F_GETLK reads and writes the struct. It sees locks made with
    // `flock` too.
    let got = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut ask) };
    got == 0 && ask.l_type != libc::F_UNLCK as libc::c_short
}

/// Whether macOS runs this copy from a temporary place. It does that to a
/// downloaded app until the user moves it.
pub fn translocated(exe: &Path) -> bool {
    exe.components()
        .any(|c| c.as_os_str() == "AppTranslocation")
}
