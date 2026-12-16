//! The emoji picker: every emoji the Windows font draws, in category tabs
//! with a Recent tab first, and search by English names, GitHub shortcodes
//! and common Arabic words.
//!
//! Rust filters and pages. Slint shows the page in a ListView of rows, so
//! only the rows on screen exist, and hovering or moving with the keyboard
//! changes one index instead of rebuilding the model.

use crate::{App, EmojiCell, EmojiPane, EmojiRow};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::sync::OnceLock;

/// Emoji per row. Matches `EmojiPicker.columns`.
pub const COLUMNS: usize = 8;

/// Shown after the user's own picks, so Recent is never empty.
const SEED: [&str; 24] = [
    "👍", "❤️", "😂", "😮", "😢", "🙏", "🎉", "🔥", "👏", "😍", "🤣", "😊", "🙂", "😅", "👌", "💯",
    "🥰", "😘", "🤔", "😎", "🙌", "✨", "💪", "✅",
];
/// How many picks Recent remembers. Four rows with the seed.
const KEEP: usize = 32;

/// Windows 11's Segoe UI Emoji draws Unicode 15.0. Newer emoji show as boxes.
const NEWEST: emojis::UnicodeVersion = emojis::UnicodeVersion::new(15, 0);

/// Segoe UI Emoji has no country or region flags. It draws their regional
/// indicator and tag letters as plain text, so the picker leaves them out.
fn windows_draws(emoji: &str) -> bool {
    !emoji
        .chars()
        .any(|c| matches!(c, '\u{1F1E6}'..='\u{1F1FF}' | '\u{E0020}'..='\u{E007F}'))
}

/// Common Arabic words for search. Stored as typed and normalized at load.
const ARABIC: &[(&str, &str)] = &[
    ("😀", "ابتسامة ضحكة سعيد"),
    ("😂", "ضحك ضحكة دموع هههه"),
    ("🤣", "ضحك هههه"),
    ("😊", "ابتسامة سعيد خجل"),
    ("🙂", "ابتسامة"),
    ("😍", "حب عيون قلوب"),
    ("🥰", "حب قلوب"),
    ("😘", "بوسة قبلة"),
    ("😉", "غمزة"),
    ("😎", "نظارة رائع"),
    ("🤔", "تفكير"),
    ("😐", "محايد"),
    ("😴", "نوم نعسان"),
    ("😮", "مفاجأة دهشة"),
    ("😢", "حزين بكاء دموع"),
    ("😭", "بكاء حزين"),
    ("😡", "غضب زعلان"),
    ("😱", "خوف صدمة"),
    ("🥺", "رجاء"),
    ("🙄", "ملل"),
    ("😅", "عرق إحراج"),
    ("🤩", "انبهار"),
    ("🥳", "احتفال حفلة"),
    ("😇", "ملاك"),
    ("👍", "تمام موافق لايك إعجاب"),
    ("👎", "رفض"),
    ("👏", "تصفيق برافو"),
    ("🙌", "احتفال"),
    ("🙏", "شكرا دعاء رجاء الحمدلله"),
    ("🤲", "دعاء"),
    ("💪", "قوة"),
    ("👌", "تمام ممتاز"),
    ("✌️", "سلام نصر"),
    ("👋", "مرحبا أهلا سلام وداع"),
    ("🤝", "مصافحة اتفاق"),
    ("❤️", "قلب حب"),
    ("🤍", "قلب أبيض"),
    ("💚", "قلب أخضر"),
    ("💔", "قلب مكسور"),
    ("🔥", "نار"),
    ("✨", "لمعان"),
    ("⭐", "نجمة"),
    ("🌙", "قمر هلال رمضان"),
    ("☀️", "شمس"),
    ("🌧️", "مطر"),
    ("🌹", "وردة ورد"),
    ("🌸", "زهرة ورد"),
    ("💐", "ورد باقة"),
    ("🐱", "قطة"),
    ("🐶", "كلب"),
    ("🐪", "جمل"),
    ("🌴", "نخلة"),
    ("☕", "قهوة"),
    ("🍵", "شاي"),
    ("🍕", "بيتزا"),
    ("🍔", "برجر"),
    ("🍰", "كيك حلى"),
    ("🎂", "عيد ميلاد كيك"),
    ("🍉", "بطيخ"),
    ("🍎", "تفاح"),
    ("🎉", "احتفال مبروك"),
    ("🎁", "هدية"),
    ("🎈", "بالون"),
    ("⚽", "كرة قدم"),
    ("🏆", "كأس فوز"),
    ("🚗", "سيارة"),
    ("✈️", "طائرة سفر"),
    ("🏠", "بيت منزل"),
    ("🕌", "مسجد"),
    ("🕋", "كعبة"),
    ("📷", "كاميرا صورة"),
    ("📱", "جوال هاتف موبايل"),
    ("💻", "كمبيوتر لابتوب"),
    ("📚", "كتب"),
    ("💰", "فلوس مال"),
    ("⏰", "منبه وقت"),
    ("✅", "صح تم"),
    ("❌", "خطأ لا"),
    ("❓", "سؤال"),
    ("💯", "مية ممتاز"),
    ("🏁", "علم"),
    ("🚩", "علم"),
];

