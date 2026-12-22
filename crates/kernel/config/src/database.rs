//! The `database` section and how it becomes a connection URL.

use std::collections::HashMap;
use std::path::PathBuf;

use mydia_db::{Backend, DbConfig};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::ConfigError;
#[cfg(any(target_os = "macos", windows))]
use crate::data_root::data_root;
use crate::sections::Section;

/// The default SQLite file name: Elixir's relative `mydia_dev.db`.
const DEFAULT_SQLITE_FILE: &str = "mydia_dev.db";

/// Database settings. Never read from the `config_settings` overlay: it
/// lives in the database it would configure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// SQLite file path.
    pub path: PathBuf,
    /// Pool size; unset means the backend's default
    /// ([`SQLITE_POOL_SIZE`] or [`POSTGRES_POOL_SIZE`]).
    pub pool_size: Option<u32>,
}

/// Pool size on SQLite when `pool_size` is unset.
pub const SQLITE_POOL_SIZE: u32 = 5;
/// Pool size on Postgres when `pool_size` is unset (Elixir
/// `config/runtime.exs`: `POOL_SIZE` default `"10"`).
pub const POSTGRES_POOL_SIZE: u32 = 10;

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::from(DEFAULT_SQLITE_FILE),
            pool_size: None,
        }
    }
}

impl Section for DatabaseConfig {
    const KEY: &'static str = "database";
    const ENV: &'static [(&'static str, &'static str)] = &[
        ("DATABASE_PATH", "database.path"),
        ("POOL_SIZE", "database.pool_size"),
    ];

    fn type_template() -> Self {
        // `pool_size` parses as a number even though it defaults to unset.
        Self {
            pool_size: Some(SQLITE_POOL_SIZE),
            ..Self::default()
        }
    }
}

fn get<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    env.get(name).map(String::as_str).filter(|v| !v.is_empty())
}

impl DatabaseConfig {
    /// Picks the connection URL.
    ///
    /// 1. `DATABASE_URL`, verbatim.
    /// 2. `DATABASE_TYPE=postgres|postgresql`: built from
    ///    `DATABASE_HOST/PORT/NAME/USER/PASSWORD/SSL_MODE`, with Elixir's
    ///    defaults (`localhost`, `5432`, `mydia`, `postgres`). Credentials are
    ///    percent-encoded.
    /// 3. Otherwise SQLite at `DATABASE_PATH`, falling back to `self.path`
    ///    (the default `mydia_dev.db` lives under the data root on macOS and
    ///    Windows; Linux keeps the relative path).
    ///
    /// The pool size is `self.pool_size`, or when unset the chosen backend's
    /// default: [`POSTGRES_POOL_SIZE`] on Postgres, [`SQLITE_POOL_SIZE`]
    /// otherwise.
    pub fn resolve(&self, env: &HashMap<String, String>) -> Result<DbConfig, ConfigError> {
        let mut db = self.resolve_url(env)?;
        db.pool_size = self.pool_size.unwrap_or(match Backend::from_url(&db.url) {
            Ok(Backend::Postgres) => POSTGRES_POOL_SIZE,
            _ => SQLITE_POOL_SIZE,
        });
        Ok(db)
    }

    /// [`resolve`](Self::resolve) without the pool size (left 0).
    fn resolve_url(&self, env: &HashMap<String, String>) -> Result<DbConfig, ConfigError> {
        let pool_size = 0;
        if let Some(url) = get(env, "DATABASE_URL") {
            return Ok(DbConfig {
                url: url.to_owned(),
                pool_size,
            });
        }
        let is_pg = get(env, "DATABASE_TYPE").is_some_and(|t| {
            t.eq_ignore_ascii_case("postgres") || t.eq_ignore_ascii_case("postgresql")
        });
        if !is_pg {
            let path = match get(env, "DATABASE_PATH") {
                Some(path) => path.to_owned(),
                None => self.default_sqlite_path(env).display().to_string(),
            };
            return Ok(DbConfig {
                url: format!("sqlite://{path}"),
                pool_size,
            });
        }

        let bad = |var: &str, why: &str| ConfigError::InvalidValue {
            key: "database".to_owned(),
            origin: format!("environment variable {var}"),
            expected: why.to_owned(),
        };
        let port: u16 = match get(env, "DATABASE_PORT") {
            Some(p) => p
                .parse()
                .map_err(|_| bad("DATABASE_PORT", "a port number (0-65535)"))?,
            None => 5432,
        };
        let host = get(env, "DATABASE_HOST").unwrap_or("localhost");
        // As in libpq, an absolute path is the directory of the server's Unix
        // socket. A URL's host cannot hold one, so it goes in the query.
        let (host, socket) = if host.starts_with('/') {
            ("localhost", Some(host))
        } else {
            (host, None)
        };
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let mut url =
            Url::parse("postgres://localhost").map_err(|_| bad("DATABASE_HOST", "a host"))?;
        url.set_host(Some(&host))
            .map_err(|_| bad("DATABASE_HOST", "a valid host name"))?;
        url.set_port(Some(port))
            .map_err(|()| bad("DATABASE_PORT", "a port number"))?;
        url.set_username(get(env, "DATABASE_USER").unwrap_or("postgres"))
            .map_err(|()| bad("DATABASE_USER", "a user name"))?;
        if let Some(pw) = get(env, "DATABASE_PASSWORD") {
            url.set_password(Some(pw))
                .map_err(|()| bad("DATABASE_PASSWORD", "a password"))?;
        }
        url.set_path(&format!(
            "/{}",
            get(env, "DATABASE_NAME").unwrap_or("mydia")
        ));
        // Elixir only ever distinguishes `disable` (ssl: false); anything else
        // keeps Postgrex's default. `prefer` negotiates TLS but falls back to
        // plain, which is what such deployments rely on. libpq's strict modes
        // are honoured by name.
        let ssl = get(env, "DATABASE_SSL_MODE")
            .filter(|mode| matches!(*mode, "disable" | "require" | "verify-ca" | "verify-full"))
            .unwrap_or("prefer");
        url.set_query(Some(&format!("sslmode={ssl}")));
        if let Some(socket) = socket {
            url.query_pairs_mut().append_pair("host", socket);
        }
        Ok(DbConfig {
            url: url.into(),
            pool_size,
        })
    }

    /// The SQLite file when `DATABASE_PATH` is unset: the default
    /// `mydia_dev.db` under the per-OS data root on macOS and Windows, and
    /// `self.path` as written everywhere else (Linux's relative default
    /// stays relative).
    fn default_sqlite_path(&self, env: &HashMap<String, String>) -> PathBuf {
        #[cfg(any(target_os = "macos", windows))]
        if self.path.as_os_str() == DEFAULT_SQLITE_FILE {
            return data_root(env).join(DEFAULT_SQLITE_FILE);
        }
        let _ = env;
        self.path.clone()
    }
}
