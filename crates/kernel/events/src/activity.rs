//! Activity log records: what Elixir writes to its `events` table through
//! `Mydia.Events.create_event/1`. Slices publish an [`ActivityRecord`]; the
//! activity log (the `system` slice) stores it. Never pushed to clients: the
//! audience is [`Audience::Nobody`], and readers go through the activity API,
//! which applies its own visibility rules.

use serde::Serialize;
use uuid::Uuid;

use crate::{Audience, Event};

/// Elixir `Event` `severity`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

/// One activity log entry, in the `events` table's terms: `kind` is its
/// `type` column (`media_item.updated`), `metadata` its JSON map.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivityRecord {
    pub category: String,
    pub kind: String,
    /// `user`, `system` or `job`.
    pub actor_type: Option<String>,
    /// A user id, job name, or context name.
    pub actor_id: Option<String>,
    pub resource_type: Option<String>,
    pub resource_id: Option<Uuid>,
    pub severity: Severity,
    pub metadata: serde_json::Value,
}

impl Event for ActivityRecord {
    const TOPIC: &'static str = "activity.record";
    /// Elixir's writer accepts 10 000 queued events (`@max_mailbox`) before
    /// dropping; one bulk edit publishes a record per item.
    const MIN_CAPACITY: usize = 10_000;

    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use crate::EventBus;
    use serde_json::json;

    #[tokio::test]
    async fn activity_record_envelope_has_topic_and_nobody_audience() {
        let bus = EventBus::new(4);
        let mut all = bus.subscribe_all();
        let id = Uuid::new_v4();
        bus.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_item.updated".into(),
            actor_type: Some("user".into()),
            actor_id: Some("u".into()),
            resource_type: Some("media_item".into()),
            resource_id: Some(id),
            severity: Severity::Info,
            metadata: json!({"title": "T"}),
        });
        let envelope = all.recv().await.unwrap();
        assert_eq!(envelope.topic, "activity.record");
        assert_eq!(envelope.audience, Audience::Nobody);
        assert_eq!(envelope.payload["severity"], "info");
        assert_eq!(envelope.payload["resource_id"], id.to_string());
    }
}
