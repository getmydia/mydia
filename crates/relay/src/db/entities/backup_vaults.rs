//! `SeaORM` entity for `backup_vaults`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcMicros;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "backup_vaults")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub epoch: i64,
    pub lookup_hash: String,
    pub recovery_signer: String,
    pub recovery_envelope: String,
    pub last_write_at: Option<UtcMicros>,
    pub inserted_at: UtcMicros,
    pub updated_at: UtcMicros,
}

impl ActiveModelBehavior for ActiveModel {}
