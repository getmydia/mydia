//! `MetadataRelay.RateLimiter`: a sliding-window request count per identity.
//!
//! Every check first drops the entries older than their own identity's window,
//! then counts the caller's remaining ones; a refused request is not recorded.
//! The ETS version drops them by the calling check's window, so a one-minute
//! check lifted every hourly limit. State is in memory and starts empty on
//! boot.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A refusal; carries the window, the `retry-after` the Elixir callers send
/// (`div(window_ms, 1000)` seconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryAfter(pub Duration);

impl RetryAfter {
    /// The `retry-after` header value in whole seconds.
    pub fn seconds(self) -> u64 {
        self.0.as_secs()
    }
}

/// One identity's counted requests and the window they count in.
#[derive(Debug, Default)]
struct Requests {
    window: Duration,
    times: Vec<Instant>,
}

#[derive(Debug, Default)]
pub struct RateLimiter {
    entries: Mutex<HashMap<String, Requests>>,
}

impl RateLimiter {
    pub fn new() -> RateLimiter {
        RateLimiter::default()
    }

    /// `check_rate_limit(identifier, limit: limit, window_ms: window)`.
    pub fn check(&self, id: &str, limit: u32, window: Duration) -> Result<(), RetryAfter> {
        self.check_at(id, limit, window, Instant::now())
    }

    /// [`RateLimiter::check`] at a given monotonic time (tests).
    pub fn check_at(
        &self,
        id: &str,
        limit: u32,
        window: Duration,
        now: Instant,
    ) -> Result<(), RetryAfter> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.retain(|_, Requests { window, times }| {
            times.retain(|t| now.saturating_duration_since(*t) <= *window);
            !times.is_empty()
        });
        let requests = entries.entry(id.to_owned()).or_default();
        requests.window = window;
        let times = &mut requests.times;
        if times.len() < limit as usize {
            times.push(now);
            Ok(())
        } else {
            if times.is_empty() {
                entries.remove(id);
            }
            Err(RetryAfter(window))
        }
    }
}
