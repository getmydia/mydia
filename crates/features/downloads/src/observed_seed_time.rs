//! Seed time Mydia counts itself (`Mydia.Downloads.ObservedSeedTime`).
//!
//! Each `Mydia.Jobs.DownloadMonitor` pass records the time between two
//! consecutive passes that both saw a download under a seeding goal seeding
//! when its client reports no seed time, into
//! `download.metadata["observed_seeding"]`.

use chrono::{DateTime, Utc};
use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _, sea_query};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::built_in::config::SeedingTarget;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::DownloadView;
use crate::seeding_goal::{currently_seeding, goal_applies, target_for};
use crate::service::Downloads;

pub(crate) const KEY: &str = "observed_seeding";
const MAX_STEP_SECONDS: i64 = 360;

/// Seconds Mydia has seen the download seeding, or `None` when it never counted.
#[must_use]
pub(crate) fn seconds(metadata: &Value) -> Option<i64> {
    metadata
        .get(KEY)?
        .get("seconds")?
        .as_i64()
        .filter(|seconds| *seconds >= 0)
}

fn iso(now: DateTime<Utc>) -> String {
    now.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn parse_iso(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|parsed| parsed.with_timezone(&Utc))
}

/// `ObservedSeedTime.step/3`: the next tracking entry, given the previous one
/// (or `None`), whether the client reports the torrent seeding now, and the
/// time of this pass.
#[must_use]
pub(crate) fn step(previous: Option<&Value>, seeding: bool, now: DateTime<Utc>) -> Value {
    let entry = previous.filter(|value| value.is_object());
    let total = entry
        .and_then(|value| value.get("seconds"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let last = entry
        .and_then(|value| value.get("last_seen_at"))
        .and_then(Value::as_str)
        .and_then(parse_iso);
    if !seeding {
        return json!({"seconds": total, "last_seen_at": Value::Null});
    }
    match last {
        Some(last) if now > last => {
            let gap = (now - last).num_seconds();
            let credit = if gap <= MAX_STEP_SECONDS { gap } else { 0 };
            json!({"seconds": total + credit, "last_seen_at": iso(now)})
        }
        Some(last) => json!({"seconds": total, "last_seen_at": iso(last)}),
        None => json!({"seconds": total, "last_seen_at": iso(now)}),
    }
}

fn tracked(row: &DownloadView, target: Option<SeedingTarget>) -> bool {
    row.seeding_time.is_none()
        && (goal_applies(&row.metadata)
            || target_for(row.download_client.as_deref(), target).is_some())
        && (currently_seeding(row) || row.metadata.get(KEY).is_some())
}

fn metadata_with_entry(metadata: &Value, entry: Value) -> Option<Value> {
    let mut object = metadata.as_object().cloned()?;
    object.insert(KEY.to_owned(), entry);
    Some(Value::Object(object))
}

impl Downloads {
    async fn write_observed_seed_time(
        &self,
        id: Uuid,
        seeding: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Value>, DownloadsError> {
        let lock = self.db.backend() == mydia_db::Backend::Postgres;
        let db = self.db.clone();
        let result: Result<Option<Value>, DownloadsError> = db
            .write_txn_with(|txn| {
                Box::pin(async move {
                    let query = downloads::Entity::find_by_id(DbUuid(id));
                    let query = if lock { query.lock_exclusive() } else { query };
                    let Some(row) = query.one(txn).await? else {
                        return Ok(None);
                    };
                    let metadata = crate::blacklist::download_metadata(&row);
                    let previous = metadata.get(KEY).cloned();
                    let entry = step(previous.as_ref(), seeding, now);
                    if previous.as_ref() != Some(&entry) {
                        let Some(updated) = metadata_with_entry(&metadata, entry.clone()) else {
                            return Err(DownloadsError::internal(
                                "download metadata is not an object",
                            ));
                        };
                        downloads::Entity::update_many()
                            .col_expr(
                                downloads::Column::Metadata,
                                sea_query::Expr::value(Some(updated.to_string())),
                            )
                            .filter(downloads::Column::Id.eq(DbUuid(id)))
                            .exec(txn)
                            .await?;
                    }
                    Ok(Some(entry))
                })
            })
            .await;
        result
    }

    /// `ObservedSeedTime.record/2`: accrues the running total for polled rows
    /// that need one, writing only entries that changed (without broadcasting
    /// a download update). Returns the rows with each tracked one carrying its
    /// new entry.
    pub async fn record_observed_seed_time(
        &self,
        rows: Vec<DownloadView>,
        now: DateTime<Utc>,
    ) -> Vec<DownloadView> {
        let target = self.built_in.seeding_target();
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if !tracked(&row, target) {
                out.push(row);
                continue;
            }
            let seeding = currently_seeding(&row);
            match self.write_observed_seed_time(row.id, seeding, now).await {
                Ok(Some(entry)) => {
                    let mut row = row;
                    if let Some(object) = row.metadata.as_object_mut() {
                        object.insert(KEY.to_owned(), entry);
                    }
                    out.push(row);
                }
                Ok(None) => out.push(row),
                Err(error) => {
                    tracing::error!(
                        download_id = %row.id,
                        %error,
                        "Recording observed seed time failed; the poll continues"
                    );
                    out.push(row);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2031, 5, 10, 12, 0, 0).unwrap()
    }

    fn at(seconds: i64) -> DateTime<Utc> {
        t0() + chrono::Duration::seconds(seconds)
    }

    #[test]
    fn step_adds_time_between_passes_that_both_saw_seeding() {
        let first = step(None, true, t0());
        assert_eq!(first["seconds"], json!(0));
        let second = step(Some(&first), true, at(120));
        assert_eq!(second["seconds"], json!(120));
        let third = step(Some(&second), true, at(135));
        assert_eq!(third["seconds"], json!(135));
    }

    #[test]
    fn step_credits_nothing_across_a_gap_longer_than_the_cap() {
        let entry = step(None, true, t0());
        assert_eq!(step(Some(&entry), true, at(360))["seconds"], json!(360));
        let after_gap = step(Some(&entry), true, at(361));
        assert_eq!(after_gap["seconds"], json!(0));
        assert_eq!(step(Some(&after_gap), true, at(481))["seconds"], json!(120));
    }

    #[test]
    fn step_ignores_an_out_of_order_pass_and_keeps_the_later_timestamp() {
        let first = step(None, true, t0());
        let entry = step(Some(&first), true, at(120));
        assert_eq!(entry["seconds"], json!(120));
        let late = step(Some(&entry), true, at(60));
        assert_eq!(late, entry);
        assert_eq!(step(Some(&late), true, at(240))["seconds"], json!(240));
    }

    #[test]
    fn step_not_seeding_keeps_the_total_and_stops_the_clock() {
        let first = step(None, true, t0());
        let entry = step(Some(&first), true, at(120));
        let stopped = step(Some(&entry), false, at(240));
        assert_eq!(stopped, json!({"seconds": 120, "last_seen_at": null}));
        let resumed = step(Some(&stopped), true, at(10_000));
        assert_eq!(resumed["seconds"], json!(120));
        assert_eq!(
            step(Some(&resumed), true, at(10_120))["seconds"],
            json!(240)
        );
    }

    #[test]
    fn seconds_reads_the_total_or_none() {
        assert_eq!(
            seconds(&json!({"observed_seeding": {"seconds": 42}})),
            Some(42)
        );
        assert_eq!(seconds(&json!({})), None);
        assert_eq!(seconds(&Value::Null), None);
    }
}
