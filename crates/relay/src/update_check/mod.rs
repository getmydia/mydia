//! `MetadataRelay.UpdateCheck`: Mydia's update check and the active-install
//! count it yields. `POST /update-check` is [`handler`]; the newest release
//! it answers with is [`releases`].
//!
//! A row is keyed by install id and ISO week. The caller's address is never
//! stored.

pub mod handler;
pub mod releases;
pub mod version;

use std::sync::Arc;

use axum::Router;
use axum::routing::post;
use chrono::{
    DateTime, Datelike as _, Duration as ChronoDuration, NaiveDate, SubsecRound as _, Utc,
};
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Db;
use mydia_db::types::UtcSeconds;
use sea_orm::ExprTrait as _;
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{
    ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use serde_json::Value;

use crate::AppState;
use crate::db::entities::update_checks as checks;
use crate::jobs::Jobs;

pub use checks::Model as Record;
use version::Version;

/// `POST /update-check`.
pub fn routes() -> Router<AppState> {
    Router::new().route("/update-check", post(handler::post_update_check))
}

/// `Application`'s `Releases` child: the hourly read of GitHub's release
/// list, the first one as the process starts. A test environment never
/// polls (`releases_refresh_ms: nil`).
pub fn register_jobs(state: &AppState, jobs: &mut Jobs) {
    let releases = Arc::clone(&state.releases);
    let github = state.upstreams.github.clone();
    let polls = state.config.env != crate::config::RelayEnv::Test;
    jobs.spawn("releases_poller", async move {
        if !polls {
            return;
        }
        loop {
            match releases.refresh(&github).await {
                Ok(()) => {}
                Err(releases::RefreshError::Http(status)) => {
                    tracing::warn!("[UpdateCheck] GitHub releases returned HTTP {status}");
                }
                Err(releases::RefreshError::Request(reason)) => {
                    tracing::warn!("[UpdateCheck] GitHub releases unreachable: {reason}");
                }
                Err(releases::RefreshError::Raised(reason)) => {
                    tracing::error!("[UpdateCheck] Release refresh failed: {reason}");
                }
            }
            tokio::time::sleep(releases::REFRESH_INTERVAL).await;
        }
    });
}

/// Why a check was not recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    /// The changeset's invalid fields, in `changeset.errors` order.
    #[error("invalid update check: {}", .0.join(", "))]
    Invalid(Vec<&'static str>),
    #[error("database error: {0}")]
    Db(String),
}

impl Classify for RecordError {
    fn kind(&self) -> ErrorKind {
        match self {
            RecordError::Invalid(_) => ErrorKind::Invalid,
            RecordError::Db(_) => ErrorKind::Internal,
        }
    }
}

/// `String.trim_leading/1` leaves nothing (Ecto's `field_missing?`).
fn blank(value: &str) -> bool {
    value.trim_start().is_empty()
}

enum Cast<'a> {
    /// `nil`, absent or blank: no change, so `validate_required` fails.
    Absent,
    /// Not a string: `cast` fails with "is invalid".
    Invalid,
    Value(&'a str),
}

fn cast<'a>(params: &'a Value, key: &str) -> Cast<'a> {
    match params.get(key) {
        None | Some(Value::Null) => Cast::Absent,
        Some(Value::String(s)) if blank(s) => Cast::Absent,
        Some(Value::String(s)) => Cast::Value(s),
        Some(_) => Cast::Invalid,
    }
}

fn text<'a>(c: &Cast<'a>) -> Option<&'a str> {
    match c {
        Cast::Value(s) => Some(s),
        _ => None,
    }
}

