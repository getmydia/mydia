//! Opening a pool against SQLite or Postgres, with SQLite settings pinned.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    ConnectOptions, ConnectionTrait as _, Database, DatabaseConnection, DbBackend, Statement,
};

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
///
/// `Debug` shows the URL with its credentials replaced (see [`redact_url`]).
#[derive(Clone, PartialEq, Eq)]
pub struct DbConfig {
    /// `sqlite://<path>` or `postgres://user:pass@host:port/db`.
    pub url: String,
    /// Maximum number of pooled connections.
    pub pool_size: u32,
}

impl DbConfig {
    /// Where the database is, without credentials: see [`location`].
    pub fn location(&self) -> String {
        location(&self.url)
    }
}

impl std::fmt::Debug for DbConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbConfig")
            .field("url", &redact_url(&self.url))
            .field("pool_size", &self.pool_size)
            .finish()
    }
}

/// `url` with its user name and password (everything between `://` and the
/// last `@` before any `?`) replaced by `***`. Purely textual, so it also
/// works on URLs that do not parse; it may hide more than the credentials,
/// never less.
pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let before_query = rest.find('?').unwrap_or(rest.len());
    match rest[..before_query].rfind('@') {
        Some(at) => format!("{scheme}://***@{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

/// Where a database URL points, for logs and messages, never carrying
/// credentials: the file path for SQLite (`/config/mydia.db`), and
/// `host:port/dbname` for Postgres (`db.lan:5432/mydia`). A URL that does
/// not parse is shown via [`redact_url`].
pub fn location(url: &str) -> String {
    match Backend::from_url(url) {
        Ok(Backend::Sqlite) => {
            let path = url.strip_prefix("sqlite:").unwrap_or(url);
            let path = path.strip_prefix("//").unwrap_or(path);
            path.split_once('?')
                .map_or(path, |(path, _)| path)
                .to_owned()
        }
        Ok(Backend::Postgres) => match url::Url::parse(url) {
            Ok(parsed) => format!(
                "{}:{}{}",
                parsed.host_str().unwrap_or("localhost"),
                parsed.port().unwrap_or(5432),
                parsed.path()
            ),
            Err(_) => redact_url(url),
        },
        Err(_) => redact_url(url),
    }
}

/// `message` with every credential of `url` replaced: the URL itself (by its
/// [`redact_url`] form), then its user info and password, raw and
/// percent-decoded.
fn scrub(message: &str, url: &str) -> String {
    let mut out = message.replace(url, &redact_url(url));
    let Some((_, rest)) = url.split_once("://") else {
        return out;
    };
    let before_query = rest.find('?').unwrap_or(rest.len());
    let Some(at) = rest[..before_query].rfind('@') else {
        return out;
    };
    let userinfo = &rest[..at];
    let mut secrets = vec![userinfo.to_owned()];
    if let Some((_, password)) = userinfo.split_once(':') {
        secrets.push(password.to_owned());
        secrets.push(percent_decode(password));
    }
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(secret.as_str(), "***");
    }
    out
}

/// Decodes `%XX` escapes; anything malformed is kept as-is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// SQLite busy timeout, pinned. Matches Elixir's `busy_timeout: 30_000`.
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// How long [`Db::close`] waits, well inside the 10 s `docker stop` allows.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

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

    /// Whether the database has a table named `table`, a name this code
    /// chose: it goes into the statement as it is.
    pub async fn has_table(&self, table: &str) -> Result<bool, DbError> {
        let sql = match self.backend {
            Backend::Sqlite => {
                format!("SELECT name FROM sqlite_master WHERE type = 'table' AND name = '{table}'")
            }
            Backend::Postgres => format!(
                "SELECT CAST(table_name AS TEXT) FROM information_schema.tables \
                 WHERE table_schema = current_schema() AND table_name = '{table}'"
            ),
        };
        let statement = Statement::from_string(self.conn.get_database_backend(), sql);
        let row = self.conn.query_one_raw(statement).await;
        Ok(row.map_err(DbError::Query)?.is_some())
    }

    /// Closes the pool, waiting at most [`CLOSE_TIMEOUT`] for connections
    /// still in use. On SQLite this folds the write-ahead log back into the
    /// database file and removes the `-wal` and `-shm` sidecars, so a stopped
    /// server's database is one file that can be copied. The checkpoint runs
    /// first because a connection that is never returned would keep the last
    /// close, and with it SQLite's own checkpoint, from happening.
    pub async fn close(&self) {
        let close = async {
            if self.backend == Backend::Sqlite {
                self.checkpoint().await;
            }
            if let Err(error) = self.conn.clone().close().await {
                tracing::warn!(%error, "Could not close the database");
            }
        };
        if tokio::time::timeout(CLOSE_TIMEOUT, close).await.is_err() {
            tracing::warn!(
                "Database connections were still in use at shutdown. On SQLite, copy any \
                 -wal file left beside the database along with it"
            );
        }
    }

    /// A checkpoint that a reader or writer kept from finishing is no error to
    /// SQLite: it says so in the `busy` column.
    async fn checkpoint(&self) {
        let statement = Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA wal_checkpoint(TRUNCATE)".to_owned(),
        );
        let busy = match self.conn.query_one_raw(statement).await {
            Ok(row) => row.and_then(|row| row.try_get_by_index::<i32>(0).ok()),
            Err(error) => {
                tracing::warn!(%error, "Could not fold the write-ahead log into the database");
                return;
            }
        };
        if busy.is_some_and(|busy| busy != 0) {
            tracing::warn!(
                "The write-ahead log was not fully folded into the database. Copy the -wal \
                 file beside the database along with it"
            );
        }
    }
}

