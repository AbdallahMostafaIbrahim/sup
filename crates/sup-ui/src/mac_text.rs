//! Mac wording. Sup's text is written for Windows; on macOS [`mac`]
//! rewrites it: the names of system features, "this PC" and shortcuts.
//! build.rs runs it over the string literals in ui/*.slint and `os::text`
//! over text that Rust makes, so both files stay the same on every system.

/// Whole phrases first, since the general rules below would garble them.
const PHRASES: &[(&str, &str)] = &[
    ("Back (Alt+Left)", "Back (⌘[)"),
    ("Forward (Alt+Right)", "Forward (⌘])"),
    ("Add Ctrl or Alt.", "Add ⌘ or ⌥."),
    ("Ctrl+Y", "⇧⌘Z"),
    ("Start with Windows", "Open at login"),
    ("Sup starts in the tray", "Sup starts without a window"),
    ("Keep running in the tray", "Keep running in the menu bar"),
    ("no tray icon", "no menu bar icon"),
    ("Needs the tray icon", "Needs the menu bar icon"),
    ("(Enter)", "(Return)"),
    (
        "Find it in the notification area. Quit from its menu.",
        "Find it in the menu bar. Quit from its menu.",
    ),
    (
        "When Windows battery saver is on",
        "When Low Power Mode is on",
    ),
    (
        "Animation effects in Windows settings",
        "Reduce motion in System Settings",
    ),
    ("suggestions from Windows", "suggestions from macOS"),
    (
        "any connection Windows does not mark as metered",
        "any connection that is not a hotspot or in Low Data Mode",
    ),
    ("Lock when Windows locks", "Lock when the screen locks"),
    ("Face, fingerprint or PIN", "Your fingerprint"),
    (
        "Set up Windows Hello in Windows settings first",
        "Set up Touch ID in System Settings first",
    ),
    ("Follow Windows", "Follow macOS"),
    ("Windows Hello", "Touch ID"),
    (
        "Windows did not allow the change",
        "macOS did not allow the change",
    ),
    (
        "Check that Windows lets Sup use it",
        "Check Microphone under Privacy & Security in System Settings",
    ),
    ("Windows default", "System default"),
    ("client for Windows", "client for Mac and Windows"),
    ("a fast Windows app", "a fast Mac app"),
    (
        "Windows could not unlock the key files. Sign in as the Windows user who set up Sup,",
        "Sup could not unlock the key files. Unlock the login keychain and allow Sup to use it,",
    ),
    ("Could not open Explorer", "Could not open Finder"),
    // Setting up an assistant. The .slint source writes one backslash as two.
    (
        "this to claude_desktop_config.json, then",
        "this to ~/Library/Application Support/Claude/claude_desktop_config.json, then",
    ),
    (
        ".codex\\\\config.toml in your user folder",
        "~/.codex/config.toml",
    ),
    ("Consolas", "Menlo"),
    ("this PC", "this Mac"),
    ("This PC", "This Mac"),
];

/// The keys of one shortcut on a Mac: modifiers in Apple's order, then the
/// key. Ctrl becomes Command and Alt becomes Option. Command+Tab and
/// Option+digit belong to macOS and to typing, so Control takes those.
pub fn keys(ctrl: bool, alt: bool, shift: bool, key: &str) -> Vec<String> {
    let tab = key == "Tab";
    let digit = key.starts_with(|c: char| c.is_ascii_digit());
    let control = (ctrl && tab) || (alt && digit && !ctrl);
    let command = ctrl && !tab;
    let option = alt && !(digit && !ctrl);
    let mut out = vec![];
    for (on, symbol) in [(control, "⌃"), (option, "⌥"), (shift, "⇧"), (command, "⌘")] {
        if on {
            out.push(symbol.to_string());
        }
    }
    out.push(
        match key {
            "Left" => "←",
            "Right" => "→",
            "Up" => "↑",
            "Down" => "↓",
            "Enter" => "Return",
            "Delete" | "Del" | "Backspace" => "⌫",
            other => other,
        }
        .to_string(),
    );
    out
}

/// Split `Ctrl+Shift+F` into its modifiers and the rest. `None` when
/// `text` does not start with a modifier and a plus sign.
pub fn split(text: &str) -> Option<([bool; 3], &str)> {
    let (mut mods, mut rest) = ([false; 3], text);
    loop {
        let next = ["Ctrl+", "Alt+", "Shift+"]
            .iter()
            .enumerate()
            .find_map(|(i, m)| rest.strip_prefix(m).map(|r| (i, r)));
        match next {
            Some((i, r)) if !r.is_empty() => {
                mods[i] = true;
                rest = r;
            }
            _ => break,
        }
    }
    mods.contains(&true).then_some((mods, rest))
}

/// The key at the start of `rest`, after a shortcut's modifiers.
fn key_of(rest: &str) -> &str {
    let word = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    match word {
        0 => &rest[..rest.chars().next().map_or(0, char::len_utf8)],
        // A range, such as the 1-9 in Ctrl+1-9.
        1 if rest.len() >= 3
            && rest.as_bytes()[1] == b'-'
            && rest.as_bytes()[2].is_ascii_digit() =>
        {
            &rest[..3]
        }
        n => &rest[..n],
    }
}

/// `text` as a Mac would say it.
pub fn mac(text: &str) -> String {
    let mut text = text.to_string();
    for (from, to) in PHRASES {
        if text.contains(from) {
            text = text.replace(from, to);
        }
    }
    if text == "Ctrl" {
        return "⌘".into();
    }
    if text == "Shift" {
        return "⇧".into();
    }
    if text == "Enter" {
        return "Return".into();
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut start = true;
    while at < text.len() {
        let rest = &text[at..];
        if start && let Some(([ctrl, alt, shift], tail)) = split(rest) {
            let key = key_of(tail);
            let click = key == "click";
            let made = keys(ctrl, alt, shift, key);
            out.push_str(&made[..made.len() - 1].concat());
            if click {
                out.push('-');
            }
            out.push_str(&made[made.len() - 1]);
            at += rest.len() - tail.len() + key.len();
            start = false;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        start = !c.is_alphanumeric();
        out.push(c);
        at += c.len_utf8();
    }
    out
}
