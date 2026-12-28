//! Keeps a client's cursor from passing a library change that is not yet
//! committed.
//!
//! Postgres hands out revisions outside commit order: revision 11 can commit
//! while the transaction holding 10 is still open. A client that polls between
//! the two would move its cursor to 11 and never be sent 10.
//!
//! So a transaction announces, before it takes its first revision, one that
//! every revision it will take is greater than (its floor), as a shared
//! advisory lock that ends with the transaction. Nothing waits for these
//! locks: [`readable_up_to`] reads them from `pg_locks`, and the feed stops at
//! the lowest floor.
//!
//! SQLite allocates revisions under its write lock, in commit order.

use mydia_db::{Backend, Db, DbError, Migration};
use sea_orm::{ConnectionTrait, DbBackend, DbErr, Statement};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

/// The top 16 bits of a floor's lock key; the floor is the other 48.
const LOCK_CLASS: i64 = 0x4D4C;

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261228020000_track_uncommitted_library_revisions".to_owned(),
        migration: Box::new(TrackUncommittedRevisions),
    }]
}

struct TrackUncommittedRevisions;

impl MigrationName for TrackUncommittedRevisions {
    fn name(&self) -> &'static str {
        "track_uncommitted_library_revisions"
    }
}

/// Every trigger takes its revision here. The setting lasts as long as the
/// lock (both end with the transaction, or with the savepoint they were made
/// in), so a transaction changing many items holds one lock, not one for each.
fn mark_changed() -> String {
    format!(
        "\
CREATE OR REPLACE FUNCTION mydia_mark_media_item_changed(
  p_media_item_id uuid, p_deleted boolean DEFAULT false
) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
  v_sequence regclass := pg_get_serial_sequence('media_item_revisions', 'revision')::regclass;
  v_floor bigint;
BEGIN
  IF p_media_item_id IS NULL THEN
    RETURN;
  END IF;

  IF coalesce(current_setting('mydia.library_revision_floor', true), '') = '' THEN
    v_floor := coalesce(pg_sequence_last_value(v_sequence), 0);
    PERFORM pg_advisory_xact_lock_shared(({LOCK_CLASS}::bigint << 48) | v_floor);
    PERFORM set_config('mydia.library_revision_floor', v_floor::text, true);
  END IF;

  PERFORM mydia_library_revision_apply(p_media_item_id, nextval(v_sequence), p_deleted);
END
$$"
    )
}

#[async_trait::async_trait]
impl MigrationTrait for TrackUncommittedRevisions {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        if conn.get_database_backend() == DbBackend::Postgres {
            conn.execute_unprepared(&mark_changed()).await?;
        }
        Ok(())
    }
}

/// How far the feed can be read now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Readable {
    All,
    UpTo(i64),
    Nothing,
}

/// The revision up to which every change is committed, or was rolled back. The
/// caller must read the markers in a later statement.
///
/// The newest committed marker comes from the statement's snapshot, taken
/// before the locks are read. A transaction holding an older revision then
/// either still holds its lock, or has committed, and the caller's later
/// statement sees its changes.
pub(crate) async fn readable_up_to(db: &Db) -> Result<Readable, DbError> {
    if db.backend() == Backend::Sqlite {
        return Ok(Readable::All);
    }
    let conn = db.conn();
    let sql = format!(
        "SELECT (SELECT max(revision) FROM media_item_revisions), \
                (SELECT min(((classid::bigint & 65535) << 32) | objid::bigint) \
                 FROM pg_locks \
                 WHERE locktype = 'advisory' AND mode = 'ShareLock' AND objsubid = 1 \
                   AND classid::bigint >> 16 = {LOCK_CLASS} \
                   AND database = (SELECT oid FROM pg_database \
                                   WHERE datname = current_database()))"
    );
    let row = conn
        .query_one_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .map_err(DbError::Query)?;
    let Some(row) = row else {
        return Ok(Readable::Nothing);
    };
    let newest: Option<i64> = row.try_get_by_index(0).map_err(DbError::Query)?;
    let floor: Option<i64> = row.try_get_by_index(1).map_err(DbError::Query)?;
    Ok(newest.map_or(Readable::Nothing, |newest| {
        Readable::UpTo(floor.map_or(newest, |floor| newest.min(floor)))
    }))
}
