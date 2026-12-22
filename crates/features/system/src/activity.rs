//! The activity feed (`MydiaWeb.ActivityLive.Index` over
//! `Mydia.Events.list_visible_events/2`): the registered event types, record
//! validation (`Mydia.Events.Event.changeset/2`), the stored-row view and
//! the feed query.

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone as _, Utc};
use chrono_tz::Tz;
use mydia_core::auth::Principal;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::ActivityRecord;
use mydia_events::{Audience, Event};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, DatabaseTransaction, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::events;
use crate::{System, SystemError, visibility};

/// Every registered event type, in the order of `Mydia.Events.Presentation`'s
/// `@entries` (`lib/mydia/events/presentation.ex` lines 49-357 at the
/// tracked commit). A record of any other type is not stored.
pub const KNOWN_TYPES: [&str; 51] = [
    "media_item.added",
    "media_item.updated",
    "media_item.removed",
    "media_item.monitoring_changed",
    "media_item.episodes_refreshed",
    "media_item.episode_titles_updated",
    "media_item.duplicate_provider_id",
    "media_file.imported",
    "media_file.upgraded",
    "media_file.upgrade_rejected",
    "media_item.library_moved",
    "media_item.library_move_failed",
    "media_file.pruned",
    "media_file.returned_to_review",
    "media_file.prune_undone",
    "download.initiated",
    "download.adopted",
    "download.completed",
    "download.failed",
    "download.cancelled",
    "download.paused",
    "download.resumed",
    "download.stalled",
    "download.unstalled",
    "download.auto_reject_suppressed",
    "download.cleared",
    "media_request.created",
    "media_request.approved",
    "media_request.rejected",
    "job.executed",
    "job.failed",
    "search.started",
    "search.completed",
    "search.no_results",
    "search.filtered_out",
    "search.deferred",
    "search.skipped_unavailable",
    "search.identity_shadow",
    "search.error",
    "search.backoff_applied",
    "search.backoff_reset",
    "plugin.http_request",
    "plugin.update_available",
    "playback.started",
    "playback.progressed",
    "playback.paused",
    "playback.finished",
    "playback.unwatched",
    "smart_space.cleanup",
    "smart_space.run",
    "smart_space.misconfigured",
];

/// Types recorded but kept out of the feed (`feed?: false`,
/// `Presentation.feed_hidden_types/0`).
pub const FEED_HIDDEN_TYPES: [&str; 2] = ["plugin.http_request", "smart_space.run"];

/// Elixir `Event` `@actor_types`.
const ACTOR_TYPES: [&str; 3] = ["user", "system", "job"];

/// Rows per feed page (`@page_size`).
pub const PAGE_SIZE: usize = 50;

/// Rows fetched per page: one more than shown, to tell whether more follow.
const FETCH: u64 = 51;

