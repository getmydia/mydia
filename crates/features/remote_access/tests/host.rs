//! Remote access config, relay list resolution, the p2p identity and the
//! device directory. No test touches the network: the metadata relay is an
//! axum server on localhost, and no iroh host is started (Task 22's
//! end-to-end test does that, behind `MYDIA_TEST_P2P=1`).
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use mydia_accounts::crypto::api_key;
use mydia_accounts::hooks::{DeviceDirectory, DeviceStatus};
use mydia_config::{Config, ConfigHandle, LoadOptions, data_root, load};
use mydia_core::clock::{Clock, FixedClock};
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_net::Client;
use mydia_remote_access::RemoteAccess;
use mydia_remote_access::entities::{remote_access_config, remote_devices};
use mydia_remote_access::hooks_impl::{Directory, online};
use mydia_remote_access::host::{HostSettings, host_config, node_id};
use mydia_remote_access::relays::{
    self, DEFAULT_RELAY_URL, RelaySource, metadata_relay_url, resolve_with_source,
};
use mydia_remote_access::settings::{relay_url_ok, relay_urls};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, PaginatorTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

const USER: &str = "d2432f96-d24d-5cfe-9a65-4aadc6736888";
const OTHER_USER: &str = "5d0c2b9e-2f0a-4c6c-9a4e-8f1f3b0f6a11";

fn options(env: &[(&str, &str)]) -> LoadOptions {
    LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    }
}

async fn config(db: &TestDb, env: &[(&str, &str)]) -> Config {
    load(&options(env), db.db()).await.unwrap()
}

async fn handle(db: &TestDb, env: &[(&str, &str)]) -> ConfigHandle {
    ConfigHandle::new(config(db, env).await, options(env))
}

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 15, 12, 0, 0).unwrap()
}

async fn with_users(db: &TestDb) {
    execute_all(
        db.db(),
        &[
            &format!("INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('{USER}', 'user', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"),
            &format!("INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('{OTHER_USER}', 'user', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"),
        ],
    )
    .await;
}

fn user() -> Uuid {
    Uuid::parse_str(USER).unwrap()
}

/// Serves a fake metadata relay; returns its base URL and its hit count.
async fn metadata_relay(status: StatusCode, body: Value) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let router = Router::new().route(
        "/client-config",
        get(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            let body = body.clone();
            async move { (status, axum::Json(body)) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), hits)
}

fn cache(dir: &Path) -> Vec<String> {
    serde_json::from_slice(&std::fs::read(dir.join(relays::CACHE_FILE)).unwrap()).unwrap()
}

#[tokio::test]
async fn relay_list_precedence() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let net = Client::direct();
    let dir = tempfile::tempdir().unwrap();
    let (good, good_hits) = metadata_relay(
        StatusCode::OK,
        json!({"p2p": {"relays": ["https://r1.example", "http://plain.example", "https://r2.example"]}, "other": 1}),
    )
    .await;
    let (bad, _) = metadata_relay(StatusCode::INTERNAL_SERVER_ERROR, json!({})).await;

    // 1. Configured relays win, alone, and nothing is fetched.
    let configured = config(
        &db,
        &[
            (
                "IROH_RELAY_URL",
                " https://mine.example , https://mine2.example",
            ),
            ("METADATA_RELAY_URL", &good),
        ],
    )
    .await;
    assert_eq!(
        resolve_with_source(&configured, &net, dir.path()).await,
        (
            vec![
                "https://mine.example".to_owned(),
                "https://mine2.example".to_owned()
            ],
            RelaySource::Override
        )
    );
    assert_eq!(good_hits.load(Ordering::SeqCst), 0);

    // 2. The metadata relay's https entries, cached next to the keypair.
    let fetched = config(&db, &[("METADATA_RELAY_URL", &format!("{good}/"))]).await;
    let expected = vec![
        "https://r1.example".to_owned(),
        "https://r2.example".to_owned(),
    ];
    assert_eq!(
        resolve_with_source(&fetched, &net, dir.path()).await,
        (expected.clone(), RelaySource::Fetched)
    );
    assert_eq!(good_hits.load(Ordering::SeqCst), 1);
    assert_eq!(cache(dir.path()), expected);

    // 3. A failing fetch falls back to the cache; `RELAY_URL` names the
    // metadata relay when `METADATA_RELAY_URL` is unset.
    let failing = config(&db, &[("RELAY_URL", &bad)]).await;
    assert_eq!(metadata_relay_url(&failing), bad);
    assert_eq!(
        resolve_with_source(&failing, &net, dir.path()).await,
        (expected, RelaySource::Cached)
    );

    // 4. No cache either: the compiled-in default.
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        relays::resolve(&failing, &net, empty.path()).await,
        vec![DEFAULT_RELAY_URL.to_owned()]
    );
    assert_eq!(
        metadata_relay_url(&config(&db, &[]).await),
        "https://relay.mydia.dev"
    );
}

