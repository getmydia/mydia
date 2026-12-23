//! Update checks against the metadata relay (`Mydia.UpdateCheck`).
//!
//! Sends only `install_id`, `version`, `arch` and `db` to
//! `<relay_url>/update-check`, remembers the latest release in memory, and
//! reports it only when newer than the running server version and enabled.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use mydia_config::Config;
use mydia_db::{Backend, Db};
use mydia_net::Client;
use rand::RngCore as _;
use sea_orm::sea_query::OnConflict;
use sea_orm::{EntityTrait as _, Set};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use crate::SystemError;
use crate::entities::error_tracker_meta;
use crate::hooks::InstallIdStore;
use crate::settings::UPDATE_CHECK_ENABLED;

const DEFAULT_RELAY_URL: &str = "https://relay.mydia.dev";
const INSTALL_ID_KEY: &str = "update_check.install_id";
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// A newer release reported by the metadata relay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AvailableUpdate {
    pub version: String,
    pub url: Option<String>,
}

/// Outcome of a single `run` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    Disabled,
    Checked(Option<AvailableUpdate>),
    Failed(String),
}

/// In-memory cache of the last reported release, registered in `Services`.
#[derive(Debug, Default)]
pub struct UpdateCheckSlot(RwLock<Option<AvailableUpdate>>);

impl UpdateCheckSlot {
    fn read(&self) -> RwLockReadGuard<'_, Option<AvailableUpdate>> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Option<AvailableUpdate>> {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn get(&self) -> Option<AvailableUpdate> {
        self.read().clone()
    }

    pub fn set(&self, value: Option<AvailableUpdate>) {
        *self.write() = value;
    }

    pub fn forget(&self) {
        *self.write() = None;
    }
}

/// Whether update checks are enabled (`UPDATE_CHECK_ENABLED`, then
/// `update_check.enabled` in `config_settings`/YAML, default `true`).
pub fn is_enabled(config: &Config) -> bool {
    config
        .typed(&UPDATE_CHECK_ENABLED)
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// Metadata relay base URL (`METADATA_RELAY_URL`, else `https://relay.mydia.dev`),
/// without trailing slash.
pub fn relay_url(config: &Config) -> String {
    config
        .env_with_prefix("METADATA_RELAY_URL")
        .get("METADATA_RELAY_URL")
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RELAY_URL.to_owned())
}

fn is_valid_install_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn generate_install_id() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Returns this install's 64-char hex id, reading `config_settings` first
/// (for adopted Elixir installs), otherwise reading or creating it through
/// `error_tracker_meta` (the local fallback).
pub async fn install_id(db: &Db, config: &Config) -> Result<String, SystemError> {
    install_id_with(db, config, None).await
}

/// Like [`install_id`], persisting a newly generated id through `store` when
/// one is provided (`settings` registers a hook that writes it to
/// `config_settings`). Falls back to `error_tracker_meta` without a hook or
/// when the hook fails.
pub async fn install_id_with(
    db: &Db,
    config: &Config,
    store: Option<&dyn InstallIdStore>,
) -> Result<String, SystemError> {
    if let Some(id) = config
        .overlay_rows()
        .get(INSTALL_ID_KEY)
        .filter(|id| is_valid_install_id(id))
    {
        return Ok(id.clone());
    }

    if let Some(row) = error_tracker_meta::Entity::find_by_id(INSTALL_ID_KEY.to_owned())
        .one(db.conn())
        .await?
        && is_valid_install_id(&row.value)
    {
        return Ok(row.value);
    }

    let id = generate_install_id();
    if let Some(store) = store {
        match store.store_install_id(&id).await {
            Ok(()) => return Ok(id),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Update check: could not persist update_check.install_id in config_settings; \
                     falling back to error_tracker_meta"
                );
            }
        }
    }
    let model = error_tracker_meta::ActiveModel {
        key: Set(INSTALL_ID_KEY.to_owned()),
        value: Set(id.clone()),
    };
    error_tracker_meta::Entity::insert(model)
        .on_conflict(
            OnConflict::column(error_tracker_meta::Column::Key)
                .update_column(error_tracker_meta::Column::Value)
                .to_owned(),
        )
        .exec(db.conn())
        .await?;
    Ok(id)
}

#[derive(Deserialize)]
struct RelayResponse {
    latest_version: Option<String>,
    release_url: Option<String>,
}

fn https_url(url: Option<String>) -> Option<String> {
    url.filter(|u| u.starts_with("https://"))
}

