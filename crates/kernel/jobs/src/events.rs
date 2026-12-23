//! Job lifecycle events on the [`mydia_events::EventBus`] (Elixir's
//! `[:oban, :job, :start | :stop]` telemetry that `/admin/jobs` follows).
//! Admins only.

use mydia_core::auth::Role;
use mydia_events::{Audience, Event};
use serde::Serialize;

use crate::JobState;

/// An attempt started.
#[derive(Debug, Clone, Serialize)]
pub struct JobStarted {
    pub id: i64,
    pub worker: String,
    pub queue: String,
    pub attempt: i32,
}

impl Event for JobStarted {
    const TOPIC: &'static str = "jobs.started";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// An attempt ended; `state` is the job's state afterwards.
#[derive(Debug, Clone, Serialize)]
pub struct JobFinished {
    pub id: i64,
    pub worker: String,
    pub queue: String,
    pub attempt: i32,
    pub state: JobState,
    pub duration_ms: u64,
    /// The recorded error, for an attempt that did not complete.
    pub error: Option<String>,
}

impl Event for JobFinished {
    const TOPIC: &'static str = "jobs.finished";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}
