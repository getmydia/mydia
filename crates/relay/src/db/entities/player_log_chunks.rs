//! `SeaORM` entity for `player_log_chunks`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcSeconds;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "player_log_chunks")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub device_id: String,
    pub kind: String,
    pub path: String,
    pub first_t: i64,
    pub last_t: i64,
    pub line_count: i64,
    pub bytes: i64,
    /// JSON text, kept verbatim so a round trip is byte-exact.
    pub sessions: String,
    pub report_code: Option<String>,
    pub inserted_at: UtcSeconds,
}

impl ActiveModelBehavior for ActiveModel {}
