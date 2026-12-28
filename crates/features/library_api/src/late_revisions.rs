//! Keeps a library change that commits after a newer one for the same item.
//!
//! Postgres hands out revisions outside commit order, so a transaction can
//! hold a revision older than the marker another one has already committed for
//! its media item. The function Elixir mydia created dropped such a write, and
//! with it a deletion that no later write repeats: a client that had read the
//! newer marker kept the item forever.
//!
//! SQLite allocates revisions under its write lock, in commit order.

use mydia_db::Migration;
use sea_orm::{ConnectionTrait, DbBackend, DbErr};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261228010000_retry_late_library_revisions".to_owned(),
        migration: Box::new(RetryLateRevisions),
    }]
}

struct RetryLateRevisions;

impl MigrationName for RetryLateRevisions {
    fn name(&self) -> &'static str {
        "retry_late_library_revisions"
    }
}

/// The upsert locks the marker even when its `WHERE` refuses the row, so
/// nothing commits a newer one before the retry.
///
/// A late change to an item whose deletion has committed is dropped: the
/// tombstone is the item's last state.
const APPLY: &str = "\
CREATE OR REPLACE FUNCTION mydia_library_revision_apply(
  p_media_item_id uuid, p_revision bigint, p_deleted boolean
) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
  v_revision bigint := p_revision;
BEGIN
  LOOP
    INSERT INTO media_item_revisions (revision, media_item_id, deleted, changed_at)
    VALUES (v_revision, p_media_item_id, p_deleted, timezone('UTC', clock_timestamp()))
    ON CONFLICT (media_item_id) DO UPDATE
    SET revision = EXCLUDED.revision,
        deleted = EXCLUDED.deleted,
        changed_at = EXCLUDED.changed_at
    WHERE media_item_revisions.revision < EXCLUDED.revision;

    IF FOUND THEN
      RETURN;
    END IF;

    IF NOT p_deleted
       AND NOT EXISTS (SELECT 1 FROM media_items WHERE id = p_media_item_id) THEN
      RETURN;
    END IF;

    v_revision := nextval(pg_get_serial_sequence('media_item_revisions', 'revision')::regclass);
  END LOOP;
END
$$";

#[async_trait::async_trait]
impl MigrationTrait for RetryLateRevisions {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        if conn.get_database_backend() == DbBackend::Postgres {
            conn.execute_unprepared(APPLY).await?;
        }
        Ok(())
    }
}
