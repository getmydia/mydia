//! `MetadataRelay.RateLimiter`: a sliding-window request count per identity.
//!
//! As the ETS version: every check first drops every identity's entries older
//! than the calling check's window, then counts the identity's remaining
//! entries; a refused request is not recorded. State is in memory and starts
//! empty on boot.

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

#[derive(Debug, Default)]
pub struct RateLimiter {
    entries: Mutex<HashMap<String, Vec<Instant>>>,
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
        if let Some(window_start) = now.checked_sub(window) {
            entries.retain(|_, times| {
                times.retain(|t| *t >= window_start);
                !times.is_empty()
            });
        }
        let times = entries.entry(id.to_owned()).or_default();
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