/// `^[a-z_]+$`.
fn is_snake(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// Checks a record as `Event.changeset/2` does, after Ecto's cast turns
/// empty strings into `nil`. The error names the field, like the changeset.
pub fn validate(record: &ActivityRecord) -> Result<(), String> {
    if record.category.is_empty() {
        return Err("category: can't be blank".to_owned());
    }
    if record.kind.is_empty() {
        return Err("type: can't be blank".to_owned());
    }
    if !is_snake(&record.category) {
        return Err("category: must be lowercase with underscores".to_owned());
    }
    let well_formed = record
        .kind
        .split_once('.')
        .is_some_and(|(a, b)| is_snake(a) && is_snake(b));
    if !well_formed {
        return Err("type: must be format: category.action".to_owned());
    }
    if !KNOWN_TYPES.contains(&record.kind.as_str()) {
        return Err(
            "type: is not a registered event type; add it to Mydia.Events.Presentation".to_owned(),
        );
    }
    let actor_type = record.actor_type.as_deref().filter(|t| !t.is_empty());
    if let Some(t) = actor_type
        && !ACTOR_TYPES.contains(&t)
    {
        return Err("actor_type: is invalid".to_owned());
    }
    if actor_type.is_some() && record.actor_id.as_deref().is_none_or(str::is_empty) {
        return Err("actor_id: must be provided when actor_type is set".to_owned());
    }
    // `JsonMapType.cast/1` takes a map or nil.
    if !(record.metadata.is_object() || record.metadata.is_null()) {
        return Err("metadata: is invalid".to_owned());
    }
    Ok(())
}

/// The `events` row for a valid record, stamped `now` (whole seconds); `Err`
/// is the changeset message from [`validate`].
pub(crate) fn row_for(
    record: &ActivityRecord,
    now: DateTime<Utc>,
) -> Result<events::Model, String> {
    validate(record)?;
    let blank_to_none = |v: &Option<String>| v.clone().filter(|s| !s.is_empty());
    let metadata = if record.metadata.is_null() {
        "{}".to_owned()
    } else {
        record.metadata.to_string()
    };
    Ok(events::Model {
        id: DbUuid(Uuid::new_v4()),
        category: record.category.clone(),
        r#type: record.kind.clone(),
        actor_type: blank_to_none(&record.actor_type),
        actor_id: blank_to_none(&record.actor_id),
        resource_type: blank_to_none(&record.resource_type),
        resource_id: record.resource_id.map(DbUuid),
        severity: record.severity.as_str().to_owned(),
        metadata: Some(metadata),
        inserted_at: UtcSeconds::new(now),
    })
}

/// One stored activity entry. The SPA renders the title and icon from
/// `type` with the Elixir presentation table.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ActivityView {
    pub id: Uuid,
    pub category: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// `user`, `system` or `job`.
    pub actor_type: Option<String>,
    pub actor_id: Option<String>,
    /// Who acted, as the feed shows it (`format_actor/1`): `User`,
    /// `System`, or the job's name. English msgids for known names.
    pub actor_label: String,
    pub resource_type: Option<String>,
    pub resource_id: Option<Uuid>,
    /// `info`, `warning` or `error`.
    pub severity: String,
    #[schema(value_type = Object)]
    pub metadata: Value,
    pub inserted_at: DateTime<Utc>,
}

impl From<events::Model> for ActivityView {
    fn from(m: events::Model) -> Self {
        // `JsonMapType.load/1`: nil and "" are `%{}`.
        let metadata = m
            .metadata
            .as_deref()
            .filter(|s| !s.is_empty())
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        ActivityView {
            id: m.id.0,
            actor_label: actor_label(m.actor_type.as_deref(), m.actor_id.as_deref()),
            category: m.category,
            kind: m.r#type,
            actor_type: m.actor_type,
            actor_id: m.actor_id,
            resource_type: m.resource_type,
            resource_id: m.resource_id.map(|id| id.0),
            severity: m.severity,
            metadata,
            inserted_at: m.inserted_at.get(),
        }
    }
}

/// `ActivityLive.Index.format_actor/1` and `format_job_name/1`.
pub fn actor_label(actor_type: Option<&str>, actor_id: Option<&str>) -> String {
    match actor_type {
        Some("user") => "User".to_owned(),
        Some("system") | None => "System".to_owned(),
        Some("job") => job_name(actor_id),
        Some(_) => "Unknown".to_owned(),
    }
}

fn job_name(actor_id: Option<&str>) -> String {
    let Some(id) = actor_id else {
        return "Job".to_owned();
    };
    match id {
        "movie_search" => return "Movie Search".to_owned(),
        "tv_show_search" => return "TV Search".to_owned(),
        "episode_search" => return "Episode Search".to_owned(),
        "season_search" => return "Season Search".to_owned(),
        "metadata_sync" => return "Metadata Sync".to_owned(),
        "library_scan" => return "Library Scan".to_owned(),
        _ => {}
    }
    // "Mydia.Jobs.TvShowSearch" -> "TvShowSearch"; snake_case and CamelCase
    // become capitalized words.
    let name = id.rsplit('.').next().unwrap_or(id).replace('_', " ");
    let mut spaced = String::with_capacity(name.len() + 4);
    let mut prev_lower = false;
    for c in name.chars() {
        if prev_lower && c.is_ascii_uppercase() {
            spaced.push(' ');
        }
        prev_lower = c.is_ascii_lowercase();
        spaced.push(c);
    }
    spaced
        .split_whitespace()
        .map(capitalize)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Elixir `String.capitalize/1`: first letter upper, the rest lower.
fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect()
    })
}