/// `url` with a Windows drive path in the opaque form `sqlite:C:\x.db`: as
/// `sqlite://C:\x.db` no URL parser accepts it (it reads `C:` as a host and
/// port), so neither this module's check nor SeaORM's would pass it, while
/// sqlx strips either prefix and opens the same file. Any other URL is
/// returned unchanged.
fn sqlite_drive_url(url: &str) -> Cow<'_, str> {
    let Some(path) = url.strip_prefix("sqlite://") else {
        return Cow::Borrowed(url);
    };
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if drive {
        Cow::Owned(format!("sqlite:{path}"))
    } else {
        Cow::Borrowed(url)
    }
}

/// The file a SQLite URL opens, read as sqlx reads it (scheme stripped,
/// query split off, path percent-decoded), or `None` for an in-memory
/// database (`:memory:`, an empty path or `mode=memory`).
fn sqlite_file(url: &str) -> Option<PathBuf> {
    let rest = url
        .trim_start_matches("sqlite://")
        .trim_start_matches("sqlite:");
    let (database, params) = rest.split_once('?').unwrap_or((rest, ""));
    let in_memory = url::form_urlencoded::parse(params.as_bytes())
        .any(|(key, value)| key == "mode" && value == "memory");
    if in_memory || database.is_empty() || database == ":memory:" {
        return None;
    }
    Some(mydia_core::paths::to_native(&percent_decode(database)))
}

/// Creates the missing parent directories of a SQLite database file, as
/// exqlite does on every connect (`File.mkdir_p(Path.dirname(path))`):
/// SQLite's `create_if_missing` creates the file but not its directory.
fn ensure_sqlite_parent(url: &str) -> Result<(), DbError> {
    let Some(parent) = sqlite_file(url)
        .as_deref()
        .and_then(Path::parent)
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
    else {
        return Ok(());
    };
    std::fs::create_dir_all(&parent).map_err(|err| {
        DbError::Connect(format!(
            "could not create the SQLite database directory {}: {err}",
            parent.display()
        ))
    })
}

