//! `SeaORM` entity for `backup_members`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcMicros;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_members")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub vault_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub signer: String,
    pub slot_id: String,
    pub envelope: String,
    pub box_pub: String,
    pub inserted_at: UtcMicros,
}

impl ActiveModelBehavior for ActiveModel {}
