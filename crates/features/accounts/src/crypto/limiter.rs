//! In-memory fixed-window rate limiter, a port of Elixir's
//! `Mydia.Accounts.ApiKeyRateLimiter`.
//!
//! A bucket's window starts at its first counted attempt and lasts `window`;
//! it has expired once more than `window` whole seconds have passed (Elixir's
//! `now - first_attempt_at > window_seconds`, in seconds). Callers name
//! buckets themselves (`"login_ip:<ip>"`, `"login_username:<name>"`, ...).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use mydia_core::clock::Clock;

/// How often [`RateLimiter::spawn_sweeper`] drops expired buckets.
pub const SWEEP_INTERVAL: Duration = Duration::from_mins(10);

#[derive(Debug, Clone, Copy)]
struct Bucket {
    attempts: u32,
    /// Unix seconds of the first attempt in the window.
    first_at: i64,
    /// The window the bucket was created with, used by the sweep.
    window_secs: i64,
}

impl Bucket {
    fn expired(&self, now: i64, window_secs: i64) -> bool {
        now - self.first_at > window_secs
    }
}

/// Counts attempts per bucket in fixed windows.
pub struct RateLimiter {
    clock: Arc<dyn Clock>,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl std::fmt::Debug for RateLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RateLimiter")
            .field("buckets", &self.len())
            .finish_non_exhaustive()
    }
}

fn secs(window: Duration) -> i64 {
    i64::try_from(window.as_secs()).unwrap_or(i64::MAX)
}

impl RateLimiter {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Bucket>> {
        self.buckets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> i64 {
        self.clock.now().timestamp()
    }

    /// True while `bucket` has fewer than `max` attempts in its window. An
    /// expired bucket is dropped and allowed. Does not count an attempt.
    pub fn check(&self, bucket: &str, max: u32, window: Duration) -> bool {
        let now = self.now();
        let mut buckets = self.lock();
        match buckets.get(bucket) {
            None => true,
            Some(b) if b.expired(now, secs(window)) => {
                buckets.remove(bucket);
                true
            }
            Some(b) => b.attempts < max,
        }
    }

    /// Counts one failed attempt. An expired bucket restarts at this attempt.
    pub fn record_failure(&self, bucket: &str, window: Duration) {
        self.bump(bucket, window);
    }

    /// Counts an attempt first, then reports whether the count (including
    /// this attempt) is within `max`. A refused attempt is still counted.
    /// For attempts that count whether or not they succeed (second-factor
    /// codes); call [`reset`](Self::reset) after a success.
    pub fn reserve(&self, bucket: &str, max: u32, window: Duration) -> bool {
        self.bump(bucket, window) <= max
    }

    /// Takes back one attempt counted by [`reserve`](Self::reserve) whose
    /// outcome turned out not to count (it neither failed nor succeeded).
    /// Never goes below zero; a missing or expired bucket is left alone.
    pub fn release(&self, bucket: &str, window: Duration) {
        let now = self.now();
        let mut buckets = self.lock();
        if let Some(b) = buckets.get_mut(bucket)
            && !b.expired(now, secs(window))
        {
            b.attempts = b.attempts.saturating_sub(1);
        }
    }

    /// Forgets `bucket` (after a successful attempt).
    pub fn reset(&self, bucket: &str) {
        self.lock().remove(bucket);
    }

    /// Drops every bucket whose own window has expired.
    pub fn sweep(&self) {
        let now = self.now();
        self.lock().retain(|_, b| !b.expired(now, b.window_secs));
    }

    /// The number of live buckets.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// True when no bucket is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Runs [`sweep`](Self::sweep) every [`SWEEP_INTERVAL`] on the current
    /// tokio runtime until the limiter is dropped.
    pub fn spawn_sweeper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let weak: Weak<Self> = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SWEEP_INTERVAL);
            tick.tick().await;
            loop {
                tick.tick().await;
                match weak.upgrade() {
                    Some(limiter) => limiter.sweep(),
                    None => break,
                }
            }
        })
    }

    /// Increments `bucket`, restarting it if its window has expired, and
    /// returns the new count.
    fn bump(&self, bucket: &str, window: Duration) -> u32 {
        let now = self.now();
        let window_secs = secs(window);
        let mut buckets = self.lock();
        let b = buckets.entry(bucket.to_owned()).or_insert(Bucket {
            attempts: 0,
            first_at: now,
            window_secs,
        });
        if b.expired(now, window_secs) {
            *b = Bucket {
                attempts: 0,
                first_at: now,
                window_secs,
            };
        }
        b.attempts = b.attempts.saturating_add(1);
        b.attempts
    }
}