struct Entry {
    emoji: &'static str,
    tab: usize,
    /// Normalized words: the name, shortcodes and Arabic words.
    words: Vec<String>,
}

fn tab_of(group: emojis::Group) -> usize {
    use emojis::Group::*;
    match group {
        SmileysAndEmotion => 1,
        PeopleAndBody => 2,
        AnimalsAndNature => 3,
        FoodAndDrink => 4,
        Activities => 5,
        TravelAndPlaces => 6,
        Objects => 7,
        Symbols => 8,
        _ => 9,
    }
}

/// Lowercase, without Arabic diacritics or tatweel, with the common letter
/// variants folded, so "أهلا" finds "اهلا".
pub fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{0640}'))
        .map(|c| match c {
            'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
            'ة' => 'ه',
            'ى' | 'ئ' => 'ي',
            'ؤ' => 'و',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn catalog() -> &'static [Entry] {
    static CATALOG: OnceLock<Vec<Entry>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut list: Vec<Entry> = emojis::iter()
            .filter(|e| e.unicode_version() <= NEWEST && windows_draws(e.as_str()))
            .map(|e| {
                let mut words: Vec<String> = normalize(e.name())
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(String::from)
                    .collect();
                for code in e.shortcodes() {
                    words.extend(code.split(['_', '-']).map(normalize));
                }
                Entry {
                    emoji: e.as_str(),
                    tab: tab_of(e.group()),
                    words,
                }
            })
            .collect();
        for (emoji, arabic) in ARABIC {
            let Some(canonical) = emojis::get(emoji).map(|e| e.as_str()) else {
                continue;
            };
            if let Some(entry) = list.iter_mut().find(|e| e.emoji == canonical) {
                entry.words.extend(arabic.split_whitespace().map(normalize));
            }
        }
        list
    })
}

/// The emoji on tab `tab` (1 to 9).
pub fn tab(tab: usize) -> Vec<&'static str> {
    catalog()
        .iter()
        .filter(|e| e.tab == tab)
        .map(|e| e.emoji)
        .collect()
}

/// Emoji whose words start with every word of `query`. Names that start
/// with the first word come first.
pub fn search(query: &str) -> Vec<&'static str> {
    let query = normalize(query);
    let terms: Vec<&str> = query.split_whitespace().collect();
    if terms.is_empty() {
        return vec![];
    }
    let matches = |e: &&Entry| {
        terms
            .iter()
            .all(|t| e.words.iter().any(|w| w.starts_with(t)) || e.emoji == *t)
    };
    let (mut first, rest): (Vec<_>, Vec<_>) = catalog()
        .iter()
        .filter(matches)
        .partition(|e| e.words.first().is_some_and(|w| w.starts_with(terms[0])));
    first.extend(rest);
    first.into_iter().map(|e| e.emoji).collect()
}

/// A readable name for screen readers: "Thumbs up".
fn label(emoji: &str) -> String {
    let name = emojis::get(emoji).map_or(emoji, |e| e.name());
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_uppercase().chain(chars).collect::<String>()
    })
}

