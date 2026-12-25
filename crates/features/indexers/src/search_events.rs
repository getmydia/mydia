//! Search/download activity records (`Mydia.Events.search_*`,
//! `download_initiation_failed`), published as `ActivityRecord`s on the
//! `activity.record` topic.

use chrono::NaiveDate;
use mydia_core::auth::Role;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_events::{Audience, Event, EventBus};
use mydia_library::api_items::{ApiEpisode, ApiItem};
use serde::Serialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::backoff::BackoffInfo;

/// A search of one title, season or episode is over, however it ended
/// (`{:search_completed, media_item_id, stats}`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ItemSearchFinished {
    pub media_item_id: Uuid,
    /// Of a search of one season.
    pub season_number: Option<i64>,
    /// Of a search of one episode.
    pub episode_id: Option<Uuid>,
    pub indexers_searched: usize,
    pub results_found: usize,
    pub downloads_started: usize,
    pub error: Option<String>,
}

impl Event for ItemSearchFinished {
    const TOPIC: &'static str = "indexers.item_search_finished";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::User)
    }
}

/// Which item (and optional episode/season context) an event is about.
pub(crate) struct EventTarget<'a> {
    pub media: &'a ApiItem,
    pub episode: Option<&'a ApiEpisode>,
    /// Extra season context added to season-pack events.
    pub season_number: Option<i32>,
}

impl EventTarget<'_> {
    fn actor_id(&self) -> &'static str {
        match self.media.kind.as_str() {
            "movie" => "movie_search",
            "tv_show" => "tv_show_search",
            _ => "search",
        }
    }

    fn resource(&self) -> (&'static str, Uuid) {
        match self.episode {
            Some(episode) => ("episode", episode.id),
            None => ("media_item", self.media.id),
        }
    }

    fn metadata(&self, metadata: Value) -> Value {
        let mut map = Map::new();
        map.insert("title".to_owned(), json!(self.media.title));
        map.insert("media_type".to_owned(), json!(self.media.kind));
        if let Value::Object(extra) = metadata {
            map.extend(extra);
        }
        if let Some(episode) = self.episode {
            map.insert("episode_id".to_owned(), json!(episode.id));
            map.insert("season_number".to_owned(), json!(episode.season_number));
            map.insert("episode_number".to_owned(), json!(episode.episode_number));
        } else if let Some(season_number) = self.season_number {
            map.entry("season_number".to_owned())
                .or_insert_with(|| json!(season_number));
        }
        Value::Object(map)
    }

    fn publish(
        &self,
        events: &EventBus,
        kind: &str,
        category: &str,
        severity: Severity,
        metadata: Value,
    ) {
        let (resource_type, resource_id) = self.resource();
        events.publish(ActivityRecord {
            category: category.to_owned(),
            kind: kind.to_owned(),
            actor_type: Some("job".to_owned()),
            actor_id: Some(self.actor_id().to_owned()),
            resource_type: Some(resource_type.to_owned()),
            resource_id: Some(resource_id),
            severity,
            metadata: self.metadata(metadata),
        });
    }
}

/// `Mydia.Media.MinimumAvailability.record_skip/2`: an automatic search for a
/// movie waited for minimum availability.
pub(crate) fn skipped_unavailable(
    events: &EventBus,
    item: &ApiItem,
    level: &str,
    eligible_on: Option<NaiveDate>,
) {
    events.publish(ActivityRecord {
        category: "search".to_owned(),
        kind: "search.skipped_unavailable".to_owned(),
        actor_type: Some("job".to_owned()),
        actor_id: Some("movie_search".to_owned()),
        resource_type: Some("media_item".to_owned()),
        resource_id: Some(item.id),
        severity: Severity::Info,
        metadata: json!({
            "title": item.title,
            "media_type": item.kind,
            "level": level,
            "eligible_on": eligible_on.map(|date| date.format("%Y-%m-%d").to_string()),
        }),
    });
}

