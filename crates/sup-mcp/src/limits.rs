//! Limits on what assistants may write. They belong to the host, not to a
//! connection, so a new connection starts with what is left. The engine
//! paces sends on its own as well.

use crate::{Fail, Outcome};
use serde_json::json;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Tokens that refill over time.
#[derive(Clone, Copy, Debug)]
pub struct Bucket {
    pub burst: u32,
    /// One token comes back after this long.
    pub refill: Duration,
}

#[derive(Clone, Copy, Debug)]
pub struct Rates {
    /// Messages, files and forwards. Each chat and message counts.
    pub sends: Bucket,
    /// Every other change.
    pub writes: Bucket,
    /// Different chats that may get a message within `window`.
    pub recipients: usize,
    pub window: Duration,
}

impl Default for Rates {
    fn default() -> Self {
        Self {
            sends: Bucket {
                burst: 10,
                refill: Duration::from_secs(3),
            },
            writes: Bucket {
                burst: 30,
                refill: Duration::from_secs(1),
            },
            recipients: 10,
            window: Duration::from_secs(600),
        }
    }
}

struct Level {
    left: f64,
    at: Instant,
}

pub(crate) struct Limits {
    rates: Rates,
    sends: Level,
    writes: Level,
    recent: VecDeque<(Instant, String)>,
}

fn take(b: Bucket, l: &mut Level, cost: u32, now: Instant) -> Result<(), Duration> {
    let gained = now.duration_since(l.at).as_secs_f64() / b.refill.as_secs_f64();
    l.left = (l.left + gained).min(b.burst as f64);
    l.at = now;
    if l.left >= cost as f64 {
        l.left -= cost as f64;
        Ok(())
    } else {
        Err(b.refill.mul_f64(cost as f64 - l.left))
    }
}

fn limited(message: &str, wait: Duration) -> Fail {
    let seconds = wait.as_secs_f64().ceil().max(1.0) as u64;
    Fail::new(
        "rate_limited",
        format!("{message} Try again in {seconds} seconds."),
    )
    .with(json!({ "retry_after_seconds": seconds }))
}

impl Limits {
    pub fn new(rates: Rates) -> Self {
        let full = |b: Bucket| Level {
            left: b.burst as f64,
            at: Instant::now(),
        };
        Self {
            sends: full(rates.sends),
            writes: full(rates.writes),
            recent: VecDeque::new(),
            rates,
        }
    }

    pub fn write(&mut self, now: Instant) -> Outcome<()> {
        take(self.rates.writes, &mut self.writes, 1, now)
            .map_err(|w| limited("Too many changes in a short time.", w))
    }

    /// Allow `messages` to each of `chats`, or nothing.
    pub fn send(&mut self, chats: &[String], messages: usize, now: Instant) -> Outcome<()> {
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= self.rates.window)
        {
            self.recent.pop_front();
        }
        let mut fresh: Vec<&String> = chats
            .iter()
            .filter(|c| !self.recent.iter().any(|(_, r)| r == *c))
            .collect();
        fresh.sort();
        fresh.dedup();
        if self.recent.len() + fresh.len() > self.rates.recipients {
            let wait = self.recent.front().map_or(self.rates.window, |(at, _)| {
                self.rates.window.saturating_sub(now.duration_since(*at))
            });
            return Err(limited(
                &format!(
                    "Assistants can write to at most {} different chats in {} minutes.",
                    self.rates.recipients,
                    self.rates.window.as_secs().div_ceil(60)
                ),
                wait,
            ));
        }
        let cost = (chats.len() * messages) as u32;
        if cost > self.rates.sends.burst {
            return Err(Fail::new(
                "too_many",
                format!(
                    "This would send {cost} messages at once. The most is {}.",
                    self.rates.sends.burst
                ),
            ));
        }
        take(self.rates.sends, &mut self.sends, cost, now)
            .map_err(|w| limited("Too many messages in a short time.", w))?;
        self.recent
            .extend(fresh.into_iter().map(|c| (now, c.clone())));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_burst_then_refill_and_recipients_are_capped() {
        let mut l = Limits::new(Rates::default());
        let t = Instant::now();
        let a = ["a".to_string()];
        for _ in 0..10 {
            l.send(&a, 1, t).unwrap();
        }
        let e = l.send(&a, 1, t).unwrap_err();
        assert_eq!(
            (e.code, &e.extra["retry_after_seconds"]),
            ("rate_limited", &json!(3))
        );
        l.send(&a, 1, t + Duration::from_secs(3)).unwrap();
        assert!(l.send(&a, 1, t + Duration::from_secs(3)).is_err());
        assert_eq!(l.send(&a, 11, t).unwrap_err().code, "too_many");
        // Nine more chats are fine; the eleventh waits for the window.
        for i in 0..9 {
            let at = t + Duration::from_secs(40 + i * 3);
            l.send(&[format!("c{i}")], 1, at).unwrap();
        }
        let late = t + Duration::from_secs(120);
        assert_eq!(
            l.send(&["new".into()], 1, late).unwrap_err().code,
            "rate_limited"
        );
        l.send(&a, 1, late).unwrap();
        l.send(&["new".into()], 1, t + Duration::from_secs(700))
            .unwrap();
    }
}