fn rows(list: &[String]) -> ModelRc<EmojiRow> {
    let rows: Vec<EmojiRow> = list
        .chunks(COLUMNS)
        .enumerate()
        .map(|(r, chunk)| EmojiRow {
            cells: ModelRc::new(VecModel::from(
                chunk
                    .iter()
                    .enumerate()
                    .map(|(c, e)| EmojiCell {
                        emoji: e.as_str().into(),
                        name: label(e).into(),
                        index: (r * COLUMNS + c) as i32,
                    })
                    .collect::<Vec<_>>(),
            )),
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

/// The picker's state that outlives one opening: recent picks.
#[derive(Default)]
pub struct Picker {
    recent: Vec<String>,
}

impl Picker {
    /// Recent picks, newest first, then the seed.
    pub fn recent(&self) -> Vec<String> {
        let mut list = self.recent.clone();
        for e in SEED {
            if list.len() >= KEEP {
                break;
            }
            if !list.iter().any(|r| r == e) {
                list.push(e.into());
            }
        }
        list
    }

    /// Remember a pick for the Recent tab.
    pub fn used(&mut self, emoji: &str) {
        self.recent.retain(|e| e != emoji);
        self.recent.insert(0, emoji.into());
        self.recent.truncate(KEEP);
    }

    /// Recent picks as saved: emoji separated by spaces.
    pub fn saved(&self) -> String {
        self.recent.join(" ")
    }

    pub fn load(&mut self, saved: &str) {
        self.recent = saved
            .split_whitespace()
            .take(KEEP)
            .map(String::from)
            .collect();
    }

    /// Open on the Recent tab with an empty search.
    pub fn open(&self, app: &App) {
        let pane = app.global::<EmojiPane>();
        pane.set_query(SharedString::new());
        pane.set_tab(0);
        self.show(app);
    }

    /// Show the search results, or the current tab when the search is empty.
    pub fn show(&self, app: &App) {
        let pane = app.global::<EmojiPane>();
        let query = pane.get_query();
        let list: Vec<String> = if !query.trim().is_empty() {
            search(&query).into_iter().map(String::from).collect()
        } else {
            match pane.get_tab() {
                t @ 1..=9 => tab(t as usize).into_iter().map(String::from).collect(),
                _ => self.recent(),
            }
        };
        pane.set_count(list.len() as i32);
        pane.set_index(0);
        pane.set_rows(rows(&list));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_cover_the_catalog_without_newer_emoji() {
        let total: usize = (1..=9).map(|t| tab(t).len()).sum();
        assert_eq!(total, catalog().len());
        assert!(total > 1300, "the full set, {total}");
        assert!(tab(1).contains(&"😀"));
        assert!(tab(9).contains(&"🏁"));
        assert!(
            !tab(9).contains(&"🇪🇬"),
            "Windows draws country flags as letters"
        );
        assert!(tab(4).contains(&"☕"));
        // Unicode 15.1 added the phoenix. Windows may not draw it.
        assert!(!catalog().iter().any(|e| e.emoji == "🐦‍🔥"));
    }

    #[test]
    fn search_finds_names_shortcodes_and_arabic() {
        assert_eq!(search("thumbs up").first(), Some(&"👍"));
        assert!(search("+1").contains(&"👍"), "GitHub shortcode");
        assert!(search("joy").contains(&"😂"));
        assert!(search("قهوة").contains(&"☕"));
        assert!(search("اهلا").contains(&"👋"), "hamza folds to alef");
        assert!(search("أهلا").contains(&"👋"));
        assert!(search("heart").len() > 10);
        assert!(search("red heart").contains(&"❤️"));
        assert!(search("zzzz-nothing").is_empty());
        assert!(search("   ").is_empty());
        assert_eq!(normalize("مَرْحَباً"), "مرحبا");
    }

    #[test]
    fn recent_keeps_new_picks_first_and_is_never_empty() {
        let mut p = Picker::default();
        assert_eq!(p.recent().len(), SEED.len());
        p.used("🦊");
        p.used("👍");
        p.used("🦊");
        let recent = p.recent();
        assert_eq!(recent[..2], ["🦊".to_string(), "👍".to_string()]);
        assert_eq!(recent.iter().filter(|e| *e == "👍").count(), 1);
        let mut q = Picker::default();
        q.load(&p.saved());
        assert_eq!(q.recent(), recent);
    }
}
