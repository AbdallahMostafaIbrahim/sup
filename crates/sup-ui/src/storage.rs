//! Settings → Storage and Diagnostics: the values they show and the
//! choices they keep. The engine measures; this module formats and
//! remembers the review screen's choices. See src/inbox/transfers.rs.

use std::{collections::BTreeSet, path::PathBuf};
use sup_core::file_size;
use sup_engine::storage::{Report, Rules};

const GB: u64 = 1024 * 1024 * 1024;
const MB: u64 = 1024 * 1024;

/// Cache limits the slider offers.
pub const BUDGETS: [u64; 9] = [
    GB,
    2 * GB,
    3 * GB,
    5 * GB,
    10 * GB,
    15 * GB,
    20 * GB,
    30 * GB,
    50 * GB,
];

/// "Only files larger than" steps in the review screen.
pub const MIN_SIZES: [u64; 6] = [0, MB, 5 * MB, 10 * MB, 50 * MB, 100 * MB];

/// Kinds in the review screen, in order, with their labels.
pub const KINDS: [(&str, &str); 6] = [
    ("photo", "Photos"),
    ("video", "Videos"),
    ("audio", "Voice notes and audio"),
    ("document", "Documents"),
    ("sticker", "Stickers"),
    ("other", "Other files"),
];

/// The UI state key for the save folder.
pub const SAVES_KEY: &str = "storage.saves";

/// The slider step closest to `budget`.
pub fn budget_step(budget: u64) -> usize {
    BUDGETS
        .iter()
        .enumerate()
        .min_by_key(|(_, b)| b.abs_diff(budget))
        .map_or(3, |(i, _)| i)
}

/// "5 GB" for a budget.
pub fn budget_label(budget: u64) -> String {
    if budget.is_multiple_of(GB) {
        format!("{} GB", budget / GB)
    } else {
        file_size(budget)
    }
}

pub fn min_label(step: usize) -> String {
    match MIN_SIZES.get(step).copied().unwrap_or(0) {
        0 => "Any size".into(),
        b => file_size(b),
    }
}

/// Space on a drive. Tenths of a gigabyte say nothing above 100 GB.
pub fn disk_size(bytes: u64) -> String {
    if bytes >= 100 * GB {
        format!("{} GB", bytes / GB)
    } else {
        file_size(bytes)
    }
}

/// "1 file" or "12 files".
pub fn files(n: u64) -> String {
    format!("{n} {}", if n == 1 { "file" } else { "files" })
}

/// The default save folder: `Downloads\Sup` in the user's profile.
pub fn default_saves() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Downloads")
        .join("Sup")
}

/// What the storage screens remember between reports.
#[derive(Debug)]
pub struct Model {
    pub report: Option<Report>,
    pub rules: Rules,
    /// The chat under review.
    pub review: Option<String>,
    /// Kinds left unticked in the review screen.
    pub skipped: BTreeSet<String>,
    pub min_step: usize,
    pub saves: PathBuf,
    /// A cache move: fraction done and the note under it.
    pub moving: Option<(f32, String)>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            report: None,
            rules: Rules::default(),
            review: None,
            skipped: BTreeSet::new(),
            min_step: 0,
            saves: default_saves(),
            moving: None,
        }
    }
}

impl Model {
    /// Saved values: rules, exclusions, the budget and the save folder.
    pub fn load(&mut self, states: &[(String, String)]) {
        self.rules = Rules::load(states);
        if let Some((_, dir)) = states.iter().find(|(k, _)| k == SAVES_KEY)
            && !dir.is_empty()
        {
            self.saves = PathBuf::from(dir);
        }
    }

    /// The kinds the review screen deletes, and the files and bytes that
    /// match, from the last report. With a size limit these are upper
    /// bounds: the report has totals per kind, not per file.
    pub fn plan(&self) -> (Vec<String>, u64, u64) {
        let kinds: Vec<String> = KINDS
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| !self.skipped.contains(k))
            .collect();
        let Some(usage) = self.review_usage() else {
            return (kinds, 0, 0);
        };
        let (mut n, mut bytes) = (0, 0);
        for k in &usage.usage.kinds {
            let name = if k.kind.is_empty() { "other" } else { &k.kind };
            if kinds.iter().any(|x| x == name) {
                n += k.files;
                bytes += k.bytes;
            }
        }
        (kinds, n, bytes)
    }

    pub fn review_usage(&self) -> Option<&sup_engine::storage::ChatReport> {
        let chat = self.review.as_ref()?;
        self.report.as_ref()?.chats.iter().find(|c| &c.chat == chat)
    }
}

