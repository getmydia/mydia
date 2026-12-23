//! `SeaORM` entity for `player_log_reports`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcSeconds;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "player_log_reports")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub code: String,
    pub device_id: String,
    pub note: Option<String>,
    pub inserted_at: UtcSeconds,
}

impl ActiveModelBehavior for ActiveModel {}
