//! The `mydia` / `mydia-cli` user and plugin management commands.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test; one end-to-end CLI flow"
)]

use std::path::Path;

use assert_cmd::Command;
use mydia_db::harness::backends;
use mydia_db::{Backend, DbConfig, connect};
use mydia_plugins::{account_links, instances, kv};
use sea_orm::{ConnectionTrait as _, Statement};
use tempfile::TempDir;
use uuid::{Uuid, uuid};

use crate::boot::{
    archived_tables, backups, elixir_0_14, elixir_release, old_releases, sign_in_status,
    start_options,
};

fn db_url(dir: &TempDir) -> String {
    format!("sqlite://{}", dir.path().join("cli.db").display())
}

fn cli(dir: &TempDir, binary: &str, args: &[&str]) -> assert_cmd::assert::Assert {
    let mut command = Command::cargo_bin(binary).unwrap();
    command
        .current_dir(dir.path())
        .env_clear()
        .env("DATABASE_URL", db_url(dir))
        .args(args);
    command.assert()
}

fn stdout(assert: assert_cmd::assert::Assert) -> String {
    let output = assert.success();
    String::from_utf8_lossy(&output.get_output().stdout).into_owned()
}

fn stderr(assert: assert_cmd::assert::Assert) -> String {
    let output = assert.failure();
    String::from_utf8_lossy(&output.get_output().stderr).into_owned()
}

async fn query_one(url: &str, sql: &str) -> Option<String> {
    let db = connect(&DbConfig {
        url: url.to_owned(),
        pool_size: 1,
    })
    .await
    .unwrap();
    let conn = db.conn();
    let row = conn
        .query_one_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap()?;
    row.try_get_by_index::<Option<String>>(0).unwrap()
}

fn insert_user_sql(id: &str, email: &str, role: &str, oidc: bool) -> String {
    let oidc_sub = if oidc { "'sub-1'" } else { "NULL" };
    format!(
        "INSERT INTO users (id, username, email, password_hash, oidc_sub, oidc_issuer, role, \
         inserted_at, updated_at) VALUES ('{id}', NULL, '{email}', NULL, {oidc_sub}, NULL, \
         '{role}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
    )
}

#[tokio::test]
async fn user_add_takes_an_optional_email() {
    let dir = TempDir::new().unwrap();
    let add = |args: &[&str]| {
        let args: Vec<&str> = ["user", "add"].iter().chain(args).copied().collect();
        cli(&dir, "mydia", &args)
    };

    let out = stdout(add(&["cleo", "--password=secret123"]));
    assert!(out.contains("  Username: cleo"), "{out}");
    assert!(out.contains("  Email:    -"), "{out}");

    let out = stdout(add(&["dora@example.com", "dora", "--password=secret123"]));
    assert!(out.contains("  Username: dora"), "{out}");
    assert!(out.contains("  Email:    dora@example.com"), "{out}");

    // An email alone is a forgotten username, not a name.
    let err = stderr(add(&["eve@example.com", "--password=secret123"]));
    assert!(
        err.contains("✗ Username is missing. Use: mydia user add [EMAIL] <USERNAME>"),
        "{err}"
    );
    let out = stdout(cli(&dir, "mydia", &["user", "list"]));
    assert!(out.contains("Users (2):"), "{out}");

    let prefs = query_one(
        &db_url(&dir),
        "SELECT p.preferences FROM user_preferences p JOIN users u ON u.id = p.user_id \
         WHERE u.username = 'cleo'",
    )
    .await
    .expect("a new account stores its preferences");
    assert!(prefs.contains("pending"), "{prefs}");
}