/// A stored activity entry, published after the recorder inserts it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivityCreated {
    pub event: ActivityView,
}

impl Event for ActivityCreated {
    const TOPIC: &'static str = "activity.created";

    fn audience(&self) -> Audience {
        visibility::audience(&self.event)
    }
}

/// Feed filter chips (`@chips`). `all` clears the filter and `errors`
/// filters on severity; the rest are categories.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ActivityCategory {
    #[default]
    All,
    Media,
    Downloads,
    Requests,
    Search,
    System,
    Playback,
    Plugin,
    Errors,
}

impl ActivityCategory {
    pub const ALL: [ActivityCategory; 9] = [
        Self::All,
        Self::Media,
        Self::Downloads,
        Self::Requests,
        Self::Search,
        Self::System,
        Self::Playback,
        Self::Plugin,
        Self::Errors,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Media => "media",
            Self::Downloads => "downloads",
            Self::Requests => "requests",
            Self::Search => "search",
            Self::System => "system",
            Self::Playback => "playback",
            Self::Plugin => "plugin",
            Self::Errors => "errors",
        }
    }

    /// The chip for `s`; anything unrecognised is `all`.
    pub fn parse_or_default(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .unwrap_or_default()
    }
}

/// Feed date presets (`ActivityLive.DateFilter`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = ActivityDatePreset)]
pub enum DatePreset {
    Today,
    Yesterday,
    Week,
    Month,
    #[default]
    All,
}

impl DatePreset {
    /// The preset for `s`; anything unrecognised is `all`.
    pub fn parse_or_default(s: &str) -> Self {
        match s {
            "today" => Self::Today,
            "yesterday" => Self::Yesterday,
            "week" => Self::Week,
            "month" => Self::Month,
            _ => Self::All,
        }
    }

    /// `[since, until)` bounds (`DateFilter.opts/3`): `today` and
    /// `yesterday` are calendar days in `zone` (local midnights as UTC),
    /// `week` and `month` rolling windows of 7 and 30 days.
    pub fn bounds(
        self,
        now: DateTime<Utc>,
        zone: Option<&str>,
    ) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
        match self {
            Self::Today => (Some(start_of_day(now, zone, 0)), None),
            Self::Yesterday => (
                Some(start_of_day(now, zone, -1)),
                Some(start_of_day(now, zone, 0)),
            ),
            Self::Week => (Some(now - Duration::days(7)), None),
            Self::Month => (Some(now - Duration::days(30)), None),
            Self::All => (None, None),
        }
    }
}

/// The UTC instant of local midnight `offset` days from today in `zone`; an
/// unknown zone or none is UTC.
fn start_of_day(now: DateTime<Utc>, zone: Option<&str>, offset: i64) -> DateTime<Utc> {
    let tz = zone.and_then(|z| z.parse::<Tz>().ok());
    let today = tz.map_or_else(
        || now.date_naive(),
        |tz| now.with_timezone(&tz).date_naive(),
    );
    let day = today + Duration::days(offset);
    match tz {
        Some(tz) => local_midnight(tz, day),
        None => day.and_time(NaiveTime::MIN).and_utc(),
    }
}

/// `DateFilter.midnight_utc/2`: an ambiguous midnight is the earlier
/// instant; one in a gap is the first instant after the gap.
fn local_midnight(tz: Tz, day: NaiveDate) -> DateTime<Utc> {
    let midnight = day.and_time(NaiveTime::MIN);
    if let Some(at) = tz.from_local_datetime(&midnight).earliest() {
        return at.with_timezone(&Utc);
    }
    (1..=24 * 60)
        .map(|m| midnight + Duration::minutes(m))
        .find_map(|t| tz.from_local_datetime(&t).earliest())
        .map_or_else(|| midnight.and_utc(), |at| at.with_timezone(&Utc))
}

