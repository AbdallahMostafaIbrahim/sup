//! Editing rules Slint does not cover.

use unicode_segmentation::UnicodeSegmentation;

/// Slint's Backspace removes one code point. That keeps Arabic diacritics
/// editable one mark at a time but splits emoji built from several code
/// points, such as families, flags and skin tones. When the cluster before
/// `cursor` is such an emoji, return the byte offset where it starts so the
/// whole cluster can be selected and deleted.
pub fn emoji_cluster_start(text: &str, cursor: usize) -> Option<usize> {
    let before = text.get(..cursor)?;
    let (start, cluster) = before.grapheme_indices(true).next_back()?;
    let emoji = |c: char| matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x200D | 0xFE0F | 0x20E3 | 0xE0020..=0xE007F);
    (cluster.chars().count() > 1 && cluster.chars().any(emoji)).then_some(start)
}

/// How many emoji `text` holds when it is one to three emoji and nothing
/// else, else 0. Such a message shows large and without a bubble.
pub fn emoji_only(text: &str) -> i32 {
    let mut count = 0;
    for cluster in text.trim().graphemes(true) {
        if count == 3 || emojis::get(cluster).is_none() {
            return 0;
        }
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_few_emoji_show_large() {
        for (text, count) in [
            ("❤️", 1),
            ("👩‍👩‍👧", 1),
            (" 😂😂 ", 2),
            ("🇪🇬👍🏽🎉", 3),
            ("😂😂😂😂", 0),
            ("ok 👍", 0),
            ("1", 0),
            ("مرحبا", 0),
            ("", 0),
        ] {
            assert_eq!(emoji_only(text), count, "{text}");
        }
    }

    #[test]
    fn emoji_clusters_delete_whole_but_arabic_marks_do_not() {
        for (text, kept) in [
            ("أهلا👩‍👩‍👧", "أهلا"),
            ("hi 🇪🇬", "hi "),
            ("👍🏽", ""),
            ("1️⃣", ""),
            ("❤️", ""),
        ] {
            let start = emoji_cluster_start(text, text.len()).expect(text);
            assert_eq!(&text[..start], kept);
        }
        assert_eq!(emoji_cluster_start("مُحَمَّد", "مُحَمَّد".len()), None);
        assert_eq!(emoji_cluster_start("Cairo 👍", "Cairo 👍".len()), None);
        assert_eq!(emoji_cluster_start("", 0), None);
    }
}