#[tokio::test]
async fn user_commands_match_the_elixir_task() {
    let dir = TempDir::new().unwrap();
    let url = db_url(&dir);

    // Add creates a local user with the requested role and display name.
    let out = stdout(cli(
        &dir,
        "mydia",
        &[
            "user",
            "add",
            "alice@example.com",
            "alice",
            "--password=secret123",
            "--role=admin",
            "--display-name=Alice",
        ],
    ));
    assert!(out.contains("✓ User created successfully"), "{out}");
    assert!(out.contains("  Email:    alice@example.com"), "{out}");
    assert!(out.contains("  Username: alice"), "{out}");
    assert!(out.contains("  Role:     admin"), "{out}");

    // Invalid and short input is refused with Elixir's messages.
    let err = stderr(cli(
        &dir,
        "mydia",
        &[
            "user",
            "add",
            "bad@example.com",
            "baduser",
            "--password=short",
        ],
    ));
    assert!(
        err.contains("✗ Password must be at least 8 characters"),
        "{err}"
    );
    let err = stderr(cli(
        &dir,
        "mydia",
        &[
            "user",
            "add",
            "bad@example.com",
            "baduser",
            "--password=long-enough",
            "--role=nope",
        ],
    ));
    assert!(err.contains("✗ Invalid role: nope"), "{err}");
    assert!(
        err.contains("  Valid roles: admin, user, readonly, guest"),
        "{err}"
    );

    let out = stdout(cli(
        &dir,
        "mydia",
        &[
            "user",
            "add",
            "bob@example.com",
            "bob",
            "--password=secret456",
        ],
    ));
    assert!(out.contains("  Role:     user"), "{out}");

    // List shows the Elixir table, and filters by role.
    let out = stdout(cli(&dir, "mydia", &["user", "list"]));
    assert!(out.contains("Users (2):"), "{out}");
    assert!(
        out.contains("----------------------------------------"),
        "{out}"
    );
    assert!(
        out.contains("  alice@example.com | alice | admin | Local | Alice"),
        "{out}"
    );
    assert!(
        out.contains("  bob@example.com | bob | user | Local | -"),
        "{out}"
    );
    let out = stdout(cli(&dir, "mydia", &["user", "list", "--role=admin"]));
    assert!(out.contains("Users (1):"), "{out}");
    assert!(out.contains("alice@example.com"), "{out}");
    assert!(!out.contains("bob@example.com"), "{out}");
    let out = stdout(cli(&dir, "mydia", &["user", "list", "--role=unknown"]));
    assert_eq!(out.trim(), "No users found.");

    // set-role changes the role and refuses an invalid one.
    let out = stdout(cli(&dir, "mydia", &["user", "set-role", "bob", "readonly"]));
    assert!(
        out.contains("✓ Role set to readonly for: bob@example.com"),
        "{out}"
    );
    let err = stderr(cli(&dir, "mydia", &["user", "set-role", "bob", "nope"]));
    assert!(err.contains("✗ Invalid role: nope"), "{err}");
    let err = stderr(cli(&dir, "mydia", &["user", "set-role", "ghost", "admin"]));
    assert!(err.contains("✗ User not found: ghost"), "{err}");

    // reset-password changes the stored hash; OIDC-only users are refused.
    let before = query_one(
        &url,
        "SELECT password_hash FROM users WHERE username = 'alice'",
    )
    .await
    .unwrap();
    let out = stdout(cli(
        &dir,
        "mydia",
        &["user", "reset-password", "alice", "--password=newsecret1"],
    ));
    assert!(
        out.contains("✓ Password updated for: alice@example.com"),
        "{out}"
    );
    let after = query_one(
        &url,
        "SELECT password_hash FROM users WHERE username = 'alice'",
    )
    .await
    .unwrap();
    assert_ne!(before, after);
    assert!(!after.contains("newsecret1"), "stored in clear: {after}");
    let err = stderr(cli(
        &dir,
        "mydia",
        &["user", "reset-password", "alice", "--password=short"],
    ));
    assert!(
        err.contains("✗ Password must be at least 8 characters"),
        "{err}"
    );

    let oidc_id = Uuid::new_v4().to_string();
    let db = connect(&DbConfig {
        url: url.clone(),
        pool_size: 1,
    })
    .await
    .unwrap();
    db.conn()
        .execute_unprepared(&insert_user_sql(&oidc_id, "sso@example.com", "guest", true))
        .await
        .unwrap();
    let err = stderr(cli(
        &dir,
        "mydia",
        &[
            "user",
            "reset-password",
            "sso@example.com",
            "--password=newsecret1",
        ],
    ));
    assert!(
        err.contains("✗ Cannot set password for OIDC-only user: sso@example.com"),
        "{err}"
    );
    assert!(
        err.contains("  This user authenticates via OIDC and has no local password."),
        "{err}"
    );
    // The list labels an OIDC-only account "OIDC".
    let out = stdout(cli(&dir, "mydia", &["user", "list"]));
    assert!(
        out.contains("  sso@example.com | - | guest | OIDC | -"),
        "{out}"
    );

    // reset-2fa reports an account without 2FA, and turns off one with it.
    let out = stdout(cli(&dir, "mydia", &["user", "reset-2fa", "alice"]));
    assert!(
        out.trim()
            .ends_with("does not have two-factor authentication enabled"),
        "{out}"
    );
    db.conn()
        .execute_unprepared(
            "UPDATE users SET totp_secret_encrypted = 'enc', \
             totp_enabled_at = '2026-01-01T00:00:00Z' WHERE username = 'alice'",
        )
        .await
        .unwrap();
    let out = stdout(cli(
        &dir,
        "mydia",
        &["user", "reset-2fa", "alice@example.com"],
    ));
    assert!(
        out.contains("✓ Two-factor authentication turned off for: alice@example.com"),
        "{out}"
    );
    assert!(
        query_one(
            &url,
            "SELECT CAST(totp_enabled_at AS TEXT) FROM users WHERE username = 'alice'"
        )
        .await
        .is_none()
    );

    // Delete removes a user; a missing one fails.
    let out = stdout(cli(&dir, "mydia", &["user", "delete", "bob"]));
    assert!(out.contains("✓ User deleted: bob@example.com"), "{out}");
    let out = stdout(cli(&dir, "mydia", &["user", "list"]));
    assert!(!out.contains("bob@example.com"), "{out}");
    let err = stderr(cli(&dir, "mydia", &["user", "delete", "ghost"]));
    assert!(err.contains("✗ User not found: ghost"), "{err}");
}

