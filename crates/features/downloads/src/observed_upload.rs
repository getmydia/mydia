//! Upload totals Mydia keeps itself (`Mydia.Downloads.ObservedUpload`), for
//! clients whose counter covers only the current session.
//!
//! Each `Mydia.Jobs.DownloadMonitor` pass banks the client's counter into
//! `download.metadata["observed_upload"]`, and `History` / `ClientRemoval`
//! read the total through `overlay` / `overlay_status`.

use chrono::{DateTime, Utc};
use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _, sea_query};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::{DownloadStatus, DownloadView};
use crate::service::Downloads;

pub(crate) const KEY: &str = "observed_upload";

// Well past the longest status read (two requests of 5s connect + 30s
// receive by default) and past two monitor intervals.
const RESET_AFTER_SECONDS: i64 = 300;

fn entry(metadata: &Value) -> Option<&Value> {
    metadata.get(KEY).filter(|value| valid_entry(value))
}

fn valid_entry(value: &Value) -> bool {
    value.is_object()
        && value
            .get("bytes")
            .and_then(Value::as_i64)
            .is_some_and(|bytes| bytes >= 0)
        && value
            .get("session")
            .and_then(Value::as_i64)
            .is_some_and(|session| session >= 0)
}

fn parts(entry: &Value) -> (i64, i64) {
    (
        entry.get("bytes").and_then(Value::as_i64).unwrap_or(0),
        entry.get("session").and_then(Value::as_i64).unwrap_or(0),
    )
}

fn live(uploaded: Option<i64>) -> i64 {
    uploaded.filter(|value| *value >= 0).unwrap_or(0)
}

fn parse_iso(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|parsed| parsed.with_timezone(&Utc))
}

fn iso_full(now: DateTime<Utc>) -> String {
    let micros = now.timestamp_subsec_micros();
    if micros == 0 {
        now.format("%Y-%m-%dT%H:%M:%SZ").to_string()
    } else {
        format!("{}.{micros:06}Z", now.format("%Y-%m-%dT%H:%M:%S"))
    }
}

fn long_after(entry: &Value, now: DateTime<Utc>) -> bool {
    match entry.get("seen_at").and_then(Value::as_str) {
        Some(seen_at) => {
            parse_iso(seen_at).is_none_or(|seen| (now - seen).num_seconds() >= RESET_AFTER_SECONDS)
        }
        None => true,
    }
}

fn out_of_order(entry: &Value, now: DateTime<Utc>) -> bool {
    entry
        .get("seen_at")
        .and_then(Value::as_str)
        .is_some_and(|seen_at| parse_iso(seen_at).is_some_and(|seen| now <= seen))
}

/// `ObservedUpload.step/2`: the next entry, given the previous one (or `None`)
/// and the client's live counter.
#[must_use]
pub(crate) fn step(previous: Option<&Value>, live: i64) -> Value {
    let Some(valid) = previous.filter(|value| valid_entry(value)) else {
        return json!({"bytes": live, "session": live});
    };
    let (bytes, session) = parts(valid);
    if live >= session {
        json!({"bytes": bytes + live - session, "session": live})
    } else {
        json!({"bytes": bytes + live, "session": live})
    }
}

/// `ObservedUpload.step/3`: `step/2` for a counter read at `now`.
#[must_use]
pub(crate) fn step_at(previous: Option<&Value>, live: i64, now: DateTime<Utc>) -> Value {
    let stepped = step(previous, live);
    let Some(valid) = previous.filter(|value| valid_entry(value)) else {
        let mut object = stepped.as_object().cloned().unwrap_or_default();
        object.insert("seen_at".to_owned(), Value::String(iso_full(now)));
        return Value::Object(object);
    };
    if out_of_order(valid, now) {
        return valid.clone();
    }
    let (bytes, session) = parts(valid);
    if live < session && !long_after(valid, now) {
        return valid.clone();
    }
    let (next_bytes, next_session) = parts(&stepped);
    if (bytes, session) == (next_bytes, next_session) {
        return valid.clone();
    }
    let mut object = stepped.as_object().cloned().unwrap_or_default();
    object.insert("seen_at".to_owned(), Value::String(iso_full(now)));
    Value::Object(object)
}

fn stale_total(entry: Option<&Value>, live: i64, read_at: DateTime<Utc>) -> i64 {
    let Some(entry) = entry.filter(|value| valid_entry(value)) else {
        return live;
    };
    let (bytes, session) = parts(entry);
    if out_of_order(entry, read_at) {
        bytes
    } else {
        bytes + (live - session).max(0)
    }
}

fn with_total_view(view: &mut DownloadView, uploaded: i64) {
    let ratio = if view.size > 0 {
        uploaded as f64 / view.size as f64
    } else {
        view.ratio
    };
    view.uploaded = uploaded;
    view.ratio = ratio;
}

