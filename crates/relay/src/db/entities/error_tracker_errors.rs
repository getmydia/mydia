//! `SeaORM` entity for `error_tracker_errors`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcMicros;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "error_tracker_errors")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub kind: String,
    pub reason: String,
    pub source_line: String,
    pub source_function: String,
    pub status: String,
    /// Stored as a BLOB (the hex digest bytes), as `ErrorTracker` writes it.
    pub fingerprint: Vec<u8>,
    pub last_occurrence_at: UtcMicros,
    pub inserted_at: UtcMicros,
    pub updated_at: UtcMicros,
    pub muted: bool,
}

impl ActiveModelBehavior for ActiveModel {}