async fn exec(url: &str, statements: &[String]) {
    let db = connect(&DbConfig {
        url: url.to_owned(),
        pool_size: 1,
    })
    .await
    .unwrap();
    let conn = db.conn();
    for sql in statements {
        conn.execute_raw(Statement::from_string(conn.get_database_backend(), sql))
            .await
            .unwrap();
    }
}

/// `Mix.Tasks.Mydia.User` calls `Accounts.delete_user/1`: no last-admin
/// refusal, and the plugin KV prefixes of the user's links are swept.
#[tokio::test]
async fn user_delete_sweeps_plugin_data_and_allows_the_last_admin() {
    let dir = TempDir::new().unwrap();
    let url = db_url(&dir);
    // Boots the database (migrations) with no users.
    stdout(cli(&dir, "mydia", &["user", "list"]));
    let (user, instance, link, config) = (
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-4000-8000-000000000002",
        "00000000-0000-4000-8000-000000000003",
        "00000000-0000-4000-8000-000000000004",
    );
    let ts = "'2026-01-01T00:00:00Z'";
    exec(
        &url,
        &[
            insert_user_sql(user, "solo@example.com", "admin", false),
            format!(
                "INSERT INTO plugin_configs (id, slug, name, inserted_at, updated_at) \
                 VALUES ('{config}', 'sweep-plugin', 'Sweep', {ts}, {ts})"
            ),
            format!(
                "INSERT INTO plugin_instances (id, plugin_config_id, plugin_slug, name, \
                 inserted_at, updated_at) VALUES ('{instance}', '{config}', 'sweep-plugin', \
                 'default', {ts}, {ts})"
            ),
            format!(
                "INSERT INTO plugin_account_links (id, instance_id, plugin_slug, user_id, \
                 inserted_at, updated_at) VALUES ('{link}', '{instance}', 'sweep-plugin', \
                 '{user}', {ts}, {ts})"
            ),
            format!(
                "INSERT INTO plugin_kv (id, plugin_config_id, plugin_slug, key, value, \
                 instance_id, size_bytes, inserted_at, updated_at) VALUES \
                 ('00000000-0000-4000-8000-0000000000a1', '{config}', 'sweep-plugin', \
                 'link/{link}/token', 'v', '{instance}', 1, {ts}, {ts}), \
                 ('00000000-0000-4000-8000-0000000000a2', '{config}', 'sweep-plugin', \
                 'conn/{link}/state', 'v', '{instance}', 1, {ts}, {ts}), \
                 ('00000000-0000-4000-8000-0000000000a3', '{config}', 'sweep-plugin', \
                 'other/key', 'v', '{instance}', 1, {ts}, {ts})"
            ),
        ],
    )
    .await;

    let out = stdout(cli(&dir, "mydia", &["user", "delete", "solo@example.com"]));
    assert!(out.contains("✓ User deleted: solo@example.com"), "{out}");
    assert_eq!(
        query_one(&url, "SELECT CAST(COUNT(*) AS TEXT) FROM users")
            .await
            .as_deref(),
        Some("0")
    );
    assert_eq!(
        query_one(&url, "SELECT key FROM plugin_kv")
            .await
            .as_deref(),
        Some("other/key"),
        "only the link and connection prefixes are swept"
    );
}