fn overlaid(row: &DownloadView) -> bool {
    row.uploaded_session_only && row.in_client == Some(true)
}

/// `ObservedUpload.overlay/1`: replaces a row's `uploaded` and `ratio` with the
/// kept total when its client counts per session and it is in the client.
pub(crate) fn overlay_view(row: &mut DownloadView) {
    if !overlaid(row) {
        return;
    }
    let live = live(row.live_uploaded);
    let entry = entry(&row.metadata);
    let uploaded = if let Some(status_as_of) = row.status_as_of {
        let read_at = row.live_uploaded_at.unwrap_or(status_as_of);
        stale_total(entry, live, read_at)
    } else {
        let read_at = row.live_uploaded_at.unwrap_or_else(Utc::now);
        step_at(entry, live, read_at)
            .get("bytes")
            .and_then(Value::as_i64)
            .unwrap_or(live)
    };
    with_total_view(row, uploaded);
}

/// `ObservedUpload.put_upload/2`: sets an enriched row's upload fields from
/// the client's status and overlays the kept total.
pub(crate) fn put_upload(row: &mut DownloadView, status: &DownloadStatus) {
    row.uploaded = status.uploaded;
    row.ratio = status.ratio;
    row.live_uploaded = Some(status.uploaded);
    row.live_uploaded_at = status.observed_at;
    row.uploaded_session_only = status.uploaded_session_only;
    overlay_view(row);
}

/// `ObservedUpload.overlay_status/2`: the same as `overlay/1`, for a
/// `DownloadStatus` and its download's metadata.
#[must_use]
pub(crate) fn overlay_status(status: &DownloadStatus, metadata: &Value) -> DownloadStatus {
    if !status.uploaded_session_only {
        return status.clone();
    }
    let read_at = status.observed_at.unwrap_or_else(Utc::now);
    let live = live(Some(status.uploaded));
    let uploaded = step_at(entry(metadata), live, read_at)
        .get("bytes")
        .and_then(Value::as_i64)
        .unwrap_or(live);
    let mut overlaid = status.clone();
    let ratio = if overlaid.size > 0 {
        uploaded as f64 / overlaid.size as f64
    } else {
        overlaid.ratio
    };
    overlaid.uploaded = uploaded;
    overlaid.ratio = ratio;
    overlaid
}

fn tracked(row: &DownloadView) -> bool {
    overlaid(row) && row.status_as_of.is_none()
}

fn metadata_with_entry(metadata: &Value, entry: Value) -> Option<Value> {
    let mut object: Map<String, Value> = metadata.as_object().cloned()?;
    object.insert(KEY.to_owned(), entry);
    Some(Value::Object(object))
}