/// Opens a pool for `cfg.url`.
///
/// On SQLite every pooled connection gets the pinned settings, overriding
/// anything in the URL: `journal_mode=WAL`, `synchronous=NORMAL`,
/// `foreign_keys=ON`, `busy_timeout=30000`, `cache_size=-64000`,
/// `temp_store=MEMORY`; the file is created if missing, and so are its
/// parent directories (as exqlite does), except for in-memory databases.
///
/// Errors never carry the URL's credentials: the URL is parsed here first
/// ([`DbError::InvalidUrl`] shows it redacted), and connection errors are
/// scrubbed of it.
pub async fn connect(cfg: &DbConfig) -> Result<Db, DbError> {
    let backend = Backend::from_url(&cfg.url)?;
    let url = sqlite_drive_url(&cfg.url);
    // SeaORM's own parse failure echoes the whole URL, password included.
    if let Err(err) = url::Url::parse(&url) {
        return Err(DbError::InvalidUrl {
            url: redact_url(&cfg.url),
            reason: err.to_string(),
        });
    }
    let mut opts = ConnectOptions::new(url.into_owned());
    opts.max_connections(cfg.pool_size).sqlx_logging(false);
    if backend == Backend::Sqlite {
        ensure_sqlite_parent(&cfg.url)?;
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
    let conn = Database::connect(opts)
        .await
        .map_err(|err| DbError::Connect(scrub(&err.to_string(), &cfg.url)))?;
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

    #[test]
    fn redact_url_hides_credentials() {
        assert_eq!(
            redact_url("postgres://u:s3cretpw@localhost:notaport/db"),
            "postgres://***@localhost:notaport/db"
        );
        // An unencoded `/` or `@` in the password still ends up hidden.
        assert_eq!(
            redact_url("postgres://u:pa/s@s@h:5432/db?sslmode=prefer"),
            "postgres://***@h:5432/db?sslmode=prefer"
        );
        assert_eq!(redact_url("postgres://h/db"), "postgres://h/db");
        assert_eq!(redact_url("sqlite:///x.db"), "sqlite:///x.db");
    }

    #[test]
    fn location_names_the_database_without_credentials() {
        assert_eq!(location("sqlite:///config/mydia.db"), "/config/mydia.db");
        assert_eq!(location("sqlite://mydia_dev.db"), "mydia_dev.db");
        assert_eq!(location("sqlite://x.db?mode=rwc"), "x.db");
        assert_eq!(location("sqlite::memory:"), ":memory:");
        assert_eq!(
            location("postgres://u:s3cretpw@db.lan:5433/mydia?sslmode=prefer"),
            "db.lan:5433/mydia"
        );
        assert_eq!(location("postgresql://db.lan/mydia"), "db.lan:5432/mydia");
        assert_eq!(
            location("postgres://u:s3cretpw@localhost:notaport/db"),
            "postgres://***@localhost:notaport/db"
        );
        let cfg = DbConfig {
            url: "postgres://u:s3cretpw@h/db".into(),
            pool_size: 1,
        };
        assert_eq!(cfg.location(), "h:5432/db");
        assert!(!format!("{cfg:?}").contains("s3cretpw"), "{cfg:?}");
    }

    #[test]
    fn sqlite_file_reads_the_path_as_sqlx_does() {
        let native = mydia_core::paths::to_native;
        assert_eq!(sqlite_file("sqlite::memory:"), None);
        assert_eq!(sqlite_file("sqlite://:memory:"), None);
        assert_eq!(sqlite_file("sqlite://?mode=memory"), None);
        assert_eq!(sqlite_file("sqlite://x.db?mode=memory&cache=shared"), None);
        assert_eq!(
            sqlite_file("sqlite:///config/sub/mydia.db?mode=rwc"),
            Some(native("/config/sub/mydia.db"))
        );
        assert_eq!(
            sqlite_file("sqlite://mydia_dev.db"),
            Some(native("mydia_dev.db"))
        );
        assert_eq!(
            sqlite_file("sqlite:///data/a%3Fb/x.db"),
            Some(native("/data/a?b/x.db"))
        );
    }

    #[test]
    fn scrub_removes_raw_and_decoded_passwords() {
        let url = "postgres://user:p%40ss@h/db";
        let message = format!("failed for {url}: password p@ss / p%40ss rejected for user");
        let scrubbed = scrub(&message, url);
        assert!(!scrubbed.contains("p@ss"), "{scrubbed}");
        assert!(!scrubbed.contains("p%40ss"), "{scrubbed}");
        assert!(scrubbed.contains("postgres://***@h/db"), "{scrubbed}");
    }

    #[test]
    fn a_windows_drive_path_becomes_an_opaque_sqlite_url() {
        let url = sqlite_drive_url(r"sqlite://C:\Users\me\mydia.db");
        assert_eq!(url, r"sqlite:C:\Users\me\mydia.db");
        assert!(url::Url::parse(&url).is_ok());
        let opts: sea_orm::sqlx::sqlite::SqliteConnectOptions = url.parse().unwrap();
        assert_eq!(opts.get_filename(), Path::new(r"C:\Users\me\mydia.db"));
        assert_eq!(
            sqlite_drive_url("sqlite://d:/data/mydia.db?mode=rwc"),
            "sqlite:d:/data/mydia.db?mode=rwc"
        );
        for unchanged in [
            "sqlite://u:s3cretpw@host:notaport/x.db",
            "sqlite:///config/mydia.db",
            "sqlite://mydia_dev.db",
            "postgres://u:p@C:5432/db",
        ] {
            assert_eq!(sqlite_drive_url(unchanged), unchanged);
        }
    }

    #[tokio::test]
    async fn malformed_url_errors_never_show_the_password() {
        for url in [
            "postgres://u:s3cretpw@localhost:notaport/db",
            "postgres://u:s3cretpw@[::1/db",
            "sqlite://u:s3cretpw@host:notaport/x.db",
        ] {
            let err = connect(&DbConfig {
                url: url.to_owned(),
                pool_size: 1,
            })
            .await
            .expect_err("malformed URL");
            let (display, debug) = (err.to_string(), format!("{err:?}"));
            assert!(matches!(err, DbError::InvalidUrl { .. }), "{debug}");
            assert!(!display.contains("s3cretpw"), "{display}");
            assert!(!debug.contains("s3cretpw"), "{debug}");
            assert!(display.contains("***@"), "{display}");
        }
    }

    #[tokio::test]
    async fn connection_errors_never_show_the_password() {
        // A valid URL the driver rejects (unknown `sslmode`): the error
        // comes from sqlx, without a network round-trip.
        let err = connect(&DbConfig {
            url: "postgres://u:s3cretpw@127.0.0.1:1/db?sslmode=bogus".to_owned(),
            pool_size: 1,
        })
        .await
        .expect_err("invalid sslmode");
        let (display, debug) = (err.to_string(), format!("{err:?}"));
        assert!(matches!(err, DbError::Connect(_)), "{debug}");
        assert!(!display.contains("s3cretpw"), "{display}");
        assert!(!debug.contains("s3cretpw"), "{debug}");
        assert!(display.contains("bogus"), "{display}");
    }
}
