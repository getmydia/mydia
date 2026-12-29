//! The `Settings` service: validated writes to `config_settings`, followed by
//! a config reload and a [`ConfigReloaded`] event, plus the invalid-row
//! report (ports `Mydia.Settings` config functions, `Schema.Paths` casts and
//! `RuntimeConfig.invalid_config_settings/0`).
//!
//! Rows whose key is not registered (written by Elixir for settings later
//! phases port) are never listed, changed or deleted here; they still reach
//! the config overlay.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, Resolved, SettingDef, SettingKind, SettingsRegistry, Source};
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::{Audience, Event, EventBus};
use mydia_http::AppState;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::SettingsError;
use crate::entities::config_settings;

/// A setting was written or removed and the config reloaded. Admins only.
#[derive(Debug, Clone, Serialize)]
pub struct ConfigReloaded {
    /// The key whose row changed.
    pub key: String,
}

impl Event for ConfigReloaded {
    const TOPIC: &'static str = "settings.config_reloaded";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// A stored `config_settings` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRow {
    pub id: Uuid,
    pub key: String,
    pub value: Option<String>,
    pub category: String,
    pub description: Option<String>,
    pub updated_by_id: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

impl From<config_settings::Model> for StoredRow {
    fn from(m: config_settings::Model) -> Self {
        Self {
            id: m.id.0,
            key: m.key,
            value: m.value,
            category: m.category,
            description: m.description,
            updated_by_id: m.updated_by_id.map(|u| u.0),
            updated_at: m.updated_at.get(),
        }
    }
}

/// A stored row of a registered setting that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidRow {
    pub id: Uuid,
    pub key: String,
    pub reason: String,
}

/// Validated access to the `config_settings` overlay. Cheap to clone.
#[derive(Clone)]
pub struct Settings {
    db: Db,
    config: ConfigHandle,
    registry: Arc<SettingsRegistry>,
    events: EventBus,
    clock: Arc<dyn Clock>,
}

