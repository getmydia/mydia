//! `SeaORM` entity for `feedback_submissions`; column types follow how the Elixir relay stores them.

use mydia_db::types::UtcSeconds;
use sea_orm::entity::prelude::*;

#[sea_orm::model]
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "feedback_submissions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub r#type: String,
    pub message: String,
    pub contact: Option<String>,
    pub instance_id: Option<String>,
    pub mydia_version: Option<String>,
    pub source_ip: Option<String>,
    pub state: String,
    pub github_ref: Option<String>,
    pub inserted_at: UtcSeconds,
    pub updated_at: UtcSeconds,
}

impl ActiveModelBehavior for ActiveModel {}
