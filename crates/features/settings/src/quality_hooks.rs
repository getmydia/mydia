//! `quality` hooks implemented by `settings`: seeding the default quality
//! profile's `config_settings` row at boot (`maybe_seed_default_quality_profile/0`)
//! and storing the quality guide's answers.

use std::sync::Arc;

use async_trait::async_trait;
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_quality::hooks::DefaultProfileSetting;
use mydia_quality::settings::{DEFAULT_QUALITY_PROFILE_ID, QUALITY_GUIDE};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use uuid::Uuid;

use crate::ConfigReloaded;
use crate::entities::config_settings;

const DEFAULT_PROFILE_DESCRIPTION: &str = "Default quality profile for adding media";

pub(crate) struct DefaultProfileSettingHook {
    db: Db,
    config: ConfigHandle,
    events: EventBus,
    clock: Arc<dyn Clock>,
}

impl DefaultProfileSettingHook {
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
impl DefaultProfileSetting for DefaultProfileSettingHook {
    async fn seed_default_profile_if_absent(&self, profile_id: Uuid) -> Result<bool, String> {
        let key = DEFAULT_QUALITY_PROFILE_ID.key;
        let existing = config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq(key))
            .one(self.db.conn())
            .await
            .map_err(|err| err.to_string())?;
        if existing.is_some() {
            return Ok(false);
        }

        let now = UtcSeconds::new(self.clock.now());
        let model = config_settings::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            key: Set(key.to_owned()),
            value: Set(Some(profile_id.to_string())),
            category: Set(DEFAULT_QUALITY_PROFILE_ID.category.to_owned()),
            description: Set(Some(DEFAULT_PROFILE_DESCRIPTION.to_owned())),
            updated_by_id: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        model
            .insert(self.db.conn())
            .await
            .map_err(|err| err.to_string())?;
        self.config
            .reload(&self.db)
            .await
            .map_err(|error| format!("stored {key} for {profile_id} but reload failed: {error}"))?;
        self.events.publish(ConfigReloaded {
            key: key.to_owned(),
        });
        Ok(true)
    }

    async fn store_guide(&self, profile_id: Uuid, guide: &str) -> Result<(), String> {
        let now = UtcSeconds::new(self.clock.now());
        let rows = [
            (DEFAULT_QUALITY_PROFILE_ID, profile_id.to_string()),
            (QUALITY_GUIDE, guide.to_owned()),
        ];
        let models = rows.map(|(def, value)| config_settings::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            key: Set(def.key.to_owned()),
            value: Set(Some(value)),
            category: Set(def.category.to_owned()),
            description: Set(None),
            updated_by_id: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        });
        self.db
            .write_txn(|txn| {
                Box::pin(async move {
                    config_settings::Entity::insert_many(models)
                        .on_conflict(
                            OnConflict::column(config_settings::Column::Key)
                                .update_columns([
                                    config_settings::Column::Value,
                                    config_settings::Column::UpdatedAt,
                                ])
                                .to_owned(),
                        )
                        .exec_without_returning(txn)
                        .await?;
                    Ok(())
                })
            })
            .await
            .map_err(|err| err.to_string())?;
        self.config
            .reload(&self.db)
            .await
            .map_err(|error| format!("stored the answers but reload failed: {error}"))?;
        for def in [DEFAULT_QUALITY_PROFILE_ID, QUALITY_GUIDE] {
            self.events.publish(ConfigReloaded {
                key: def.key.to_owned(),
            });
        }
        Ok(())
    }
}
