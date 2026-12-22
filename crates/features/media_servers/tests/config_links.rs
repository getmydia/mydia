//! Configs, runtime entries, user links, mapping and discovery on every
//! backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: setup failures must fail the test"
)]

use crate::common;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::routing::get;
use axum::{Json, Router};
use common::{Env, config_input};
use mydia_config::{ConfigHandle, LoadOptions, load_with_validators};
use mydia_db::harness::{TestDb, backends};
use mydia_http::Feature as _;
use mydia_jobs::Jobs;
use mydia_media_servers::config::MediaServerConfigInput;
use mydia_media_servers::{
    LinkEntry, LinkInput, LinkUpdateInput, MediaServers, MediaServersError, MediaServersFeature,
    UpsertOptions,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn input(value: Value) -> MediaServerConfigInput {
    serde_json::from_value(value).unwrap()
}

#[tokio::test]
async fn config_crud_validation_and_runtime_merge() {
    for backend in backends() {
        let env = Env::new(
            backend,
            &[
                ("MEDIA_SERVER_1_NAME", "from-env"),
                ("MEDIA_SERVER_1_TYPE", "jellyfin"),
                ("MEDIA_SERVER_1_URL", "http://127.0.0.1:9"),
                ("MEDIA_SERVER_1_TOKEN", "envtok"),
            ],
        )
        .await;
        let servers = &env.servers;

        // Ecto changeset messages.
        let err = servers
            .create_config(input(json!({"name": "J", "type": "jellyfin"})), None)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "url can't be blank", "{backend:?}");
        let err = servers
            .create_config(
                input(json!({"name": "J", "type": "plex", "url": "http://x"})),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "type is invalid", "{backend:?}");
        let err = servers
            .create_config(input(json!({"type": "jellyfin", "url": "http://x"})), None)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "name can't be blank", "{backend:?}");

        let created = servers
            .create_config(
                input(json!({
                    "name": "Main",
                    "type": "jellyfin",
                    "url": "http://127.0.0.1:8096",
                    "token": "tok",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        assert!(!created.read_only);
        assert!(Uuid::parse_str(&created.id).is_ok());
        assert!(created.enabled);
        assert_eq!(created.connection_settings, json!({"sync_watched": true}));
        // Saving a config queues link seeding (LiveView's save path).
        assert_eq!(env.job_count("Mydia.Jobs.MediaServerLinkSeed").await, 1);

        let err = servers
            .create_config(
                input(json!({
                    "name": "Main",
                    "type": "jellyfin",
                    "url": "http://127.0.0.1:8096"
                })),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "name has already been taken",
            "{backend:?}"
        );

        // Database rows first, then runtime entries the rows do not shadow.
        let listed = servers.list_configs().await.unwrap();
        let ids: Vec<&str> = listed.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), 2, "{ids:?}");
        assert_eq!(ids[0], created.id);
        assert_eq!(ids[1], "runtime::media_server::from-env");
        let runtime = &listed[1];
        assert!(runtime.read_only);
        assert_eq!(runtime.url.as_deref(), Some("http://127.0.0.1:9"));
        assert_eq!(runtime.token.as_deref(), Some("envtok"));

        // PATCH: absent keeps, null clears token/connection_settings.
        let updated = servers
            .update_config(
                &created.id,
                input(json!({
                    "name": "Main 2",
                    "token": null,
                    "connection_settings": null
                })),
                None,
            )
            .await
            .unwrap();
        assert_eq!(updated.name, "Main 2");
        assert_eq!(updated.token, None);
        assert_eq!(updated.connection_settings, json!({}));
        assert_eq!(
            env.job_count("Mydia.Jobs.MediaServerLinkSeed").await,
            1,
            "the update re-queues seeding, deduplicated by the 120s unique window"
        );

        // Runtime entries are read-only.
        let err = servers
            .update_config(
                "runtime::media_server::from-env",
                input(json!({"name": "x"})),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MediaServersError::ReadOnly(_)), "{err}");
        assert!(err.to_string().contains("Cannot edit runtime-configured"));
        let err = servers
            .delete_config("runtime::media_server::from-env")
            .await
            .unwrap_err();
        assert!(matches!(err, MediaServersError::ReadOnly(_)), "{err}");
        assert!(err.to_string().contains("Cannot delete runtime-configured"));

        // Delete and lookup.
        servers.delete_config(&created.id).await.unwrap();
        assert!(matches!(
            servers.get_config(&created.id).await.unwrap_err(),
            MediaServersError::NotFound(_)
        ));
    }
}

