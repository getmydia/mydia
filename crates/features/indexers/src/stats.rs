//! Per-indexer search metrics (`Mydia.Indexers.SearchStats`).

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::indexer_search_events;
use crate::error::IndexerError;

pub const RETENTION_DAYS: i64 = 14;
const MAX_MESSAGE: usize = 500;

/// One indexer's calls under one engine over a window
/// (`SearchStats.Summary`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerSearchStatsSummary)]
pub struct SearchStatsSummary {
    pub indexer_id: String,
    pub engine: Option<String>,
    pub attempts: i64,
    pub successes: i64,
    pub timeouts: i64,
    pub requests: i64,
    pub peak_per_minute: i64,
    pub rate_limited: i64,
    pub skipped: i64,
    pub p50_ms: Option<i64>,
    pub p90_ms: Option<i64>,
    pub avg_results: Option<f64>,
}

impl SearchStatsSummary {
    pub fn success_rate(&self) -> Option<f64> {
        (self.attempts > 0).then(|| self.successes as f64 / self.attempts as f64)
    }
}

/// Input for recording one indexer call.
#[derive(Debug, Clone)]
pub struct SearchEventInput<'a> {
    pub indexer_id: &'a str,
    pub indexer_name: &'a str,
    pub indexer_type: &'a str,
    pub engine: Option<&'a str>,
    pub kind: &'a str,
    pub outcome: &'a str,
    pub error_message: Option<&'a str>,
    pub duration_ms: i64,
    pub network_ms: Option<i64>,
    pub http_requests: Option<i32>,
    pub result_count: i64,
}

/// Record one event row. Failures are logged by the caller or ignored so
/// metrics never fail a search.
pub async fn record_event(
    db: &Db,
    input: SearchEventInput<'_>,
    now: DateTime<Utc>,
) -> Result<(), IndexerError> {
    let active = indexer_search_events::ActiveModel {
        id: sea_orm::Set(DbUuid(Uuid::new_v4())),
        indexer_id: sea_orm::Set(input.indexer_id.to_owned()),
        indexer_name: sea_orm::Set(input.indexer_name.to_owned()),
        indexer_type: sea_orm::Set(input.indexer_type.to_owned()),
        engine: sea_orm::Set(input.engine.map(str::to_owned)),
        kind: sea_orm::Set(input.kind.to_owned()),
        outcome: sea_orm::Set(input.outcome.to_owned()),
        error_message: sea_orm::Set(input.error_message.map(sanitize_message)),
        duration_ms: sea_orm::Set(i32::try_from(input.duration_ms.max(0)).unwrap_or(i32::MAX)),
        network_ms: sea_orm::Set(
            input
                .network_ms
                .map(|v| i32::try_from(v.max(0)).unwrap_or(i32::MAX)),
        ),
        result_count: sea_orm::Set(i32::try_from(input.result_count.max(0)).unwrap_or(i32::MAX)),
        inserted_at: sea_orm::Set(UtcMicros::new(now)),
        http_requests: sea_orm::Set(input.http_requests),
    };
    use sea_orm::ActiveModelTrait as _;
    active.insert(db.conn()).await?;
    Ok(())
}

fn sanitize_message(message: &str) -> String {
    let cleaned = message.replace('\0', "").replace('\u{FFFD}', "");
    cleaned.chars().take(MAX_MESSAGE).collect()
}

/// `SearchStats.summary/2`, one entry per indexer id, busiest first.
pub async fn summary(
    db: &Db,
    window: &str,
    kind: &str,
    now: DateTime<Utc>,
) -> Result<HashMap<String, Vec<SearchStatsSummary>>, IndexerError> {
    let seconds = match window {
        "week" => 7 * 86_400,
        _ => 86_400,
    };
    let since = now - Duration::seconds(seconds);
    let rows = indexer_search_events::Entity::find()
        .filter(indexer_search_events::Column::InsertedAt.gte(UtcMicros::new(since)))
        .filter(
            Condition::any()
                .add(indexer_search_events::Column::Kind.eq(kind))
                .add(indexer_search_events::Column::HttpRequests.gt(0)),
        )
        .all(db.conn())
        .await?;
    let mut grouped: HashMap<(String, Option<String>), Vec<indexer_search_events::Model>> =
        HashMap::new();
    for row in rows {
        grouped
            .entry((row.indexer_id.clone(), row.engine.clone()))
            .or_default()
            .push(row);
    }
    let mut by_indexer: HashMap<String, Vec<SearchStatsSummary>> = HashMap::new();
    for ((indexer_id, engine), rows) in grouped {
        let summary = build_summary(&indexer_id, engine.as_deref(), &rows, kind);
        by_indexer.entry(indexer_id).or_default().push(summary);
    }
    for summaries in by_indexer.values_mut() {
        summaries.sort_by(|a, b| b.attempts.cmp(&a.attempts));
    }
    Ok(by_indexer)
}

