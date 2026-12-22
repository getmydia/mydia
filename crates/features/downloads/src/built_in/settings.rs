//! The admin form's rules for the built-in client
//! (`Mydia.Downloads.BuiltIn.Settings`).
//!
//! Values live in `config_settings` under `built_in_torrent.<field>`; an
//! environment variable wins over a saved row, which wins over the default.
//! A field whose variable is set is read-only: it is skipped, never written.
//! Saving reloads the config; the manager applies it.

use std::collections::BTreeMap;

use mydia_config::{Config, SettingDef};
use mydia_settings::{Settings, SettingsError};
use sea_orm::{ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::config::{
    BuiltInConfig, MAX_RATE_LIMIT_KIB, MIN_RATE_LIMIT_KIB, Section, SeedGoalAction, SystemProbe,
    parse_ratio,
};
use crate::Downloads;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::settings::{
    BUILT_IN_API_PORT, BUILT_IN_DOWNLOAD_LIMIT_KIB, BUILT_IN_DOWNLOAD_PATH, BUILT_IN_ENABLED,
    BUILT_IN_LISTEN_PORT, BUILT_IN_MIN_FREE_SPACE_GB, BUILT_IN_NAME, BUILT_IN_PRIORITY,
    BUILT_IN_SEED_GOAL_ACTION, BUILT_IN_SEED_RATIO, BUILT_IN_SEED_TIME, BUILT_IN_STATE_PATH,
    BUILT_IN_THROUGH_VPN, BUILT_IN_UPLOAD_LIMIT_KIB,
};

pub const FIELDS: [&SettingDef; 13] = [
    &BUILT_IN_ENABLED,
    &BUILT_IN_DOWNLOAD_PATH,
    &BUILT_IN_STATE_PATH,
    &BUILT_IN_LISTEN_PORT,
    &BUILT_IN_API_PORT,
    &BUILT_IN_MIN_FREE_SPACE_GB,
    &BUILT_IN_PRIORITY,
    &BUILT_IN_DOWNLOAD_LIMIT_KIB,
    &BUILT_IN_UPLOAD_LIMIT_KIB,
    &BUILT_IN_THROUGH_VPN,
    &BUILT_IN_SEED_RATIO,
    &BUILT_IN_SEED_TIME,
    &BUILT_IN_SEED_GOAL_ACTION,
];

/// `built_in_torrent.<field>`'s field.
#[must_use]
pub fn field_name(def: &SettingDef) -> &'static str {
    def.key.rsplit('.').next().unwrap_or(def.key)
}

/// Checks one submitted value; blank clears a field. The messages are the
/// Elixir changeset's.
///
/// # Errors
///
/// Why the value is refused.
pub fn check_field(field: &str, raw: &str) -> Result<(), String> {
    let raw_text = raw;
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let number = |min: i64, max: i64| {
        let value: i64 = raw.parse().map_err(|_| "is invalid".to_owned())?;
        if value < min {
            Err(format!("must be greater than or equal to {min}"))
        } else if value > max {
            Err(format!("must be less than or equal to {max}"))
        } else {
            Ok(())
        }
    };
    let one_of = |options: &[&str]| {
        if options.contains(&raw) {
            Ok(())
        } else {
            Err("is invalid".to_owned())
        }
    };
    match field {
        "enabled" => one_of(&["automatic", "true", "false"]),
        "through_vpn" => one_of(&["true", "false"]),
        "seed_goal_action" => one_of(crate::settings::SEED_GOAL_ACTIONS),
        "listen_port" | "api_port" => number(1, 65_535),
        "min_free_space_gb" => number(0, i64::MAX),
        "priority" => number(1, i64::from(i32::MAX)),
        // Kept in seconds once read.
        "seed_time" => number(0, i64::MAX / 60),
        "download_limit_kib" | "upload_limit_kib" => number(MIN_RATE_LIMIT_KIB, MAX_RATE_LIMIT_KIB),
        "seed_ratio" => match raw.parse::<f64>() {
            Ok(_) if parse_ratio(raw).is_some() => Ok(()),
            Ok(ratio) if ratio < 0.0 => Err("must be greater than or equal to 0".to_owned()),
            _ => Err("is invalid".to_owned()),
        },
        "download_path" | "state_path" => {
            if raw_text.contains(['\n', '\r']) {
                Err("cannot contain a line break".to_owned())
            } else {
                Ok(())
            }
        }
        _ => Err("is invalid".to_owned()),
    }
}