/// `Mydia.Events.search_completed/3`.
pub(crate) fn search_completed(events: &EventBus, target: &EventTarget<'_>, metadata: Value) {
    target.publish(
        events,
        "search.completed",
        "search",
        Severity::Info,
        metadata,
    );
}

/// `Mydia.Events.search_no_results/3`.
pub(crate) fn search_no_results(events: &EventBus, target: &EventTarget<'_>, metadata: Value) {
    target.publish(
        events,
        "search.no_results",
        "search",
        Severity::Warning,
        metadata,
    );
}

/// `Mydia.Events.search_filtered_out/3`.
pub(crate) fn search_filtered_out(events: &EventBus, target: &EventTarget<'_>, metadata: Value) {
    target.publish(
        events,
        "search.filtered_out",
        "search",
        Severity::Warning,
        metadata,
    );
}

/// `Mydia.Events.search_deferred/3`.
pub(crate) fn search_deferred(events: &EventBus, target: &EventTarget<'_>, metadata: Value) {
    target.publish(
        events,
        "search.deferred",
        "search",
        Severity::Info,
        metadata,
    );
}

/// `Mydia.Events.download_initiation_failed/4`: the `download.failed` record
/// for a failed grab, with `format_download_error/1`'s text for `reason`.
pub(crate) fn download_initiation_failed(
    events: &EventBus,
    target: &EventTarget<'_>,
    reason: &str,
    metadata: Value,
) {
    let reason = match reason {
        "no_clients_configured" => "No download clients configured",
        "only_extras" => "The release only had an extra in it, not the film",
        "already_imported" => "Already imported, without the missing episode",
        "blacklisted" => "The release is blocked",
        "no_suitable_client" => "No suitable download client found",
        other => other.strip_prefix("client_error: ").unwrap_or(other),
    };
    let mut map = Map::new();
    map.insert("error_reason".to_owned(), json!(reason));
    map.insert("error_message".to_owned(), json!(reason));
    if let Value::Object(extra) = metadata {
        map.extend(extra);
    }
    target.publish(
        events,
        "download.failed",
        "downloads",
        Severity::Error,
        Value::Object(map),
    );
}

/// `Mydia.Events.search_backoff_applied/4`.
pub(crate) fn search_backoff_applied(
    events: &EventBus,
    target: &EventTarget<'_>,
    reason: &str,
    info: &BackoffInfo,
) {
    let metadata = json!({
        "reason": reason,
        "failure_count": info.failure_count,
        "next_eligible_at": info.next_eligible_at.map(|at| at.to_rfc3339()),
        "backoff_duration_seconds": info.backoff_duration_seconds,
    });
    publish_backoff(
        events,
        target,
        "search.backoff_applied",
        Severity::Info,
        metadata,
    );
}

/// `Mydia.Events.search_backoff_reset/3`.
pub(crate) fn search_backoff_reset(
    events: &EventBus,
    target: &EventTarget<'_>,
    previous_count: i32,
) {
    let metadata = json!({"previous_failure_count": previous_count});
    publish_backoff(
        events,
        target,
        "search.backoff_reset",
        Severity::Info,
        metadata,
    );
}

fn publish_backoff(
    events: &EventBus,
    target: &EventTarget<'_>,
    kind: &str,
    severity: Severity,
    metadata: Value,
) {
    let (resource_type, resource_id) = if let Some(episode) = target.episode {
        ("episode", episode.id)
    } else if target.season_number.is_some() {
        ("season", target.media.id)
    } else {
        ("media_item", target.media.id)
    };
    events.publish(ActivityRecord {
        category: "search".to_owned(),
        kind: kind.to_owned(),
        actor_type: Some("job".to_owned()),
        actor_id: Some(target.actor_id().to_owned()),
        resource_type: Some(resource_type.to_owned()),
        resource_id: Some(resource_id),
        severity,
        metadata: target.metadata(metadata),
    });
}
