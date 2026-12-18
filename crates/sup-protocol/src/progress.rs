//! Download progress: where a file goes while it arrives, and how often
//! the adapter says how far it got.

use std::time::{Duration, Instant};

/// How often a running download reports its bytes: four times a second.
pub const EVERY: Duration = Duration::from_millis(250);

/// Paces progress reports. The first comes one interval after the start,
/// so a file that arrives quickly reports nothing. Later ones come at most
/// once per interval, and only when the count moved.
#[derive(Clone, Copy, Debug)]
pub struct Throttle {
    every: Duration,
    next: Option<Instant>,
    last: u64,
}

impl Default for Throttle {
    fn default() -> Self {
        Self::new(EVERY)
    }
}

impl Throttle {
    pub fn new(every: Duration) -> Self {
        Self {
            every,
            next: None,
            last: 0,
        }
    }

    /// Start the clock, if a report was not already due.
    pub fn start(&mut self, now: Instant) {
        self.next.get_or_insert(now + self.every);
    }

    /// Whether `done` bytes at `now` make a report. The first call starts
    /// the clock.
    pub fn due(&mut self, now: Instant, done: u64) -> bool {
        let next = *self.next.get_or_insert(now + self.every);
        if now < next || done == self.last {
            return false;
        }
        self.next = Some(now + self.every);
        self.last = done;
        true
    }

    /// The download started over: the next report may repeat an old count.
    pub fn restart(&mut self) {
        self.last = 0;
    }
}

/// Takes a downloaded file a piece at a time, so a large file never sits
/// in memory whole. The engine stores it in the encrypted media cache.
pub trait SinkWriter: std::io::Write + Send {
    /// Forget everything written so far: the download starts again.
    fn restart(&mut self) -> std::io::Result<()>;
    /// The whole file arrived and passed the protocol's own checks. Store
    /// it. The error says why it could not be kept. Dropping the writer
    /// without this discards what it holds.
    fn finish(self: Box<Self>) -> Result<(), String>;
}

type SinkOpener = dyn Fn() -> std::io::Result<Box<dyn SinkWriter>> + Send + Sync;

/// Where a download goes. Each attempt opens a fresh writer. With a sink
/// the answer is an [`crate::Event::Downloaded`] with empty bytes: the
/// file is already stored.
#[derive(Clone)]
pub struct Sink {
    open: std::sync::Arc<SinkOpener>,
}

impl Sink {
    pub fn new(
        open: impl Fn() -> std::io::Result<Box<dyn SinkWriter>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            open: std::sync::Arc::new(open),
        }
    }

    /// A writer for one attempt.
    pub fn open(&self) -> std::io::Result<Box<dyn SinkWriter>> {
        (self.open)()
    }
}

impl std::fmt::Debug for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sink")
    }
}

impl PartialEq for Sink {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.open, &other.open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_quick_download_reports_nothing() {
        let t0 = Instant::now();
        let mut t = Throttle::default();
        assert!(!t.due(t0, 10));
        assert!(!t.due(t0 + ms(100), 5000));
        assert!(!t.due(t0 + ms(249), 9000));
    }

    #[test]
    fn reports_come_at_most_four_times_a_second_and_only_when_bytes_moved() {
        let t0 = Instant::now();
        let mut t = Throttle::default();
        t.start(t0);
        // Writes every 10 ms for 2 seconds.
        let reports: Vec<u64> = (1..=200u64)
            .filter_map(|i| t.due(t0 + ms(i * 10), i * 1000).then_some(i * 1000))
            .collect();
        assert_eq!(reports.len(), 8, "{reports:?}");
        assert_eq!(reports[0], 25_000, "the first one interval in");
        // A stall reports nothing new.
        let late = t0 + ms(3000);
        assert!(!t.due(late, 200_000));
        assert!(t.due(late + ms(10), 200_001));
        assert!(!t.due(late + ms(20), 200_002), "too soon after the last");
    }

    #[test]
    fn a_restart_reports_the_new_count_even_when_it_repeats() {
        let t0 = Instant::now();
        let mut t = Throttle::new(ms(100));
        assert!(!t.due(t0, 500));
        assert!(t.due(t0 + ms(100), 500));
        t.restart();
        assert!(t.due(t0 + ms(200), 500));
    }
}
