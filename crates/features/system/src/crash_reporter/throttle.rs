//! `Mydia.CrashReporter.Throttle`: a fixed-window rate limiter capping the
//! reports forwarded to the relay during a crash storm.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `@window_ms` in Elixir.
pub const WINDOW: Duration = Duration::from_mins(1);
/// `@max` in Elixir.
pub const MAX: u32 = 10;

struct Window {
    count: u32,
    window_start: Duration,
}

/// At most `max` grants per fixed `window`; the window resets the first time
/// a grant is asked for after it elapsed.
pub struct Throttle {
    state: Mutex<Window>,
    created: Instant,
    window: Duration,
    max: u32,
}

impl Throttle {
    pub fn new(window: Duration, max: u32) -> Self {
        Self {
            state: Mutex::new(Window {
                count: 0,
                window_start: Duration::ZERO,
            }),
            created: Instant::now(),
            window,
            max,
        }
    }

    /// The application-wide limits (10 reports per minute).
    pub fn default_limits() -> Self {
        Self::new(WINDOW, MAX)
    }

    /// `Throttle.allow?/1`: true if a report may be sent now, recording the
    /// grant. A poisoned mutex fails open, as Elixir's catch on the `GenServer`
    /// call does.
    pub fn allow(&self) -> bool {
        self.allow_after(self.created.elapsed())
    }

    /// [`allow`] at an explicit elapsed time since construction (tests).
    pub fn allow_after(&self, elapsed: Duration) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return true;
        };
        if elapsed.saturating_sub(state.window_start) >= self.window {
            state.count = 0;
            state.window_start = elapsed;
        }
        if state.count < self.max {
            state.count += 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use std::sync::Arc;
    use std::thread;

    use super::*;

    #[test]
    fn allows_up_to_the_cap_and_denies_the_rest() {
        let throttle = Throttle::new(Duration::from_mins(1), 10);
        for _ in 0..10 {
            assert!(throttle.allow_after(Duration::from_millis(1)));
        }
        assert!(!throttle.allow_after(Duration::from_millis(1)));
        assert!(!throttle.allow_after(Duration::from_millis(1)));
    }

    #[test]
    fn resets_after_the_window_elapses() {
        let throttle = Throttle::new(Duration::from_millis(50), 2);
        assert!(throttle.allow_after(Duration::ZERO));
        assert!(throttle.allow_after(Duration::ZERO));
        assert!(!throttle.allow_after(Duration::from_millis(49)));
        assert!(throttle.allow_after(Duration::from_millis(50)));
        assert!(throttle.allow_after(Duration::from_millis(50)));
        assert!(!throttle.allow_after(Duration::from_millis(50)));
    }

    #[test]
    fn concurrent_callers_never_exceed_the_cap() {
        let throttle = Arc::new(Throttle::new(Duration::from_mins(1), 10));
        #[expect(
            clippy::needless_collect,
            reason = "every thread must start before the first join"
        )]
        let handles: Vec<_> = (0..50)
            .map(|_| {
                let throttle = Arc::clone(&throttle);
                thread::spawn(move || throttle.allow())
            })
            .collect();
        let grants = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .filter(|allowed| *allowed)
            .count();
        assert_eq!(grants, 10);
    }
}
