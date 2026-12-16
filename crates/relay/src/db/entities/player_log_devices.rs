//! `SeaORM` entity for `player_log_devices`; column types follow how the Elixir relay stores them.

use mydia_db::types::{DbDate, UtcSeconds};
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "player_log_devices")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub device_id: String,
    pub name: Option<String>,
    pub platform: Option<String>,
    pub os_version: Option<String>,
    pub app_version: Option<String>,
    pub first_seen_at: UtcSeconds,
    pub last_seen_at: UtcSeconds,
    pub bytes_today: i64,
    pub bytes_day: Option<DbDate>,
}

impl ActiveModelBehavior for ActiveModel {}
