//! The migration that lets `users.role` hold `guest` on the oldest databases.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup or assertion failure must fail the test"
)]

use mydia_accounts::guest_role::migrations;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, Db};
use sea_orm::{ConnectionTrait as _, Statement};

/// The table releases 0.1 to 0.3 created, as Elixir 0.21 leaves it.
const OLD_USERS: &str = r#"CREATE TABLE users (
  id TEXT PRIMARY KEY NOT NULL,
  username TEXT UNIQUE,
  email TEXT UNIQUE,
  password_hash TEXT,
  oidc_sub TEXT UNIQUE,
  oidc_issuer TEXT,
  role TEXT NOT NULL DEFAULT 'user' CHECK(role IN ('admin', 'user', 'readonly')),
  display_name TEXT,
  avatar_url TEXT,
  last_login_at TEXT,
  inserted_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
, "username_source" TEXT, "totp_secret_encrypted" TEXT, "totp_enabled_at" TEXT, "totp_last_used_at" TEXT)"#;

const OLD_INDEX: &str =
    r#"CREATE INDEX "users_oidc_sub_oidc_issuer_index" ON "users" ("oidc_sub", "oidc_issuer")"#;

const ADD_USERS: &str = "INSERT INTO users (id, username, role, inserted_at, updated_at) VALUES \
     ('5eed0000-0000-4000-8000-000000000001', 'harbormaster', 'admin', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z'), \
     ('5eed0000-0000-4000-8000-000000000002', 'lamplighter', 'readonly', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')";

const ADD_KEY: &str = "INSERT INTO api_keys (id, user_id, name, key_hash, inserted_at) \
     VALUES ('5eed0000-0000-4000-8000-000000000003', '5eed0000-0000-4000-8000-000000000001', \
     'Dashboard', 'not-a-hash', '2025-06-01T12:00:00Z')";

const ADD_GUEST: &str = "INSERT INTO users (id, username, role, inserted_at, updated_at) VALUES \
     ('5eed0000-0000-4000-8000-000000000004', 'visitor', 'guest', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')";

async fn texts(db: &Db, sql: &str) -> Vec<String> {
    let conn = db.conn();
    conn.query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index(0).unwrap())
        .collect()
}

#[tokio::test]
async fn the_old_check_goes_and_every_row_stays() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let db = db.db();
    // One script, so one pooled connection: another one may still have the index
    // of the dropped table in its cached schema.
    let old_table = format!("DROP TABLE users; {OLD_USERS}; {OLD_INDEX}");
    execute_all(db, &[&old_table, ADD_USERS, ADD_KEY]).await;
    assert!(db.conn().execute_unprepared(ADD_GUEST).await.is_err());

    mydia_db::migrate(db, migrations()).await.unwrap();

    execute_all(db, &[ADD_GUEST]).await;
    let roles = texts(db, "SELECT username || ' ' || role FROM users ORDER BY id").await;
    assert_eq!(
        roles,
        [
            "harbormaster admin",
            "lamplighter readonly",
            "visitor guest"
        ]
    );
    assert_eq!(texts(db, "SELECT name FROM api_keys").await, ["Dashboard"]);
    let default = "SELECT dflt_value || \"notnull\" FROM pragma_table_info('users') \
         WHERE name = 'role'";
    assert_eq!(texts(db, default).await, ["'user'1"]);
    let index = "SELECT sql FROM sqlite_master WHERE name = 'users_oidc_sub_oidc_issuer_index'";
    assert_eq!(texts(db, index).await, [OLD_INDEX]);
}

#[tokio::test]
async fn another_table_is_untouched() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let db = db.db();
        execute_all(db, &[ADD_USERS]).await;
        let columns = match backend {
            Backend::Sqlite => "SELECT name FROM pragma_table_info('users') ORDER BY cid",
            Backend::Postgres => {
                "SELECT CAST(column_name AS text) FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = 'users' \
                 ORDER BY ordinal_position"
            }
        };
        let before = texts(db, columns).await;

        mydia_db::migrate(db, migrations()).await.unwrap();

        assert_eq!(texts(db, columns).await, before, "{backend:?}");
        execute_all(db, &[ADD_GUEST]).await;
    }
}
