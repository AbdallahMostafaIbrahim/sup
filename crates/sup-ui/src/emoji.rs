//! The emoji picker: every emoji the Windows font draws, in category tabs
//! with a Recent tab first, and search by English names, GitHub shortcodes
//! and related words in English and Arabic. `assets/emoji/keywords.tsv`
//! lists the related words. Search also finds parts of words and typos.
//!
//! Skin tones: a default tone for every emoji that takes one, and a tone
//! per emoji chosen from the tone strip, as WhatsApp does. Recent keeps
//! the exact variant picked. The bundled Noto Color Emoji draws every
//! toned variant, so the artwork stays under the font's license.
//!
//! Rust filters and pages. Slint shows the page in a ListView of rows, so
//! only the rows on screen exist, and hovering or moving with the keyboard
//! changes one index instead of rebuilding the model.

use crate::{EmojiCell, EmojiPane, EmojiRow};
use slint::{Model, ModelRc, SharedString, VecModel};
use std::{collections::HashMap, sync::OnceLock};

/// Emoji per row. Matches `EmojiPicker.columns`.
pub const COLUMNS: usize = 8;

/// Shown after the user's own picks, so Recent is never empty.
const SEED: [&str; 24] = [
    "👍", "❤️", "😂", "😮", "😢", "🙏", "🎉", "🔥", "👏", "😍", "🤣", "😊", "🙂", "😅", "👌", "💯",
    "🥰", "😘", "🤔", "😎", "🙌", "✨", "💪", "✅",
];
/// How many picks Recent remembers. Four rows with the seed.
const KEEP: usize = 32;
/// The tones a strip offers: none, then light to dark.
pub const TONES: usize = 6;
/// The emoji that shows the default tone on the picker's tone button.
pub const TONE_HAND: &str = "✋";
/// Names of the tones, for screen readers and tooltips.
const TONE_NAMES: [&str; TONES] = [
    "No skin tone",
    "Light skin tone",
    "Medium-light skin tone",
    "Medium skin tone",
    "Medium-dark skin tone",
    "Dark skin tone",
];

/// Sup's bundled Noto Color Emoji draws Unicode 16.0 and later, flags
/// included; see src/fonts.rs. WhatsApp's apps draw 16.0 too.
const NEWEST: emojis::UnicodeVersion = emojis::UnicodeVersion::new(16, 0);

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

/// Related words: the emoji, English words and Arabic words, split by tabs.
const KEYWORDS: &str = include_str!("../../../assets/emoji/keywords.tsv");
/// Fewer matches than this bring in names that match some of the words,
/// then likely typos.
const FEW: usize = 8;

struct Entry {
    emoji: &'static str,
    tab: usize,
    /// Normalized words: the name, shortcodes and Sup's Arabic words.
    words: Vec<String>,
    /// Normalized words for what it stands for, such as "happy" for 🎉.
    related: Vec<String>,
}

/// How well one typed word fits an emoji. Lower is better.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    Name,
    Related,
    NameStart,
    RelatedStart,
    Part,
}

impl Entry {
    fn fit(&self, term: &str) -> Option<Fit> {
        if self.emoji == term {
            return Some(Fit::Name);
        }
        let mut best = None;
        for (list, whole, start) in [
            (&self.words, Fit::Name, Fit::NameStart),
            (&self.related, Fit::Related, Fit::RelatedStart),
        ] {
            for w in list {
                let fit = if w == term {
                    whole
                } else if w.starts_with(term) {
                    start
                } else if term.chars().count() > 2 && w.contains(term) {
                    Fit::Part
                } else {
                    continue;
                };
                best = Some(best.map_or(fit, |b: Fit| b.min(fit)));
            }
        }
        best
    }

    /// Whether a word is one typo away from `term`, or two for long words.
    /// A word still being typed counts by its first letters.
    fn near(&self, term: &[char]) -> bool {
        let allowed = match term.len() {
            0..=3 => return false,
            4..=6 => 1,
            _ => 2,
        };
        self.words.iter().chain(&self.related).any(|w| {
            let w: Vec<char> = w.chars().take(term.len() + allowed).collect();
            w.len() + allowed >= term.len()
                && (typos(term, &w) <= allowed
                    || typos(term, &w[..w.len().min(term.len())]) <= allowed)
        })
    }
}