#[tokio::test]
async fn yaml_media_servers_are_loaded_after_schema_casts() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();
    let yaml = dir.path().join("config.yml");
    std::fs::write(
        &yaml,
        "media_servers:\n  \
         - name: From YAML\n    type: jellyfin\n    url: http://yaml:8096\n    token: yt\n    enabled: false\n",
    )
    .unwrap();
    let opts = LoadOptions {
        config_file: yaml,
        env: HashMap::new(),
    };
    let loaded = load_with_validators(
        &opts,
        test_db.db(),
        &MediaServersFeature.config_validators(),
    )
    .await
    .unwrap();
    let config = ConfigHandle::new(loaded, opts);
    let servers = MediaServers::new(
        test_db.db().clone(),
        config,
        mydia_events::EventBus::new(4),
        Arc::new(mydia_core::clock::FixedClock::new(common::now())),
        Arc::new(Jobs::new(
            test_db.db().clone(),
            Arc::new(mydia_core::clock::FixedClock::new(common::now())),
        )),
    );
    let configs = servers.list_configs().await.unwrap();
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0].id, "runtime::media_server::From YAML");
    assert!(!configs[0].enabled);
    assert_eq!(configs[0].token.as_deref(), Some("yt"));
    assert!(configs[0].read_only);
}

#[tokio::test]
async fn invalid_declared_media_servers_fail_config_load() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.yml");
        std::fs::write(
            &file,
            r"
media_servers:
  - name: Good
    type: jellyfin
    url: http://good:8096
  - type: jellyfin
    url: http://missing-name:8096
  - name: Missing URL
    type: jellyfin
  - name: Blank URL
    type: jellyfin
    url: '   '
  - name: Unsupported Type
    type: emby
    url: http://unsupported:8096
",
        )
        .unwrap();
        let opts = LoadOptions {
            config_file: file.clone(),
            env: HashMap::new(),
        };
        let validators = MediaServersFeature.config_validators();
        let err = load_with_validators(&opts, db.db(), &validators)
            .await
            .unwrap_err();
        assert!(
            matches!(err, mydia_config::ConfigError::Section { .. }),
            "{backend:?}: {err}"
        );
        let message = err.to_string();
        assert!(
            message.contains("invalid configuration for section `media_servers`"),
            "{message}"
        );
        assert!(
            message.contains("media_servers[1].name") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("media_servers[2].url") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("media_servers[3].url") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("media_servers[4].type") && message.contains("is invalid"),
            "{message}"
        );
        assert!(message.contains("config.yml"), "{message}");

        // A valid declared list still loads.
        std::fs::write(
            &file,
            "media_servers:\n  - name: Good\n    type: jellyfin\n    url: http://good:8096\n",
        )
        .unwrap();
        load_with_validators(&opts, db.db(), &validators)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn invalid_declared_media_servers_in_env_fail_config_load() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, "").unwrap();
    let env = HashMap::from([
        ("MEDIA_SERVER_1_NAME".to_owned(), "BadEnv".to_owned()),
        ("MEDIA_SERVER_1_TYPE".to_owned(), "emby".to_owned()),
        (
            "MEDIA_SERVER_1_URL".to_owned(),
            "http://bad-env:8096".to_owned(),
        ),
        ("MEDIA_SERVER_2_NAME".to_owned(), "NoUrl".to_owned()),
        ("MEDIA_SERVER_2_TYPE".to_owned(), "jellyfin".to_owned()),
        ("MEDIA_SERVER_3_NAME".to_owned(), String::new()),
        ("MEDIA_SERVER_3_TYPE".to_owned(), "jellyfin".to_owned()),
        (
            "MEDIA_SERVER_3_URL".to_owned(),
            "http://missing-name:8096".to_owned(),
        ),
        ("MEDIA_SERVER_4_NAME".to_owned(), "BlankUrl".to_owned()),
        ("MEDIA_SERVER_4_TYPE".to_owned(), "jellyfin".to_owned()),
        ("MEDIA_SERVER_4_URL".to_owned(), "   ".to_owned()),
        ("MEDIA_SERVER_5_NAME".to_owned(), "GoodEnv".to_owned()),
        ("MEDIA_SERVER_5_TYPE".to_owned(), "jellyfin".to_owned()),
        (
            "MEDIA_SERVER_5_URL".to_owned(),
            "http://good-env:8096".to_owned(),
        ),
    ]);
    let opts = LoadOptions {
        config_file: file,
        env,
    };
    let err = load_with_validators(&opts, db.db(), &MediaServersFeature.config_validators())
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("invalid configuration for section `media_servers`"),
        "{message}"
    );
    assert!(
        message.contains("MEDIA_SERVER_1_TYPE") && message.contains("is invalid"),
        "{message}"
    );
    assert!(
        message.contains("MEDIA_SERVER_2_URL") && message.contains("can't be blank"),
        "{message}"
    );
    assert!(
        message.contains("MEDIA_SERVER_3_NAME") && message.contains("can't be blank"),
        "{message}"
    );
    assert!(
        message.contains("MEDIA_SERVER_4_URL") && message.contains("can't be blank"),
        "{message}"
    );
    assert!(message.contains("the environment"), "{message}");
}