#[tokio::test]
async fn relay_urls_reject_http() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    assert!(relay_url_ok("https://relay.example"));
    assert!(relay_url_ok("https://relay.example:8443/path"));
    for bad in [
        "http://relay.example",
        "https://",
        "relay.example",
        "ftp://relay.example",
        "",
    ] {
        assert!(!relay_url_ok(bad), "{bad}");
    }

    // From the environment an http entry is an error, as Elixir refuses to boot.
    let env = config(
        &db,
        &[(
            "IROH_RELAY_URL",
            "https://ok.example,http://u:hunter2@plain.example",
        )],
    )
    .await;
    let error = relay_urls(&env).unwrap_err();
    assert!(error.contains("http://plain.example"), "{error}");
    assert!(!error.contains("hunter2"), "{error}");
    assert!(!error.contains("https://ok.example"), "{error}");
    // ...and the relay list never uses it.
    let dir = tempfile::tempdir().unwrap();
    let (relays, source) = resolve_with_source(
        &config(
            &db,
            &[
                ("IROH_RELAY_URL", "http://plain.example"),
                ("METADATA_RELAY_URL", "http://127.0.0.1:9"),
            ],
        )
        .await,
        &Client::direct(),
        dir.path(),
    )
    .await;
    assert_eq!(
        (relays, source),
        (vec![DEFAULT_RELAY_URL.to_owned()], RelaySource::Default)
    );

    // A stored row with an http entry is skipped, as Elixir skips it.
    execute_all(
        db.db(),
        &["INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) VALUES ('0b9a63c6-5a3e-4c55-a0a5-9a1f1c0f7e01', 'remote_access.relay_urls', 'http://plain.example', 'remote_access', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"],
    )
    .await;
    assert_eq!(
        relay_urls(&config(&db, &[]).await).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        relay_urls(&config(&db, &[("IROH_RELAY_URL", "")]).await).unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn provision_creates_instance_id_once() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let remote = RemoteAccess::new(
            db.db().clone(),
            handle(&db, &[]).await,
            Arc::new(FixedClock::new(start())),
        );
        assert_eq!(remote.existing_config().await.unwrap(), None);
        let first = remote.config().await.unwrap();
        assert!(Uuid::parse_str(&first.instance_id).is_ok(), "{first:?}");
        let second = remote.config().await.unwrap();
        assert_eq!(first, second);
        assert_eq!(
            remote_access_config::Entity::find()
                .count(db.db().conn())
                .await
                .unwrap(),
            1
        );

        // Direct URLs are stored on the same row.
        let urls = vec!["http://192-168-1-2.sslip.io:4000".to_owned()];
        let updated = remote.set_direct_urls(urls.clone()).await.unwrap();
        assert_eq!(updated.instance_id, first.instance_id);
        assert_eq!(updated.direct_urls, urls);

        // A second row that raced in later never takes over.
        remote_access_config::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            instance_id: Set("later".to_owned()),
            inserted_at: Set(UtcSeconds::new(start() + TimeDelta::hours(1))),
            updated_at: Set(UtcSeconds::new(start() + TimeDelta::hours(1))),
            cert_fingerprint: Set(None),
            direct_urls: Set(None),
        }
        .insert(db.db().conn())
        .await
        .unwrap();
        assert_eq!(
            remote.config().await.unwrap().instance_id,
            first.instance_id
        );
    }
}