/// Letters to add, drop, change or swap with a neighbor to turn `a` into `b`.
fn typos(a: &[char], b: &[char]) -> usize {
    let mut two = vec![0; b.len() + 1];
    let mut one: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            row[j] = (one[j] + 1).min(row[j - 1] + 1).min(one[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(two[j - 2] + 1);
            }
        }
        two = std::mem::replace(&mut one, row);
    }
    one[b.len()]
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
            .filter(|e| e.unicode_version() <= NEWEST)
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
                    related: vec![],
                }
            })
            .collect();
        let places: HashMap<&str, usize> =
            list.iter().enumerate().map(|(i, e)| (e.emoji, i)).collect();
        for line in KEYWORDS.lines().filter(|l| !l.starts_with('#')) {
            let mut parts = line.split('\t');
            let place = parts
                .next()
                .and_then(emojis::get)
                .and_then(|e| places.get(e.as_str()));
            let Some(&i) = place else { continue };
            let words = parts.flat_map(str::split_whitespace).map(normalize);
            list[i].related.extend(words);
        }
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

/// Emoji for `query`, best first. The emoji with that exact shortcode
/// leads, so "heart" gives ❤️. Then come the ones people use most, whole
/// words, words that start with the query, and parts of words. With few
/// of those, emoji that match some of the words follow, then likely typos.
pub fn search(query: &str) -> Vec<&'static str> {
    let query = normalize(query);
    // ":heart_eyes" is two words. "+1" and ":-)" stay whole.
    let named = query.chars().filter(|c| c.is_alphabetic()).count() > 1;
    let terms: Vec<&str> = query
        .split(|c: char| c.is_whitespace() || (named && matches!(c, '_' | '-')))
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() {
        return vec![];
    }
    let typed = terms.join("_");
    let exact = emojis::get_by_shortcode(&typed).map(|e| e.as_str());
    let common = |e: &Entry| {
        SEED.iter()
            .position(|s| emojis::get(s).is_some_and(|s| s.as_str() == e.emoji))
            .filter(|_| {
                let whole = |w: &String| terms.contains(&w.as_str());
                e.words.iter().any(whole) || e.related.iter().any(whole)
            })
            .unwrap_or(SEED.len())
    };
    // ":smi" means :smile: before anything that only mentions a smile.
    let starts = |e: &Entry| {
        emojis::get(e.emoji).is_some_and(|e| e.shortcodes().any(|c| c.starts_with(&typed)))
    };
    let mut full = vec![];
    let mut some = vec![];
    for (place, e) in catalog().iter().enumerate() {
        let fits: Vec<Fit> = terms.iter().filter_map(|t| e.fit(t)).collect();
        let Some(&worst) = fits.iter().max() else {
            // An exact shortcode counts even when no word matches.
            if Some(e.emoji) == exact {
                full.push(((false, 0, Fit::Name, false, false, place), e.emoji));
            }
            continue;
        };
        let first = e.words.first().is_some_and(|w| w.starts_with(terms[0]));
        let rank = (
            Some(e.emoji) != exact,
            common(e),
            worst,
            !starts(e),
            !first,
            place,
        );
        if fits.len() == terms.len() {
            full.push((rank, e.emoji));
        } else {
            some.push((terms.len() - fits.len(), rank, e.emoji));
        }
    }
    full.sort_unstable();
    let mut found: Vec<&'static str> = full.into_iter().map(|(_, e)| e).collect();
    if found.len() < FEW {
        some.sort_unstable();
        found.extend(some.into_iter().map(|(_, _, e)| e));
    }
    if found.len() < FEW {
        let terms: Vec<Vec<char>> = terms.iter().map(|t| t.chars().collect()).collect();
        for e in catalog() {
            if !found.contains(&e.emoji) && terms.iter().any(|t| e.near(t)) {
                found.push(e.emoji);
            }
        }
    }
    found
}

