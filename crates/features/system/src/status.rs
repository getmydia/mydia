//! The admin status page's figures (`AdminSystemLive.Index`): the database
//! (`get_database_info/0`), the process (`get_system_info/0`) and the
//! configured download clients and indexers.

use std::sync::OnceLock;
use std::time::Instant;

use mydia_config::ConfigHandle;
use mydia_db::{Backend, Db, dialect};
use sea_orm::ConnectionTrait as _;
use serde::Serialize;
use utoipa::ToSchema;

use crate::System;
use crate::update_check::AvailableUpdate;

/// Which database engine the server runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = SystemDatabaseAdapter)]
pub enum Adapter {
    Sqlite,
    Postgres,
}

/// The database the server is connected to. `path` and `exists` are set on
/// SQLite, `hostname`, `port` and `database` on Postgres; they come from
/// the configured connection, never with credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SystemDatabaseStatus)]
pub struct DatabaseStatus {
    pub adapter: Adapter,
    pub path: Option<String>,
    /// Whether the configured SQLite file exists.
    pub exists: Option<bool>,
    pub hostname: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    /// SQLite: the database file (0 when missing); Postgres:
    /// `pg_database_size`. Null when it could not be read.
    pub size_bytes: Option<u64>,
    /// Whether `SELECT 1` succeeds.
    pub healthy: bool,
}

/// The running server process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SystemInfo {
    /// `System.app_version/0`: `BUILD_VERSION` (`0.0.0-dev` when unset) plus
    /// `*<commit>` when `BUILD_COMMIT` is set.
    pub app_version: String,
    /// The compiler the binary was built with, `rustc 1.x.y` (Elixir's
    /// status page shows its runtime version in this place).
    pub runtime_version: String,
    /// A newer release the update check found (`Mydia.UpdateCheck.available_update/0`).
    pub available_update: Option<AvailableUpdate>,
    /// A debug build.
    pub dev_mode: bool,
    /// Resident memory, from `/proc/self/status` where available.
    pub memory_used_bytes: Option<u64>,
    pub uptime_seconds: u64,
}

/// Configured download clients and indexers; null until their slices exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SystemCounts)]
pub struct Counts {
    pub download_clients: Option<u64>,
    pub indexers: Option<u64>,
}

/// Everything the status page shows from this slice. The library path
/// count comes from `GET /api/v1/settings/library-paths`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SystemStatus)]
pub struct Status {
    pub database: DatabaseStatus,
    pub system: SystemInfo,
    pub counts: Counts,
}

static STARTED: OnceLock<Instant> = OnceLock::new();

/// Starts the uptime clock (at boot, from `SystemFeature::start`); later
/// calls change nothing.
pub fn mark_started() {
    STARTED.get_or_init(Instant::now);
}

pub(crate) fn uptime_seconds() -> u64 {
    STARTED.get_or_init(Instant::now).elapsed().as_secs()
}

/// `VmRSS` from `/proc/self/status`, in bytes.
pub(crate) fn memory_used_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kib: u64 = line
        .trim_start_matches("VmRSS:")
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kib * 1024)
}

impl System {
    /// The status page's figures for the database `db` and the connection
    /// `config` names.
    pub async fn status(db: &Db, config: &ConfigHandle) -> Status {
        let healthy = db.conn().execute_unprepared("SELECT 1").await.is_ok();
        let size_bytes = match dialect::database_size(db).await {
            Ok(size) => Some(size),
            Err(error) => {
                tracing::warn!(%error, "Could not read the database size");
                None
            }
        };
        let url = config.current().db_config().ok().map(|c| c.url);
        let mut database = DatabaseStatus {
            adapter: match db.backend() {
                Backend::Sqlite => Adapter::Sqlite,
                Backend::Postgres => Adapter::Postgres,
            },
            path: None,
            exists: None,
            hostname: None,
            port: None,
            database: None,
            size_bytes,
            healthy,
        };
        match (database.adapter, url) {
            (Adapter::Sqlite, Some(url))
                if Backend::from_url(&url).ok() == Some(Backend::Sqlite) =>
            {
                let path = mydia_db::location(&url);
                database.exists = Some(tokio::fs::try_exists(&path).await.unwrap_or(false));
                database.path = Some(path);
            }
            (Adapter::Postgres, Some(url)) => {
                if let Ok(parsed) = url::Url::parse(&url) {
                    database.hostname = Some(parsed.host_str().unwrap_or("localhost").to_owned());
                    database.port = Some(parsed.port().unwrap_or(5432));
                    let name = parsed.path().trim_start_matches('/');
                    database.database =
                        Some(if name.is_empty() { "unknown" } else { name }.to_owned());
                }
            }
            _ => {}
        }
        Status {
            database,
            system: SystemInfo {
                app_version: crate::compat::server_version(),
                runtime_version: env!("MYDIA_RUSTC_VERSION").to_owned(),
                available_update: None,
                dev_mode: cfg!(debug_assertions),
                memory_used_bytes: memory_used_bytes(),
                uptime_seconds: uptime_seconds(),
            },
            counts: Counts {
                download_clients: None,
                indexers: None,
            },
        }
    }
}
