//! The files each import run added on its own. Not an Elixir table: created by
//! `20261228220000_create_import_run_files`.

use mydia_db::types::DbUuid;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "import_run_files")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub media_file_id: DbUuid,
    pub import_run_id: DbUuid,
}

impl ActiveModelBehavior for ActiveModel {}
