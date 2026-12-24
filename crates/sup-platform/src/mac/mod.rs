//! macOS integration behind the same interfaces as the Windows code.
//!
//! AppKit objects belong to the main thread. Sup's UI thread is the main
//! thread, so most calls check for it and do nothing elsewhere.

pub mod drag;
pub mod hello;
pub mod keys;
pub mod location;
pub mod menu;
pub mod system;
pub mod toast;
pub mod tray;

use objc2_foundation::NSBundle;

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