fn is_install_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_arch(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// `Record.changeset/2` for the four fields an install sends (`week` and
/// `checked_at` are always set): the fields with errors in `changeset.errors`
/// order (newest first: validations, then `validate_required`, then
/// `cast`), or the values.
fn validate(params: &Value) -> Result<[&str; 4], Vec<&'static str>> {
    const FIELDS: [&str; 4] = ["install_id", "version", "arch", "db"];
    let casts = FIELDS.map(|field| cast(params, field));
    let cast_errors = FIELDS
        .iter()
        .zip(&casts)
        .filter(|(_, c)| matches!(c, Cast::Invalid))
        .map(|(f, _)| *f);
    let required = FIELDS
        .iter()
        .zip(&casts)
        .filter(|(_, c)| matches!(c, Cast::Absent))
        .map(|(f, _)| *f);

    let mut checked = Vec::new();
    if let Some(v) = text(&casts[0])
        && !is_install_id(v)
    {
        checked.push("install_id");
    }
    // `validate_length(max: 64)` counts graphemes; a version that parses is
    // ASCII, so a longer or unparsable one is rejected either way.
    if let Some(v) = text(&casts[1])
        && (v.len() > 64 || Version::parse(v).is_none())
    {
        checked.push("version");
    }
    if let Some(v) = text(&casts[2])
        && !is_arch(v)
    {
        checked.push("arch");
    }
    if let Some(v) = text(&casts[3])
        && !matches!(v, "sqlite" | "postgres")
    {
        checked.push("db");
    }

    let mut errors: Vec<&'static str> = Vec::new();
    for field in checked.into_iter().rev().chain(required).chain(cast_errors) {
        if !errors.contains(&field) {
            errors.push(field);
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let value = |i: usize| text(&casts[i]).unwrap_or_default();
    Ok([value(0), value(1), value(2), value(3)])
}

/// `UpdateCheck.week_of/1`: the Monday that starts `date`'s ISO week.
pub fn week_of(date: NaiveDate) -> NaiveDate {
    date - ChronoDuration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// `UpdateCheck.record/2`: one check. A second check from the same install
/// in the same week replaces the first. `params` is the request's body
/// params; fields it does not know are ignored.
pub async fn record(db: &Db, params: &Value, now: DateTime<Utc>) -> Result<Record, RecordError> {
    let [install_id, version, arch, db_kind] = validate(params).map_err(RecordError::Invalid)?;
    let now = now.trunc_subsecs(0);
    let row = Record {
        install_id: install_id.to_owned(),
        week: week_of(now.date_naive()).format("%Y-%m-%d").to_string(),
        version: version.to_owned(),
        arch: arch.to_owned(),
        db: db_kind.to_owned(),
        checked_at: UtcSeconds::new(now),
    };
    checks::Entity::insert(checks::ActiveModel {
        install_id: Set(row.install_id.clone()),
        week: Set(row.week.clone()),
        version: Set(row.version.clone()),
        arch: Set(row.arch.clone()),
        db: Set(row.db.clone()),
        checked_at: Set(row.checked_at),
    })
    .on_conflict(
        OnConflict::columns([checks::Column::InstallId, checks::Column::Week])
            .update_columns([
                checks::Column::Version,
                checks::Column::Arch,
                checks::Column::Db,
                checks::Column::CheckedAt,
            ])
            .to_owned(),
    )
    .exec_without_returning(db.conn())
    .await
    .map_err(|e| RecordError::Db(e.to_string()))?;
    Ok(row)
}

/// `UpdateCheck.weekly_counts/1`: distinct installs per week for the latest
/// `weeks` weeks that saw any, newest first.
pub async fn weekly_counts(db: &Db, weeks: u64) -> Result<Vec<(NaiveDate, u64)>, RecordError> {
    let rows: Vec<(String, i64)> = checks::Entity::find()
        .select_only()
        .column(checks::Column::Week)
        .column_as(Expr::col(checks::Column::InstallId).count(), "installs")
        .group_by(checks::Column::Week)
        .order_by_desc(checks::Column::Week)
        .limit(weeks)
        .into_tuple()
        .all(db.conn())
        .await
        .map_err(|e| RecordError::Db(e.to_string()))?;
    Ok(rows
        .into_iter()
        .filter_map(|(week, n)| {
            NaiveDate::parse_from_str(&week, "%Y-%m-%d")
                .ok()
                .map(|w| (w, n.unsigned_abs()))
        })
        .collect())
}

/// What `UpdateCheck.breakdown/2` groups by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Version,
    Arch,
    Db,
}

/// `UpdateCheck.breakdown/2`: installs in `week` grouped by `field`, largest
/// group first (ties by value).
pub async fn breakdown(
    db: &Db,
    week: NaiveDate,
    field: Field,
) -> Result<Vec<(String, u64)>, RecordError> {
    let column = match field {
        Field::Version => checks::Column::Version,
        Field::Arch => checks::Column::Arch,
        Field::Db => checks::Column::Db,
    };
    let rows: Vec<(String, i64)> = checks::Entity::find()
        .select_only()
        .column(column)
        .column_as(Expr::col(checks::Column::InstallId).count(), "installs")
        .filter(checks::Column::Week.eq(week.format("%Y-%m-%d").to_string()))
        .group_by(column)
        .order_by_desc(Expr::col(checks::Column::InstallId).count())
        .order_by_asc(column)
        .into_tuple()
        .all(db.conn())
        .await
        .map_err(|e| RecordError::Db(e.to_string()))?;
    Ok(rows
        .into_iter()
        .map(|(value, n)| (value, n.unsigned_abs()))
        .collect())
}