#[tokio::test]
async fn existing_keypair_file_keeps_node_id() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys/p2p_keypair.bin");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let known: [u8; 32] = std::array::from_fn(|i| u8::try_from(i * 7 + 3).unwrap());
    std::fs::write(&path, known).unwrap();

    let path_text = path.to_str().unwrap();
    let settings = HostSettings::from_config(
        &config(
            &db,
            &[("P2P_KEYPAIR_PATH", path_text), ("P2P_BIND_PORT", "41641")],
        )
        .await,
    );
    assert_eq!(settings.keypair_path, path);
    assert_eq!(settings.bind_port, Some(41641));
    assert_eq!(settings.data_dir(), path.parent().unwrap());

    let relays = vec!["https://relay.example".to_owned()];
    let host = host_config(&settings, relays.clone()).unwrap();
    let expected = iroh::SecretKey::from_bytes(&known).public().to_string();
    assert_eq!(node_id(&host), Some(expected.clone()));
    assert_eq!(host.keypair_bytes, Some(known));
    assert_eq!(
        host.keypair_path, None,
        "the core must never write the file"
    );
    assert_eq!(host.relay_urls, relays);
    assert_eq!(std::fs::read(&path).unwrap(), known);
    // Again: the same identity.
    assert_eq!(
        node_id(&host_config(&settings, vec![]).unwrap()),
        Some(expected)
    );

    // A file of the wrong size is refused, never replaced.
    std::fs::write(&path, [1u8; 31]).unwrap();
    assert!(host_config(&settings, vec![]).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), [1u8; 31]);

    // Absent: created once (under MYDIA_DATA_DIR), then kept.
    let data_dir = dir.path().join("data");
    let settings = HostSettings::from_config(
        &config(&db, &[("MYDIA_DATA_DIR", data_dir.to_str().unwrap())]).await,
    );
    assert_eq!(settings.keypair_path, data_dir.join("p2p_keypair.bin"));
    assert_eq!(settings.bind_port, None);
    let created = node_id(&host_config(&settings, vec![]).unwrap()).unwrap();
    assert_eq!(std::fs::read(&settings.keypair_path).unwrap().len(), 32);
    assert_eq!(
        node_id(&host_config(&settings, vec![]).unwrap()).unwrap(),
        created
    );

    // Neither variable: the per-OS data root (priv/data on Linux).
    let default_config = config(&db, &[]).await;
    assert_eq!(
        HostSettings::from_config(&default_config).keypair_path,
        default_config.data_root().join("p2p_keypair.bin")
    );
}

#[tokio::test]
async fn host_keypair_default_follows_the_data_root() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let default = HostSettings::from_config(&config(&db, &[]).await);
    assert_eq!(
        default.keypair_path,
        data_root(&HashMap::new()).join("p2p_keypair.bin")
    );
    #[cfg(not(any(target_os = "macos", windows)))]
    assert_eq!(
        default.keypair_path,
        PathBuf::from("priv/data/p2p_keypair.bin"),
        "Linux keeps Elixir's relative default"
    );
    #[cfg(target_os = "macos")]
    {
        let settings = HostSettings::from_config(&config(&db, &[("HOME", "/Users/me")]).await);
        assert_eq!(
            settings.keypair_path,
            PathBuf::from("/Users/me/Library/Application Support/mydia/p2p_keypair.bin")
        );
    }
    #[cfg(windows)]
    {
        let settings =
            HostSettings::from_config(&config(&db, &[("ProgramData", r"C:\ProgramData")]).await);
        assert_eq!(
            settings.keypair_path,
            PathBuf::from(r"C:\ProgramData\mydia\p2p_keypair.bin")
        );
    }

    // The flag's environment (`--data-dir` inserts MYDIA_DATA_DIR) moves it.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().display().to_string();
    let settings = HostSettings::from_config(&config(&db, &[("MYDIA_DATA_DIR", &path)]).await);
    assert_eq!(settings.keypair_path, dir.path().join("p2p_keypair.bin"));

    // P2P_KEYPAIR_PATH still wins over the data root.
    let explicit = dir.path().join("explicit.bin");
    let explicit_text = explicit.display().to_string();
    let settings = HostSettings::from_config(
        &config(
            &db,
            &[
                ("MYDIA_DATA_DIR", &path),
                ("P2P_KEYPAIR_PATH", &explicit_text),
            ],
        )
        .await,
    );
    assert_eq!(settings.keypair_path, explicit);
}

