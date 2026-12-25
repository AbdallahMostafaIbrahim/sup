//! What differs between Windows and macOS in Sup's text and shortcuts.
//! Tests read the Windows text on every system, so they share one set of
//! expectations; the Mac rules have their own tests here.

#[path = "mac_text.rs"]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod mac_text;

/// Whether Sup talks like a Mac app.
pub const MAC: bool = cfg!(all(target_os = "macos", not(test)));

/// Text for this system.
pub fn text(text: &str) -> String {
    if MAC {
        mac_text::mac(text)
    } else {
        text.into()
    }
}

/// A default shortcut that differs on a Mac, where Option with an arrow
/// moves the caret by a word or a paragraph.
pub const fn keys(windows: &'static str, mac: &'static str) -> &'static str {
    if MAC { mac } else { windows }
}

#[cfg(test)]
mod tests {
    use super::mac_text::mac;

    #[test]
    fn shortcuts_read_like_a_mac_menu() {
        for (windows, expected) in [
            ("Ctrl+K", "⌘K"),
            ("Ctrl+Shift+F", "⇧⌘F"),
            ("Settings (Ctrl+,)", "Settings (⌘,)"),
            ("Text size  ·  Ctrl+= and Ctrl+-", "Text size  ·  ⌘= and ⌘-"),
            ("Ctrl++", "⌘+"),
            ("Ctrl+\\", "⌘\\"),
            ("Ctrl+Tab", "⌃Tab"),
            ("Ctrl+Shift+Tab", "⌃⇧Tab"),
            ("Alt+1-9", "⌃1-9"),
            ("Ctrl+1-9", "⌘1-9"),
            ("Shift+Up  Shift+Down", "⇧↑  ⇧↓"),
            ("Ctrl+Alt+Down", "⌥⌘↓"),
            ("Ctrl+click chat", "⌘-click chat"),
            (
                "Enter picks. Ctrl+Enter forwards.",
                "Enter picks. ⌘Return forwards.",
            ),
            ("Shift+F10", "⇧F10"),
            ("Ctrl+ر", "⌘ر"),
            ("Back (Alt+Left)", "Back (⌘[)"),
        ] {
            assert_eq!(mac(windows), expected);
        }
    }

    #[test]
    fn wording_names_mac_features_and_leaves_other_text_alone() {
        assert_eq!(mac("Unlink this PC?"), "Unlink this Mac?");
        assert_eq!(mac("Unlock with Windows Hello"), "Unlock with Touch ID");
        // As the .slint source spells it, before its escapes are read.
        assert_eq!(
            mac(r"Add this to .codex\\config.toml in your user folder"),
            "Add this to ~/.codex/config.toml"
        );
        assert_eq!(
            mac("Add this to claude_desktop_config.json, then restart Claude"),
            "Add this to ~/Library/Application Support/Claude/claude_desktop_config.json, then restart Claude"
        );
        assert_eq!(mac("Consolas"), "Menlo");
        for same in [
            "",
            "Ctrl",
            "PCs",
            "A + B",
            "مرحبا",
            "C",
            "../icons/x.svg",
            "Shifted",
        ] {
            let expected = if same == "Ctrl" { "⌘" } else { same };
            assert_eq!(mac(same), expected);
        }
        let once = mac("Press Ctrl+Shift+R on this PC");
        assert_eq!(mac(&once), once, "running it twice changes nothing");
    }
}
