//! `ErrorTracker` service over `error_tracker_errors`, `error_tracker_meta`,
//! and `error_tracker_occurrences`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use mydia_db::DbError;
use mydia_db::types::{JsonMap, TextArray, UtcMicros};
use sea_orm::sea_query::{Cond, Expr, ExprTrait as _, Func, Query};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait, EntityTrait as _,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::entities::{error_tracker_errors, error_tracker_occurrences};
use crate::{System, SystemError};

const DEFAULT_LIMIT: u64 = 50;
const DEFAULT_OCCURRENCE_LIMIT: u64 = 20;
const MAX_LIMIT: u64 = 100;

/// Status of a tracked error (`error_tracker_errors.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = SystemErrorStatus)]
pub enum ErrorStatus {
    Unresolved,
    Resolved,
}

impl ErrorStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unresolved => "unresolved",
            Self::Resolved => "resolved",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "unresolved" => Some(Self::Unresolved),
            "resolved" => Some(Self::Resolved),
            _ => None,
        }
    }
}

/// Summary of an error group (`error_tracker_errors`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ErrorSummary {
    pub id: i64,
    pub kind: String,
    pub reason: String,
    pub source_line: String,
    pub source_function: String,
    pub status: String,
    pub fingerprint: String,
    pub muted: bool,
    pub occurrences_count: u64,
    pub last_occurrence_at: DateTime<Utc>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A single error occurrence (`error_tracker_occurrences`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ErrorOccurrenceView {
    pub id: i64,
    pub error_id: i64,
    pub reason: String,
    pub context: Value,
    pub stacktrace: Value,
    pub breadcrumbs: Vec<String>,
    pub inserted_at: DateTime<Utc>,
}

/// Paginated list of tracked errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ErrorPage {
    pub items: Vec<ErrorSummary>,
    pub total: u64,
    pub has_more: bool,
}

/// An error group with its occurrences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ErrorDetailView {
    pub error: ErrorSummary,
    pub occurrences: Vec<ErrorOccurrenceView>,
    pub occurrences_total: u64,
    pub has_more_occurrences: bool,
}

/// Filters for [`System::list_errors`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrorFilter {
    pub status: Option<ErrorStatus>,
    pub muted: Option<bool>,
    pub kind: Option<String>,
    pub search: Option<String>,
    pub limit: u64,
    pub offset: u64,
}

/// Input to [`System::record_error`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewErrorOccurrence {
    pub kind: String,
    pub reason: String,
    pub source_line: String,
    pub source_function: String,
    pub fingerprint: String,
    pub context: Value,
    pub stacktrace: Value,
    pub breadcrumbs: Vec<String>,
}

fn to_summary(m: error_tracker_errors::Model, occurrences_count: u64) -> ErrorSummary {
    ErrorSummary {
        id: m.id,
        kind: m.kind,
        reason: m.reason,
        source_line: m.source_line,
        source_function: m.source_function,
        status: m.status,
        fingerprint: m.fingerprint,
        muted: m.muted,
        occurrences_count,
        last_occurrence_at: m.last_occurrence_at.get(),
        inserted_at: m.inserted_at.get(),
        updated_at: m.updated_at.get(),
    }
}

fn to_occurrence(m: error_tracker_occurrences::Model) -> ErrorOccurrenceView {
    ErrorOccurrenceView {
        id: m.id,
        error_id: m.error_id,
        reason: m.reason,
        context: m.context.0,
        stacktrace: m.stacktrace.0,
        breadcrumbs: m.breadcrumbs.into_items(),
        inserted_at: m.inserted_at.get(),
    }
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            other => out.push(other),
        }
    }
    out
}

fn apply_filters(
    mut q: sea_orm::Select<error_tracker_errors::Entity>,
    filter: &ErrorFilter,
) -> sea_orm::Select<error_tracker_errors::Entity> {
    if let Some(status) = filter.status {
        q = q.filter(error_tracker_errors::Column::Status.eq(status.as_str()));
    }
    if let Some(muted) = filter.muted {
        q = q.filter(error_tracker_errors::Column::Muted.eq(muted));
    }
    if let Some(kind) = filter.kind.as_deref().filter(|s| !s.is_empty()) {
        q = q.filter(error_tracker_errors::Column::Kind.eq(kind));
    }
    if let Some(search) = filter
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let pattern = format!("%{}%", escape_like(&search.to_lowercase()));
        q = q.filter(
            Cond::any()
                .add(
                    Func::lower(Expr::col(error_tracker_errors::Column::Kind))
                        .like(pattern.as_str()),
                )
                .add(
                    Func::lower(Expr::col(error_tracker_errors::Column::Reason))
                        .like(pattern.as_str()),
                ),
        );
    }
    q
}

