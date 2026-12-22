//! `SeaORM` entity for `error_tracker_occurrences`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcMicros;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "error_tracker_occurrences")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    /// JSON text, kept verbatim.
    pub context: String,
    pub reason: String,
    /// JSON text, kept verbatim.
    pub stacktrace: String,
    pub error_id: i64,
    pub inserted_at: UtcMicros,
    /// JSON text, kept verbatim.
    pub breadcrumbs: String,
}

impl ActiveModelBehavior for ActiveModel {}