/// The shortcode of `emoji` that `query` found, or its main one.
pub fn code(emoji: &str, query: &str) -> Option<&'static str> {
    let query = normalize(query);
    let query = query.trim();
    let found = emojis::get(emoji)?;
    found
        .shortcodes()
        .find(|c| c.starts_with(query))
        .or_else(|| {
            found
                .shortcodes()
                .find(|c| c.split(['_', '-']).any(|w| w.starts_with(query)))
        })
        .or_else(|| found.shortcode())
}

/// Whether an emoji comes in skin tones.
pub fn has_tones(emoji: &str) -> bool {
    emojis::get(emoji).is_some_and(|e| e.skin_tones().is_some())
}

/// The emoji without a skin tone: 👍🏽 becomes 👍.
pub fn base(emoji: &str) -> String {
    emojis::get(emoji)
        .and_then(|e| e.skin_tones())
        .and_then(|mut v| v.next())
        .map_or_else(|| emoji.to_owned(), |e| e.as_str().to_owned())
}

/// The variant with tone `tone`: 0 for none, 1 light to 5 dark. Emoji of
/// several people take the same tone for everyone. Emoji without tones
/// come back as they are.
pub fn toned(emoji: &str, tone: u8) -> String {
    emojis::get(emoji)
        .and_then(|e| e.skin_tones())
        .and_then(|mut v| v.nth(usize::from(tone).min(TONES - 1)))
        .map_or_else(|| emoji.to_owned(), |e| e.as_str().to_owned())
}

/// A readable name for screen readers: "Thumbs up".
pub fn label(emoji: &str) -> String {
    let name = emojis::get(emoji).map_or(emoji, |e| e.name());
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_uppercase().chain(chars).collect::<String>()
    })
}

fn cell(emoji: &str, index: i32) -> EmojiCell {
    EmojiCell {
        emoji: emoji.into(),
        name: label(emoji).into(),
        index,
        tones: has_tones(emoji),
    }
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
                    .map(|(c, e)| cell(e, (r * COLUMNS + c) as i32))
                    .collect::<Vec<_>>(),
            )),
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

/// The picker's state that outlives one opening: recent picks, the
/// default tone and tones chosen per emoji.
#[derive(Default)]
pub struct Picker {
    recent: Vec<String>,
    /// 0 for none, 1 light to 5 dark.
    tone: u8,
    /// The variant chosen for an emoji from its tone strip, by base emoji.
    chosen: HashMap<String, String>,
}

impl Picker {
    pub fn tone(&self) -> u8 {
        self.tone
    }

    /// How an emoji shows in the grid, in suggestions and in the reaction
    /// strip: its chosen variant, or the default tone.
    pub fn display(&self, emoji: &str) -> String {
        if !has_tones(emoji) {
            return emoji.to_owned();
        }
        let base = base(emoji);
        self.chosen
            .get(&base)
            .cloned()
            .unwrap_or_else(|| toned(&base, self.tone))
    }

    /// Recent picks, newest first, then the seed in the default tone.
    pub fn recent(&self) -> Vec<String> {
        let mut list = self.recent.clone();
        for e in SEED {
            if list.len() >= KEEP {
                break;
            }
            let b = base(e);
            if !list.iter().any(|r| base(r) == b) {
                list.push(self.display(e));
            }
        }
        list
    }

    /// Remember a pick for the Recent tab. A variant other than the
    /// default tone becomes that emoji's choice.
    pub fn used(&mut self, emoji: &str) {
        let b = base(emoji);
        self.recent.retain(|e| base(e) != b);
        self.recent.insert(0, emoji.into());
        self.recent.truncate(KEEP);
        if has_tones(emoji) {
            if emoji == toned(&b, self.tone) {
                self.chosen.remove(&b);
            } else {
                self.chosen.insert(b, emoji.to_owned());
            }
        }
    }

    /// Change the default tone. Choices made per emoji give way to it, as
    /// in WhatsApp. Recent keeps what was picked.
    pub fn set_tone(&mut self, tone: u8) {
        self.tone = tone.min(TONES as u8 - 1);
        self.chosen.clear();
    }

    /// Recent picks as saved: emoji separated by spaces.
    pub fn saved(&self) -> String {
        self.recent.join(" ")
    }