impl Settings {
    pub fn new(
        db: Db,
        config: ConfigHandle,
        registry: Arc<SettingsRegistry>,
        events: EventBus,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            db,
            config,
            registry,
            events,
            clock,
        }
    }

    /// The service over the server's shared state.
    pub fn from_state(state: &AppState) -> Self {
        Self::new(
            state.db.clone(),
            state.config.clone(),
            state.settings.clone(),
            state.events.clone(),
            state.clock.clone(),
        )
    }

    pub fn registry(&self) -> &SettingsRegistry {
        &self.registry
    }

    /// The registered definition of `key`.
    pub fn def(&self, key: &str) -> Result<&SettingDef, SettingsError> {
        self.registry
            .get(key)
            .ok_or_else(|| SettingsError::UnknownKey {
                key: key.to_owned(),
            })
    }

    /// The effective value of a registered setting and its source.
    pub fn resolve(&self, def: &SettingDef) -> Resolved {
        self.config.current().resolve_def(def)
    }

    /// Whether an environment variable currently sets the key (and wins).
    pub fn env_controlled(&self, def: &SettingDef) -> Option<&'static str> {
        let resolved = self.resolve(def);
        (resolved.source == Source::Env && !def.db_over_env).then(|| resolved.env_var.unwrap_or(""))
    }

    /// Stores `raw` for `key` and reloads the config. Refuses unknown,
    /// read-only and env-controlled keys and values that do not parse. A
    /// value equal to the current effective one changes nothing, except for
    /// a `db_over_env` key without a stored row.
    pub async fn upsert(
        &self,
        key: &str,
        raw: &str,
        actor: Option<Uuid>,
    ) -> Result<Resolved, SettingsError> {
        let _writing = self.config.lock_writes().await;
        let def = self.writable(key)?;
        let raw = def.normalized(raw);
        let parsed = validate(def, &raw).map_err(|reason| SettingsError::InvalidValue {
            key: key.to_owned(),
            reason,
        })?;
        self.check_auth_change(key, Some(&raw))?;
        self.check_def_rule(def, &raw)?;
        // A `db_over_env` value equal to the env-derived one is still
        // stored: saving pins it against later env changes (Elixir).
        let current = self.resolve(def);
        if current.value == parsed && (!def.db_over_env || current.source == Source::Database) {
            return Ok(current);
        }
        self.write(def, &raw, None, actor).await?;
        self.reloaded(key).await?;
        Ok(self.resolve(def))
    }

    /// The legacy API's write: like [`upsert`](Self::upsert) but always
    /// writes, keeps `description` when `None`, and returns whether the row
    /// was created along with the stored row. Like Elixir's
    /// `ConfigController.perform_update/4` it records no actor: a new row has
    /// no `updated_by_id` and an update keeps the stored one.
    pub async fn put_legacy(
        &self,
        key: &str,
        raw: &str,
        description: Option<String>,
        category_for_new: &str,
    ) -> Result<(bool, StoredRow), SettingsError> {
        let _writing = self.config.lock_writes().await;
        let def = self.writable(key)?;
        let raw = def.normalized(raw);
        validate(def, &raw).map_err(|reason| SettingsError::InvalidValue {
            key: key.to_owned(),
            reason,
        })?;
        self.check_auth_change(key, Some(&raw))?;
        self.check_def_rule(def, &raw)?;
        let created = self
            .write_with_category(def, &raw, description, Actor::Keep, category_for_new)
            .await?;
        self.reloaded(key).await?;
        let row = self.row(key).await?.ok_or(SettingsError::NoOverride)?;
        Ok((created, row))
    }

    /// Removes the stored row of a registered key and reloads, returning the
    /// value the key falls back to.
    pub async fn delete_override(&self, key: &str) -> Result<Resolved, SettingsError> {
        let _writing = self.config.lock_writes().await;
        let def = self.registry.get(key).ok_or(SettingsError::NoOverride)?;
        if let Some(env) = self.env_controlled(def) {
            return Err(SettingsError::EnvControlled {
                key: key.to_owned(),
                env,
            });
        }
        self.check_auth_change(key, None)?;
        self.check_def_removal(def)?;
        let before = config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq(key))
            .all(self.db.conn())
            .await?;
        let deleted = config_settings::Entity::delete_many()
            .filter(config_settings::Column::Key.eq(key))
            .exec(self.db.conn())
            .await?;
        if deleted.rows_affected == 0 {
            return Err(SettingsError::NoOverride);
        }
        // The row can hide an unusable value in the YAML file. Left deleted,
        // the next start would refuse to boot on that value.
        if let Err(error) = self.reloaded(key).await {
            self.restore(vec![key.to_owned()], before).await?;
            return Err(error);
        }
        Ok(self.resolve(def))
    }

    /// Stores (`Some`) or removes (`None`) several rows in one transaction,
    /// then reloads the config once and publishes one [`ConfigReloaded`], as
    /// Elixir's `Mydia.Config.FormSupport.persist/5` does for a form. Nothing
    /// is written when a change is refused, and the previous rows are put
    /// back when the config does not reload. Removing a missing row is fine.
    ///
    /// # Errors
    ///
    /// The first refused change, or the database's or the reload's error.
    pub async fn save_many(
        &self,
        changes: &[(&str, Option<String>)],
        actor: Option<Uuid>,
    ) -> Result<(), SettingsError> {
        let Some((first, _)) = changes.first() else {
            return Ok(());
        };
        let _writing = self.config.lock_writes().await;
        let mut writes = Vec::with_capacity(changes.len());
        let mut normalized = Vec::with_capacity(changes.len());
        // Each rule sees every change, so a value and the ones it needs (a VPN
        // provider and its sign-in) can be saved together.
        let mut candidate = self.config.current().as_ref().clone();
        for (key, value) in changes {
            let def = self.writable(key)?;
            let value = value.as_ref().map(|raw| def.normalized(raw));
            candidate = candidate.with_overlay_change(def.key, value.as_deref());
            normalized.push((def, value));
        }
        for (def, value) in normalized {
            let refused = |reason: String| SettingsError::InvalidValue {
                key: def.key.to_owned(),
                reason,
            };
            if let Some(raw) = &value {
                validate(def, raw).map_err(refused)?;
                def.check_change(&candidate, raw).map_err(refused)?;
            } else {
                def.check_removal(&candidate).map_err(refused)?;
            }
            candidate
                .validate_auth_with_overlay_change(def.key, value.as_deref())
                .map_err(|error| refused(error.to_string()))?;
            writes.push((def.key.to_owned(), def.category.to_owned(), value));
        }
        let now = UtcSeconds::new(self.clock.now());
        let keys: Vec<String> = writes.iter().map(|(key, _, _)| key.clone()).collect();
        let before = config_settings::Entity::find()
            .filter(config_settings::Column::Key.is_in(keys.clone()))
            .all(self.db.conn())
            .await?;
        self.db
            .write_txn_with::<_, SettingsError, _>(|txn| {
                Box::pin(async move {
                    for (key, category, value) in writes {
                        let Some(value) = value else {
                            config_settings::Entity::delete_many()
                                .filter(config_settings::Column::Key.eq(key))
                                .exec(txn)
                                .await?;
                            continue;
                        };
                        let model = config_settings::ActiveModel {
                            id: Set(DbUuid(Uuid::new_v4())),
                            key: Set(key),
                            value: Set(Some(value)),
                            category: Set(category),
                            description: Set(None),
                            updated_by_id: Set(actor.map(DbUuid)),
                            inserted_at: Set(now),
                            updated_at: Set(now),
                        };
                        config_settings::Entity::insert(model)
                            .on_conflict(
                                OnConflict::column(config_settings::Column::Key)
                                    .update_columns([
                                        config_settings::Column::Value,
                                        config_settings::Column::UpdatedById,
                                        config_settings::Column::UpdatedAt,
                                    ])
                                    .to_owned(),
                            )
                            .exec_without_returning(txn)
                            .await?;
                    }
                    Ok(())
                })
            })
            .await?;
        if let Err(error) = self.reloaded(first).await {
            self.restore(keys, before).await?;
            return Err(error);
        }
        Ok(())
    }

    /// Puts the rows of `keys` back to `before`.
    async fn restore(
        &self,
        keys: Vec<String>,
        before: Vec<config_settings::Model>,
    ) -> Result<(), SettingsError> {
        self.db
            .write_txn_with::<_, SettingsError, _>(|txn| {
                Box::pin(async move {
                    config_settings::Entity::delete_many()
                        .filter(config_settings::Column::Key.is_in(keys))
                        .exec(txn)
                        .await?;
                    for row in before {
                        config_settings::Entity::insert(
                            sea_orm::IntoActiveModel::into_active_model(row).reset_all(),
                        )
                        .exec_without_returning(txn)
                        .await?;
                    }
                    Ok(())
                })
            })
            .await
    }

    /// Every stored row, in key order.
    pub async fn rows(&self) -> Result<Vec<StoredRow>, SettingsError> {
        let mut rows: Vec<StoredRow> = config_settings::Entity::find()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(StoredRow::from)
            .collect();
        rows.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(rows)
    }

    /// The stored row of `key`, if any.
    pub async fn row(&self, key: &str) -> Result<Option<StoredRow>, SettingsError> {
        Ok(config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq(key))
            .one(self.db.conn())
            .await?
            .map(StoredRow::from))
    }

    /// Stored rows of registered keys that cannot be used, with the reason.
    /// Rows of unregistered keys are never listed.
    pub async fn invalid_rows(&self) -> Result<Vec<InvalidRow>, SettingsError> {
        Ok(self
            .rows()
            .await?
            .into_iter()
            .filter_map(|row| self.invalid_reason(&row).map(|reason| (row, reason)))
            .map(|(row, reason)| InvalidRow {
                id: row.id,
                key: row.key,
                reason,
            })
            .collect())
    }

    /// Deletes one row [`invalid_rows`](Self::invalid_rows) lists, and
    /// reloads. Any other id is `InvalidRowNotFound`.
    pub async fn delete_invalid(&self, id: Uuid) -> Result<(), SettingsError> {
        let _writing = self.config.lock_writes().await;
        let row = config_settings::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .map(StoredRow::from)
            .ok_or(SettingsError::InvalidRowNotFound)?;
        if self.invalid_reason(&row).is_none() {
            return Err(SettingsError::InvalidRowNotFound);
        }
        config_settings::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await?;
        self.reloaded(&row.key).await
    }

    fn invalid_reason(&self, row: &StoredRow) -> Option<String> {
        let def = self.registry.get(&row.key)?;
        let raw = row.value.as_deref()?;
        if !def.editable {
            return Some(read_only(def).to_string());
        }
        validate(def, raw).err()
    }

    fn writable(&self, key: &str) -> Result<&SettingDef, SettingsError> {
        let def = self.def(key)?;
        if !def.editable {
            return Err(read_only(def));
        }
        if let Some(env) = self.env_controlled(def) {
            return Err(SettingsError::EnvControlled {
                key: key.to_owned(),
                env,
            });
        }
        Ok(def)
    }

    /// Runs the definition's own rule over the configuration the write would
    /// produce (`SettingDef::validate`).
    fn check_def_rule(&self, def: &SettingDef, raw: &str) -> Result<(), SettingsError> {
        def.check_change(&self.config.current(), raw)
            .map_err(|reason| SettingsError::InvalidValue {
                key: def.key.to_owned(),
                reason,
            })
    }

    /// Runs the definition's own rule over the configuration removing the
    /// stored row would produce.
    fn check_def_removal(&self, def: &SettingDef) -> Result<(), SettingsError> {
        def.check_removal(&self.config.current())
            .map_err(|reason| SettingsError::InvalidValue {
                key: def.key.to_owned(),
                reason,
            })
    }

    /// Refuses a write (or row removal) whose merged `auth` configuration
    /// would violate Elixir's schema rules (no sign-in method left, or OIDC
    /// enabled without credentials).
    fn check_auth_change(&self, key: &str, value: Option<&str>) -> Result<(), SettingsError> {
        self.config
            .current()
            .validate_auth_with_overlay_change(key, value)
            .map_err(|error| SettingsError::InvalidValue {
                key: key.to_owned(),
                reason: error.to_string(),
            })
    }

    async fn write(
        &self,
        def: &SettingDef,
        raw: &str,
        description: Option<String>,
        actor: Option<Uuid>,
    ) -> Result<bool, SettingsError> {
        self.write_with_category(def, raw, description, Actor::Set(actor), def.category)
            .await
    }

    /// Inserts or updates the row; `category` applies to a new row only.
    async fn write_with_category(
        &self,
        def: &SettingDef,
        raw: &str,
        description: Option<String>,
        actor: Actor,
        category: &str,
    ) -> Result<bool, SettingsError> {
        let now = UtcSeconds::new(self.clock.now());
        let existed = self.row(def.key).await?.is_some();
        let mut update = vec![
            config_settings::Column::Value,
            config_settings::Column::UpdatedAt,
        ];
        let actor = match actor {
            Actor::Set(actor) => {
                update.push(config_settings::Column::UpdatedById);
                actor
            }
            Actor::Keep => None,
        };
        if description.is_some() {
            update.push(config_settings::Column::Description);
        }
        let model = config_settings::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            key: Set(def.key.to_owned()),
            value: Set(Some(raw.to_owned())),
            category: Set(category.to_owned()),
            description: Set(description),
            updated_by_id: Set(actor.map(DbUuid)),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        config_settings::Entity::insert(model)
            .on_conflict(
                OnConflict::column(config_settings::Column::Key)
                    .update_columns(update)
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await?;
        Ok(!existed)
    }

    async fn reloaded(&self, key: &str) -> Result<(), SettingsError> {
        self.config.reload(&self.db).await?;
        self.events.publish(ConfigReloaded {
            key: key.to_owned(),
        });
        Ok(())
    }
}

