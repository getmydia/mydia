//! `Mydia.Subtitles.Health`: a per-provider-type circuit breaker driven by
//! the searches users run. Three consecutive failures open the circuit for
//! five minutes; afterwards one request is admitted and its outcome closes
//! or reopens it. In memory: a restart forgets it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::providers::ProviderType;

const FAILURE_THRESHOLD: u32 = 3;
const COOLDOWN: Duration = Duration::from_mins(5);

#[derive(Debug, Clone, Copy)]
struct Entry {
    failures: u32,
    opened_at: Option<Instant>,
}

/// The circuit states of every provider type.
#[derive(Debug, Default)]
pub struct Health {
    state: Mutex<HashMap<ProviderType, Entry>>,
}

impl Health {
    /// The process-wide instance (Elixir's named `GenServer`).
    pub fn global() -> Arc<Health> {
        static GLOBAL: OnceLock<Arc<Health>> = OnceLock::new();
        GLOBAL.get_or_init(|| Arc::new(Health::default())).clone()
    }

    fn with<T>(&self, f: impl FnOnce(&mut HashMap<ProviderType, Entry>) -> T) -> T {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }

    /// A successful search closes the circuit.
    pub fn record_success(&self, kind: ProviderType) {
        self.with(|s| s.remove(&kind));
    }

    /// A failed search; the third in a row opens the circuit.
    pub fn record_failure(&self, kind: ProviderType) {
        self.with(|s| {
            let failures = s.get(&kind).map_or(0, |e| e.failures) + 1;
            let opened_at = if failures >= FAILURE_THRESHOLD {
                tracing::warn!(provider = %kind, failures, "Subtitle provider circuit opened");
                Some(Instant::now())
            } else {
                None
            };
            s.insert(
                kind,
                Entry {
                    failures,
                    opened_at,
                },
            );
        });
    }

    /// False while the circuit is open and its cooldown has not elapsed.
    pub fn available(&self, kind: ProviderType) -> bool {
        self.with(|s| match s.get(&kind).and_then(|e| e.opened_at) {
            None => true,
            Some(at) => at.elapsed() >= COOLDOWN,
        })
    }

    /// Clears a provider's state.
    pub fn reset(&self, kind: ProviderType) {
        self.with(|s| s.remove(&kind));
    }

    /// Test seam: ages the cooldown out.
    pub fn expire_cooldown(&self, kind: ProviderType) {
        self.with(|s| {
            if let Some(entry) = s.get_mut(&kind)
                && entry.opened_at.is_some()
            {
                entry.opened_at = Instant::now().checked_sub(COOLDOWN + Duration::from_millis(1));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_failures_open_then_cooldown_admits() {
        let h = Health::default();
        let t = ProviderType::Gestdown;
        h.record_failure(t);
        h.record_failure(t);
        assert!(h.available(t));
        h.record_failure(t);
        assert!(!h.available(t));
        assert!(h.available(ProviderType::Relay));
        h.expire_cooldown(t);
        assert!(h.available(t));
        h.record_success(t);
        h.record_failure(t);
        assert!(h.available(t));
    }
}
