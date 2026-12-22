//! Targeted reads of the `events` table by resource, for a single stored
//! decision history such as `Mydia.Jobs.MonitoringRepair`'s monitoring
//! decision query.

use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::events;
use crate::{System, SystemError};

/// One stored event for a resource, as `resource_decisions` returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceDecision {
    pub resource_id: Uuid,
    pub kind: String,
    /// The stored metadata; `None` when absent or not JSON.
    pub metadata: Option<Value>,
}

impl System {
    /// Events of `types` stored for resources of `resource_type` whose id is
    /// in `resource_ids`, newest first by `(inserted_at, id)`.
    pub async fn resource_decisions(
        &self,
        resource_type: &str,
        resource_ids: &[Uuid],
        types: &[&str],
    ) -> Result<Vec<ResourceDecision>, SystemError> {
        if resource_ids.is_empty() || types.is_empty() {
            return Ok(Vec::new());
        }
        let rows = events::Entity::find()
            .filter(events::Column::ResourceType.eq(resource_type))
            .filter(events::Column::ResourceId.is_in(resource_ids.iter().copied().map(DbUuid)))
            .filter(events::Column::Type.is_in(types.iter().copied()))
            .order_by_desc(events::Column::InsertedAt)
            .order_by_desc(events::Column::Id)
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(ResourceDecision {
                    resource_id: r.resource_id?.0,
                    kind: r.r#type,
                    metadata: r.metadata.and_then(|m| serde_json::from_str(&m).ok()),
                })
            })
            .collect())
    }
}
