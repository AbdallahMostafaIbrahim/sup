//! The downloads list: files the user downloaded, opened, saved or played
//! as video, newest first. Prefetches and voice notes stay out of it.
//!
//! Finished, failed, cancelled and paused entries persist in the archive
//! under [`KEY`], so the list survives a restart. Running ones are saved as
//! stopped. The list keeps at most [`CAP`] entries.
//!
//! A pause stops the download. whatsapp-rust always fetches a file from its
//! first byte, so a resume downloads the file again from the start. The row
//! says so.
//!
//! A running entry shows the bytes received, "12.4 of 30.0 MB", once the
//! engine reports them. Progress is not saved.

use std::path::PathBuf;
use sup_core::MediaKind;

/// The UI state key that holds the list.
pub const KEY: &str = "downloads.list";
/// Entries kept, newest first.
pub const CAP: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Running,
    Done,
    Failed(String),
    Cancelled,
    /// Stopped by the user. Resuming starts over.
    Paused,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transfer {
    /// The message's archive ID.
    pub id: i64,
    /// The chat's address.
    pub chat: String,
    pub name: String,
    pub size: u64,
    pub kind: MediaKind,
    pub state: State,
    /// The connection is slow for this one.
    pub slow: bool,
    /// Where the user saved it.
    pub saved: Option<PathBuf>,
    /// When it started or finished, in Unix milliseconds.
    pub at: i64,
}

#[derive(Debug, Default)]
pub struct Transfers {
    list: Vec<Transfer>,
    /// Bytes received by running entries.
    received: std::collections::HashMap<i64, u64>,
}

/// "12.4 of 30.0 MB": bytes received of the total, in the total's unit.
/// Just the bytes received when the total is unknown.
pub fn progress_text(received: u64, total: u64) -> String {
    const MB: u64 = 1 << 20;
    const KB: u64 = 1 << 10;
    if total == 0 {
        return sup_core::file_size(received);
    }
    match total.max(received) {
        t if t >= MB => format!(
            "{:.1} of {:.1} MB",
            received as f64 / MB as f64,
            t as f64 / MB as f64
        ),
        t if t >= KB => format!("{} of {} KB", received / KB, t / KB),
        t => format!("{received} of {t} B"),
    }
}

fn kind_code(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Photo => "photo",
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
        MediaKind::Voice => "voice",
        MediaKind::Document => "document",
        MediaKind::Sticker => "sticker",
    }
}

fn kind_of(code: &str) -> MediaKind {
    match code {
        "video" => MediaKind::Video,
        "audio" => MediaKind::Audio,
        "voice" => MediaKind::Voice,
        "document" => MediaKind::Document,
        "sticker" => MediaKind::Sticker,
        _ => MediaKind::Photo,
    }
}

/// Tabs and line breaks would break the saved format.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c == '\t' || c == '\n' || c == '\r' {
                ' '
            } else {
                c
            }
        })
        .collect()
}

impl Transfers {
    pub fn list(&self) -> &[Transfer] {
        &self.list
    }

    pub fn get(&self, id: i64) -> Option<&Transfer> {
        self.list.iter().find(|t| t.id == id)
    }

    fn get_mut(&mut self, id: i64) -> Option<&mut Transfer> {
        self.list.iter_mut().find(|t| t.id == id)
    }

    /// The user asked for a file. A repeat moves it to the top.
    pub fn start(&mut self, mut t: Transfer) {
        if let Some(old) = self.list.iter().position(|x| x.id == t.id) {
            let old = self.list.remove(old);
            t.saved = t.saved.or(old.saved);
        }
        t.state = State::Running;
        t.slow = false;
        self.received.remove(&t.id);
        self.list.insert(0, t);
        self.list.truncate(CAP);
    }

    /// Bytes of a running entry received so far, of `total`. Returns true
    /// when the entry changed. Bytes arriving clear the slow mark.
    pub fn progress(&mut self, id: i64, received: u64, total: u64) -> bool {
        let Some(t) = self.list.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        if t.state != State::Running {
            return false;
        }
        if t.size == 0 {
            t.size = total;
        }
        t.slow = false;
        self.received.insert(id, received) != Some(received)
    }

    /// Bytes a running entry received so far, once reported.
    pub fn received(&self, id: i64) -> Option<u64> {
        self.received.get(&id).copied()
    }

