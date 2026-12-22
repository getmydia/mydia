//! A stored job row and a job to insert.

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{JobState, Unique};

/// One `oban_jobs` row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Job {
    pub id: i64,
    pub state: JobState,
    pub queue: String,
    /// The Elixir worker module name (`Mydia.Jobs.LibraryScanner`).
    pub worker: String,
    /// A JSON object (Oban's `args`).
    pub args: Value,
    /// A JSON object (Oban's `meta`; `{}` when the Postgres column is NULL).
    pub meta: Value,
    pub tags: Vec<String>,
    /// The stored error entries, as stored (see [`Job::error_entries`]).
    pub errors: Vec<Value>,
    /// Attempts started so far, including the running one.
    pub attempt: i32,
    pub max_attempts: i32,
    pub priority: i32,
    pub inserted_at: DateTime<Utc>,
    pub scheduled_at: DateTime<Utc>,
    pub attempted_at: Option<DateTime<Utc>>,
    /// `[node]` (SQLite, Oban Lite) or `[node, producer uuid]` (Postgres,
    /// Oban Basic); empty when never attempted.
    pub attempted_by: Vec<String>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub discarded_at: Option<DateTime<Utc>>,
}

/// One entry of a job's `errors`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorEntry {
    pub attempt: i64,
    /// ISO 8601 text, as stored.
    pub at: String,
    pub error: String,
}

impl Job {
    /// The error entries, decoded. Oban's Lite engine (SQLite) appends each
    /// entry as a JSON-encoded string inside the array; Basic (Postgres)
    /// stores objects. Both shapes are read; unreadable entries are skipped.
    pub fn error_entries(&self) -> Vec<ErrorEntry> {
        self.errors.iter().filter_map(decode_error_entry).collect()
    }

    /// An `args` value by key.
    pub fn arg(&self, key: &str) -> Option<&Value> {
        self.args.get(key)
    }
}

fn decode_error_entry(value: &Value) -> Option<ErrorEntry> {
    let object = match value {
        Value::String(text) => serde_json::from_str::<Value>(text).ok()?,
        other => other.clone(),
    };
    Some(ErrorEntry {
        attempt: object.get("attempt")?.as_i64()?,
        at: object.get("at")?.as_str()?.to_owned(),
        error: object.get("error")?.as_str()?.to_owned(),
    })
}

/// When a new job may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Schedule {
    Now,
    At(DateTime<Utc>),
    In(TimeDelta),
}

/// A job to insert, usually built with [`crate::WorkerDef::new_job`], which
/// fills the worker's queue, `max_attempts`, priority and unique options.
/// Each setter overrides one of them for this insert.
#[derive(Debug, Clone, PartialEq)]
pub struct NewJob {
    pub(crate) worker: String,
    pub(crate) queue: String,
    pub(crate) args: Value,
    pub(crate) meta: Value,
    pub(crate) tags: Vec<String>,
    pub(crate) max_attempts: i32,
    pub(crate) priority: i32,
    pub(crate) schedule: Schedule,
    pub(crate) unique: Option<Unique>,
}

impl NewJob {
    /// A job for `worker` with Oban's defaults (queue `default`, 20 attempts,
    /// priority 0, not unique). `args` that is not a JSON object is stored
    /// as `{}`, as Oban requires a map.
    pub fn new(worker: impl Into<String>, args: Value) -> Self {
        NewJob {
            worker: worker.into(),
            queue: "default".to_owned(),
            args: object_or_empty(args),
            meta: Value::Object(Map::new()),
            tags: Vec::new(),
            max_attempts: 20,
            priority: 0,
            schedule: Schedule::Now,
            unique: None,
        }
    }

    #[must_use]
    pub fn queue(mut self, queue: impl Into<String>) -> Self {
        self.queue = queue.into();
        self
    }

    /// Clamped to at least 1 (the table's `positive_max_attempts` check).
    #[must_use]
    pub fn max_attempts(mut self, max_attempts: i32) -> Self {
        self.max_attempts = max_attempts.max(1);
        self
    }

    #[must_use]
    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Replaces `meta` (a JSON object; anything else is stored as `{}`).
    #[must_use]
    pub fn meta(mut self, meta: Value) -> Self {
        self.meta = object_or_empty(meta);
        self
    }

    /// Oban normalizes tags: trimmed, lowercased, empty ones dropped, deduplicated.
    #[must_use]
    pub fn tags<I, S>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out: Vec<String> = Vec::new();
        for tag in tags {
            let tag = tag.as_ref().trim().to_lowercase();
            if !tag.is_empty() && !out.contains(&tag) {
                out.push(tag);
            }
        }
        self.tags = out;
        self
    }

    /// `scheduled_at:` the job is inserted `scheduled` and promoted to
    /// `available` once `at` has passed (even when `at` is already past).
    #[must_use]
    pub fn scheduled_at(mut self, at: DateTime<Utc>) -> Self {
        self.schedule = Schedule::At(at);
        self
    }

    /// `schedule_in:` seconds from the insert's clock reading.
    #[must_use]
    pub fn schedule_in(mut self, seconds: i64) -> Self {
        self.schedule = Schedule::In(TimeDelta::seconds(seconds));
        self
    }

    /// Overrides the worker's unique options for this insert.
    #[must_use]
    pub fn unique(mut self, unique: Unique) -> Self {
        self.unique = Some(unique);
        self
    }

    /// Inserts without a unique check, whatever the worker declares.
    #[must_use]
    pub fn no_unique(mut self) -> Self {
        self.unique = None;
        self
    }

    pub fn worker_name(&self) -> &str {
        &self.worker
    }

    pub fn args(&self) -> &Value {
        &self.args
    }

    pub fn queue_name(&self) -> &str {
        &self.queue
    }

    /// The unique options this insert will use.
    pub fn unique_options(&self) -> Option<&Unique> {
        self.unique.as_ref()
    }

    pub(crate) fn scheduled_for(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self.schedule {
            Schedule::Now => None,
            Schedule::At(at) => Some(at),
            Schedule::In(delta) => Some(now + delta),
        }
    }
}

fn object_or_empty(value: Value) -> Value {
    match value {
        Value::Object(_) => value,
        _ => Value::Object(Map::new()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn tags_are_normalized_like_oban() {
        let job = NewJob::new("W", json!({})).tags([" A ", "b", "a", ""]);
        assert_eq!(job.tags, ["a", "b"]);
    }

    #[test]
    fn non_object_args_become_empty() {
        assert_eq!(NewJob::new("W", json!([1])).args, json!({}));
    }

    #[test]
    fn reads_both_error_shapes() {
        let entry = json!({"at": "2026-01-01T00:00:00.000000Z", "attempt": 1, "error": "boom"});
        let job = Job {
            id: 1,
            state: JobState::Retryable,
            queue: "default".into(),
            worker: "W".into(),
            args: json!({}),
            meta: json!({}),
            tags: vec![],
            errors: vec![entry.clone(), Value::String(entry.to_string()), json!(3)],
            attempt: 1,
            max_attempts: 3,
            priority: 0,
            inserted_at: DateTime::UNIX_EPOCH,
            scheduled_at: DateTime::UNIX_EPOCH,
            attempted_at: None,
            attempted_by: vec![],
            cancelled_at: None,
            completed_at: None,
            discarded_at: None,
        };
        let entries = job.error_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], entries[1]);
        assert_eq!(entries[0].error, "boom");
    }
}
