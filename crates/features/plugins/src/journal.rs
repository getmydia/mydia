//! Page write journal (`plugin_write_journal`, `Mydia.Plugins.Journal`,
//! `JournalEntry`).

use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _, Set,
};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::plugin_write_journal;
use crate::error::PluginError;

#[derive(Debug, Clone, PartialEq)]
pub struct JournalRecord {
    pub id: Uuid,
    pub plugin_slug: String,
    pub user_id: Uuid,
    pub op: String,
    pub surface: String,
    pub args: Value,
    pub result: Value,
    pub inverse: Option<Value>,
    pub description: String,
    pub batch_id: String,
    pub status: String,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl JournalRecord {
    pub fn from_model(m: plugin_write_journal::Model) -> Self {
        let parse = |raw: &str| {
            serde_json::from_str::<Value>(raw).unwrap_or_else(|_| Value::Object(Default::default()))
        };
        Self {
            id: m.id.0,
            plugin_slug: m.plugin_slug,
            user_id: m.user_id.0,
            op: m.op,
            surface: m.surface,
            args: parse(&m.args),
            result: parse(&m.result),
            inverse: m.inverse.as_deref().map(parse),
            description: m.description,
            batch_id: m.batch_id,
            status: m.status,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inverse {
    Noop,
    Irreversible,
    Map(Value),
}

#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a separate input of the call"
)]
pub async fn record(
    db: &Db,
    clock: &dyn mydia_core::clock::Clock,
    slug: &str,
    user_id: Uuid,
    op: &str,
    surface: &str,
    args: &Value,
    result: &Value,
    inverse: Inverse,
    description: &str,
    batch_id: &str,
) -> Result<Option<JournalRecord>, PluginError> {
    if matches!(inverse, Inverse::Noop) {
        return Ok(None);
    }
    let now = UtcMicros::new(clock.now());
    let db = db.clone();
    let slug = slug.to_owned();
    let op = op.to_owned();
    let surface = surface.to_owned();
    let args = args.clone();
    let result = result.clone();
    let description = description.to_owned();
    let batch_id = batch_id.to_owned();
    db.write_txn_with(move |txn| {
        let args = args.clone();
        let result = result.clone();
        let slug = slug.clone();
        let op = op.clone();
        let surface = surface.clone();
        let description = description.clone();
        let batch_id = batch_id.clone();
        Box::pin(async move {
            record_in(
                txn,
                now,
                &slug,
                user_id,
                &op,
                &surface,
                &args,
                &result,
                inverse,
                &description,
                &batch_id,
            )
            .await
        })
    })
    .await
}

/// [`record`] inside the caller's transaction.
#[expect(
    clippy::too_many_arguments,
    reason = "the journal entry fields and a transaction handle"
)]
pub async fn record_in(
    txn: &sea_orm::DatabaseTransaction,
    now: UtcMicros,
    slug: &str,
    user_id: Uuid,
    op: &str,
    surface: &str,
    args: &Value,
    result: &Value,
    inverse: Inverse,
    description: &str,
    batch_id: &str,
) -> Result<Option<JournalRecord>, PluginError> {
    let (inverse_value, status) = match inverse {
        Inverse::Noop => return Ok(None),
        Inverse::Irreversible => (None, "irreversible"),
        Inverse::Map(map) => (Some(map.to_string()), "applied"),
    };
    let active = plugin_write_journal::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        plugin_slug: Set(slug.to_owned()),
        user_id: Set(DbUuid(user_id)),
        op: Set(op.to_owned()),
        surface: Set(surface.to_owned()),
        args: Set(args.to_string()),
        result: Set(result.to_string()),
        inverse: Set(inverse_value),
        description: Set(description.to_owned()),
        batch_id: Set(batch_id.to_owned()),
        status: Set(status.to_owned()),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    let inserted = active.insert(txn).await?;
    Ok(Some(JournalRecord::from_model(inserted)))
}

pub async fn list(
    db: &Db,
    slug: &str,
    user_id: Uuid,
    limit: usize,
) -> Result<Vec<JournalRecord>, PluginError> {
    let rows = plugin_write_journal::Entity::find()
        .filter(plugin_write_journal::Column::PluginSlug.eq(slug))
        .filter(plugin_write_journal::Column::UserId.eq(DbUuid(user_id)))
        .order_by_desc(plugin_write_journal::Column::InsertedAt)
        .order_by_desc(plugin_write_journal::Column::Id)
        .limit(limit as u64)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(JournalRecord::from_model).collect())
}

pub async fn get_for_user(
    db: &Db,
    user_id: Uuid,
    entry_id: Uuid,
) -> Result<Option<JournalRecord>, PluginError> {
    Ok(plugin_write_journal::Entity::find_by_id(DbUuid(entry_id))
        .filter(plugin_write_journal::Column::UserId.eq(DbUuid(user_id)))
        .one(db.conn())
        .await?
        .map(JournalRecord::from_model))
}

pub async fn applied_batch(
    db: &Db,
    user_id: Uuid,
    slug: &str,
    batch_id: &str,
) -> Result<Vec<JournalRecord>, PluginError> {
    let rows = plugin_write_journal::Entity::find()
        .filter(plugin_write_journal::Column::PluginSlug.eq(slug))
        .filter(plugin_write_journal::Column::UserId.eq(DbUuid(user_id)))
        .filter(plugin_write_journal::Column::BatchId.eq(batch_id))
        .filter(plugin_write_journal::Column::Status.eq("applied"))
        .order_by_desc(plugin_write_journal::Column::InsertedAt)
        .order_by_desc(plugin_write_journal::Column::Id)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(JournalRecord::from_model).collect())
}

/// Claims an applied entry for undo (`applied -> undone`), returning false
/// when it was not in `applied` state.
pub async fn claim(db: &Db, entry_id: Uuid) -> Result<bool, PluginError> {
    let result = plugin_write_journal::Entity::update_many()
        .col_expr(plugin_write_journal::Column::Status, Expr::value("undone"))
        .col_expr(
            plugin_write_journal::Column::UpdatedAt,
            Expr::value(UtcMicros::new(Utc::now())),
        )
        .filter(plugin_write_journal::Column::Id.eq(DbUuid(entry_id)))
        .filter(plugin_write_journal::Column::Status.eq("applied"))
        .exec(db.conn())
        .await?;
    Ok(result.rows_affected == 1)
}

pub async fn set_status(db: &Db, entry_id: Uuid, status: &str) -> Result<(), PluginError> {
    plugin_write_journal::Entity::update_many()
        .col_expr(plugin_write_journal::Column::Status, Expr::value(status))
        .col_expr(
            plugin_write_journal::Column::UpdatedAt,
            Expr::value(UtcMicros::new(Utc::now())),
        )
        .filter(plugin_write_journal::Column::Id.eq(DbUuid(entry_id)))
        .exec(db.conn())
        .await?;
    Ok(())
}

pub async fn get(db: &Db, entry_id: Uuid) -> Result<Option<JournalRecord>, PluginError> {
    Ok(plugin_write_journal::Entity::find_by_id(DbUuid(entry_id))
        .one(db.conn())
        .await?
        .map(JournalRecord::from_model))
}
