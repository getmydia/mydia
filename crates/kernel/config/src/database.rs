//! The `database` section and how it becomes a connection URL.

use std::collections::HashMap;
use std::path::PathBuf;

use mydia_db::DbConfig;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::ConfigError;
use crate::sections::Section;

/// Database settings. Never read from the `config_settings` overlay: it
/// lives in the database it would configure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// SQLite file path.
    pub path: PathBuf,
    pub pool_size: u32,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::from("mydia_dev.db"),
            pool_size: 5,
        }
    }
}

impl Section for DatabaseConfig {
    const KEY: &'static str = "database";
    const ENV: &'static [(&'static str, &'static str)] = &[
        ("DATABASE_PATH", "database.path"),
        ("POOL_SIZE", "database.pool_size"),
    ];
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
    /// 3. Otherwise SQLite at `DATABASE_PATH`, falling back to `self.path`.
    pub fn resolve(&self, env: &HashMap<String, String>) -> Result<DbConfig, ConfigError> {
        let pool_size = self.pool_size;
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
            let path = get(env, "DATABASE_PATH")
                .map_or_else(|| self.path.display().to_string(), str::to_owned);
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
        // plain, which is what such deployments rely on.
        let ssl = if get(env, "DATABASE_SSL_MODE") == Some("disable") {
            "disable"
        } else {
            "prefer"
        };
        url.set_query(Some(&format!("sslmode={ssl}")));
        Ok(DbConfig {
            url: url.into(),
            pool_size,
        })
    }
}
