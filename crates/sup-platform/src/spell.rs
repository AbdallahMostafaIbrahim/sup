//! Spell checking through Windows (`ISpellChecker`), for English and,
//! when its language pack is installed, Arabic. One thread owns the COM
//! objects; calls wait for it briefly and give up rather than block the
//! UI. The dictionary is the user's Windows dictionary, so "Add to
//! dictionary" also teaches other apps.

use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Calls wait this long for the spell thread.
const WAIT: Duration = Duration::from_millis(250);

enum Job {
    Check(Vec<(String, bool)>, mpsc::Sender<Vec<bool>>),
    Suggest(String, bool, mpsc::Sender<Vec<String>>),
    Add(String, bool),
}

fn worker() -> Option<&'static Mutex<mpsc::Sender<Job>>> {
    static TX: OnceLock<Option<Mutex<mpsc::Sender<Job>>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("sup-spell".into())
            .spawn(move || win::run(rx))
            .ok()?;
        Some(Mutex::new(tx))
    })
    .as_ref()
}

fn send(job: Job) -> bool {
    worker()
        .and_then(|w| w.lock().ok())
        .is_some_and(|tx| tx.send(job).is_ok())
}

/// Which words are misspelled. Each word says whether it is Arabic.
/// Words in a language Windows cannot check count as correct. Empty when
/// the checker is unavailable.
pub fn check(words: Vec<(String, bool)>) -> Vec<bool> {
    let n = words.len();
    let (tx, rx) = mpsc::channel();
    if n == 0 || !send(Job::Check(words, tx)) {
        return vec![false; n];
    }
    rx.recv_timeout(WAIT).unwrap_or_else(|_| vec![false; n])
}

/// Suggestions for a word, best first, at most five.
pub fn suggest(word: &str, arabic: bool) -> Vec<String> {
    let (tx, rx) = mpsc::channel();
    if !send(Job::Suggest(word.to_owned(), arabic, tx)) {
        return vec![];
    }
    rx.recv_timeout(WAIT).unwrap_or_default()
}

/// Add a word to the user's dictionary.
pub fn add(word: &str, arabic: bool) {
    send(Job::Add(word.to_owned(), arabic));
}

#[cfg(windows)]
mod win {
    use super::Job;
    use std::sync::mpsc;
    use windows::Win32::Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, IEnumString,
    };
    use windows::core::{HSTRING, PWSTR};

    struct Checkers {
        english: Option<ISpellChecker>,
        arabic: Option<ISpellChecker>,
    }

    impl Checkers {
        fn for_word(&self, arabic: bool) -> Option<&ISpellChecker> {
            if arabic {
                self.arabic.as_ref()
            } else {
                self.english.as_ref()
            }
        }
    }

    fn strings(list: &IEnumString, max: usize) -> Vec<String> {
        let mut out = vec![];
        while out.len() < max {
            let mut item = [PWSTR::null()];
            let mut fetched = 0u32;
            let hr = unsafe { list.Next(&mut item, Some(&mut fetched)) };
            if hr.is_err() || fetched == 0 || item[0].is_null() {
                break;
            }
            if let Ok(s) = unsafe { item[0].to_string() } {
                out.push(s);
            }
            unsafe { CoTaskMemFree(Some(item[0].0 as *const _)) };
        }
        out
    }

    /// The first supported tag in `wanted`, then any tag with `prefix`.
    fn pick(
        factory: &ISpellCheckerFactory,
        wanted: &[&str],
        prefix: &str,
    ) -> Option<ISpellChecker> {
        let mut tags: Vec<String> = wanted.iter().map(|t| t.to_string()).collect();
        if let Ok(all) = unsafe { factory.SupportedLanguages() } {
            tags.extend(
                strings(&all, 64)
                    .into_iter()
                    .filter(|t| t.to_ascii_lowercase().starts_with(prefix)),
            );
        }
        tags.into_iter().find_map(|tag| {
            let tag = HSTRING::from(tag);
            let ok = unsafe { factory.IsSupported(&tag) }.is_ok_and(|b| b.as_bool());
            ok.then(|| unsafe { factory.CreateSpellChecker(&tag) }.ok())
                .flatten()
        })
    }

    fn misspelled(checker: &ISpellChecker, word: &str) -> bool {
        let Ok(errors) = (unsafe { checker.Check(&HSTRING::from(word)) }) else {
            return false;
        };
        let mut first = None;
        let hr = unsafe { errors.Next(&mut first) };
        hr.is_ok() && first.is_some()
    }

    pub(super) fn run(rx: mpsc::Receiver<Job>) {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let factory: Option<ISpellCheckerFactory> =
            unsafe { CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER) }.ok();
        let checkers = Checkers {
            english: factory
                .as_ref()
                .and_then(|f| pick(f, &["en-US", "en-GB"], "en")),
            arabic: factory
                .as_ref()
                .and_then(|f| pick(f, &["ar-SA", "ar-EG"], "ar")),
        };
        for job in rx {
            match job {
                Job::Check(words, reply) => {
                    let out = words
                        .iter()
                        .map(|(w, ar)| checkers.for_word(*ar).is_some_and(|c| misspelled(c, w)))
                        .collect();
                    let _ = reply.send(out);
                }
                Job::Suggest(word, ar, reply) => {
                    let out = checkers
                        .for_word(ar)
                        .and_then(|c| unsafe { c.Suggest(&HSTRING::from(word.as_str())) }.ok())
                        .map(|list| strings(&list, 5))
                        .unwrap_or_default();
                    let _ = reply.send(out);
                }
                Job::Add(word, ar) => {
                    if let Some(c) = checkers.for_word(ar) {
                        let _ = unsafe { c.Add(&HSTRING::from(word.as_str())) };
                    }
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::Job;
    use std::sync::mpsc;

    pub(super) fn run(rx: mpsc::Receiver<Job>) {
        for job in rx {
            match job {
                Job::Check(words, reply) => {
                    let _ = reply.send(vec![false; words.len()]);
                }
                Job::Suggest(_, _, reply) => {
                    let _ = reply.send(vec![]);
                }
                Job::Add(..) => {}
            }
        }
    }
}
