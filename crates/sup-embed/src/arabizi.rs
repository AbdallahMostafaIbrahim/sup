//! Arabizi, or Franco-Arabic: Arabic typed with Latin letters and digits,
//! as in "3ayez a2ablak bokra". The model knows Arabic script much better,
//! so a query that looks like Arabizi is also searched in Arabic letters.
//!
//! The rules follow Egyptian habits. They are a rough guess: Arabizi drops
//! short vowels and maps several letters to one. Only queries go through
//! this. Messages are indexed as written.

/// Words that are Arabizi and nothing else.
const SURE: &[&str] = &[
    "3ala", "ayez", "beta3", "bokra", "bukra", "dah", "eih", "emta", "enta", "enti", "esmak",
    "ezay", "ezayak", "fel", "fein", "feen", "geh", "heya", "howa", "imta", "kanet", "keda",
    "kolo", "leih", "lessa", "mafeesh", "mafish", "mesh", "msh", "wala", "wel", "yalla", "yom",
];
/// Short words other languages use too. Two of them are enough.
const MAYBE: &[&str] = &[
    "ana", "bel", "da", "di", "eh", "el", "fe", "fi", "kan", "kol", "leh", "lel", "men", "min",
    "mn", "w", "wa", "ya",
];
/// What follows a digit in ordinary Latin text, such as `5pm` or `3d`.
const UNITS: &[&str] = &[
    "am", "b", "bb", "bn", "cm", "d", "ft", "g", "gb", "h", "hr", "hrs", "k", "kb", "kg", "km",
    "l", "m", "mb", "mg", "min", "mins", "ml", "mm", "mp", "nd", "p", "pm", "pp", "rd", "s", "st",
    "tb", "th", "x", "ho", "co", "bb",
];

/// The query in Arabic letters, or nothing when it does not look like
/// Arabizi.
pub fn to_arabic(text: &str) -> Option<String> {
    let text = text.to_lowercase();
    if text.chars().any(|c| ('\u{600}'..='\u{6ff}').contains(&c)) {
        return None;
    }
    let words: Vec<&str> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect();
    let sure = words
        .iter()
        .any(|w| SURE.contains(w) || has_digit_letter(w));
    let maybe = words.iter().filter(|w| MAYBE.contains(w)).count();
    if !sure && maybe < 2 {
        return None;
    }
    let mut out = String::new();
    for w in words {
        out.push_str(&word(w));
        // The article joins the word after it.
        if !["el", "al", "fel", "bel", "wel", "lel"].contains(&w) {
            out.push(' ');
        }
    }
    Some(out.trim().to_string())
}

/// A digit that stands for a letter: `3ayez`, `sa7`, `ma3lesh`.
fn has_digit_letter(w: &str) -> bool {
    let letters: String = w.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    letters.len() >= 2
        && !UNITS.contains(&letters.as_str())
        && w.bytes().any(|b| b"23578".contains(&b))
        && w.bytes().filter(u8::is_ascii_digit).count() <= 2
}

fn word(w: &str) -> String {
    let whole = match w {
        "el" | "al" => "ال",
        "fel" => "في ال",
        "bel" => "بال",
        "wel" => "وال",
        "lel" => "لل",
        "w" | "wa" => "و",
        "fi" | "fe" => "في",
        "mn" | "men" | "min" => "من",
        "mesh" | "msh" => "مش",
        "ana" => "انا",
        "da" | "dah" => "ده",
        "di" => "دي",
        "ya" => "يا",
        "eh" | "eih" => "ايه",
        "leh" | "leih" => "ليه",
        "fein" | "feen" => "فين",
        "bokra" | "bukra" => "بكرة",
        _ => "",
    };
    if !whole.is_empty() {
        return whole.into();
    }
    if w.bytes().all(|b| b.is_ascii_digit()) {
        return w.into();
    }
    // The article written onto its word: "elfarah", "el3arabeya".
    if let Some(rest) = w.strip_prefix("el").filter(|r| r.len() >= 4) {
        return format!("ال{}", word(rest));
    }
    let c: Vec<char> = w.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let two: String = c[i..(i + 2).min(c.len())].iter().collect();
        let first = i == 0;
        let last = i + 1 == c.len();
        // `ay` before a vowel is two sounds, as in `3ayez`.
        let vowel_next = c.get(i + 2).is_some_and(|c| "aeiou".contains(*c));
        let double = match two.as_str() {
            "ai" | "ay" | "ei" if vowel_next => "",
            "sh" | "ch" => "ش",
            "kh" => "خ",
            "gh" => "غ",
            "th" => "ث",
            "dh" => "ذ",
            "ou" | "oo" => "و",
            "ee" | "ei" | "ai" | "ay" => "ي",
            "aa" => "ا",
            _ => "",
        };
        if !double.is_empty() {
            if first && double == "ي" {
                out.push('ا');
            }
            out.push_str(double);
            i += 2;
            continue;
        }
        // A doubled letter is written once.
        if c.get(i + 1) == Some(&c[i]) && c[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        // A long `a`: near the end, in a short word, or in the first part of
        // words shaped like `fahem` and `3ayez`.
        let long_a = i + 2 == c.len()
            || (out.chars().count() == 1 && (c.len() <= 4 || c.get(i + 2) == Some(&'e')));
        out.push_str(match c[i] {
            '2' => "ء",
            '3' => "ع",
            '5' => "خ",
            '6' => "ط",
            '7' => "ح",
            '8' => "غ",
            '9' => "ص",
            'a' if first => "ا",
            'a' if last => "ة",
            'a' if long_a => "ا",
            'e' | 'i' | 'o' | 'u' if first => "ا",
            'e' if last => "ه",
            'i' | 'y' => "ي",
            'o' | 'u' | 'w' => "و",
            'b' | 'p' => "ب",
            't' => "ت",
            'g' | 'j' => "ج",
            'd' => "د",
            'r' => "ر",
            'z' => "ز",
            's' => "س",
            'f' | 'v' => "ف",
            'q' => "ق",
            'k' | 'c' => "ك",
            'l' => "ل",
            'm' => "م",
            'n' => "ن",
            'h' => "ه",
            'x' => "كس",
            _ => "",
        });
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabizi_becomes_arabic() {
        assert_eq!(to_arabic("mesh fahem").as_deref(), Some("مش فاهم"));
        assert_eq!(to_arabic("fein el sharika").as_deref(), Some("فين الشريكة"));
        assert_eq!(
            to_arabic("ana 3ayez akol").as_deref(),
            Some("انا عايز اكول")
        );
        assert_eq!(to_arabic("Bokra el sob7").as_deref(), Some("بكرة السوبح"));
    }

    #[test]
    fn other_text_is_left_alone() {
        for text in [
            "that restaurant she recommended",
            "meet at 5pm",
            "the 3rd floor",
            "mp3 player",
            "covid 19 test",
            "el dorado",
            "ask Ana about it",
            "what did she say about the trip",
            "موعد الدكتور",
            "",
        ] {
            assert_eq!(to_arabic(text), None, "{text}");
        }
    }
}