/// Where a field's value comes from (`FormSupport.sources/2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldSource {
    /// The environment, which makes the field read-only.
    EnvironmentVariable,
    Database,
    Yaml,
    Default,
}

#[must_use]
pub fn source(config: &Config, def: &SettingDef) -> FieldSource {
    let set = |name: &&'static str| {
        config
            .env_value(name)
            .is_some_and(|value| !value.trim().is_empty())
    };
    let in_yaml = || {
        config
            .yaml_raw("built_in_torrent")
            .and_then(|section| section.get(field_name(def)).cloned())
            .is_some_and(|value| !value.is_null())
    };
    if def.env.iter().any(set) {
        FieldSource::EnvironmentVariable
    } else if config
        .stored_rows_with_prefix(def.key)
        .contains_key(def.key)
    {
        FieldSource::Database
    } else if in_yaml() {
        FieldSource::Yaml
    } else {
        FieldSource::Default
    }
}

/// A field's effective value as the form shows it.
#[must_use]
pub fn value(section: &Section, field: &str) -> String {
    fn show<T: ToString>(value: Option<T>) -> String {
        value.map(|value| value.to_string()).unwrap_or_default()
    }
    match field {
        "enabled" => section
            .enabled
            .map_or_else(|| "automatic".to_owned(), |enabled| enabled.to_string()),
        "download_path" => section.download_path.clone().unwrap_or_default(),
        "state_path" => section.state_path.clone().unwrap_or_default(),
        "listen_port" => show(section.listen_port),
        "api_port" => show(section.api_port),
        "min_free_space_gb" => show(section.min_free_space_gb),
        "priority" => show(section.priority),
        "download_limit_kib" => show(section.download_limit_kib),
        "upload_limit_kib" => show(section.upload_limit_kib),
        "through_vpn" => show(section.through_vpn),
        // As Elixir stores a float: 2 is "2.0".
        "seed_ratio" => section
            .seed_ratio
            .map(|ratio| format!("{ratio:?}"))
            .unwrap_or_default(),
        "seed_time" => show(section.seed_time),
        "seed_goal_action" => section
            .seed_goal_action
            .map(|action| match action {
                SeedGoalAction::Pause => "pause",
                SeedGoalAction::Remove => "remove",
            })
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

/// What a save would stop, which the form confirms first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DisruptiveChange {
    /// The client turns off with this many downloads in progress.
    Disable { count: u64 },
    /// Torrents would connect from the server's own address.
    ThroughVpnOff,
}

#[derive(Debug)]
pub enum SaveOutcome {
    Saved,
    /// Nothing was written: messages by field.
    Invalid(BTreeMap<String, String>),
    /// Nothing was written: the change has to be confirmed.
    Confirm(DisruptiveChange),
}

/// The value to store: `None` removes the row.
fn encode(field: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || (field == "enabled" && trimmed == "automatic") {
        return None;
    }
    Some(match field {
        "seed_ratio" => {
            parse_ratio(trimmed).map_or_else(|| trimmed.to_owned(), |ratio| format!("{ratio:?}"))
        }
        "download_path" | "state_path" => raw.to_owned(),
        // "+5" and "007" parse; Elixir stores the number.
        _ => trimmed
            .parse::<i64>()
            .map_or_else(|_| trimmed.to_owned(), |number| number.to_string()),
    })
}

impl Downloads {
    /// Validates and saves the submitted fields together. A disruptive
    /// change is only saved when `confirmed` names it.
    ///
    /// # Errors
    ///
    /// The database's or the reload's error; nothing was changed then.
    pub async fn save_built_in_settings(
        &self,
        settings: &Settings,
        values: &BTreeMap<String, String>,
        confirmed: Option<&str>,
        actor: Option<Uuid>,
    ) -> Result<SaveOutcome, SettingsError> {
        let config = self.config.current();
        let mut errors = BTreeMap::new();
        let mut submitted = Vec::new();
        for def in FIELDS {
            let field = field_name(def);
            let Some(raw) = values.get(field) else {
                continue;
            };
            if source(&config, def) == FieldSource::EnvironmentVariable {
                continue;
            }
            if let Err(message) = check_field(field, raw) {
                errors.insert(field.to_owned(), message);
            }
            submitted.push((def, field, raw));
        }
        if !errors.is_empty() {
            return Ok(SaveOutcome::Invalid(errors));
        }
        let get = |name: &str| {
            submitted
                .iter()
                .find(|(_, field, _)| *field == name)
                .map(|(_, _, raw)| raw.trim())
        };
        let change = self
            .disruptive_change(get("enabled"), get("through_vpn"))
            .await
            .map_err(|error| {
                SettingsError::Db(mydia_db::DbError::Query(sea_orm::DbErr::Custom(
                    error.to_string(),
                )))
            })?;
        if let Some(change) = change {
            let kind = match change {
                DisruptiveChange::Disable { .. } => "disable",
                DisruptiveChange::ThroughVpnOff => "through_vpn_off",
            };
            if confirmed != Some(kind) {
                return Ok(SaveOutcome::Confirm(change));
            }
        }
        let section = Section::from_config(&config);
        let mut changes = Vec::new();
        for (def, field, raw) in submitted {
            let stored = settings.row(def.key).await?;
            let next = encode(field, raw);
            let write = match (&stored, &next) {
                (None, None) => false,
                // Without a row, a value the layers already have is not pinned.
                (None, Some(next)) => encode(field, &value(&section, field)).as_ref() != Some(next),
                (Some(_), None) => true,
                (Some(row), Some(next)) => row.value.as_ref() != Some(next),
            };
            if write {
                changes.push((def.key, next));
            }
        }
        settings.save_many(&changes, actor).await?;
        // The reply comes after the change took effect.
        self.apply_built_in().await;
        Ok(SaveOutcome::Saved)
    }

    /// Whether the change would stop work in progress
    /// (`Settings.disruptive_change/3`); never while the client is off.
    async fn disruptive_change(
        &self,
        enabled: Option<&str>,
        through_vpn: Option<&str>,
    ) -> Result<Option<DisruptiveChange>, DownloadsError> {
        let Some(running) = self.built_in.runtime().map(|runtime| runtime.config) else {
            return Ok(None);
        };
        let turns_off = match enabled {
            Some("false") => true,
            Some("automatic" | "") => {
                let section = Section {
                    state_path: Some(running.state_dir.clone()),
                    ..Section::default()
                };
                let probe = SystemProbe {
                    rqbit_path: "rqbit".to_owned(),
                };
                let config = self.config.current();
                !BuiltInConfig::from_section(
                    &section,
                    &config.env_snapshot(),
                    self.other_clients().await,
                    None,
                    &probe,
                )
                .enabled
            }
            _ => false,
        };
        if turns_off {
            let count = self.active_built_in_downloads().await?;
            return Ok((count > 0).then_some(DisruptiveChange::Disable { count }));
        }
        // `tunnel` is only set while the VPN is on.
        Ok((through_vpn == Some("false") && running.tunnel.is_some())
            .then_some(DisruptiveChange::ThroughVpnOff))
    }

    /// Downloads the built-in client still works on.
    pub(crate) async fn active_built_in_downloads(&self) -> Result<u64, DownloadsError> {
        Ok(downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.eq(BUILT_IN_NAME))
            .filter(downloads::Column::CompletedAt.is_null())
            .filter(downloads::Column::ClientRemovedAt.is_null())
            .count(self.db.conn())
            .await?)
    }
}
