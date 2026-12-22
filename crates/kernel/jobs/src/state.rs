//! Oban's job state vocabulary (`oban_job_state` on Postgres, text on SQLite).

use std::borrow::Cow;
use std::fmt;

use sea_orm::Value;
use sea_orm::sea_query::{Enum, EnumTypeName, OptionEnum};
use serde::Serialize;

/// The Postgres enum type of `oban_jobs.state`.
pub(crate) const PG_STATE_TYPE: &str = "oban_job_state";

/// A job's state, as Oban (2.24) names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    /// Inserted but held back (Oban Pro workflows); never fetched here.
    Suspended,
    /// Waiting for `scheduled_at` (inserted with a schedule, or snoozed).
    Scheduled,
    /// Ready to run.
    Available,
    /// Running, or orphaned by a crash (see the boot reset).
    Executing,
    /// Failed and waiting for its backoff (`scheduled_at`).
    Retryable,
    Completed,
    /// Failed with no attempts left, or returned `Discard`.
    Discarded,
    Cancelled,
}

impl JobState {
    /// Every state, in `Oban.Job.states/0` order.
    pub const ALL: [JobState; 8] = [
        JobState::Suspended,
        JobState::Scheduled,
        JobState::Available,
        JobState::Executing,
        JobState::Retryable,
        JobState::Completed,
        JobState::Discarded,
        JobState::Cancelled,
    ];

    /// The stored text.
    pub const fn as_str(self) -> &'static str {
        match self {
            JobState::Suspended => "suspended",
            JobState::Scheduled => "scheduled",
            JobState::Available => "available",
            JobState::Executing => "executing",
            JobState::Retryable => "retryable",
            JobState::Completed => "completed",
            JobState::Discarded => "discarded",
            JobState::Cancelled => "cancelled",
        }
    }

    /// Parses the stored text.
    pub fn parse(text: &str) -> Option<JobState> {
        JobState::ALL.into_iter().find(|s| s.as_str() == text)
    }

    /// Whether the job is finished (`completed`, `discarded`, `cancelled`).
    pub const fn is_final(self) -> bool {
        matches!(
            self,
            JobState::Completed | JobState::Discarded | JobState::Cancelled
        )
    }

    /// The bound value: cast to `oban_job_state` on Postgres, text on SQLite.
    pub(crate) fn value(self) -> Value {
        Value::Enum(OptionEnum::Some(Box::new(Enum {
            type_name: EnumTypeName::from(PG_STATE_TYPE),
            value: Cow::Borrowed(self.as_str()),
        })))
    }
}

impl fmt::Display for JobState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_round_trip_their_text() {
        for state in JobState::ALL {
            assert_eq!(JobState::parse(state.as_str()), Some(state));
        }
        assert_eq!(JobState::parse("failed"), None);
    }
}
