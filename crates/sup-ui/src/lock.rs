//! The app lock: when to lock, how to check a passcode, and how long to
//! wait after wrong tries. Only a salted Argon2id hash of the passcode is
//! kept, in the encrypted archive.

use crate::settings::Settings;
use std::time::Duration;

/// Wrong tries allowed before Sup makes the user wait.
pub const FREE_TRIES: u32 = 5;
/// The first wait, in milliseconds. It doubles up to [`MAX_WAIT`].
pub const FIRST_WAIT: i64 = 30_000;
pub const MAX_WAIT: i64 = 15 * 60_000;
/// Shortest passcode Sup accepts.
pub const MIN_LENGTH: usize = 4;

// OWASP's Argon2id baseline: 19 MiB, two passes, one lane.
const MEMORY_KIB: u32 = 19 * 1024;
const PASSES: u32 = 2;
const LANES: u32 = 1;

/// Whether `idle` is long enough to lock, given the settings.
pub fn idle_expired(settings: &Settings, idle: Duration) -> bool {
    settings.lock_enabled()
        && settings.lock_after > 0
        && idle >= Duration::from_secs(settings.lock_after as u64 * 60)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attempt {
    Unlocked,
    /// Wrong passcode. `wait` is how long until the next try, in ms.
    Wrong {
        wait: i64,
    },
    /// Too soon after wrong tries. Try again in this many ms.
    Wait(i64),
}

#[derive(Debug, Default)]
pub struct Lock {
    pub locked: bool,
    failures: u32,
    retry_at: i64,
}

impl Lock {
    /// Lock when a passcode is set. Returns true when the state changed.
    pub fn lock(&mut self, settings: &Settings) -> bool {
        if !settings.lock_enabled() || self.locked {
            return false;
        }
        self.locked = true;
        true
    }

    /// Milliseconds before the next try is allowed.
    pub fn waiting(&self, now: i64) -> Option<i64> {
        (self.retry_at > now).then(|| self.retry_at - now)
    }

    /// Record a try. `ok` says whether the passcode or Windows Hello
    /// matched. Callers check [`Lock::waiting`] before verifying.
    pub fn attempt(&mut self, ok: bool, now: i64) -> Attempt {
        if let Some(wait) = self.waiting(now) {
            return Attempt::Wait(wait);
        }
        if ok {
            self.locked = false;
            self.failures = 0;
            self.retry_at = 0;
            return Attempt::Unlocked;
        }
        self.failures += 1;
        let wait = match self.failures.checked_sub(FREE_TRIES) {
            Some(extra) => (FIRST_WAIT << extra.min(10)).min(MAX_WAIT),
            None => 0,
        };
        self.retry_at = now + wait;
        Attempt::Wrong { wait }
    }

    /// Unlock without a passcode, as when the passcode is removed.
    pub fn open(&mut self) {
        *self = Self::default();
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn derive(passcode: &str, salt: &[u8], m: u32, t: u32, p: u32) -> Option<[u8; 32]> {
    let params = argon2::Params::new(m, t, p, Some(32)).ok()?;
    let kdf = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = [0u8; 32];
    kdf.hash_password_into(passcode.as_bytes(), salt, &mut out)
        .ok()?;
    Some(out)
}

/// Hash a new passcode with a random salt:
/// `argon2id$m=<KiB>,t=<passes>,p=<lanes>$<salt hex>$<hash hex>`.
pub fn hash(passcode: &str) -> Option<String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).ok()?;
    let key = derive(passcode, &salt, MEMORY_KIB, PASSES, LANES)?;
    Some(format!(
        "argon2id$m={MEMORY_KIB},t={PASSES},p={LANES}${}${}",
        hex(&salt),
        hex(&key)
    ))
}

/// Check `passcode` against a stored hash in constant time.
pub fn verify(passcode: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some("argon2id"), Some(params), Some(salt), Some(key), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    let mut m = 0;
    let mut t = 0;
    let mut p = 0;
    for kv in params.split(',') {
        match kv.split_once('=') {
            Some(("m", v)) => m = v.parse().unwrap_or(0),
            Some(("t", v)) => t = v.parse().unwrap_or(0),
            Some(("p", v)) => p = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    let (Some(salt), Some(key)) = (unhex(salt), unhex(key)) else {
        return false;
    };
    let Some(derived) = derive(passcode, &salt, m, t, p) else {
        return false;
    };
    key.len() == derived.len() && key.iter().zip(derived).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// "30 s" or "2 min".
pub fn wait_text(ms: i64) -> String {
    let s = (ms + 999) / 1000;
    if s < 60 {
        format!("{s} s")
    } else {
        format!("{} min", (s + 59) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_passcode() -> Settings {
        Settings {
            passcode: Some("argon2id$set".into()),
            lock_after: 5,
            ..Settings::default()
        }
    }

    #[test]
    fn locks_only_with_a_passcode() {
        let mut lock = Lock::default();
        assert!(!lock.lock(&Settings::default()));
        assert!(!lock.locked);
        assert!(lock.lock(&with_passcode()));
        assert!(!lock.lock(&with_passcode()), "already locked");
    }

    #[test]
    fn idle_time_locks_after_the_setting() {
        let s = with_passcode();
        assert!(!idle_expired(&s, Duration::from_secs(4 * 60 + 59)));
        assert!(idle_expired(&s, Duration::from_secs(5 * 60)));
        let off = Settings {
            lock_after: 0,
            ..with_passcode()
        };
        assert!(!idle_expired(&off, Duration::from_secs(86_400)));
        assert!(!idle_expired(
            &Settings::default(),
            Duration::from_secs(86_400)
        ));
    }

    #[test]
    fn wrong_tries_wait_longer_each_time() {
        let mut lock = Lock::default();
        lock.lock(&with_passcode());
        let mut now = 1_000;
        for _ in 0..FREE_TRIES - 1 {
            assert_eq!(lock.attempt(false, now), Attempt::Wrong { wait: 0 });
        }
        assert_eq!(
            lock.attempt(false, now),
            Attempt::Wrong { wait: FIRST_WAIT }
        );
        assert_eq!(lock.attempt(true, now + 1), Attempt::Wait(FIRST_WAIT - 1));
        assert!(
            lock.locked,
            "a right passcode during the wait does not count"
        );
        now += FIRST_WAIT;
        assert_eq!(
            lock.attempt(false, now),
            Attempt::Wrong {
                wait: FIRST_WAIT * 2
            }
        );
        now += FIRST_WAIT * 2;
        assert_eq!(lock.attempt(true, now), Attempt::Unlocked);
        assert!(!lock.locked);
        assert_eq!(lock.waiting(now), None);
        // The count starts over after a success.
        lock.lock(&with_passcode());
        assert_eq!(lock.attempt(false, now), Attempt::Wrong { wait: 0 });
        for _ in 0..30 {
            lock.attempt(false, now + MAX_WAIT * 100);
            now += MAX_WAIT * 100;
        }
        assert!(lock.waiting(now).unwrap() <= MAX_WAIT);
    }

    #[test]
    fn passcode_hash_round_trips_and_hides_the_passcode() {
        let stored = hash("2468").unwrap();
        assert!(stored.starts_with("argon2id$m=19456,t=2,p=1$"));
        assert!(!stored.contains("2468"));
        assert!(verify("2468", &stored));
        assert!(!verify("2469", &stored));
        assert!(!verify("", &stored));
        assert_ne!(hash("2468").unwrap(), stored, "salts differ");
        assert!(!verify("2468", "argon2id$m=19456,t=2,p=1$zz$00"));
        assert!(!verify("2468", "plain"));
        // Arabic digits are a different passcode.
        assert!(!verify("٢٤٦٨", &stored));
    }

    #[test]
    fn wait_text_rounds_up() {
        assert_eq!(wait_text(29_001), "30 s");
        assert_eq!(wait_text(60_000), "1 min");
        assert_eq!(wait_text(61_000), "2 min");
    }
}
