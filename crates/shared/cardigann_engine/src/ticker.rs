//! The clock that lets running guests yield.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

/// How often running guests get a chance to yield to the async runtime.
const TICK: Duration = Duration::from_millis(10);

/// Ticks while a call is in flight, and sleeps between calls: an idle server
/// has no use for a thread that wakes up 100 times a second.
///
/// A thread rather than a task, because a guest that keeps every runtime worker
/// busy is exactly what it has to interrupt. It ends when this is dropped.
pub(crate) struct Ticker(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    calls: usize,
    closed: bool,
}

/// Keeps the clock ticking until it is dropped, which also happens when a call
/// is cancelled or panics.
pub(crate) struct Ticking(Arc<Shared>);

impl Ticker {
    pub(crate) fn start(tick: impl Fn() + Send + 'static) -> io::Result<Self> {
        let shared = Arc::<Shared>::default();
        let ticker = Self(Arc::clone(&shared));
        thread::Builder::new()
            .name("cardigann-epoch".to_owned())
            .spawn(move || shared.run(&tick))?;
        Ok(ticker)
    }

    pub(crate) fn call(&self) -> Ticking {
        self.0.state().calls += 1;
        self.0.wake.notify_one();
        Ticking(Arc::clone(&self.0))
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.0.state().closed = true;
        self.0.wake.notify_one();
    }
}

impl Drop for Ticking {
    fn drop(&mut self) {
        self.0.state().calls -= 1;
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self, tick: &impl Fn()) {
        while self.wait_for_call() {
            tick();
            thread::sleep(TICK);
        }
    }

    /// Returns at once while there is a call, `false` when there will be none.
    ///
    /// A call counts itself under the lock before it wakes the thread, and
    /// waiting gives the lock up only once the thread can be woken. So a call
    /// is either seen here or wakes it.
    fn wait_for_call(&self) -> bool {
        let state = self.state();
        let waited = self
            .wake
            .wait_while(state, |state| state.calls == 0 && !state.closed);
        !waited.unwrap_or_else(PoisonError::into_inner).closed
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure must fail it, and one panic is what it tests"
)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use super::*;

    /// A ticker and what it counted.
    fn counting() -> (Ticker, Arc<AtomicUsize>) {
        let ticks = Arc::<AtomicUsize>::default();
        let counted = Arc::clone(&ticks);
        let ticker = Ticker::start(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        (ticker.unwrap(), ticks)
    }

    fn read(ticks: &AtomicUsize) -> usize {
        ticks.load(Ordering::SeqCst)
    }

    /// Waits for `more` ticks. Only a clock that stands still fails this.
    fn assert_ticks(ticks: &AtomicUsize, more: usize) {
        let target = read(ticks) + more;
        let began = Instant::now();
        while read(ticks) < target {
            assert!(began.elapsed() < Duration::from_secs(20), "no ticks");
            thread::sleep(Duration::from_micros(200));
        }
    }

    /// At most the tick that was already on its way when the last call ended.
    fn assert_idle(ticks: &AtomicUsize) {
        let before = read(ticks);
        thread::sleep(TICK * 20);
        let more = read(ticks) - before;
        assert!(more <= 1, "{more} ticks while idle");
    }

    #[test]
    fn it_ticks_only_during_calls() {
        let (ticker, ticks) = counting();
        assert_idle(&ticks);
        assert_eq!(read(&ticks), 0);
        for _ in 0..3 {
            let call = ticker.call();
            assert_ticks(&ticks, 3);
            drop(call);
            assert_idle(&ticks);
        }
    }

    #[test]
    fn it_ticks_until_the_last_of_overlapping_calls_ends() {
        let (ticker, ticks) = counting();
        let first = ticker.call();
        let second = ticker.call();
        drop(first);
        assert_ticks(&ticks, 3);
        let third = ticker.call();
        drop(second);
        assert_ticks(&ticks, 3);
        drop(third);
        assert_idle(&ticks);
    }

    /// The calls start at every point of the thread's way to sleep: the pauses
    /// between them go through the length of a tick and around its end.
    #[test]
    fn a_call_that_starts_while_it_goes_to_sleep_gets_ticks() {
        let (ticker, ticks) = counting();
        for round in 0..300 {
            let call = ticker.call();
            assert_ticks(&ticks, 1);
            drop(call);
            let pause = TICK * (round % 50) / 40;
            let until = Instant::now() + pause;
            while Instant::now() < until {
                std::hint::spin_loop();
            }
        }
    }

    /// The same without a pause, from several threads.
    #[test]
    fn calls_that_start_and_end_all_at_once_get_ticks() {
        let (ticker, ticks) = counting();
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..2000 {
                        drop(ticker.call());
                    }
                    let _call = ticker.call();
                    assert_ticks(&ticks, 2);
                });
            }
        });
        assert_idle(&ticks);
        let _call = ticker.call();
        assert_ticks(&ticks, 2);
    }

    #[test]
    fn a_call_that_panics_ends_too() {
        let (ticker, ticks) = counting();
        let died = catch_unwind(AssertUnwindSafe(|| {
            let _call = ticker.call();
            panic!("on purpose");
        }));
        assert!(died.is_err());
        assert_idle(&ticks);
        let _call = ticker.call();
        assert_ticks(&ticks, 3);
    }

    /// What the thread holds, an engine outside of tests, goes with it.
    #[test]
    fn the_thread_ends_with_the_ticker() {
        for busy in [false, true] {
            let (ticker, ticks) = counting();
            if busy {
                let _call = ticker.call();
                assert_ticks(&ticks, 1);
            }
            drop(ticker);
            let began = Instant::now();
            while Arc::strong_count(&ticks) > 1 {
                assert!(began.elapsed() < Duration::from_secs(20), "it still runs");
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