/// A feed request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActivityQuery {
    pub category: ActivityCategory,
    pub date: DatePreset,
    /// Only what happened to this media item (the detail page's history,
    /// `Events.get_visible_resource_events/4`).
    pub media_item: Option<Uuid>,
    /// Rows to skip.
    pub offset: u64,
}

/// One feed page.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ActivityPage {
    /// Newest first, at most 50.
    pub items: Vec<ActivityView>,
    /// Whether another page follows.
    pub has_more: bool,
    /// The filter chips this viewer may use (`filter_chips/1`): every one,
    /// or for guests `all`, `media` and `playback`.
    pub categories: Vec<ActivityCategory>,
}

impl System {
    /// Stores one activity record as an `events` row in the caller's
    /// transaction, as Elixir's `Events.create_event/1` does when called
    /// inside `Repo.transaction/2`. The record is validated like
    /// `Event.changeset/2` (an invalid one is `Invalid` and writes nothing);
    /// the row commits or rolls back with the caller. The returned view is
    /// what the caller publishes as [`ActivityCreated`] once the transaction
    /// commits.
    pub async fn record_activity_in(
        &self,
        txn: &DatabaseTransaction,
        record: &ActivityRecord,
    ) -> Result<ActivityView, SystemError> {
        let row = row_for(record, self.clock.now()).map_err(SystemError::Invalid)?;
        let inserted = row.into_active_model().insert(txn).await?;
        Ok(ActivityView::from(inserted))
    }

    /// One page of the activity feed `p` may read, newest first
    /// (`inserted_at desc, id desc`), without the feed-hidden types.
    pub async fn activity(
        &self,
        p: &Principal,
        q: ActivityQuery,
    ) -> Result<ActivityPage, SystemError> {
        let mut find = events::Entity::find().filter(visibility::scope(p));
        match q.category {
            ActivityCategory::All => {}
            ActivityCategory::Errors => {
                find = find.filter(events::Column::Severity.eq("error"));
            }
            category => find = find.filter(events::Column::Category.eq(category.as_str())),
        }
        if let Some(id) = q.media_item {
            find = find
                .filter(events::Column::ResourceType.eq("media_item"))
                .filter(events::Column::ResourceId.eq(DbUuid(id)));
        }
        let (since, until) = q.date.bounds(self.clock.now(), p.time_zone.as_deref());
        if let Some(since) = since {
            find = find.filter(events::Column::InsertedAt.gte(UtcSeconds::new(since)));
        }
        if let Some(until) = until {
            find = find.filter(events::Column::InsertedAt.lt(UtcSeconds::new(until)));
        }
        let rows = find
            .filter(events::Column::Type.is_not_in(FEED_HIDDEN_TYPES))
            .order_by_desc(events::Column::InsertedAt)
            .order_by_desc(events::Column::Id)
            .limit(FETCH)
            .offset(q.offset)
            .all(self.db.conn())
            .await?;
        let has_more = rows.len() > PAGE_SIZE;
        let items = rows
            .into_iter()
            .take(PAGE_SIZE)
            .map(ActivityView::from)
            .collect();
        Ok(ActivityPage {
            items,
            has_more,
            categories: visibility::categories(p),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    #[test]
    fn job_names_match_format_job_name() {
        assert_eq!(actor_label(Some("job"), None), "Job");
        assert_eq!(
            actor_label(Some("job"), Some("tv_show_search")),
            "TV Search"
        );
        assert_eq!(
            actor_label(Some("job"), Some("Mydia.Jobs.TvShowSearch")),
            "Tv Show Search"
        );
        assert_eq!(
            actor_label(Some("job"), Some("download_monitor")),
            "Download Monitor"
        );
        assert_eq!(actor_label(Some("user"), Some("x")), "User");
        assert_eq!(actor_label(None, None), "System");
    }

    #[test]
    fn midnight_in_a_dst_gap_is_the_first_instant_after_it() {
        // Santiago skipped 2026-09-06 00:00-01:00 (clocks to UTC-3).
        let tz: Tz = "America/Santiago".parse().unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 9, 6).unwrap();
        assert_eq!(
            local_midnight(tz, day),
            Utc.with_ymd_and_hms(2026, 9, 6, 4, 0, 0).unwrap()
        );
    }
}