/// `--data-dir` is a global option that sets `MYDIA_DATA_DIR` before the
/// configuration loads: boot creates the missing data root before connecting
/// SQLite. On macOS and Windows the default SQLite file moves under it; on
/// Linux the relative default stays in the working directory.
#[test]
fn data_dir_flag_sets_mydia_data_dir_for_every_subcommand() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("missing/data-root");
    assert!(!data.exists());
    let data_arg = data.to_str().unwrap();

    let assert = Command::cargo_bin("mydia")
        .unwrap()
        .current_dir(dir.path())
        .env_clear()
        .args(["--data-dir", data_arg, "user", "list"])
        .assert()
        .success();
    let out = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    assert_eq!(out.trim(), "No users found.");
    assert!(
        data.is_dir(),
        "boot creates a missing --data-dir root: {data:?}"
    );

    #[cfg(any(target_os = "macos", windows))]
    {
        assert!(
            data.join("mydia_dev.db").exists(),
            "the default SQLite file lives under --data-dir: {data:?}"
        );
        assert!(
            !dir.path().join("mydia_dev.db").exists(),
            "not under the working directory"
        );
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        assert!(dir.path().join("mydia_dev.db").exists());
        assert!(
            !data.join("mydia_dev.db").exists(),
            "--data-dir only sets the environment on Linux"
        );
    }

    // Global: accepted after the subcommand too.
    let out = stdout(
        Command::cargo_bin("mydia")
            .unwrap()
            .current_dir(dir.path())
            .env_clear()
            .args(["user", "list", "--data-dir", data_arg])
            .assert(),
    );
    assert_eq!(out.trim(), "No users found.");
}