    /// Returns true when a running entry changed.
    fn finish(&mut self, id: i64, state: State, at: i64) -> bool {
        self.received.remove(&id);
        match self.get_mut(id) {
            Some(t) if t.state == State::Running => {
                t.state = state;
                t.slow = false;
                t.at = at;
                true
            }
            _ => false,
        }
    }

    pub fn done(&mut self, id: i64, at: i64) -> bool {
        // A file that arrives after a timeout still counts.
        if let Some(t) = self.get_mut(id)
            && matches!(t.state, State::Failed(_))
        {
            t.state = State::Running;
        }
        self.finish(id, State::Done, at)
    }

    pub fn failed(&mut self, id: i64, reason: &str, at: i64) -> bool {
        self.finish(id, State::Failed(reason.into()), at)
    }

    pub fn cancelled(&mut self, id: i64, at: i64) -> bool {
        self.finish(id, State::Cancelled, at)
    }

    /// The user paused a running download, which stopped it. Returns true
    /// when the entry changed.
    pub fn paused(&mut self, id: i64, at: i64) -> bool {
        self.received.remove(&id);
        match self.get_mut(id) {
            Some(t) if matches!(t.state, State::Running | State::Cancelled) => {
                t.state = State::Paused;
                t.slow = false;
                t.at = at;
                true
            }
            _ => false,
        }
    }

    pub fn slow(&mut self, id: i64) -> bool {
        match self.get_mut(id) {
            Some(t) if t.state == State::Running && !t.slow => {
                t.slow = true;
                true
            }
            _ => false,
        }
    }

    pub fn saved(&mut self, id: i64, path: PathBuf) {
        if let Some(t) = self.get_mut(id) {
            t.saved = Some(path);
        }
    }

    pub fn remove(&mut self, id: i64) -> bool {
        let before = self.list.len();
        self.list.retain(|t| t.id != id);
        self.list.len() != before
    }

    /// Drop finished, failed and cancelled entries.
    pub fn clear_finished(&mut self) {
        self.list.retain(|t| t.state == State::Running);
    }

    pub fn running(&self) -> usize {
        self.list
            .iter()
            .filter(|t| t.state == State::Running)
            .count()
    }

