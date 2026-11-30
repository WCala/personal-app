//! When each skill last started a request to each host (`net.fetch`), on this device. A skill
//! asks it (`net.sinceLastFetch`) to keep a site's rule, such as "5 seconds between two
//! requests", across its own page reloads.
//!
//! It lives in memory, by the monotonic clock of the running app: it is per device by
//! construction, it is never synchronized, and a wrong system clock cannot make it say more
//! time has passed than really has. Requests are made only by the running app, so without
//! one since the app started, the last one is older than the start.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct FetchClock {
    started: Instant,
    last: Mutex<HashMap<(String, String), Instant>>,
}

impl FetchClock {
    pub fn new(started: Instant) -> Self {
        Self { started, last: Mutex::new(HashMap::new()) }
    }

    /// `skill` starts a request to `host` at `now`.
    pub fn record(&self, skill: &str, host: &str, now: Instant) {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).insert((skill.into(), host.into()), now);
    }

    /// Time since `skill` last started a request to `host`; since the app started if never.
    pub fn since(&self, skill: &str, host: &str, now: Instant) -> Duration {
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let from = last.get(&(skill.to_string(), host.to_string())).copied().unwrap_or(self.started);
        now.saturating_duration_since(from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    // Without requests, the time since the app started.
    #[test]
    fn since_start() {
        let t0 = Instant::now();
        let clock = FetchClock::new(t0);
        assert_eq!(clock.since("lista", "www.example.com", t0 + 7 * S), 7 * S);
    }

    // After a request, the time since that request.
    #[test]
    fn since_request() {
        let t0 = Instant::now();
        let clock = FetchClock::new(t0);
        clock.record("lista", "www.example.com", t0 + 10 * S);
        assert_eq!(clock.since("lista", "www.example.com", t0 + 12 * S), 2 * S);
    }

    // Each skill and each host on its own.
    #[test]
    fn per_skill_and_host() {
        let t0 = Instant::now();
        let clock = FetchClock::new(t0);
        clock.record("lista", "www.example.com", t0 + 10 * S);
        assert_eq!(clock.since("note", "www.example.com", t0 + 12 * S), 12 * S);
        assert_eq!(clock.since("lista", "cdn.example.com", t0 + 12 * S), 12 * S);
    }

    // A moment before the last request never gives a negative time.
    #[test]
    fn never_negative() {
        let t0 = Instant::now();
        let clock = FetchClock::new(t0);
        clock.record("lista", "www.example.com", t0 + 10 * S);
        assert_eq!(clock.since("lista", "www.example.com", t0 + 5 * S), Duration::ZERO);
    }
}