async fn occurrence_counts_for(
    conn: &impl ConnectionTrait,
    error_ids: &[i64],
) -> Result<HashMap<i64, u64>, SystemError> {
    if error_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut q = Query::select();
    q.from(error_tracker_occurrences::Entity)
        .column(error_tracker_occurrences::Column::ErrorId)
        .expr_as(
            Expr::col(error_tracker_occurrences::Column::Id).count(),
            sea_orm::sea_query::Alias::new("n"),
        )
        .and_where(
            Expr::col(error_tracker_occurrences::Column::ErrorId).is_in(error_ids.iter().copied()),
        )
        .group_by_col(error_tracker_occurrences::Column::ErrorId);
    let rows = conn.query_all(&q).await?;
    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        let error_id: i64 = row.try_get("", "error_id")?;
        let n: i64 = row.try_get("", "n")?;
        map.insert(error_id, u64::try_from(n).unwrap_or(0));
    }
    Ok(map)
}

async fn count_occurrences(conn: &impl ConnectionTrait, error_id: i64) -> Result<u64, SystemError> {
    Ok(error_tracker_occurrences::Entity::find()
        .filter(error_tracker_occurrences::Column::ErrorId.eq(error_id))
        .count(conn)
        .await?)
}

impl System {
    /// Paginated list of tracked errors, newest `last_occurrence_at` first.
    pub async fn list_errors(&self, filter: &ErrorFilter) -> Result<ErrorPage, SystemError> {
        let limit = if filter.limit == 0 {
            DEFAULT_LIMIT
        } else {
            Ord::min(filter.limit, MAX_LIMIT)
        };
        let total = apply_filters(error_tracker_errors::Entity::find(), filter)
            .count(self.db.conn())
            .await?;
        let rows = apply_filters(error_tracker_errors::Entity::find(), filter)
            .order_by_desc(error_tracker_errors::Column::LastOccurrenceAt)
            .order_by_desc(error_tracker_errors::Column::Id)
            .limit(limit)
            .offset(filter.offset)
            .all(self.db.conn())
            .await?;
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let counts = occurrence_counts_for(self.db.conn(), &ids).await?;
        let items: Vec<ErrorSummary> = rows
            .into_iter()
            .map(|r| {
                let count = counts.get(&r.id).copied().unwrap_or(0);
                to_summary(r, count)
            })
            .collect();
        let has_more = filter.offset.saturating_add(items.len() as u64) < total;
        Ok(ErrorPage {
            items,
            total,
            has_more,
        })
    }

    /// Detailed error view with paginated occurrences, newest first.
    pub async fn get_error(
        &self,
        id: i64,
        occ_limit: u64,
        occ_offset: u64,
    ) -> Result<ErrorDetailView, SystemError> {
        let error = error_tracker_errors::Entity::find_by_id(id)
            .one(self.db.conn())
            .await?
            .ok_or(SystemError::NotFound("error"))?;
        let limit = if occ_limit == 0 {
            DEFAULT_OCCURRENCE_LIMIT
        } else {
            Ord::min(occ_limit, MAX_LIMIT)
        };
        let occurrences_total = count_occurrences(self.db.conn(), id).await?;
        let occ_rows = error_tracker_occurrences::Entity::find()
            .filter(error_tracker_occurrences::Column::ErrorId.eq(id))
            .order_by_desc(error_tracker_occurrences::Column::InsertedAt)
            .order_by_desc(error_tracker_occurrences::Column::Id)
            .limit(limit)
            .offset(occ_offset)
            .all(self.db.conn())
            .await?;
        let occurrences: Vec<ErrorOccurrenceView> =
            occ_rows.into_iter().map(to_occurrence).collect();
        let has_more_occurrences =
            occ_offset.saturating_add(occurrences.len() as u64) < occurrences_total;
        Ok(ErrorDetailView {
            error: to_summary(error, occurrences_total),
            occurrences,
            occurrences_total,
            has_more_occurrences,
        })
    }

