//! Per-token sliding-window rate limiter for debrid provider calls
//! (`Mydia.Downloads.Client.Debrid.RateLimiter`).

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::Provider;

type Key = (Provider, String);

struct Limiter {
    slots: HashMap<Key, VecDeque<Instant>>,
}

static LIMITER: LazyLock<Mutex<Limiter>> = LazyLock::new(|| {
    Mutex::new(Limiter {
        slots: HashMap::new(),
    })
});

/// Takes a slot for `(provider, api_key)` against `budget`, or `false` when
/// the window is full.
pub(super) fn acquire(provider: Provider, api_key: &str, budget: (usize, Duration)) -> bool {
    acquire_at(Instant::now(), provider, api_key, budget)
}

/// Like [`acquire`], but waits for a slot, up to two windows. For a batch that
/// needs more requests than one window holds.
pub(super) async fn acquire_waiting(
    provider: Provider,
    api_key: &str,
    budget: (usize, Duration),
) -> bool {
    let (_, window) = budget;
    let give_up = Instant::now() + window * 2;
    while !acquire(provider, api_key, budget) {
        if Instant::now() >= give_up {
            return false;
        }
        tokio::time::sleep(window / 60).await;
    }
    true
}

fn acquire_at(now: Instant, provider: Provider, api_key: &str, budget: (usize, Duration)) -> bool {
    let (requests, window) = budget;
    if requests == 0 || window.is_zero() {
        return true;
    }
    let mut limiter = LIMITER.lock().unwrap_or_else(PoisonError::into_inner);
    let slots = limiter
        .slots
        .entry((provider, api_key.to_owned()))
        .or_default();
    let cutoff = now.checked_sub(window).unwrap_or(now);
    slots.retain(|slot| *slot >= cutoff);
    if slots.len() >= requests {
        return false;
    }
    slots.push_back(now);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_key(prefix: &str) -> String {
        format!("{prefix}-{}", uuid::Uuid::new_v4())
    }

    #[test]
    fn enforces_the_budget_per_provider_token_key() {
        let first = unique_key("first");
        let second = unique_key("second");
        let budget = (2, Duration::from_mins(1));
        assert!(acquire(Provider::Premiumize, &first, budget));
        assert!(acquire(Provider::Premiumize, &first, budget));
        assert!(!acquire(Provider::Premiumize, &first, budget));
        assert!(acquire(Provider::Premiumize, &second, budget));
        assert!(acquire(Provider::RealDebrid, &first, budget));
    }

    #[tokio::test]
    async fn a_batch_larger_than_the_budget_crosses_windows() {
        let key = unique_key("batch");
        let budget = (2, Duration::from_millis(60));
        for _ in 0..5 {
            assert!(acquire_waiting(Provider::RealDebrid, &key, budget).await);
        }
    }

    #[test]
    fn frees_slots_after_the_window_passes() {
        let key = unique_key("window");
        let window = Duration::from_mins(1);
        let budget = (1, window);
        let start = Instant::now();
        assert!(acquire_at(start, Provider::TorBox, &key, budget));
        assert!(!acquire_at(start + window, Provider::TorBox, &key, budget));
        let after = start + window + Duration::from_millis(1);
        assert!(acquire_at(after, Provider::TorBox, &key, budget));
    }

    #[test]
    fn provider_budgets_match_elixir() {
        assert_eq!(
            Provider::RealDebrid.rate_limit_budget(),
            (250, Duration::from_mins(1))
        );
        assert_eq!(
            Provider::AllDebrid.rate_limit_budget(),
            (600, Duration::from_mins(1))
        );
        assert_eq!(
            Provider::Premiumize.rate_limit_budget(),
            (30, Duration::from_mins(1))
        );
        assert_eq!(
            Provider::TorBox.rate_limit_budget(),
            (300, Duration::from_mins(1))
        );
    }
}