#[tokio::test]
async fn certificate_data_dir_follows_the_data_root() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().display().to_string();
    let configured = config(&db, &[("MYDIA_DATA_DIR", &path)]).await;
    assert_eq!(
        mydia_remote_access::certificates::data_dir(&configured),
        dir.path()
    );
    let default = config(&db, &[]).await;
    assert_eq!(
        mydia_remote_access::certificates::data_dir(&default),
        data_root(&HashMap::new())
    );
}

fn devices(db: &TestDb, clock: Arc<FixedClock>, config: ConfigHandle) -> Directory {
    let clock: Arc<dyn Clock> = clock;
    let remote = Arc::new(RemoteAccess::new(db.db().clone(), config, clock.clone()));
    Directory::new(db.db().clone(), clock, remote)
}

async fn device(db: &TestDb, id: Uuid) -> remote_devices::Model {
    remote_devices::Entity::find_by_id(DbUuid(id))
        .one(db.db().conn())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn login_device_reuses_client_device_id() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        with_users(&db).await;
        let dir = devices(
            &db,
            Arc::new(FixedClock::new(start())),
            handle(&db, &[]).await,
        );

        let first = dir
            .login_device(user(), Some("client-1"), Some("Pixel"), Some("android"))
            .await
            .unwrap();
        let again = dir
            .login_device(user(), Some("client-1"), Some("Renamed"), Some("ios"))
            .await
            .unwrap();
        assert_eq!(first, again);
        let row = device(&db, first).await;
        assert_eq!(row.device_name, "Pixel");
        assert_eq!(row.platform, "android");
        assert_eq!(row.client_device_id.as_deref(), Some("client-1"));
        assert!(
            row.token_hash.starts_with("$argon2id$"),
            "{}",
            row.token_hash
        );
        assert_eq!(row.revoked_at, None);

        // Another client id, or the same id for another user: a new row.
        let second = dir
            .login_device(user(), Some("client-2"), Some("Pixel"), Some("android"))
            .await
            .unwrap();
        let other = dir
            .login_device(
                Uuid::parse_str(OTHER_USER).unwrap(),
                Some("client-1"),
                Some("TV"),
                Some("tvos"),
            )
            .await
            .unwrap();
        assert_ne!(second, first);
        assert_ne!(other, first);
        assert_ne!(device(&db, second).await.token_hash, row.token_hash);

        // login_changeset's checks.
        for (client, name, platform) in [
            (None, Some("n"), Some("p")),
            (Some(""), Some("n"), Some("p")),
            (Some("c"), None, Some("p")),
            (Some("c"), Some("n"), None),
        ] {
            assert!(
                dir.login_device(user(), client, name, platform)
                    .await
                    .is_err()
            );
        }
        let long_name = "x".repeat(101);
        assert!(
            dir.login_device(user(), Some("c"), Some(&long_name), Some("p"))
                .await
                .is_err()
        );
        let long_platform = "x".repeat(51);
        assert!(
            dir.login_device(user(), Some("c"), Some("n"), Some(&long_platform))
                .await
                .is_err()
        );
        assert_eq!(
            remote_devices::Entity::find()
                .count(db.db().conn())
                .await
                .unwrap(),
            3
        );
    }
}

/// The form of a device token: 32 bytes as unpadded base64.
const DEVICE_TOKEN: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA";

/// Signing in again on a revoked client gives it a new device: the old one,
/// and every token issued to it, stays refused.
#[tokio::test]
async fn login_device_does_not_revive_a_revoked_device() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        with_users(&db).await;
        let dir = devices(
            &db,
            Arc::new(FixedClock::new(start())),
            handle(&db, &[]).await,
        );
        let login = || dir.login_device(user(), Some("client-1"), Some("Pixel"), Some("android"));
        let first = login().await.unwrap();
        let mut revoked: remote_devices::ActiveModel = device(&db, first).await.into();
        revoked.revoked_at = Set(Some(UtcSeconds::new(start())));
        revoked.update(db.db().conn()).await.unwrap();

        let second = login().await.unwrap();
        assert_ne!(second, first);
        assert_eq!(login().await.unwrap(), second);
        assert_eq!(
            dir.device_status(first, user()).await.unwrap(),
            DeviceStatus::Revoked
        );
        assert_eq!(
            dir.device_status(second, user()).await.unwrap(),
            DeviceStatus::Active
        );
    }
}