/// `mydia plugin install` reaches a running server through its authenticated
/// local admin channel, so the installed plugin is live without a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_install_reaches_a_running_server_without_a_restart() {
    let dir = TempDir::new().unwrap();
    let url = db_url(&dir);
    let data_root = dir.path().join("data");
    let secret_base = "k".repeat(64);
    let env: std::collections::HashMap<String, String> = [
        ("ENABLE_REMOTE_ACCESS", "false"),
        ("METADATA_RELAY_URL", "http://127.0.0.1:9"),
        ("MYDIA_TOOLS_AUTO_PROVISION", "false"),
        ("ENABLE_PLAYER", "false"),
        ("DATABASE_URL", url.as_str()),
        ("MYDIA_DATA_DIR", data_root.to_str().unwrap()),
        ("PORT", "0"),
        ("PHX_IP", "127.0.0.1"),
        ("HTTPS_PORT", "0"),
        (
            "GUARDIAN_SECRET_KEY",
            "test-guardian-secret-key-0123456789abcdef",
        ),
        ("SECRET_KEY_BASE", secret_base.as_str()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let opts = mydia_config::LoadOptions {
        config_file: dir.path().join("nonexistent-config.yml"),
        env: env.clone(),
    };
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server = mydia_server::run(opts, async move {
        let _ = shutdown_rx.await;
    })
    .await
    .expect("the server boots");

    let manifest_path = dir.path().join("manifest.json");
    let bundled = include_str!("../../features/plugins/bundled/webhook_notifier.json");
    std::fs::write(
        &manifest_path,
        bundled.replace("\"webhook-notifier\"", "\"cli-live-plugin\""),
    )
    .unwrap();
    let wasm_path = dir.path().join("cli-live-plugin.wasm");
    std::fs::write(
        &wasm_path,
        include_bytes!("../../features/plugins/bundled/webhook_notifier.wasm"),
    )
    .unwrap();

    let channel_file = data_root.join("admin_channel.json");
    assert!(
        channel_file.is_file(),
        "the server publishes its admin channel"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&channel_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the admin channel token is private");
    }

    let run_cli = |args: &[&str]| {
        let mut command = Command::cargo_bin("mydia").unwrap();
        command.current_dir(dir.path()).env_clear();
        // Windows cannot open a socket without it.
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        for (key, value) in &env {
            command.env(key, value);
        }
        command.args(args).assert()
    };

    // A wrong token is refused and does not fall back to an offline install.
    let original = std::fs::read(&channel_file).unwrap();
    let mut tampered: serde_json::Value = serde_json::from_slice(&original).unwrap();
    tampered["token"] = serde_json::Value::String("not-the-token".to_owned());
    std::fs::write(&channel_file, serde_json::to_vec(&tampered).unwrap()).unwrap();
    let failed = run_cli(&[
        "plugin",
        "install",
        wasm_path.to_str().unwrap(),
        manifest_path.to_str().unwrap(),
    ])
    .failure();
    let stderr = String::from_utf8_lossy(&failed.get_output().stderr).into_owned();
    assert!(stderr.contains("Error:"), "{stderr}");
    assert!(stderr.contains("invalid admin channel token"), "{stderr}");
    assert_eq!(
        query_one(
            &url,
            "SELECT slug FROM plugin_configs WHERE slug = 'cli-live-plugin'"
        )
        .await,
        None,
        "a refused channel request must not install offline"
    );
    std::fs::write(&channel_file, &original).unwrap();

    let out = stdout(run_cli(&[
        "plugin",
        "install",
        wasm_path.to_str().unwrap(),
        manifest_path.to_str().unwrap(),
        "--approve",
    ]));
    assert_eq!(out.trim(), "Installed and activated cli-live-plugin 1.2.0.");
    let service = server
        .services
        .get::<mydia_plugins::PluginsService>()
        .expect("the plugin service is registered");
    assert!(
        service.registry().registered("cli-live-plugin"),
        "the installed plugin is in the running registry"
    );
    assert!(
        service.runtime().is_running("cli-live-plugin"),
        "the installed plugin is live in the running server without a restart"
    );

    let _ = shutdown_tx.send(());
    server.handle.await.unwrap().unwrap();
    assert!(
        !channel_file.exists(),
        "the server removes its admin channel file on shutdown"
    );
}

#[tokio::test]
async fn plugin_install_and_mydia_cli_alias() {
    let dir = TempDir::new().unwrap();
    let url = db_url(&dir);

    // A manifest that is not on an index: the bundled webhook manifest under
    // a new slug.
    let manifest_path = dir.path().join("manifest.json");
    let bundled = include_str!("../../features/plugins/bundled/webhook_notifier.json");
    std::fs::write(
        &manifest_path,
        bundled.replace("\"webhook-notifier\"", "\"cli-test-plugin\""),
    )
    .unwrap();
    let wasm_path = dir.path().join("cli-test-plugin.wasm");
    std::fs::write(&wasm_path, b"\0asm not a real module yet").unwrap();

    let out = stdout(cli(
        &dir,
        "mydia",
        &[
            "plugin",
            "install",
            wasm_path.to_str().unwrap(),
            manifest_path.to_str().unwrap(),
        ],
    ));
    assert_eq!(
        out.trim(),
        "Installed inactive. Approve its capabilities in Admin > Plugins."
    );
    assert_eq!(
        query_one(
            &url,
            "SELECT slug FROM plugin_configs WHERE slug = 'cli-test-plugin'"
        )
        .await
        .as_deref(),
        Some("cli-test-plugin")
    );

    // Missing files and invalid JSON print the Elixir error and exit 1.
    let err = stderr(cli(
        &dir,
        "mydia",
        &[
            "plugin",
            "install",
            "/nonexistent.wasm",
            manifest_path.to_str().unwrap(),
        ],
    ));
    assert!(err.contains("Error: cannot read package"), "{err}");
    let bad_manifest = dir.path().join("bad.json");
    std::fs::write(&bad_manifest, "not json").unwrap();
    let err = stderr(cli(
        &dir,
        "mydia",
        &[
            "plugin",
            "install",
            wasm_path.to_str().unwrap(),
            bad_manifest.to_str().unwrap(),
        ],
    ));
    assert!(err.contains("Error:"), "{err}");

    // The `mydia-cli` alias runs the same commands (the Elixir image's name).
    let _ = Path::new(&url);
    let out = stdout(cli(&dir, "mydia-cli", &["user", "list"]));
    assert_eq!(out.trim(), "No users found.");
    let out = stdout(cli(
        &dir,
        "mydia-cli",
        &[
            "user",
            "add",
            "cli@example.com",
            "cliuser",
            "--password=secret123",
        ],
    ));
    assert!(out.contains("✓ User created successfully"), "{out}");
    let _ = Path::new(".");
}

/// `mydia service` parses every subcommand on every platform. On Linux without
/// systemd each one says so and exits non-zero without booting the database.
#[test]
fn service_subcommands_parse_and_unsupported_platform_explains() {
    for subcommand in ["install", "uninstall", "start", "stop"] {
        let assert = Command::cargo_bin("mydia")
            .unwrap()
            .env_clear()
            .args(["service", subcommand, "--help"])
            .assert()
            .success();
        let out = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
        assert!(
            out.contains("Usage:") && out.contains(&format!("service {subcommand}")),
            "service {subcommand} --help: {out}"
        );
    }

    // With systemd this would change the machine the test runs on.
    #[cfg(target_os = "linux")]
    if Path::new("/run/systemd/system").exists() {
        return;
    }
    #[cfg(target_os = "linux")]
    for subcommand in ["install", "uninstall", "start", "stop"] {
        let assert = Command::cargo_bin("mydia")
            .unwrap()
            .env_clear()
            .args(["service", subcommand])
            .assert()
            .failure();
        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
        assert!(
            stderr.contains("Service management on Linux needs systemd"),
            "service {subcommand}: {stderr}"
        );
        assert!(
            !stderr.contains("error: configuration"),
            "service {subcommand} must not boot the database: {stderr}"
        );
    }
}

/// `mydia update` refuses where updates are switched off, without creating a
/// database. The switch keeps it from GitHub in a build that has a version.
#[test]
fn update_refuses_when_it_is_switched_off() {
    let dir = TempDir::new().unwrap();
    let assert = Command::cargo_bin("mydia")
        .unwrap()
        .env_clear()
        .env("MYDIA_SELF_UPDATE", "false")
        .current_dir(dir.path())
        .arg("update")
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    assert!(
        stderr.contains("update the image or the package"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// The server that asked waits for an answer, also when the configuration or
/// its proxy is unusable.
#[test]
fn update_answers_the_server_when_its_settings_are_wrong() {
    for (env, yaml, expected) in [
        (None, "server: [", "error: "),
        (
            Some(("MYDIA_PROXY_URL", "nonsense://proxy")),
            "",
            "proxy.url",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("config.yml"), yaml).unwrap();
        Command::cargo_bin("mydia")
            .unwrap()
            .env_clear()
            .envs(env)
            .current_dir(dir.path())
            .args([
                "--config",
                "config.yml",
                "update",
                "--result-file",
                "result",
            ])
            .assert()
            .failure();
        let answer = std::fs::read_to_string(dir.path().join("result")).unwrap();
        assert!(answer.contains(expected), "{answer}");
    }
}

/// A command upgrades the database as the server does, and the plugins slice
/// can read the accounts that moved to the Plex plugin.
#[tokio::test]
async fn a_command_upgrades_an_older_elixir_database() {
    const OWNER: Uuid = uuid!("5eed0000-0000-4000-8000-000000000003");
    const USER: Uuid = uuid!("5eed0000-0000-4000-8000-000000000002");
    for backend in backends() {
        let db = elixir_0_14(backend).await;
        let dir = TempDir::new().unwrap();
        let mut command = Command::cargo_bin("mydia-cli").unwrap();
        let assert = command
            .current_dir(dir.path())
            .env_clear()
            .env("DATABASE_URL", db.url())
            .args(["user", "list"])
            .assert();
        let users = stdout(assert);
        assert!(users.contains("wick.trimmer-mail"), "{backend:?}: {users}");
        if backend == Backend::Sqlite {
            assert_eq!(backups(&db).len(), 1);
        }

        let db = db.db();
        let plex = instances::list(db, "plex").await.unwrap();
        let [attic, cellar] = plex.as_slice() else {
            panic!("{backend:?}: {plex:?}");
        };
        assert_eq!(
            (attic.name.as_str(), cellar.name.as_str()),
            ("Attic Plex", "Cellar Plex")
        );
        assert_eq!(attic.approved_endpoints.len(), 3, "{backend:?}: {attic:?}");
        for (role, token) in [("owner", "attic-owner"), ("endpoint", "attic-endpoint")] {
            let link = account_links::credential(db, attic.id, role)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(link.access_token.as_deref(), Some(token), "{backend:?}");
            assert_eq!(link.status, "active", "{backend:?}: {role}");
        }
        for (user, token) in [(USER, "link-101"), (OWNER, "attic-owner")] {
            let link = account_links::user_link(db, attic.id, user)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(link.access_token.as_deref(), Some(token), "{backend:?}");
            assert_eq!(link.status, "active", "{backend:?}: {user}");
            let cursor = format!("link/{}/cursor/pull", link.id);
            let cursor = kv::get(db, attic.id, &cursor).await.unwrap();
            assert!(cursor.is_some(), "{backend:?}: {user}");
        }
    }
}

#[tokio::test]
async fn a_command_upgrades_the_databases_of_old_releases() {
    for backend in backends() {
        for release in old_releases(backend) {
            let db = elixir_release(release, backend).await;
            let dir = TempDir::new().unwrap();
            let mut command = Command::cargo_bin("mydia-cli").unwrap();
            let assert = command
                .current_dir(dir.path())
                .env_clear()
                .env("DATABASE_URL", db.url())
                .env("MYDIA_DATA_DIR", dir.path())
                .args(["user", "list"])
                .assert();
            let users = stdout(assert);
            // Named by a step, from the address of a user that had no name.
            assert!(users.contains("wick.trimmer-mail"), "{backend:?}: {users}");
            if release == "0.13.2" {
                let tables = archived_tables(dir.path());
                assert!(tables.contains(&"albums.ndjson".to_owned()), "{tables:?}");
            }
        }
    }
}

/// A failed upgrade is reported by the process, for `serve` as for a command.
#[tokio::test]
async fn a_failed_upgrade_exits_with_an_error() {
    let db = elixir_0_14(Backend::Sqlite).await;
    let conn = db.db().conn();
    conn.execute_unprepared("DROP TABLE release_blacklist")
        .await
        .unwrap();
    for args in [&["serve"][..], &["user", "list"]] {
        let dir = TempDir::new().unwrap();
        let mut command = Command::cargo_bin("mydia").unwrap();
        let assert = command
            .current_dir(dir.path())
            .env_clear()
            .env("DATABASE_URL", db.url())
            .env("PORT", "0")
            .env("ENABLE_REMOTE_ACCESS", "false")
            .env("METADATA_RELAY_URL", "http://127.0.0.1:9")
            .env("MYDIA_TOOLS_AUTO_PROVISION", "false")
            .env(
                "GUARDIAN_SECRET_KEY",
                "a-secret-key-that-is-at-least-32-chars",
            )
            .env("SECRET_KEY_BASE", "k".repeat(64))
            .args(args)
            .timeout(std::time::Duration::from_mins(1))
            .assert();
        let error = stderr(assert);
        assert!(error.contains("20260922084004"), "{args:?}: {error}");
    }
}

/// The command runs before the server ever did, so it creates the keys the
/// server then uses.
#[tokio::test]
async fn a_user_added_before_the_first_start_can_sign_in() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let run = |args: &[&str]| {
        let mut command = Command::cargo_bin("mydia").unwrap();
        command.current_dir(dir.path()).env_clear();
        command
            .env("DATABASE_URL", db_url(&dir))
            .env("MYDIA_DATA_DIR", &data);
        stdout(command.args(args).assert())
    };
    run(&[
        "user",
        "add",
        "ann@example.com",
        "ann",
        "--password=password-1",
        "--role=admin",
    ]);
    let keys = data.join("secrets.json");
    assert!(keys.is_file());

    let env = [
        ("ENABLE_REMOTE_ACCESS", "false".to_owned()),
        ("METADATA_RELAY_URL", "http://127.0.0.1:9".to_owned()),
        ("MYDIA_TOOLS_AUTO_PROVISION", "false".to_owned()),
        ("ENABLE_PLAYER", "false".to_owned()),
        ("DATABASE_URL", db_url(&dir)),
        ("MYDIA_DATA_DIR", data.display().to_string()),
        ("PORT", "0".to_owned()),
        ("LISTEN_ADDRESS", "127.0.0.1".to_owned()),
    ];
    let opts = mydia_config::LoadOptions {
        config_file: dir.path().join("nonexistent-config.yml"),
        env: env.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    };
    let (server, stop) = start_options(opts).await;
    assert_eq!(sign_in_status(server.addr, "ann").await, 200);
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();

    // Commands need no key, so a database that lost its keys can be managed.
    std::fs::remove_file(&keys).unwrap();
    assert!(run(&["user", "list"]).contains("ann"));
    assert!(!keys.exists());
}
