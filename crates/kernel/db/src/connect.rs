//! Opening a pool against SQLite or Postgres, with SQLite settings pinned.

use std::time::Duration;

use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{ConnectOptions, Database, DatabaseConnection};

use crate::DbError;

/// Which database engine a [`Db`] talks to. Chosen at runtime from the URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    Sqlite,
    Postgres,
}

impl Backend {
    /// Infers the backend from a connection URL's scheme.
    pub fn from_url(url: &str) -> Result<Self, DbError> {
        let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
        match scheme {
            "sqlite" => Ok(Self::Sqlite),
            "postgres" | "postgresql" => Ok(Self::Postgres),
            other => Err(DbError::UnsupportedUrl {
                scheme: other.to_owned(),
            }),
        }
    }
}

/// How to reach the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbConfig {
    /// `sqlite://<path>` or `postgres://user:pass@host:port/db`.
    pub url: String,
    /// Maximum number of pooled connections.
    pub pool_size: u32,
}

/// SQLite busy timeout, pinned. Matches Elixir's `busy_timeout: 30_000`.
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// A pooled connection to the configured backend. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Db {
    conn: DatabaseConnection,
    backend: Backend,
}

impl Db {
    /// The underlying SeaORM connection pool.
    pub fn conn(&self) -> &DatabaseConnection {
        &self.conn
    }

    /// Which backend this pool talks to.
    pub fn backend(&self) -> Backend {
        self.backend
    }
}

/// Opens a pool for `cfg.url`.
///
/// On SQLite every pooled connection gets the pinned settings, overriding
/// anything in the URL: `journal_mode=WAL`, `synchronous=NORMAL`,
/// `foreign_keys=ON`, `busy_timeout=30000`, `cache_size=-64000`,
/// `temp_store=MEMORY`; the file is created if missing.
pub async fn connect(cfg: &DbConfig) -> Result<Db, DbError> {
    let backend = Backend::from_url(&cfg.url)?;
    let mut opts = ConnectOptions::new(cfg.url.clone());
    opts.max_connections(cfg.pool_size).sqlx_logging(false);
    if backend == Backend::Sqlite {
        opts.map_sqlx_sqlite_opts(|o| {
            o.create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
                .foreign_keys(true)
                .busy_timeout(SQLITE_BUSY_TIMEOUT)
                .pragma("cache_size", "-64000")
                .pragma("temp_store", "MEMORY")
        });
    }
    let conn = Database::connect(opts).await.map_err(DbError::Connect)?;
    Ok(Db { conn, backend })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_from_url_scheme() {
        assert_eq!(
            Backend::from_url("sqlite:///x.db").ok(),
            Some(Backend::Sqlite)
        );
        assert_eq!(
            Backend::from_url("sqlite::memory:").ok(),
            Some(Backend::Sqlite)
        );
        assert_eq!(
            Backend::from_url("postgres://h/db").ok(),
            Some(Backend::Postgres)
        );
        assert_eq!(
            Backend::from_url("postgresql://h/db").ok(),
            Some(Backend::Postgres)
        );
        assert!(matches!(
            Backend::from_url("mysql://h/db"),
            Err(DbError::UnsupportedUrl { scheme }) if scheme == "mysql"
        ));
    }
}