#[tokio::test]
async fn device_token_verifies_until_revoked() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        with_users(&db).await;
        let clock = Arc::new(FixedClock::new(start()));
        let dir = devices(&db, clock.clone(), handle(&db, &[]).await);
        let id = Uuid::new_v4();
        let now = UtcSeconds::new(start());
        remote_devices::ActiveModel {
            id: Set(DbUuid(id)),
            device_name: Set("Phone".to_owned()),
            platform: Set("ios".to_owned()),
            token_hash: Set(api_key::hash(DEVICE_TOKEN)),
            last_seen_at: Set(None),
            revoked_at: Set(None),
            user_id: Set(DbUuid(user())),
            inserted_at: Set(now),
            updated_at: Set(now),
            node_id: Set(None),
            client_device_id: Set(None),
        }
        .insert(db.db().conn())
        .await
        .unwrap();
        // A password-login device next to it never verifies.
        dir.login_device(user(), Some("c"), Some("n"), Some("p"))
            .await
            .unwrap();

        assert_eq!(
            dir.verify_device_token(DEVICE_TOKEN).await.unwrap(),
            Some((id, user()))
        );
        let other_token = DEVICE_TOKEN.replace('B', "C");
        for wrong in ["wrong", "", other_token.as_str()] {
            assert_eq!(dir.verify_device_token(wrong).await.unwrap(), None);
        }
        assert_eq!(
            dir.device_status(id, user()).await.unwrap(),
            DeviceStatus::Active
        );
        assert!(dir.device_active(id).await.unwrap());
        let other = Uuid::parse_str(OTHER_USER).unwrap();
        assert_eq!(
            dir.device_status(id, other).await.unwrap(),
            DeviceStatus::NotFound
        );
        assert_eq!(
            dir.device_status(Uuid::new_v4(), user()).await.unwrap(),
            DeviceStatus::NotFound
        );
        assert!(!dir.device_active(Uuid::new_v4()).await.unwrap());

        // Liveness: the first touch writes, a touch inside the window does
        // not, one after it does.
        dir.touch(id).await;
        assert_eq!(device(&db, id).await.last_seen_at, Some(now));
        assert!(online(Some(start()), start() + TimeDelta::seconds(899)));
        assert!(!online(Some(start()), start() + TimeDelta::seconds(900)));
        assert!(!online(None, start()));
        clock.advance(TimeDelta::seconds(299));
        dir.touch(id).await;
        assert_eq!(device(&db, id).await.last_seen_at, Some(now));
        clock.advance(TimeDelta::seconds(2));
        dir.touch(id).await;
        assert_eq!(
            device(&db, id).await.last_seen_at,
            Some(UtcSeconds::new(start() + TimeDelta::seconds(301)))
        );

        // Revoked: the token stops verifying.
        let mut revoked: remote_devices::ActiveModel = device(&db, id).await.into();
        revoked.revoked_at = Set(Some(UtcSeconds::new(clock.now())));
        revoked.update(db.db().conn()).await.unwrap();
        assert_eq!(dir.verify_device_token(DEVICE_TOKEN).await.unwrap(), None);
        assert_eq!(
            dir.device_status(id, user()).await.unwrap(),
            DeviceStatus::Revoked
        );
        assert!(!dir.device_active(id).await.unwrap());
    }
}

#[tokio::test]
async fn remote_access_switch_follows_the_setting() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::new(start()));
    for (env, on) in [
        (&[][..], true),
        (&[("ENABLE_REMOTE_ACCESS", "false")][..], false),
        (&[("ENABLE_REMOTE_ACCESS", "maybe")][..], false),
    ] {
        let remote = RemoteAccess::new(db.db().clone(), handle(&db, env).await, clock.clone());
        assert_eq!(remote.enabled(), on, "{env:?}");
        // The host is not running, so status reports it off either way.
        assert_eq!(
            remote.status(),
            mydia_remote_access::RemoteAccessStatus::default()
        );
        let dir = Directory::new(db.db().clone(), clock.clone(), Arc::new(remote));
        assert_eq!(dir.remote_access_enabled(), on);
    }
}