    /// Choices per emoji as saved: `base=variant`, separated by spaces.
    pub fn saved_tones(&self) -> String {
        let mut list: Vec<String> = self
            .chosen
            .iter()
            .map(|(b, v)| format!("{b}={v}"))
            .collect();
        list.sort();
        list.join(" ")
    }

    pub fn load(&mut self, saved: &str) {
        self.recent = saved
            .split_whitespace()
            .take(KEEP)
            .map(String::from)
            .collect();
    }

    pub fn load_tone(&mut self, saved: &str) {
        self.tone = saved.trim().parse::<u8>().unwrap_or(0).min(TONES as u8 - 1);
    }

    pub fn load_tones(&mut self, saved: &str) {
        self.chosen = saved
            .split_whitespace()
            .filter_map(|pair| pair.split_once('='))
            .filter(|(b, v)| has_tones(b) && base(v) == *b && base(b) == *b)
            .map(|(b, v)| (b.to_owned(), v.to_owned()))
            .collect();
    }

    /// Open on the Recent tab with an empty search.
    pub fn open(&self, pane: &EmojiPane<'_>) {
        pane.set_query(SharedString::new());
        pane.set_tab(0);
        self.show(pane);
    }

    /// Show the search results, or the current tab when the search is empty.
    pub fn show(&self, pane: &EmojiPane<'_>) {
        let query = pane.get_query();
        let list: Vec<String> = if !query.trim().is_empty() {
            search(&query)
                .into_iter()
                .map(|e| self.display(e))
                .collect()
        } else {
            match pane.get_tab() {
                t @ 1..=9 => tab(t as usize)
                    .into_iter()
                    .map(|e| self.display(e))
                    .collect(),
                // The sticker tab draws its own grid.
                10 => vec![],
                _ => self.recent(),
            }
        };
        pane.set_count(list.len() as i32);
        pane.set_index(0);
        pane.set_tone_for(-2);
        pane.set_rows(rows(&list));
        self.show_tone(pane);
    }

    /// The default tone on the tone button.
    pub fn show_tone(&self, pane: &EmojiPane<'_>) {
        pane.set_tone(i32::from(self.tone));
        pane.set_tone_hand(toned(TONE_HAND, self.tone).into());
        pane.set_tone_name(TONE_NAMES[usize::from(self.tone)].into());
    }

