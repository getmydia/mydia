//! `SeaORM` entity for `update_checks`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcSeconds;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "update_checks")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub install_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    /// `YYYY-MM-DD` text (the Monday of the week); a date codec cannot be a key.
    pub week: String,
    pub version: String,
    pub arch: String,
    pub db: String,
    pub checked_at: UtcSeconds,
}

impl ActiveModelBehavior for ActiveModel {}