#[tokio::test]
async fn user_links_claim_rules_replace_and_runtime_refusal() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let servers = &env.servers;
        let config = servers
            .create_config(
                input(config_input(
                    "Links",
                    Some("http://localhost:8096"),
                    Some("tok"),
                )),
                None,
            )
            .await
            .unwrap();
        let alex = env.insert_user("alex").await;
        let sarah = env.insert_user("sarah").await;

        let link = servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(alex),
                    remote_user_id: Some("guid-1".into()),
                    remote_username: Some("Alex".into()),
                    access_token: Some("secret".into()),
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(link.remote_user_id.as_deref(), Some("guid-1"));
        assert_eq!(link.access_token.as_deref(), Some("secret"));
        assert!(link.enabled);

        // Re-saving the same user replaces the remote fields and keeps enabled.
        let updated = servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(alex),
                    remote_user_id: Some("guid-2".into()),
                    remote_username: Some("Alex 2".into()),
                    access_token: None,
                    enabled: Some(false),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(updated.id, link.id);
        assert_eq!(updated.remote_user_id.as_deref(), Some("guid-2"));
        assert_eq!(updated.remote_username.as_deref(), Some("Alex 2"));
        assert_eq!(updated.access_token, None);
        assert!(updated.enabled, "enabled is not replaced on conflict");

        // Another Mydia user cannot claim the same remote account.
        let err = servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(sarah),
                    remote_user_id: Some("guid-2".into()),
                    remote_username: None,
                    access_token: None,
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, MediaServersError::AccountAlreadyMapped(_)),
            "{err:?}"
        );
        assert_eq!(servers.list_links(&config.id).await.unwrap().len(), 1);

        // only_new refuses to touch an existing (config, user) row.
        let err = servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(alex),
                    remote_user_id: Some("guid-3".into()),
                    remote_username: None,
                    access_token: None,
                    enabled: Some(true),
                },
                UpsertOptions {
                    only_new: true,
                    claim_check: true,
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MediaServersError::LinkExists), "{err:?}");

        let sarah_link = servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(sarah),
                    remote_user_id: Some("guid-1".into()),
                    remote_username: Some("Sarah".into()),
                    access_token: Some("s2".into()),
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();

        // PATCH updates fields including enabled; claiming another account fails.
        let patched = servers
            .update_link(
                &config.id,
                sarah_link.id,
                LinkUpdateInput {
                    remote_user_id: None,
                    remote_username: Some(Some("Sarah 2".into())),
                    access_token: Some(None),
                    enabled: Some(false),
                },
            )
            .await
            .unwrap();
        assert_eq!(patched.remote_username.as_deref(), Some("Sarah 2"));
        assert_eq!(patched.access_token, None);
        assert!(!patched.enabled);
        let err = servers
            .update_link(
                &config.id,
                sarah_link.id,
                LinkUpdateInput {
                    remote_user_id: Some(Some("guid-2".into())),
                    ..LinkUpdateInput::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MediaServersError::AccountAlreadyMapped(_)));

        // replace_links swaps two users' accounts atomically and deletes the rest.
        let swapped = servers
            .replace_links(
                &config.id,
                vec![
                    LinkEntry {
                        user_id: alex,
                        remote_user_id: Some("guid-1".into()),
                        remote_username: Some("Alex 1".into()),
                        access_token: None,
                        enabled: true,
                    },
                    LinkEntry {
                        user_id: sarah,
                        remote_user_id: Some("guid-2".into()),
                        remote_username: Some("Sarah 2".into()),
                        access_token: None,
                        enabled: true,
                    },
                ],
            )
            .await
            .unwrap();
        assert_eq!(swapped.len(), 2);
        let links = servers.list_links(&config.id).await.unwrap();
        assert_eq!(
            links
                .iter()
                .find(|l| l.user_id == alex)
                .and_then(|l| l.remote_user_id.as_deref()),
            Some("guid-1")
        );
        assert_eq!(
            links
                .iter()
                .find(|l| l.user_id == sarah)
                .and_then(|l| l.remote_user_id.as_deref()),
            Some("guid-2")
        );
        let err = servers
            .replace_links(
                &config.id,
                vec![
                    LinkEntry {
                        user_id: alex,
                        remote_user_id: Some("guid-9".into()),
                        remote_username: None,
                        access_token: None,
                        enabled: true,
                    },
                    LinkEntry {
                        user_id: sarah,
                        remote_user_id: Some("guid-9".into()),
                        remote_username: None,
                        access_token: None,
                        enabled: true,
                    },
                ],
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, MediaServersError::DuplicateRemoteAccount(_)),
            "{err:?}"
        );
        assert_eq!(servers.list_links(&config.id).await.unwrap().len(), 2);

        let remaining = servers
            .replace_links(
                &config.id,
                vec![LinkEntry {
                    user_id: alex,
                    remote_user_id: Some("guid-1".into()),
                    remote_username: None,
                    access_token: None,
                    enabled: true,
                }],
            )
            .await
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(servers.list_links(&config.id).await.unwrap().len(), 1);

        // Runtime ids can own no links.
        assert!(
            servers
                .list_links("runtime::media_server::env")
                .await
                .unwrap()
                .is_empty()
        );
        let err = servers
            .upsert_link(
                "runtime::media_server::env",
                LinkInput {
                    user_id: Some(alex),
                    ..LinkInput::default()
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MediaServersError::ReadOnly(_)), "{err:?}");
        let err = servers
            .replace_links("runtime::media_server::env", Vec::new())
            .await
            .unwrap_err();
        assert!(matches!(err, MediaServersError::ReadOnly(_)), "{err:?}");

        // Delete one link; deleting it twice or under another config is 404.
        let link_id = servers.list_links(&config.id).await.unwrap()[0].id;
        servers.delete_link(&config.id, link_id).await.unwrap();
        let err = servers.delete_link(&config.id, link_id).await.unwrap_err();
        assert!(matches!(err, MediaServersError::LinkNotFound), "{err:?}");
    }
}