    /// Open the tone strip for the cell at `index`, or for the default
    /// tone when `index` is -1. Returns false when that emoji has no tones.
    pub fn open_tones(&self, pane: &EmojiPane<'_>, index: i32) -> bool {
        let emoji = if index < 0 {
            TONE_HAND.to_owned()
        } else {
            let rows = pane.get_rows();
            let Some(cell) = rows
                .row_data(index as usize / COLUMNS)
                .and_then(|r| r.cells.row_data(index as usize % COLUMNS))
            else {
                return false;
            };
            cell.emoji.to_string()
        };
        if !has_tones(&emoji) {
            return false;
        }
        let b = base(&emoji);
        let current = if index < 0 {
            usize::from(self.tone)
        } else {
            (0..TONES)
                .position(|t| toned(&b, t as u8) == emoji)
                .unwrap_or(0)
        };
        let cells: Vec<EmojiCell> = (0..TONES)
            .map(|t| {
                let mut c = cell(&toned(&b, t as u8), t as i32);
                if index < 0 {
                    c.name = TONE_NAMES[t].into();
                }
                c
            })
            .collect();
        pane.set_tone_cells(ModelRc::new(VecModel::from(cells)));
        pane.set_tone_index(current as i32);
        pane.set_tone_for(index);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tones_apply_by_default_and_per_emoji() {
        assert!(has_tones("👍") && has_tones("👍🏽"));
        assert!(!has_tones("😀") && !has_tones("❤️"));
        assert_eq!(base("👍🏽"), "👍");
        assert_eq!(toned("👍", 3), "👍🏽");
        assert_eq!(toned("👍🏿", 0), "👍");
        assert_eq!(toned("😀", 4), "😀");
        // Several people share one tone.
        assert_eq!(toned("🤝", 5), "🤝🏿");
        let mut p = Picker::default();
        p.set_tone(2);
        assert_eq!(p.display("👍"), "👍🏼");
        assert_eq!(p.display("😀"), "😀");
        // A pick from the strip becomes that emoji's tone; others keep the
        // default. Recent holds the exact variant, once per emoji.
        p.used("👋🏿");
        assert_eq!(p.display("👋"), "👋🏿");
        assert_eq!(p.display("👏"), "👏🏼");
        p.used("👋");
        assert_eq!(p.display("👋"), "👋");
        assert_eq!(p.recent()[0], "👋");
        assert_eq!(p.recent().iter().filter(|e| base(e) == "👋").count(), 1);
        // The seed shows in the default tone.
        assert!(p.recent().contains(&"👍🏼".to_string()));
        // Saved and loaded.
        let mut q = Picker::default();
        q.load(&p.saved());
        q.load_tone("2");
        q.load_tones(&p.saved_tones());
        assert_eq!(q.display("👋"), "👋");
        assert_eq!(q.recent(), p.recent());
        q.load_tones("👋=👋🏻 junk 😀=😀🏽 👍=👋🏻");
        assert_eq!(q.display("👋"), "👋🏻");
        assert_eq!(q.display("👍"), "👍🏼", "a mismatched pair is dropped");
        // A new default clears choices made per emoji.
        q.set_tone(5);
        assert_eq!(q.display("👋"), "👋🏿");
        q.load_tone("9");
        assert_eq!(q.tone(), 5);
    }

    #[test]
    fn tabs_cover_the_catalog_without_newer_emoji() {
        let total: usize = (1..=9).map(|t| tab(t).len()).sum();
        assert_eq!(total, catalog().len());
        assert!(total > 1300, "the full set, {total}");
        assert!(tab(1).contains(&"😀"));
        assert!(tab(9).contains(&"🏁"));
        assert!(tab(9).contains(&"🇪🇬"), "the bundled font draws flags");
        assert!(tab(4).contains(&"☕"));
        // Unicode 15.1 added the phoenix.
        assert!(catalog().iter().any(|e| e.emoji == "🐦‍🔥"));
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
        assert_eq!(search("heart").first(), Some(&"❤️"));
        assert_eq!(search("قلب").first(), Some(&"❤️"));
        assert_eq!(search("fire").first(), Some(&"🔥"));
        assert_eq!(code("😄", "smi"), Some("smile"));
        for e in &search("smi")[..3] {
            let named = emojis::get(e).unwrap().shortcodes();
            assert!(named.into_iter().any(|c| c.starts_with("smi")), "{e}");
        }
        assert_eq!(code("😊", "blu"), Some("blush"));
        assert!(search("red heart").contains(&"❤️"));
        assert!(search("qxjvkwpq").is_empty());
        assert!(search("   ").is_empty());
        assert_eq!(normalize("مَرْحَباً"), "مرحبا");
    }

    #[test]
    fn search_finds_related_words_parts_and_typos() {
        let found = |query: &str, emoji: &str| {
            let list = search(query);
            assert!(list.contains(&emoji), "{query} finds {emoji}: {list:?}");
        };
        // What an emoji stands for, not only its name.
        for (query, emoji) in [
            ("happy", "😊"),
            ("happy", "🥳"),
            ("sad", "😢"),
            ("love", "🥰"),
            ("lol", "😂"),
            ("party", "🎉"),
            ("congrats", "🎉"),
            ("money", "💸"),
            ("مبروك", "🎉"),
            ("عشق", "❤️‍🔥"),
        ] {
            found(query, emoji);
        }
        // Part of a word, a shortcode with underscores and typos.
        found("mobile", "🚗");
        found("heart_eyes", "😍");
        assert_eq!(search("heart_eyes").first(), Some(&"😍"));
        found("hapyp", "🥳");
        found("birtday", "🎂");
        found("elefant", "🐘");
        // Words that no emoji has together still find each one.
        found("elephant pizza", "🐘");
        found("elephant pizza", "🍕");
        // Good matches keep typos out.
        assert!(!search("cat").contains(&"🎩"));
        assert_eq!(typos(&['a', 'b', 'c'], &['a', 'c', 'b']), 1);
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
