//! `SeaORM` entity for `backup_slots`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcMicros;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_slots")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub vault_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub slot_id: String,
    pub seq: i64,
    pub epoch: i64,
    pub size: i64,
    pub path: String,
    pub updated_at: UtcMicros,
}

impl ActiveModelBehavior for ActiveModel {}