fn build_summary(
    indexer_id: &str,
    engine: Option<&str>,
    rows: &[indexer_search_events::Model],
    kind: &str,
) -> SearchStatsSummary {
    let kind_rows: Vec<&indexer_search_events::Model> =
        rows.iter().filter(|row| row.kind == kind).collect();
    let (skipped, sent): (Vec<_>, Vec<_>) = kind_rows
        .into_iter()
        .partition(|row| row.outcome.starts_with("skipped_"));
    let mut durations: Vec<i64> = sent.iter().map(|row| i64::from(row.duration_ms)).collect();
    durations.sort_unstable();
    let ok_rows: Vec<_> = sent
        .iter()
        .filter(|row| row.outcome == "ok")
        .copied()
        .collect();
    let attempts = sent.len() as i64;
    let successes = ok_rows.len() as i64;
    let timeouts = sent
        .iter()
        .filter(|row| row.outcome == "timeout" || row.outcome == "deadline")
        .count() as i64;
    let requests = rows
        .iter()
        .map(|row| i64::from(row.http_requests.unwrap_or(0)))
        .sum();
    let peak_per_minute = peak_per_minute(rows);
    let rate_limited = sent
        .iter()
        .filter(|row| row.outcome == "rate_limited")
        .count() as i64;
    let avg_results = if ok_rows.is_empty() {
        None
    } else {
        let sum: i64 = ok_rows.iter().map(|row| i64::from(row.result_count)).sum();
        Some(((sum as f64 / ok_rows.len() as f64) * 10.0).round() / 10.0)
    };
    SearchStatsSummary {
        indexer_id: indexer_id.to_owned(),
        engine: engine.map(str::to_owned),
        attempts,
        successes,
        timeouts,
        requests,
        peak_per_minute,
        rate_limited,
        skipped: skipped.len() as i64,
        p50_ms: percentile(&durations, 50),
        p90_ms: percentile(&durations, 90),
        avg_results,
    }
}

fn peak_per_minute(rows: &[indexer_search_events::Model]) -> i64 {
    let mut per_minute: HashMap<i64, i64> = HashMap::new();
    for row in rows {
        let minute = row.inserted_at.get().timestamp().div_euclid(60);
        *per_minute.entry(minute).or_insert(0) += i64::from(row.http_requests.unwrap_or(0));
    }
    per_minute.values().copied().max().unwrap_or(0)
}

fn percentile(sorted: &[i64], percent: i64) -> Option<i64> {
    if sorted.is_empty() {
        return None;
    }
    let n = i64::try_from(sorted.len()).unwrap_or(i64::MAX);
    let rank = (percent * n + 99) / 100;
    let index = usize::try_from((rank - 1).max(0))
        .unwrap_or(0)
        .min(sorted.len() - 1);
    Some(sorted[index])
}

/// Newest failed calls for one indexer.
pub async fn recent_failures(
    db: &Db,
    indexer_id: &str,
    limit: u64,
) -> Result<Vec<indexer_search_events::Model>, IndexerError> {
    Ok(indexer_search_events::Entity::find()
        .filter(indexer_search_events::Column::IndexerId.eq(indexer_id))
        .filter(indexer_search_events::Column::Outcome.ne("ok"))
        .order_by_desc(indexer_search_events::Column::InsertedAt)
        .limit(limit)
        .all(db.conn())
        .await?)
}

/// Delete rows older than the 14-day retention window; returns how many.
pub async fn prune(db: &Db, now: DateTime<Utc>) -> Result<u64, IndexerError> {
    let cutoff = now - Duration::days(RETENTION_DAYS);
    let result = indexer_search_events::Entity::delete_many()
        .filter(indexer_search_events::Column::InsertedAt.lt(UtcMicros::new(cutoff)))
        .exec(db.conn())
        .await?;
    let _ = Expr::value(0);
    Ok(result.rows_affected)
}