/// The position of the quote that ends a string, skipping escaped ones as
/// debug output writes them: `\"` and `\\`.
fn closing_quote(chars: &[char]) -> Option<usize> {
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '"' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Keep message content, names, phone numbers and addresses out of a log
/// line. Text in double quotes, where Rust's debug output puts every
/// string, becomes "…". Runs of six or more digits become "#", and the
/// user part of a WhatsApp address is dropped. Lines are cut at 400
/// characters.
pub fn scrub(line: &str) -> String {
    let mut out = String::with_capacity(line.len().min(400));
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"'
            && let Some(end) = closing_quote(&chars[i + 1..])
        {
            out.push_str("\"…\"");
            i += end + 2;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i - start >= 6 {
                out.push('#');
            } else {
                out.extend(&chars[start..i]);
            }
            continue;
        }
        if c == '@' {
            // Drop the user part already written: back to the last space,
            // quote or bracket.
            let cut = out
                .rfind(|c: char| c.is_whitespace() || "\"'([{<=:,".contains(c))
                .map_or(0, |p| p + 1);
            out.truncate(cut);
            out.push('…');
        }
        out.push(c);
        i += 1;
    }
    if out.chars().count() > 400 {
        out = out.chars().take(400).collect::<String>() + "…";
    }
    out
}

/// Working set and private bytes of this process.
#[cfg(windows)]
pub fn memory() -> (u64, u64) {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    // SAFETY: zero is a valid bit pattern for this plain struct.
    let mut c: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    c.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the struct is sized and owned by this frame.
    unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            c.cb,
        )
    };
    (c.WorkingSetSize as u64, c.PrivateUsage as u64)
}

/// Resident bytes and the footprint Activity Monitor shows as Memory.
#[cfg(target_os = "macos")]
pub fn memory() -> (u64, u64) {
    let u = crate::mac::usage();
    (u.ri_resident_size, u.ri_phys_footprint)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn memory() -> (u64, u64) {
    (0, 0)
}

/// Hand this process's resident pages back to Windows, as after closing
/// to the tray. Pages fault back in when used again. Committed memory
/// stays the same.
#[cfg(windows)]
pub fn trim_memory() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    // SAFETY: usize::MAX for both sizes asks Windows to trim the working
    // set of the current process; the pseudo handle needs no closing.
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

/// Hand the allocator's free pages back to macOS.
#[cfg(target_os = "macos")]
pub fn trim_memory() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone means every zone, and zero means all it can.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn trim_memory() {}

#[cfg(test)]
mod tests {
    use super::*;
    use sup_engine::storage::ChatReport;
    use sup_store::media::{ChatUsage, KindUsage};

    #[test]
    fn budget_steps_snap_and_label() {
        assert_eq!(budget_step(sup_store::media::DEFAULT_BUDGET), 3);
        assert_eq!(budget_step(0), 0);
        assert_eq!(budget_step(u64::MAX), BUDGETS.len() - 1);
        assert_eq!(budget_label(5 * GB), "5 GB");
        assert_eq!(min_label(0), "Any size");
        assert_eq!(files(1), "1 file");
    }

    #[test]
    fn the_review_plan_counts_ticked_kinds() {
        let mut m = Model {
            review: Some("g".into()),
            ..Default::default()
        };
        m.report = Some(Report {
            chats: vec![ChatReport {
                chat: "g".into(),
                name: "Group".into(),
                usage: ChatUsage {
                    chat: "g".into(),
                    files: 5,
                    bytes: 1500,
                    kinds: vec![
                        KindUsage {
                            kind: "video".into(),
                            files: 2,
                            bytes: 1000,
                        },
                        KindUsage {
                            kind: "photo".into(),
                            files: 2,
                            bytes: 400,
                        },
                        KindUsage {
                            kind: "".into(),
                            files: 1,
                            bytes: 100,
                        },
                    ],
                },
            }],
            ..Default::default()
        });
        assert_eq!(m.plan().1, 5);
        m.skipped.insert("video".into());
        m.skipped.insert("other".into());
        let (kinds, n, bytes) = m.plan();
        assert!(!kinds.contains(&"video".to_string()));
        assert_eq!((n, bytes), (2, 400));
    }

    #[test]
    fn saved_states_set_the_save_folder() {
        let mut m = Model::default();
        m.load(&[
            (SAVES_KEY.into(), r"D:\Sup files".into()),
            ("storage.auto.videos".into(), "wifi".into()),
        ]);
        assert_eq!(m.saves, PathBuf::from(r"D:\Sup files"));
        assert_eq!(m.rules.videos, sup_engine::storage::Auto::WifiOnly);
    }

    #[test]
    fn log_lines_lose_quoted_text_even_with_escapes() {
        let line = r#"Message { text: "say \"SECRET\" ok", sender_name: "Zed \\ Planted" } done"#;
        let s = scrub(line);
        assert_eq!(s, r#"Message { text: "…", sender_name: "…" } done"#);
        // An unmatched quote keeps the rest, scrubbed for numbers.
        assert_eq!(scrub(r#"odd " 15550100142"#), r#"odd " #"#);
    }

    #[test]
    fn log_lines_lose_numbers_and_addresses() {
        let line = r#"send to 15550100142@s.whatsapp.net id=3EB0A1 retry 3 of 5, lid "100200300400500@lid""#;
        let s = scrub(line);
        assert!(!s.contains("15550100142"), "{s}");
        assert!(!s.contains("100200300400500"), "{s}");
        assert!(s.contains("…@s.whatsapp.net"), "{s}");
        assert!(s.contains("retry 3 of 5"), "{s}");
        assert!(s.contains("id=3EB0A1"));
        let long = "x".repeat(1000);
        assert_eq!(scrub(&long).chars().count(), 401);
    }
}