/// Runs one check against `relay_url(config)` using `net` (`mydia_net::Client`).
/// Failures are logged at debug level only.
pub async fn run(
    db: &Db,
    config: &Config,
    net: &Client,
    slot: Option<&UpdateCheckSlot>,
) -> RunOutcome {
    run_with_store(db, config, net, slot, None).await
}

/// Like [`run`], with an optional hook that stores a newly generated install
/// id in `config_settings`.
pub async fn run_with_store(
    db: &Db,
    config: &Config,
    net: &Client,
    slot: Option<&UpdateCheckSlot>,
    store: Option<&dyn InstallIdStore>,
) -> RunOutcome {
    run_against_with_store(db, config, net, &relay_url(config), slot, store).await
}

/// Runs one check against an explicit `base_url` (useful for tests).
pub async fn run_against(
    db: &Db,
    config: &Config,
    net: &Client,
    base_url: &str,
    slot: Option<&UpdateCheckSlot>,
) -> RunOutcome {
    run_against_with_store(db, config, net, base_url, slot, None).await
}

/// Like [`run_against`], with an optional install-id store hook.
pub async fn run_against_with_store(
    db: &Db,
    config: &Config,
    net: &Client,
    base_url: &str,
    slot: Option<&UpdateCheckSlot>,
    store: Option<&dyn InstallIdStore>,
) -> RunOutcome {
    if !is_enabled(config) {
        if let Some(slot) = slot {
            slot.forget();
        }
        return RunOutcome::Disabled;
    }

    let id = match install_id_with(db, config, store).await {
        Ok(id) => id,
        Err(err) => {
            tracing::debug!(error = %err, "Update check: failed to resolve install_id");
            return RunOutcome::Failed(err.to_string());
        }
    };

    let db_kind = match db.backend() {
        Backend::Sqlite => "sqlite",
        Backend::Postgres => "postgres",
    };

    let payload = json!({
        "install_id": id,
        "version": crate::compat::release_version(),
        "arch": std::env::consts::ARCH,
        "db": db_kind,
    });

    let endpoint = format!("{}/update-check", base_url.trim_end_matches('/'));
    match net.post_json(&endpoint, &payload, CHECK_TIMEOUT).await {
        Ok(reply) if reply.status == 200 => {
            let parsed: Option<RelayResponse> = serde_json::from_value(reply.body).ok();
            let latest = parsed.and_then(|r| {
                r.latest_version.map(|version| AvailableUpdate {
                    version,
                    url: https_url(r.release_url),
                })
            });
            if let Some(slot) = slot {
                slot.set(latest.clone());
            }
            RunOutcome::Checked(latest)
        }
        Ok(reply) => {
            tracing::debug!(status = reply.status, "Update check: relay answered HTTP");
            RunOutcome::Failed(format!("http {}", reply.status))
        }
        Err(err) => {
            tracing::debug!(error = %err, "Update check: relay unreachable");
            RunOutcome::Failed(err.to_string())
        }
    }
}

/// Returns the cached release if update checks are enabled and the reported
/// version is strictly newer than the running server version.
pub fn available_update(config: &Config, slot: &UpdateCheckSlot) -> Option<AvailableUpdate> {
    available_update_against(config, slot, crate::compat::release_version())
}

/// [`available_update`] compared against an explicit `current_version`.
pub fn available_update_against(
    config: &Config,
    slot: &UpdateCheckSlot,
    current_version: &str,
) -> Option<AvailableUpdate> {
    if !is_enabled(config) {
        return None;
    }
    let release = slot.get()?;
    if compare_semver(&release.version, current_version) == Some(Ordering::Greater) {
        Some(release)
    } else {
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SemVer<'a> {
    pub(crate) major: u64,
    pub(crate) minor: u64,
    pub(crate) patch: u64,
    pub(crate) pre: Option<&'a str>,
}

pub(crate) fn parse_semver(input: &str) -> Option<SemVer<'_>> {
    let without_build = input.split_once('+').map_or(input, |(head, _)| head);
    let (core, pre) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some(_) => return None,
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

pub(crate) fn compare_semver(a: &str, b: &str) -> Option<Ordering> {
    let va = parse_semver(a)?;
    let vb = parse_semver(b)?;
    Some(compare_parsed_semver(&va, &vb))
}

pub(crate) fn compare_parsed_semver(a: &SemVer<'_>, b: &SemVer<'_>) -> Ordering {
    match (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch)) {
        Ordering::Equal => match (a.pre, b.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(pa), Some(pb)) => compare_pre(pa, pb),
        },
        ord => ord,
    }
}

fn compare_pre(a: &str, b: &str) -> Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}
