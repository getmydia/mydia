//! A forward-only keyset read over the `events` table, for the Library API's
//! `events` feed (`Mydia.LibraryApi.EventFeed.list/1`): oldest first by
//! `(inserted_at, id)`, strictly after a cursor, with rows younger than a
//! settle time withheld.

use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::events;
use crate::{System, SystemError};

/// One stored event.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedEvent {
    pub id: Uuid,
    pub kind: String,
    pub inserted_at: DateTime<Utc>,
    /// `info`, `warning` or `error`.
    pub severity: String,
    pub resource_type: Option<String>,
    pub resource_id: Option<Uuid>,
    /// The stored metadata; `None` when absent or not JSON.
    pub metadata: Option<Value>,
}

impl System {
    /// Up to `limit` events of `types` stored at or before `settled`,
    /// strictly after `after` (`(inserted_at, id)`), oldest first.
    pub async fn event_feed(
        &self,
        types: &[String],
        after: Option<(DateTime<Utc>, Uuid)>,
        settled: DateTime<Utc>,
        limit: u64,
    ) -> Result<Vec<FeedEvent>, SystemError> {
        let mut select = events::Entity::find()
            .filter(events::Column::Type.is_in(types.iter().map(String::as_str)))
            .filter(events::Column::InsertedAt.lte(UtcSeconds::new(settled)));
        if let Some((at, id)) = after {
            let at = UtcSeconds::new(at);
            select = select.filter(
                Condition::any()
                    .add(events::Column::InsertedAt.gt(at))
                    .add(
                        Condition::all()
                            .add(events::Column::InsertedAt.eq(at))
                            .add(events::Column::Id.gt(DbUuid(id))),
                    ),
            );
        }
        let rows = select
            .order_by_asc(events::Column::InsertedAt)
            .order_by_asc(events::Column::Id)
            .limit(limit)
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| FeedEvent {
                id: r.id.0,
                kind: r.r#type,
                inserted_at: r.inserted_at.get(),
                severity: r.severity,
                resource_type: r.resource_type,
                resource_id: r.resource_id.map(|id| id.0),
                metadata: r.metadata.and_then(|m| serde_json::from_str(&m).ok()),
            })
            .collect())
    }
}
