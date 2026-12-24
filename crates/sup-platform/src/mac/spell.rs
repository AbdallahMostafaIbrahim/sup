//! Spell checking through NSSpellChecker, which knows the languages the
//! user picked under Keyboard in System Settings. It belongs to the main
//! thread, where Sup's composer asks. This file is `spell` on macOS.

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::NSSpellChecker;
use objc2_foundation::{NSNotFound, NSRange, NSString};
use std::{cell::RefCell, sync::mpsc, time::Duration};

/// Calls from other threads wait this long for the main thread.
const WAIT: Duration = Duration::from_millis(250);

thread_local! {
    /// The languages to check English and Arabic with, once known.
    static LANGUAGES: RefCell<Option<[Option<String>; 2]>> = const { RefCell::new(None) };
}

/// Run `f` on the main thread, or give up with `None`.
fn main<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    if MainThreadMarker::new().is_some() {
        return Some(f());
    }
    let (tx, rx) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(WAIT).ok()
}

/// The best of `all` for `prefix`: the plain language, then any region.
fn pick(all: &[String], prefix: &str) -> Option<String> {
    let region = |l: &&String| l.starts_with(&format!("{prefix}_"));
    all.iter()
        .find(|l| *l == prefix)
        .or_else(|| all.iter().find(region))
        .cloned()
}

fn language(checker: &NSSpellChecker, arabic: bool) -> Option<String> {
    LANGUAGES.with(|l| {
        l.borrow_mut().get_or_insert_with(|| {
            let all: Vec<String> = checker
                .availableLanguages()
                .iter()
                .map(|s| s.to_string())
                .collect();
            [pick(&all, "en"), pick(&all, "ar")]
        })[arabic as usize]
            .clone()
    })
}

pub fn check(words: Vec<(String, bool)>) -> Vec<bool> {
    let n = words.len();
    main(move || {
        let checker = NSSpellChecker::sharedSpellChecker();
        words
            .iter()
            .map(|(word, arabic)| {
                let Some(language) = language(&checker, *arabic) else {
                    return false;
                };
                // SAFETY: the word count is optional and may be null.
                let range = unsafe {
                    checker
                        .checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(
                            &NSString::from_str(word),
                            0,
                            Some(&NSString::from_str(&language)),
                            false,
                            0,
                            std::ptr::null_mut(),
                        )
                };
                range.length > 0 && range.location != NSNotFound as usize
            })
            .collect()
    })
    .unwrap_or_else(|| vec![false; n])
}

pub fn suggest(word: &str, arabic: bool) -> Vec<String> {
    let word = word.to_owned();
    main(move || {
        let checker = NSSpellChecker::sharedSpellChecker();
        let language = language(&checker, arabic)?;
        let word = NSString::from_str(&word);
        let list = checker.guessesForWordRange_inString_language_inSpellDocumentWithTag(
            NSRange::new(0, word.length()),
            &word,
            Some(&NSString::from_str(&language)),
            0,
        )?;
        Some(list.iter().take(5).map(|s| s.to_string()).collect())
    })
    .flatten()
    .unwrap_or_default()
}

pub fn add(word: &str, _arabic: bool) {
    let word = word.to_owned();
    main(move || NSSpellChecker::sharedSpellChecker().learnWord(&NSString::from_str(&word)));
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_languages_win_over_regions() {
        let all = ["en_AU", "ar", "en", "ar_SA", "eng"].map(String::from);
        assert_eq!(super::pick(&all, "en").as_deref(), Some("en"));
        assert_eq!(super::pick(&all[..1], "en").as_deref(), Some("en_AU"));
        assert_eq!(super::pick(&all[4..], "en"), None);
    }
}