type Seen = Arc<std::sync::Mutex<Vec<(Method, String)>>>;

async fn fake_jellyfin() -> (String, Seen) {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let router = Router::new()
        .route(
            "/Users",
            get(
                |State(seen): State<Seen>,
                 headers: HeaderMap,
                 uri: Uri,
                 Query(_): Query<HashMap<String, String>>| async move {
                    assert_eq!(
                        headers.get("x-emby-token").and_then(|v| v.to_str().ok()),
                        Some("api-key")
                    );
                    seen.lock()
                        .unwrap()
                        .push((Method::GET, uri.path().to_owned()));
                    Json(json!([
                        {"Id": "guid-1", "Name": "Tonix"},
                        {"Id": "guid-2", "Name": "Kid"},
                        {"Id": "guid-3", "Name": "Nobody"}
                    ]))
                },
            ),
        )
        .with_state(seen.clone());
    let url = common::serve(router).await;
    (url, seen)
}

#[tokio::test]
async fn apply_mapping_and_discovery() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let servers = &env.servers;
        let (url, _seen) = fake_jellyfin().await;
        let config = servers
            .create_config(
                input(json!({
                    "name": "Jelly",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let tonix = env.insert_user("tonix").await;
        let kid = env.insert_user("kid").await;
        let before_jobs = env.job_count("Mydia.Jobs.MediaServerWatchedSync").await;

        let mut duplicate = BTreeMap::new();
        duplicate.insert("guid-1".to_owned(), Some(tonix));
        duplicate.insert("guid-2".to_owned(), Some(tonix));
        let err = servers.apply_mapping(&config, duplicate).await.unwrap_err();
        assert!(
            matches!(err, MediaServersError::DuplicateUser(_)),
            "{err:?}"
        );
        assert!(servers.list_links(&config.id).await.unwrap().is_empty());

        // An account the server does not list is ignored.
        let mut forged = BTreeMap::new();
        forged.insert("guid-forged".to_owned(), Some(tonix));
        let links = servers.apply_mapping(&config, forged).await.unwrap();
        assert!(links.is_empty());
        assert_eq!(
            env.job_count("Mydia.Jobs.MediaServerWatchedSync").await,
            before_jobs,
            "no links, no queued sync"
        );

        let mut mapping = BTreeMap::new();
        mapping.insert("guid-1".to_owned(), Some(tonix));
        mapping.insert("guid-2".to_owned(), Some(kid));
        mapping.insert("guid-3".to_owned(), None);
        let links = servers.apply_mapping(&config, mapping).await.unwrap();
        assert_eq!(links.len(), 2);
        assert!(links.iter().all(|l| l.access_token.is_none()));
        assert_eq!(
            links
                .iter()
                .find(|l| l.user_id == tonix)
                .unwrap()
                .remote_username
                .as_deref(),
            Some("Tonix")
        );
        assert_eq!(
            env.job_count("Mydia.Jobs.MediaServerWatchedSync").await,
            before_jobs + 1
        );

        // Discovery matches by username case-insensitively, leaves a hand-made
        // mapping alone, and reports the account it left alone.
        let (url2, _) = fake_jellyfin().await;
        let config2 = servers
            .create_config(
                input(json!({
                    "name": "Jelly 2",
                    "type": "jellyfin",
                    "url": url2,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let hand_made = servers
            .upsert_link(
                &config2.id,
                LinkInput {
                    user_id: Some(tonix),
                    remote_user_id: Some("guid-8".into()),
                    remote_username: Some("tonix-2".into()),
                    access_token: None,
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();
        let result = servers.discover(&config2).await.unwrap();
        assert_eq!(result.linked.len(), 1);
        assert_eq!(result.linked[0].user_id, kid);
        assert_eq!(result.already_mapped, vec!["tonix-2".to_owned()]);
        let links = servers.list_links(&config2.id).await.unwrap();
        assert_eq!(links.len(), 2);
        let unchanged = links.iter().find(|l| l.id == hand_made.id).unwrap();
        assert_eq!(unchanged.remote_user_id.as_deref(), Some("guid-8"));

        // A fresh server links the matching account and reports the new link.
        let (url3, _) = fake_jellyfin().await;
        let config3 = servers
            .create_config(
                input(json!({
                    "name": "Jelly 3",
                    "type": "jellyfin",
                    "url": url3,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let result = servers.discover(&config3).await.unwrap();
        // Only tonix and kid exist as local users; nobody is not matched.
        assert_eq!(result.linked.len(), 2);
        assert!(result.linked.iter().all(|l| l.access_token.is_none()));
        assert_eq!(result.already_mapped, Vec::<String>::new());

        // Unsupported provider.
        let mut unsupported = config.clone();
        unsupported.id = Uuid::new_v4().to_string();
        unsupported.server_type = "plex".into();
        let err = servers
            .list_remote_accounts(&unsupported)
            .await
            .unwrap_err();
        assert!(matches!(err, MediaServersError::UnsupportedProvider(_)));
        let err = servers.discover(&unsupported).await.unwrap_err();
        assert!(matches!(err, MediaServersError::UnsupportedProvider(_)));
    }
}