impl Downloads {
    async fn write_observed_upload(
        &self,
        id: Uuid,
        live: i64,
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
                    let entry = step_at(previous.as_ref(), live, now);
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

    /// `ObservedUpload.record/2`: banks the client's counter for each polled
    /// row whose client counts per session, writing only entries that changed
    /// (without broadcasting a download update).
    pub async fn record_observed_upload(
        &self,
        rows: Vec<DownloadView>,
        now: DateTime<Utc>,
    ) -> Vec<DownloadView> {
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if !tracked(&row) {
                out.push(row);
                continue;
            }
            let live = live(row.live_uploaded);
            let read_at = row.live_uploaded_at.unwrap_or(now);
            match self.write_observed_upload(row.id, live, read_at).await {
                Ok(Some(entry)) => {
                    let mut row = row;
                    if let Some(bytes) = entry.get("bytes").and_then(Value::as_i64) {
                        if let Some(object) = row.metadata.as_object_mut() {
                            object.insert(KEY.to_owned(), entry);
                        }
                        with_total_view(&mut row, bytes);
                    }
                    out.push(row);
                }
                Ok(None) => out.push(row),
                Err(error) => {
                    tracing::error!(
                        download_id = %row.id,
                        %error,
                        "Recording observed upload failed; the poll continues"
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
    #![allow(
        clippy::float_cmp,
        reason = "test: exact arithmetic on binary fractions"
    )]

    use super::*;
    use crate::model::DownloadState;
    use chrono::TimeZone as _;

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2031, 5, 10, 12, 0, 0).unwrap() + chrono::Duration::seconds(seconds)
    }

    fn status(uploaded: i64, ratio: f64, size: i64, session_only: bool) -> DownloadStatus {
        let mut status = DownloadStatus::new("h", "n", DownloadState::Paused);
        status.uploaded = uploaded;
        status.ratio = ratio;
        status.size = size;
        status.uploaded_session_only = session_only;
        status.observed_at = Some(at(0));
        status
    }

    #[test]
    fn step_first_sight_counts_the_current_session_in_full() {
        assert_eq!(step(None, 500), json!({"bytes": 500, "session": 500}));
    }

    #[test]
    fn step_adds_growth_within_a_session() {
        assert_eq!(
            step(Some(&json!({"bytes": 500, "session": 500})), 800),
            json!({"bytes": 800, "session": 800})
        );
    }

    #[test]
    fn step_adds_a_lower_counter_as_a_new_session() {
        assert_eq!(
            step(Some(&json!({"bytes": 800, "session": 800})), 100),
            json!({"bytes": 900, "session": 100})
        );
        assert_eq!(
            step(Some(&json!({"bytes": 800, "session": 800})), 0),
            json!({"bytes": 800, "session": 0})
        );
    }

    #[test]
    fn step_treats_a_malformed_entry_as_none() {
        assert_eq!(
            step(Some(&json!({"bytes": "x"})), 50),
            json!({"bytes": 50, "session": 50})
        );
        assert_eq!(
            step(Some(&json!({"bytes": -1, "session": 0})), 50),
            json!({"bytes": 50, "session": 50})
        );
    }

    #[test]
    fn step_at_stamps_seen_at_at_full_precision() {
        let now = at(0) + chrono::Duration::milliseconds(800);
        let entry = step_at(None, 50, now);
        assert_eq!(entry["seen_at"], json!("2031-05-10T12:00:00.800000Z"));
    }

    #[test]
    fn step_at_keeps_an_entry_that_a_quiet_counter_leaves_unchanged() {
        let entry = json!({"bytes": 300, "session": 300, "seen_at": "2031-05-10T12:00:00Z"});
        assert_eq!(step_at(Some(&entry), 300, at(60)), entry);
    }

    #[test]
    fn step_at_ignores_an_out_of_order_read() {
        let entry = json!({"bytes": 200, "session": 200, "seen_at": "2031-05-10T12:00:00Z"});
        assert_eq!(step_at(Some(&entry), 150, at(-10)), entry);
    }

    #[test]
    fn step_at_counts_a_lower_counter_as_a_reset_only_after_the_window() {
        let entry = json!({"bytes": 2000, "session": 2000, "seen_at": "2031-05-10T12:00:00Z"});
        // 30 seconds after the entry: an overlapping older read, not a reset.
        assert_eq!(step_at(Some(&entry), 150, at(30)), entry);
        // Read 301 seconds after the entry: a real reset, added in full.
        let reset = step_at(Some(&entry), 150, at(301));
        assert_eq!(reset["bytes"], json!(2150));
        assert_eq!(reset["session"], json!(150));
    }

    #[test]
    fn overlay_status_uses_the_banked_total_for_a_session_only_status() {
        let metadata = json!({"observed_upload": {"bytes": 1500, "session": 1500}});
        let overlaid = overlay_status(&status(0, 0.0, 1000, true), &metadata);
        assert_eq!(overlaid.uploaded, 1500);
        assert_eq!(overlaid.ratio, 1.5);
        let unchanged = overlay_status(&status(0, 0.0, 1000, false), &metadata);
        assert_eq!(unchanged.uploaded, 0);
        assert_eq!(unchanged.ratio, 0.0);
    }

    #[test]
    fn overlay_status_counts_a_lower_counter_as_a_reset_only_well_after_the_entry() {
        let metadata = json!({
            "observed_upload": {
                "bytes": 2000,
                "session": 2000,
                "seen_at": "2031-05-10T12:00:00Z"
            }
        });
        let mut early = status(150, 0.15, 1000, true);
        early.observed_at = Some(at(30));
        let overlaid = overlay_status(&early, &metadata);
        assert_eq!(overlaid.uploaded, 2000);
        assert_eq!(overlaid.ratio, 2.0);

        let mut late = status(150, 0.15, 1000, true);
        late.observed_at = Some(at(300));
        assert_eq!(overlay_status(&late, &metadata).uploaded, 2150);
    }

    #[test]
    fn overlay_status_leaves_the_ratio_when_size_is_zero() {
        let metadata = json!({"observed_upload": {"bytes": 2000, "session": 2000}});
        let overlaid = overlay_status(&status(0, 0.25, 0, true), &metadata);
        assert_eq!(overlaid.uploaded, 2000);
        assert_eq!(overlaid.ratio, 0.25);
    }

    #[test]
    fn stale_overlay_adds_only_growth_and_never_a_reset() {
        let stale_entry = json!({"bytes": 2000, "session": 2000});
        assert_eq!(stale_total(Some(&stale_entry), 150, at(0)), 2000);
        assert_eq!(stale_total(Some(&stale_entry), 2500, at(0)), 2500);
        assert_eq!(stale_total(None, 150, at(0)), 150);
    }
}
