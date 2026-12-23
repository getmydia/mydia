//! Oban's unique job options (`unique:` on a worker or at insert).
//!
//! A unique job is inserted only when no existing row matches it: same
//! values for every field in [`Unique::fields`] (for `args` and `meta`, only
//! the [`Unique::keys`] when given), in one of [`Unique::states`], with its
//! [`Unique::timestamp`] within [`Unique::period`] of now. Otherwise the insert
//! returns the existing row with `conflict: true`.
//!
//! Defaults are Oban 2.24's `@unique_defaults`: period 60 s, fields `args`,
//! `queue`, `worker`, no keys, states `:successful`, timestamp `inserted_at`.
//!
//! | Elixir                                              | Rust |
//! |-----------------------------------------------------|------|
//! | `unique: [period: 300]`                             | `Unique::new().period(300)` |
//! | `unique: true` / `period: :infinity`                | `Unique::new().infinity()` |
//! | `keys: [:media_item_id]`                            | `.keys(&["media_item_id"])` |
//! | `fields: [:worker, :args]`                          | `.fields(&[UniqueField::Worker, UniqueField::Args])` |
//! | `states: :incomplete` / `:all`                      | `.states(UniqueStates::Incomplete)` / `UniqueStates::All` |
//! | `states: [:available, :scheduled]`                  | `.states(UniqueStates::List(&[JobState::Available, JobState::Scheduled]))` |
//! | `timestamp: :scheduled_at`                          | `.timestamp(UniqueTimestamp::ScheduledAt)` |

use crate::JobState;

/// A field compared by a unique check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UniqueField {
    Args,
    Meta,
    Queue,
    Worker,
}

impl UniqueField {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            UniqueField::Args => "args",
            UniqueField::Meta => "meta",
            UniqueField::Queue => "queue",
            UniqueField::Worker => "worker",
        }
    }
}

/// How far back a unique check looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Period {
    Seconds(u64),
    /// `:infinity`: any age.
    Infinity,
}

/// The states a unique check considers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UniqueStates {
    /// Oban's default: every state but `cancelled` and `discarded`.
    Successful,
    /// `suspended available scheduled executing retryable`.
    Incomplete,
    /// `scheduled`.
    Scheduled,
    /// Every state.
    All,
    /// An explicit list.
    List(&'static [JobState]),
}

impl UniqueStates {
    /// The states, as `Oban.Job.unique_states/1` lists them.
    pub fn states(self) -> Vec<JobState> {
        use JobState::{
            Available, Cancelled, Completed, Discarded, Executing, Retryable, Scheduled, Suspended,
        };
        match self {
            UniqueStates::Successful => {
                vec![
                    Suspended, Available, Scheduled, Executing, Retryable, Completed,
                ]
            }
            UniqueStates::Incomplete => vec![Suspended, Available, Scheduled, Executing, Retryable],
            UniqueStates::Scheduled => vec![Scheduled],
            UniqueStates::All => vec![
                Suspended, Scheduled, Available, Executing, Retryable, Completed, Discarded,
                Cancelled,
            ],
            UniqueStates::List(list) => list.to_vec(),
        }
    }
}

/// The timestamp a unique period is measured on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UniqueTimestamp {
    InsertedAt,
    ScheduledAt,
}

/// Unique options. Build in a `const` with [`Unique::new`] and the setters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Unique {
    pub period: Period,
    pub fields: &'static [UniqueField],
    /// Compare only these keys of `args`/`meta` (empty: the whole map).
    pub keys: &'static [&'static str],
    pub states: UniqueStates,
    pub timestamp: UniqueTimestamp,
}

impl Default for Unique {
    fn default() -> Self {
        Unique::new()
    }
}

impl Unique {
    /// Oban's defaults: 60 s, fields `args queue worker`, states `:successful`.
    pub const fn new() -> Self {
        Unique {
            period: Period::Seconds(60),
            fields: &[UniqueField::Args, UniqueField::Queue, UniqueField::Worker],
            keys: &[],
            states: UniqueStates::Successful,
            timestamp: UniqueTimestamp::InsertedAt,
        }
    }

    /// `period: seconds`.
    #[must_use]
    pub const fn period(mut self, seconds: u64) -> Self {
        self.period = Period::Seconds(seconds);
        self
    }

    /// `period: :infinity` (also what `unique: true` means).
    #[must_use]
    pub const fn infinity(mut self) -> Self {
        self.period = Period::Infinity;
        self
    }

    #[must_use]
    pub const fn fields(mut self, fields: &'static [UniqueField]) -> Self {
        self.fields = fields;
        self
    }

    #[must_use]
    pub const fn keys(mut self, keys: &'static [&'static str]) -> Self {
        self.keys = keys;
        self
    }

    #[must_use]
    pub const fn states(mut self, states: UniqueStates) -> Self {
        self.states = states;
        self
    }

    #[must_use]
    pub const fn timestamp(mut self, timestamp: UniqueTimestamp) -> Self {
        self.timestamp = timestamp;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_obans() {
        let u = Unique::new();
        assert_eq!(u.period, Period::Seconds(60));
        assert_eq!(
            u.fields,
            &[UniqueField::Args, UniqueField::Queue, UniqueField::Worker]
        );
        assert!(u.keys.is_empty());
        assert_eq!(u.states, UniqueStates::Successful);
        assert_eq!(u.timestamp, UniqueTimestamp::InsertedAt);
    }

    #[test]
    fn state_groups_match_oban() {
        let names = |s: UniqueStates| -> Vec<&str> {
            s.states().into_iter().map(JobState::as_str).collect()
        };
        assert_eq!(
            names(UniqueStates::Incomplete),
            [
                "suspended",
                "available",
                "scheduled",
                "executing",
                "retryable"
            ]
        );
        assert_eq!(
            names(UniqueStates::Successful),
            [
                "suspended",
                "available",
                "scheduled",
                "executing",
                "retryable",
                "completed"
            ]
        );
        assert_eq!(names(UniqueStates::All).len(), 8);
        assert_eq!(names(UniqueStates::Scheduled), ["scheduled"]);
    }
}