    /// Updates an error's `status` (`"resolved"` or `"unresolved"`).
    pub async fn set_error_status(
        &self,
        id: i64,
        status: ErrorStatus,
    ) -> Result<ErrorSummary, SystemError> {
        let row = error_tracker_errors::Entity::find_by_id(id)
            .one(self.db.conn())
            .await?
            .ok_or(SystemError::NotFound("error"))?;
        let now = UtcMicros::new(self.clock.now());
        let mut active: error_tracker_errors::ActiveModel = row.into();
        active.status = Set(status.as_str().to_owned());
        active.updated_at = Set(now);
        let updated = active.update(self.db.conn()).await?;
        let count = count_occurrences(self.db.conn(), id).await?;
        Ok(to_summary(updated, count))
    }

    /// Sets an error's `muted` flag.
    pub async fn set_error_muted(&self, id: i64, muted: bool) -> Result<ErrorSummary, SystemError> {
        let row = error_tracker_errors::Entity::find_by_id(id)
            .one(self.db.conn())
            .await?
            .ok_or(SystemError::NotFound("error"))?;
        let now = UtcMicros::new(self.clock.now());
        let mut active: error_tracker_errors::ActiveModel = row.into();
        active.muted = Set(muted);
        active.updated_at = Set(now);
        let updated = active.update(self.db.conn()).await?;
        let count = count_occurrences(self.db.conn(), id).await?;
        Ok(to_summary(updated, count))
    }

    /// Deletes an error group and its cascaded occurrences.
    pub async fn delete_error(&self, id: i64) -> Result<(), SystemError> {
        let res = error_tracker_errors::Entity::delete_by_id(id)
            .exec(self.db.conn())
            .await?;
        if res.rows_affected == 0 {
            return Err(SystemError::NotFound("error"));
        }
        Ok(())
    }

    /// Records a new error occurrence, grouping by `fingerprint`. Reopens a
    /// resolved, unmuted error group.
    pub async fn record_error(
        &self,
        occ: NewErrorOccurrence,
    ) -> Result<(ErrorSummary, ErrorOccurrenceView), SystemError> {
        let now = UtcMicros::new(self.clock.now());
        let (error_model, occ_model, count) = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let existing = error_tracker_errors::Entity::find()
                        .filter(error_tracker_errors::Column::Fingerprint.eq(&occ.fingerprint))
                        .one(txn)
                        .await
                        .map_err(DbError::Query)?;

                    let error_model = if let Some(existing) = existing {
                        let next_status = if existing.status == ErrorStatus::Resolved.as_str()
                            && !existing.muted
                        {
                            ErrorStatus::Unresolved.as_str().to_owned()
                        } else {
                            existing.status.clone()
                        };
                        let mut active: error_tracker_errors::ActiveModel = existing.into();
                        active.reason = Set(occ.reason.clone());
                        active.status = Set(next_status);
                        active.last_occurrence_at = Set(now);
                        active.updated_at = Set(now);
                        active.update(txn).await.map_err(DbError::Query)?
                    } else {
                        error_tracker_errors::ActiveModel {
                            id: sea_orm::ActiveValue::NotSet,
                            kind: Set(occ.kind),
                            reason: Set(occ.reason.clone()),
                            source_line: Set(occ.source_line),
                            source_function: Set(occ.source_function),
                            status: Set(ErrorStatus::Unresolved.as_str().to_owned()),
                            fingerprint: Set(occ.fingerprint),
                            last_occurrence_at: Set(now),
                            inserted_at: Set(now),
                            updated_at: Set(now),
                            muted: Set(false),
                        }
                        .insert(txn)
                        .await
                        .map_err(DbError::Query)?
                    };

                    let occ_model = error_tracker_occurrences::ActiveModel {
                        id: sea_orm::ActiveValue::NotSet,
                        context: Set(JsonMap(occ.context)),
                        reason: Set(occ.reason),
                        stacktrace: Set(JsonMap(occ.stacktrace)),
                        error_id: Set(error_model.id),
                        inserted_at: Set(now),
                        breadcrumbs: Set(TextArray::new(occ.breadcrumbs)),
                    }
                    .insert(txn)
                    .await
                    .map_err(DbError::Query)?;

                    let count = error_tracker_occurrences::Entity::find()
                        .filter(error_tracker_occurrences::Column::ErrorId.eq(error_model.id))
                        .count(txn)
                        .await
                        .map_err(DbError::Query)?;

                    Ok((error_model, occ_model, count))
                })
            })
            .await?;

        Ok((to_summary(error_model, count), to_occurrence(occ_model)))
    }
}