/// What a write records in `updated_by_id`.
enum Actor {
    /// This user (or none), on insert and update.
    Set(Option<Uuid>),
    /// None on insert; an update leaves the stored one.
    Keep,
}

fn read_only(def: &SettingDef) -> SettingsError {
    SettingsError::ReadOnly {
        key: def.key.to_owned(),
        env: def.env.first().copied().unwrap_or(""),
    }
}

/// Parses `raw` for `def` the way Elixir's `Schema.Paths.cast_overlay/2`
/// does, with its messages. Blank clears a setting that has no default
/// (`None`); a String setting keeps the blank string.
pub(crate) fn validate(def: &SettingDef, raw: &str) -> Result<Option<Value>, String> {
    if raw.trim().is_empty() && def.kind != SettingKind::String && def.default.is_none() {
        return Ok(None);
    }
    mydia_config::parse_value(&def.kind, raw)
        .map(Some)
        .map_err(|_| match def.kind {
            SettingKind::Select(options) | SettingKind::CaseFoldingSelect(options) => format!(
                "{}: {:?} is not one of {}",
                def.key,
                raw,
                options.join(", ")
            ),
            SettingKind::Bool | SettingKind::StrictBool => {
                format!("{}: {raw:?} is not a valid :boolean", def.key)
            }
            SettingKind::Int => format!("{}: {raw:?} is not a valid :integer", def.key),
            SettingKind::List => format!("{}: {raw:?} is not a valid {{:array, :string}}", def.key),
            SettingKind::String => format!("{}: {raw:?} is not a valid :string", def.key),
        })
}
