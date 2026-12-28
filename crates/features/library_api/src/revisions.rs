//! The latest-state revision feed over `media_item_revisions`
//! (`Mydia.LibraryApi.RevisionFeed`, `RevisionCursor`) and the UTC-day
//! revision clock (`RevisionClock`).
//!
//! Database triggers create and advance one marker per media item on every
//! observable write, and leave a tombstone (`deleted`) when the item is
//! deleted. This module only reads them, except [`mark_live`], which the
//! clock uses for availability changes that write no row.

use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, NaiveDate, Utc};
use mydia_db::types::{DbDate, DbUuid};
use mydia_db::{Backend, Db, DbError};
use mydia_library::Library;
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
    Statement, Value,
};
use uuid::Uuid;

use crate::entities::{library_revision_clock, media_item_revisions};
use crate::uncommitted_revisions::{Readable, readable_up_to};

/// One media item's marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    pub revision: i64,
    pub media_item_id: Uuid,
    pub deleted: bool,
    pub changed_at: DateTime<Utc>,
}

impl From<media_item_revisions::Model> for Marker {
    fn from(m: media_item_revisions::Model) -> Self {
        Marker {
            revision: m.revision,
            media_item_id: m.media_item_id.0,
            deleted: m.deleted,
            changed_at: m.changed_at.get(),
        }
    }
}

/// `v1:<revision>`, base64url without padding (`RevisionCursor.encode/1`).
pub fn encode_cursor(revision: i64) -> String {
    URL_SAFE_NO_PAD.encode(format!("v1:{revision}"))
}

/// The revision a cursor names, if it is a `v1` cursor with a positive
/// decimal revision (`RevisionCursor.decode/1`).
pub fn decode_cursor(cursor: &str) -> Option<i64> {
    let payload = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let decimal = std::str::from_utf8(&payload).ok()?.strip_prefix("v1:")?;
    // Elixir's `Integer.parse/1` takes an optional sign and digits only.
    let digits = decimal.strip_prefix('+').unwrap_or(decimal);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let revision: i64 = digits.parse().ok()?;
    (revision > 0).then_some(revision)
}

/// Up to `limit` markers strictly after `after`, oldest revision first,
/// tombstones included (`RevisionFeed.list/1`). On Postgres the page stops
/// before a revision whose transaction is still open, as Elixir's does not: see
/// [`crate::uncommitted_revisions`].
pub async fn list(db: &Db, after: Option<i64>, limit: u64) -> Result<Vec<Marker>, DbError> {
    let mut select = media_item_revisions::Entity::find();
    match readable_up_to(db).await? {
        Readable::All => {}
        Readable::UpTo(revision) => {
            select = select.filter(media_item_revisions::Column::Revision.lte(revision));
        }
        Readable::Nothing => return Ok(Vec::new()),
    }
    if let Some(after) = after {
        select = select.filter(media_item_revisions::Column::Revision.gt(after));
    }
    Ok(select
        .order_by_asc(media_item_revisions::Column::Revision)
        .limit(limit)
        .all(db.conn())
        .await
        .map_err(DbError::Query)?
        .into_iter()
        .map(Marker::from)
        .collect())
}

/// Every marker for `ids`, tombstones included (`markers_by_ids/1`).
pub async fn markers(db: &Db, ids: &[Uuid]) -> Result<HashMap<Uuid, Marker>, DbError> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(500) {
        let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
        for m in media_item_revisions::Entity::find()
            .filter(media_item_revisions::Column::MediaItemId.is_in(keys))
            .all(db.conn())
            .await
            .map_err(DbError::Query)?
        {
            out.insert(m.media_item_id.0, Marker::from(m));
        }
    }
    Ok(out)
}

/// The live `changed_at` of each of `ids`: `None` for a tombstone (deleted
/// concurrently). An id with no marker at all breaks the triggers'
/// invariant: `Err` with Elixir's message (`live_changed_at_by_ids/1`).
pub async fn live_changed_at(
    db: &Db,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Option<DateTime<Utc>>>, LiveError> {
    let markers = markers(db, ids).await?;
    let mut out = HashMap::new();
    for id in ids {
        let Some(marker) = markers.get(id) else {
            tracing::error!("Library API revision feed: {id} has no revision marker");
            return Err(LiveError::Missing(*id));
        };
        out.insert(*id, (!marker.deleted).then_some(marker.changed_at));
    }
    Ok(out)
}

/// Why [`live_changed_at`] failed.
#[derive(Debug)]
pub enum LiveError {
    Db(DbError),
    /// A live media item without a marker.
    Missing(Uuid),
}

impl std::error::Error for LiveError {}

impl std::fmt::Display for LiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LiveError::Db(err) => write!(f, "{err}"),
            LiveError::Missing(id) => write!(
                f,
                "Library API internal invariant violation: media item {id} has a row but no revision marker"
            ),
        }
    }
}

impl From<DbError> for LiveError {
    fn from(err: DbError) -> Self {
        LiveError::Db(err)
    }
}

