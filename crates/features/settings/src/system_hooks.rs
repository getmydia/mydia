//! `system` hooks implemented by `settings`: persisting the update-check
//! install id in `config_settings` (owned by this slice).

use std::sync::Arc;

use async_trait::async_trait;
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_system::hooks::InstallIdStore;
use sea_orm::sea_query::OnConflict;
use sea_orm::{EntityTrait as _, Set};
use uuid::Uuid;

use crate::ConfigReloaded;
use crate::entities::config_settings;

const INSTALL_ID_KEY: &str = "update_check.install_id";
const INSTALL_ID_CATEGORY: &str = "general";

pub(crate) struct InstallIdStoreHook {
    db: Db,
    config: ConfigHandle,
    events: EventBus,
    clock: Arc<dyn Clock>,
}

impl InstallIdStoreHook {
    pub(crate) fn new(
        db: Db,
        config: ConfigHandle,
        events: EventBus,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            db,
            config,
            events,
            clock,
        }
    }
}

#[async_trait]
impl InstallIdStore for InstallIdStoreHook {
    async fn store_install_id(&self, id: &str) -> Result<(), String> {
        let now = UtcSeconds::new(self.clock.now());
        let model = config_settings::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            key: Set(INSTALL_ID_KEY.to_owned()),
            value: Set(Some(id.to_owned())),
            category: Set(INSTALL_ID_CATEGORY.to_owned()),
            description: Set(None),
            updated_by_id: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        config_settings::Entity::insert(model)
            .on_conflict(
                OnConflict::column(config_settings::Column::Key)
                    .update_columns([
                        config_settings::Column::Value,
                        config_settings::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await
            .map_err(|err| err.to_string())?;
        self.config.reload(&self.db).await.map_err(|error| {
            format!("stored {INSTALL_ID_KEY} at {now:?} but reload failed: {error}")
        })?;
        self.events.publish(ConfigReloaded {
            key: INSTALL_ID_KEY.to_owned(),
        });
        Ok(())
    }
}