    /// One line per entry: id, chat, state, reason, size, kind, time,
    /// saved path and name, separated by tabs.
    pub fn encode(&self) -> String {
        self.list
            .iter()
            .map(|t| {
                let (state, reason) = match &t.state {
                    State::Running => ("failed", "Sup closed before it finished"),
                    State::Done => ("done", ""),
                    State::Failed(r) => ("failed", r.as_str()),
                    State::Cancelled => ("cancelled", ""),
                    State::Paused => ("paused", ""),
                };
                format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    t.id,
                    clean(&t.chat),
                    state,
                    clean(reason),
                    t.size,
                    kind_code(t.kind),
                    t.at,
                    t.saved
                        .as_ref()
                        .map(|p| clean(&p.to_string_lossy()))
                        .unwrap_or_default(),
                    clean(&t.name),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Read a saved list. Bad lines are skipped. Entries already here,
    /// such as one started before the list loaded, stay on top.
    pub fn load(&mut self, saved: &str) {
        for line in saved.lines() {
            let f: Vec<&str> = line.splitn(9, '\t').collect();
            let [id, chat, state, reason, size, kind, at, saved, name] = f[..] else {
                continue;
            };
            let Ok(id) = id.parse() else { continue };
            if self.get(id).is_some() {
                continue;
            }
            let state = match state {
                "done" => State::Done,
                "cancelled" => State::Cancelled,
                "paused" => State::Paused,
                _ => State::Failed(reason.into()),
            };
            self.list.push(Transfer {
                id,
                chat: chat.into(),
                name: name.into(),
                size: size.parse().unwrap_or(0),
                kind: kind_of(kind),
                state,
                slow: false,
                saved: (!saved.is_empty()).then(|| PathBuf::from(saved)),
                at: at.parse().unwrap_or(0),
            });
        }
        self.list.truncate(CAP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: i64, name: &str) -> Transfer {
        Transfer {
            id,
            chat: "a@s.whatsapp.net".into(),
            name: name.into(),
            size: 1234,
            kind: MediaKind::Document,
            state: State::Done,
            slow: false,
            saved: None,
            at: 10,
        }
    }

    #[test]
    fn entries_move_through_their_states() {
        let mut list = Transfers::default();
        list.start(t(1, "Plan.pdf"));
        list.start(t(2, "Clip.mp4"));
        assert_eq!(list.running(), 2);
        assert_eq!(list.list()[0].id, 2, "newest first");
        assert!(list.slow(1));
        assert!(!list.slow(1), "reported once");
        assert!(list.failed(1, "The download timed out", 20));
        assert!(!list.list()[1].slow);
        // A late file still lands.
        assert!(list.done(1, 30));
        assert_eq!(list.get(1).unwrap().state, State::Done);
        assert!(list.cancelled(2, 40));
        assert!(!list.done(2, 50), "a cancelled entry stays cancelled");
        // Starting again moves it to the top and keeps where it was saved.
        list.saved(1, PathBuf::from("C:/Saves/Plan.pdf"));
        list.start(t(1, "Plan.pdf"));
        assert_eq!(list.list()[0].id, 1);
        assert!(list.get(1).unwrap().saved.is_some());
        list.clear_finished();
        assert_eq!(list.list().len(), 1);
        assert!(list.remove(1) && list.list().is_empty());
    }

    #[test]
    fn the_list_round_trips_and_running_entries_save_as_stopped() {
        let mut list = Transfers::default();
        let mut a = t(1, "Tab\tname\nملف.pdf");
        a.saved = Some(PathBuf::from(r"C:\Users\x\Downloads\Sup\ملف.pdf"));
        list.start(a);
        list.done(1, 99);
        list.start(t(2, "Running.mp4"));
        let saved = list.encode();
        assert_eq!(saved.lines().count(), 2);
        let mut back = Transfers::default();
        back.load(&saved);
        back.load("garbage line\n\tx");
        assert_eq!(back.list().len(), 2);
        assert_eq!(back.list()[1].name, "Tab name ملف.pdf");
        assert_eq!(back.list()[1].at, 99);
        assert!(back.list()[1].saved.is_some());
        assert_eq!(
            back.list()[0].state,
            State::Failed("Sup closed before it finished".into())
        );
    }

    #[test]
    fn a_paused_download_stays_paused_across_a_restart_and_resumes_as_new() {
        let mut list = Transfers::default();
        list.start(t(1, "Big.zip"));
        assert!(!list.paused(9, 5), "unknown entries stay out");
        // The media store cancels first; the pause replaces that.
        assert!(list.cancelled(1, 10));
        assert!(list.paused(1, 11));
        assert_eq!(list.get(1).unwrap().state, State::Paused);
        assert_eq!(list.running(), 0);
        let mut back = Transfers::default();
        back.load(&list.encode());
        assert_eq!(back.get(1).unwrap().state, State::Paused);
        back.start(t(1, "Big.zip"));
        assert_eq!(
            back.get(1).unwrap().state,
            State::Running,
            "resume starts over"
        );
    }

    #[test]
    fn running_entries_show_their_bytes_until_they_end() {
        let mut list = Transfers::default();
        let mut big = t(1, "Survey.pdf");
        big.size = 0;
        list.start(big);
        assert!(list.slow(1));
        assert!(list.progress(1, 13_002_342, 31_457_280));
        assert!(!list.progress(1, 13_002_342, 31_457_280), "no change");
        assert_eq!(list.received(1), Some(13_002_342));
        let entry = list.get(1).unwrap();
        assert_eq!(entry.size, 31_457_280, "the total fills an unknown size");
        assert!(!entry.slow, "bytes clear the slow mark");
        assert!(list.done(1, 5));
        assert_eq!(list.received(1), None);
        assert!(!list.progress(1, 10, 20), "a finished entry stays finished");
        assert!(!list.progress(7, 10, 20), "unknown entries stay out");
        assert!(!list.encode().contains("13002342"), "progress is not saved");
    }

    #[test]
    fn progress_reads_in_the_totals_unit() {
        assert_eq!(progress_text(13_002_342, 31_457_280), "12.4 of 30.0 MB");
        assert_eq!(progress_text(0, 31_457_280), "0.0 of 30.0 MB");
        assert_eq!(progress_text(350_000, 900_000), "341 of 878 KB");
        assert_eq!(progress_text(10, 600), "10 of 600 B");
        assert_eq!(progress_text(2_097_152, 0), "2.0 MB");
    }

    #[test]
    fn the_list_keeps_two_hundred_entries() {
        let mut list = Transfers::default();
        for i in 0..250 {
            list.start(t(i, "f"));
        }
        assert_eq!(list.list().len(), CAP);
        assert_eq!(list.list()[0].id, 249);
    }
}