/// Advances the live marker of each id whose media item still exists, with
/// the triggers' greater-revision upsert (`RevisionFeed.mark_live/1`). An
/// id whose item is gone is ignored, so a tombstone is never resurrected.
/// For the revision clock only: ordinary writes advance markers through
/// the triggers.
pub async fn mark_live<C: sea_orm::ConnectionTrait>(
    conn: &C,
    backend: Backend,
    ids: &[Uuid],
) -> Result<(), DbError> {
    let mut seen = std::collections::HashSet::new();
    let ids: Vec<Uuid> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
    for chunk in ids.chunks(500) {
        let values: Vec<Value> = chunk.iter().map(|id| Value::from(id.to_string())).collect();
        let sql = match backend {
            // The migration's own helper keeps the existence check and the
            // upsert guard in one place.
            Backend::Postgres => {
                let rows = (1..=chunk.len())
                    .map(|i| format!("(${i}::text)"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "SELECT mydia_library_revision_mark_live(ids.id::uuid) FROM (VALUES {rows}) AS ids(id)"
                )
            }
            // SQLite has no stored function: the trigger's INSERT ... SELECT,
            // where `excluded.revision` is the AUTOINCREMENT value allocated
            // for the conflicting row.
            Backend::Sqlite => {
                let marks = vec!["?"; chunk.len()].join(", ");
                format!(
                    "INSERT INTO media_item_revisions (media_item_id, deleted) \
                     SELECT m.id, 0 FROM media_items AS m WHERE m.id IN ({marks}) \
                     ON CONFLICT (media_item_id) DO UPDATE SET \
                       revision = excluded.revision, \
                       deleted = excluded.deleted, \
                       changed_at = excluded.changed_at \
                     WHERE media_item_revisions.revision < excluded.revision"
                )
            }
        };
        let stmt = Statement::from_sql_and_values(conn.get_database_backend(), sql, values);
        conn.execute_raw(stmt).await.map_err(DbError::Query)?;
    }
    Ok(())
}

/// Advances the clock's watermark to `today`, marking every item whose
/// availability may have changed since it (`RevisionClock.catch_up/2`).
/// Returns how many items were marked; `0` when the watermark is already
/// at or past `today`. The markers and the watermark move in one
/// transaction, guarded on the watermark read before the library was asked
/// for the crossed items, so a concurrent sweep cannot deliver twice.
///
/// A database without the singleton row (one this server created, whose
/// baseline does not seed it as Elixir's migration does) gets it with
/// `today`, as if just migrated.
pub async fn catch_up(db: &Db, library: &Library, today: NaiveDate) -> Result<usize, ClockError> {
    let state = library_revision_clock::Entity::find_by_id(1)
        .one(db.conn())
        .await
        .map_err(DbError::Query)?;
    let Some(state) = state else {
        let row = library_revision_clock::ActiveModel {
            id: sea_orm::Set(1),
            last_processed_date: sea_orm::Set(DbDate(today)),
        };
        library_revision_clock::Entity::insert(row)
            .on_conflict_do_nothing()
            .exec_without_returning(db.conn())
            .await
            .map_err(DbError::Query)?;
        return Ok(0);
    };
    let watermark = state.last_processed_date.0;
    if watermark >= today {
        return Ok(0);
    }
    let ids = library
        .items_crossing(watermark, today)
        .await
        .map_err(|e| ClockError(e.to_string()))?;
    let backend = db.backend();
    let marked = db
        .write_txn(move |txn| {
            Box::pin(async move {
                let mut select = library_revision_clock::Entity::find_by_id(1);
                if backend == Backend::Postgres {
                    select = select.lock_exclusive();
                }
                let current = select.one(txn).await.map_err(DbError::Query)?;
                if current.map(|c| c.last_processed_date.0) != Some(watermark) {
                    return Ok(0);
                }
                mark_live(txn, backend, &ids).await?;
                library_revision_clock::Entity::update_many()
                    .col_expr(
                        library_revision_clock::Column::LastProcessedDate,
                        sea_orm::sea_query::Expr::value(DbDate(today)),
                    )
                    .filter(library_revision_clock::Column::Id.eq(1))
                    .exec(txn)
                    .await
                    .map_err(DbError::Query)?;
                Ok(ids.len())
            })
        })
        .await
        .map_err(|e| ClockError(e.to_string()))?;
    Ok(marked)
}

/// The revision clock sweep failed; nothing changed.
#[derive(Debug)]
pub struct ClockError(pub String);

impl std::fmt::Display for ClockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ClockError {}

impl From<DbError> for ClockError {
    fn from(err: DbError) -> Self {
        ClockError(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip_and_refuse_anything_else() {
        assert_eq!(encode_cursor(42), "djE6NDI");
        assert_eq!(decode_cursor("djE6NDI"), Some(42));
        assert_eq!(decode_cursor(&encode_cursor(1)), Some(1));
        for bad in [
            "",
            "not base64!",
            &URL_SAFE_NO_PAD.encode("v1:0"),
            &URL_SAFE_NO_PAD.encode("v1:-3"),
            &URL_SAFE_NO_PAD.encode("v1:12abc"),
            &URL_SAFE_NO_PAD.encode("v2:12"),
            &URL_SAFE_NO_PAD.encode("2026-01-01T00:00:00Z|x"),
        ] {
            assert_eq!(decode_cursor(bad), None, "{bad}");
        }
    }
}
