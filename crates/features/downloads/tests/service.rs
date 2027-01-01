//! Service-level tests: client config CRUD, path mappings, release blacklist,
//! removal lifecycle and the maintenance jobs.
#![allow(
    clippy::float_cmp,
    clippy::match_same_arms,
    clippy::unnecessary_get_then_check,
    clippy::unused_async,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;

use mydia_core::clock::Clock as _;

use chrono::Duration;
use common::{ctx, ctx_with_env, ctx_with_yaml_env, job_rows, make_job};
use mydia_config::{ConfigError, LoadOptions, load_with_validators};
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::UtcSeconds;
use mydia_downloads::blacklist::BanOptions;
use mydia_downloads::model::{ClientConfigInput, ClientType, PathMappingInput, RemovalKind};
use mydia_downloads::search_hooks::DownloadsReleaseBlacklist;
use mydia_downloads::{DownloadsError, DownloadsFeature, blacklist as bl, jobs, path_mapping};
use mydia_http::Feature as _;
use mydia_indexers::hooks::ReleaseBlacklist as _;
use mydia_indexers::model::SearchResult;
use mydia_jobs::Worker as _;
use sea_orm::Set;
use serde_json::json;

/// `path` as the path mappings rewrite it.
async fn rewritten(service: &mydia_downloads::Downloads, path: &str) -> String {
    let mappings = service.list_path_mappings().await.unwrap();
    path_mapping::rewrite(&mappings, path).unwrap_or_else(|| path.to_owned())
}

#[tokio::test]
async fn runtime_path_mappings_come_from_env_and_shadow_in_db() {
    for backend in backends() {
        let ctx = ctx_with_env(
            backend,
            &[
                ("PATH_MAPPING_1_REMOTE", "/downloads/complete/"),
                ("PATH_MAPPING_1_LOCAL", "/env/local"),
            ],
        )
        .await;
        let service = &ctx.service;
        let mappings = service.list_path_mappings().await.unwrap();
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0].remote_prefix, "/downloads/complete");
        assert_eq!(mappings[0].local_prefix, "/env/local");
        assert!(mappings[0].runtime);
        let runtime_id = mappings[0].id.clone();
        assert!(service.get_path_mapping(&runtime_id).await.is_ok());
        assert!(matches!(
            service.delete_path_mapping(&runtime_id).await,
            Err(DownloadsError::Invalid(_))
        ));

        let db = service
            .create_path_mapping(PathMappingInput {
                remote_prefix: Some("/downloads/complete".to_owned()),
                local_prefix: Some("/db/local".to_owned()),
            })
            .await
            .unwrap();
        let mappings = service.list_path_mappings().await.unwrap();
        let matching: Vec<_> = mappings
            .iter()
            .filter(|m| m.remote_prefix == "/downloads/complete")
            .collect();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].id, db.id);
        assert_eq!(matching[0].local_prefix, "/db/local");
        assert!(!matching[0].runtime);
    }
}

#[tokio::test]
async fn yaml_download_clients_and_path_mappings_merge_with_env_and_db() {
    for backend in backends() {
        let yaml = r"
DOWNLOAD_CLIENTS:
  - Name: yaml-qbit
    Type: qbittorrent
    Host: qbit.lan
    Port: 8080
    Priority: 3
    Use_SSL: true
    Connection_Settings:
      Provider: weird
  - name: yaml-debrid
    type: debrid
    api_key: key
    connection_settings:
      Provider: real_debrid
PATH_MAPPINGS:
  - Remote_Prefix: /yaml/downloads/
    Local_Prefix: /data/yaml/
  - remote_prefix: /downloads/shared
    local_prefix: /yaml/shared
";
        let ctx = ctx_with_yaml_env(
            backend,
            Some(yaml),
            &[
                ("DOWNLOAD_CLIENT_1_NAME", "env-sab"),
                ("DOWNLOAD_CLIENT_1_TYPE", "sabnzbd"),
                ("DOWNLOAD_CLIENT_1_HOST", "sab.lan"),
                ("DOWNLOAD_CLIENT_1_PORT", "8080"),
                ("DOWNLOAD_CLIENT_1_API_KEY", "secret"),
                ("PATH_MAPPING_1_REMOTE", "/env/remote"),
                ("PATH_MAPPING_1_LOCAL", "/env/local"),
            ],
        )
        .await;
        let service = &ctx.service;

        // Valid YAML entries precede env entries in the runtime list.
        let clients = service.list_client_configs().await.unwrap();
        let names: Vec<&str> = clients.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["yaml-qbit", "yaml-debrid", "env-sab"],
            "{backend:?}"
        );
        let qbit = &clients[0];
        assert!(qbit.runtime);
        assert_eq!(qbit.priority, 3);
        assert!(qbit.use_ssl);
        assert_eq!(
            qbit.connection_settings.get("provider"),
            Some(&json!("weird"))
        );
        let debrid = &clients[1];
        assert_eq!(debrid.incomplete_grace_minutes, 1440);
        assert_eq!(
            debrid.connection_settings.get("provider"),
            Some(&json!("real_debrid"))
        );

        // A DB row shadows a YAML runtime client with the same name.
        service
            .create_client_config(ClientConfigInput {
                name: Some("yaml-qbit".to_owned()),
                client_type: Some("qbittorrent".to_owned()),
                host: Some("db.lan".to_owned()),
                port: Some(8080),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let clients = service.list_client_configs().await.unwrap();
        let shadowed = clients.iter().find(|c| c.name == "yaml-qbit").unwrap();
        assert!(!shadowed.runtime);
        assert_eq!(shadowed.host.as_deref(), Some("db.lan"));

        // YAML path mappings are normalized and merged with env; a DB row
        // shadows a matching remote prefix.
        let mappings = service.list_path_mappings().await.unwrap();
        let yaml_mapping = mappings
            .iter()
            .find(|m| m.remote_prefix == "/yaml/downloads")
            .expect("yaml mapping");
        assert_eq!(yaml_mapping.local_prefix, "/data/yaml");
        assert!(yaml_mapping.runtime);
        assert!(mappings.iter().any(|m| m.remote_prefix == "/env/remote"));
        service
            .create_path_mapping(PathMappingInput {
                remote_prefix: Some("/downloads/shared".to_owned()),
                local_prefix: Some("/db/shared".to_owned()),
            })
            .await
            .unwrap();
        let mappings = service.list_path_mappings().await.unwrap();
        let shared = mappings
            .iter()
            .find(|m| m.remote_prefix == "/downloads/shared")
            .unwrap();
        assert!(!shared.runtime);
        assert_eq!(shared.local_prefix, "/db/shared");
    }
}

async fn load_declared_config(
    backend: mydia_db::Backend,
    yaml: &str,
    env: &[(&str, &str)],
) -> Result<(), ConfigError> {
    let db = TestDb::migrated(backend).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, yaml).unwrap();
    let opts = LoadOptions {
        config_file: file,
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    load_with_validators(&opts, db.db(), &DownloadsFeature.config_validators())
        .await
        .map(|_| ())
}

#[tokio::test]
async fn invalid_declared_download_client_fails_config_load() {
    let invalid = r"
download_clients:
  - name: Good
    type: qbittorrent
    host: qbittorrent.lan
    port: 8080
  - name: Bad
    type: qbittorrent
    priority: 0
  - type: debrid
    connection_settings:
      provider: fake
  - name: BadType
    type: bogus
    host: bad.lan
    port: 70000
    external_torrents: category_only
";
    for backend in backends() {
        let err = load_declared_config(backend, invalid, &[])
            .await
            .unwrap_err();
        assert!(
            matches!(err, ConfigError::Section { .. }),
            "{backend:?}: {err}"
        );
        let message = err.to_string();
        assert!(
            message.contains("invalid configuration for section `download_clients`"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[1].host") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[1].port") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[1].priority")
                && message.contains("must be greater than 0"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[2].name") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[2].api_key") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[2].connection_settings")
                && message.contains(
                    "must include provider (one of: real_debrid, all_debrid, premiumize, tor_box)"
                ),
            "{message}"
        );
        assert!(
            message.contains("download_clients[3].type") && message.contains("is invalid"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[3].port")
                && message.contains("must be less than 65536"),
            "{message}"
        );
        assert!(
            message.contains("download_clients[3].external_torrents")
                && message.contains("category_only is not supported"),
            "{message}"
        );
        assert!(message.contains("config.yml"), "{message}");

        // A valid declared client list still loads.
        load_declared_config(
            backend,
            "download_clients:\n  - name: Good\n    type: qbittorrent\n    host: qbittorrent.lan\n    port: 8080\n",
            &[],
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn invalid_declared_download_client_in_env_fails_config_load() {
    let env = [
        ("DOWNLOAD_CLIENT_1_NAME", "BadEnv"),
        ("DOWNLOAD_CLIENT_1_TYPE", "qbittorrent"),
        ("DOWNLOAD_CLIENT_2_NAME", "Rqbit"),
        ("DOWNLOAD_CLIENT_2_TYPE", "rqbit"),
        ("DOWNLOAD_CLIENT_2_HOST", "rqbit.lan"),
        ("DOWNLOAD_CLIENT_2_PORT", "3030"),
        ("DOWNLOAD_CLIENT_2_EXTERNAL_TORRENTS", "category_only"),
        ("DOWNLOAD_CLIENT_3_NAME", "BadType"),
        ("DOWNLOAD_CLIENT_3_TYPE", "bogus"),
        ("DOWNLOAD_CLIENT_3_HOST", "bad.lan"),
        ("DOWNLOAD_CLIENT_3_PORT", "8080"),
    ];
    let err = load_declared_config(mydia_db::Backend::Sqlite, "", &env)
        .await
        .unwrap_err();
    assert!(matches!(err, ConfigError::Section { .. }), "{err}");
    let message = err.to_string();
    assert!(
        message.contains("DOWNLOAD_CLIENT_1_HOST") && message.contains("can't be blank"),
        "{message}"
    );
    assert!(
        message.contains("DOWNLOAD_CLIENT_1_PORT") && message.contains("can't be blank"),
        "{message}"
    );
    assert!(
        message.contains("DOWNLOAD_CLIENT_2_EXTERNAL_TORRENTS")
            && message.contains(
                "category_only is not supported for rqbit clients, which do not report categories (supported: qbittorrent, transmission)"
            ),
        "{message}"
    );
    assert!(
        message.contains("DOWNLOAD_CLIENT_3_TYPE") && message.contains("is invalid"),
        "{message}"
    );
    assert!(message.contains("the environment"), "{message}");

    load_declared_config(
        mydia_db::Backend::Sqlite,
        "",
        &[
            ("DOWNLOAD_CLIENT_1_NAME", "EnvGood"),
            ("DOWNLOAD_CLIENT_1_TYPE", "qbittorrent"),
            ("DOWNLOAD_CLIENT_1_HOST", "qbit.lan"),
            ("DOWNLOAD_CLIENT_1_PORT", "8080"),
        ],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn invalid_declared_path_mapping_fails_config_load() {
    let invalid = r"
path_mappings:
  - remote_prefix: /downloads/complete
    local_prefix: /data/complete
  - remote_prefix: /
    local_prefix: /data/../etc
  - remote_prefix: /downloads/complete
    local_prefix: /downloads/complete
  - local_prefix: /data/missing
";
    for backend in backends() {
        let err = load_declared_config(backend, invalid, &[])
            .await
            .unwrap_err();
        assert!(
            matches!(err, ConfigError::Section { .. }),
            "{backend:?}: {err}"
        );
        let message = err.to_string();
        assert!(
            message.contains("invalid configuration for section `path_mappings`"),
            "{message}"
        );
        assert!(
            message.contains("path_mappings[1].remote_prefix")
                && message.contains("must be a folder, not the filesystem root (e.g. /downloads)"),
            "{message}"
        );
        assert!(
            message.contains("path_mappings[1].local_prefix")
                && message.contains("must not contain '..' segments"),
            "{message}"
        );
        assert!(
            message.contains("path_mappings[2].local_prefix")
                && message.contains("must differ from the remote prefix"),
            "{message}"
        );
        assert!(
            message.contains("path_mappings[3].remote_prefix")
                && message.contains("can't be blank"),
            "{message}"
        );
        assert!(message.contains("config.yml"), "{message}");

        // A valid declared mapping list still loads.
        load_declared_config(
            backend,
            "path_mappings:\n  - remote_prefix: /downloads/complete\n    local_prefix: /data/complete\n",
            &[],
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn invalid_declared_path_mapping_in_env_fails_config_load() {
    let env = [
        ("PATH_MAPPING_1_REMOTE", "/"),
        ("PATH_MAPPING_1_LOCAL", "/data/complete"),
        ("PATH_MAPPING_2_REMOTE", "/downloads/complete"),
        ("PATH_MAPPING_2_LOCAL", "downloads/complete"),
    ];
    let err = load_declared_config(mydia_db::Backend::Sqlite, "", &env)
        .await
        .unwrap_err();
    assert!(matches!(err, ConfigError::Section { .. }), "{err}");
    let message = err.to_string();
    assert!(
        message.contains("PATH_MAPPING_1_REMOTE")
            && message.contains("must be a folder, not the filesystem root (e.g. /downloads)"),
        "{message}"
    );
    assert!(
        message.contains("PATH_MAPPING_2_LOCAL")
            && message.contains("must be an absolute path (start with /)"),
        "{message}"
    );
    assert!(message.contains("the environment"), "{message}");

    load_declared_config(
        mydia_db::Backend::Sqlite,
        "",
        &[
            ("PATH_MAPPING_1_REMOTE", "/downloads/complete"),
            ("PATH_MAPPING_1_LOCAL", "/data/complete"),
        ],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn client_config_crud_validates_and_round_trips() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;

        let created = service
            .create_client_config(ClientConfigInput {
                name: Some("sab-main".to_owned()),
                client_type: Some("sabnzbd".to_owned()),
                host: Some("sab.lan".to_owned()),
                port: Some(8080),
                api_key: Some("secret".to_owned()),
                priority: Some(2),
                categories: Some(json!({"tv": "shows"})),
                priority_profile: Some(json!({"high": "2"})),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        assert_eq!(created.name, "sab-main");
        assert_eq!(created.client_type, ClientType::Sabnzbd);
        assert!(created.enabled);
        assert_eq!(created.priority, 2);
        assert_eq!(created.incomplete_grace_minutes, 60);
        assert_eq!(created.categories, json!({"tv": "shows"}));
        assert_eq!(
            created.web_ui_url(),
            Some("http://sab.lan:8080/".to_owned())
        );
        assert!(uuid::Uuid::parse_str(&created.id).is_ok());
        assert!(!created.runtime);

        // Reserved name, blank host, bad port, bad web_ui_url, unknown priority key.
        for input in [
            ClientConfigInput {
                name: Some("  built-in ".to_owned()),
                client_type: Some("qbittorrent".to_owned()),
                host: Some("h".to_owned()),
                port: Some(1),
                ..ClientConfigInput::default()
            },
            ClientConfigInput {
                name: Some("no-host".to_owned()),
                client_type: Some("qbittorrent".to_owned()),
                port: Some(8080),
                ..ClientConfigInput::default()
            },
            ClientConfigInput {
                name: Some("bad-url".to_owned()),
                client_type: Some("qbittorrent".to_owned()),
                host: Some("h".to_owned()),
                port: Some(8080),
                web_ui_url: Some("ftp://x".to_owned()),
                ..ClientConfigInput::default()
            },
            ClientConfigInput {
                name: Some("bad-profile".to_owned()),
                client_type: Some("qbittorrent".to_owned()),
                host: Some("h".to_owned()),
                port: Some(8080),
                priority_profile: Some(json!({"turbo": 1})),
                ..ClientConfigInput::default()
            },
            ClientConfigInput {
                name: Some("category-only-rqbit".to_owned()),
                client_type: Some("rqbit".to_owned()),
                host: Some("h".to_owned()),
                port: Some(3030),
                external_torrents: Some("category_only".to_owned()),
                ..ClientConfigInput::default()
            },
        ] {
            assert!(
                matches!(
                    service.create_client_config(input).await,
                    Err(DownloadsError::Invalid(_))
                ),
                "{backend:?}"
            );
        }

        // Duplicate name is a conflict.
        assert!(matches!(
            service
                .create_client_config(ClientConfigInput {
                    name: Some("sab-main".to_owned()),
                    client_type: Some("nzbget".to_owned()),
                    host: Some("h".to_owned()),
                    port: Some(6789),
                    username: Some("u".to_owned()),
                    password: Some("p".to_owned()),
                    ..ClientConfigInput::default()
                })
                .await,
            Err(DownloadsError::Conflict(_))
        ));

        // Blackhole folder validation and debrid profile.
        assert!(matches!(
            service
                .create_client_config(ClientConfigInput {
                    name: Some("bh".to_owned()),
                    client_type: Some("blackhole".to_owned()),
                    ..ClientConfigInput::default()
                })
                .await,
            Err(DownloadsError::Invalid(_))
        ));
        let blackhole = service
            .create_client_config(ClientConfigInput {
                name: Some("bh".to_owned()),
                client_type: Some("blackhole".to_owned()),
                connection_settings: Some(json!({
                    "watch_folder": "/watch",
                    "completed_folder": "/complete"
                })),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        assert_eq!(blackhole.incomplete_grace_minutes, 60);
        let debrid = service
            .create_client_config(ClientConfigInput {
                name: Some("rd".to_owned()),
                client_type: Some("debrid".to_owned()),
                api_key: Some("key".to_owned()),
                connection_settings: Some(json!({"provider": "real_debrid"})),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        assert_eq!(debrid.incomplete_grace_minutes, 1440);
        assert!(matches!(
            service
                .create_client_config(ClientConfigInput {
                    name: Some("bad-debrid".to_owned()),
                    client_type: Some("debrid".to_owned()),
                    api_key: Some("key".to_owned()),
                    connection_settings: Some(json!({"provider": "nope"})),
                    ..ClientConfigInput::default()
                })
                .await,
            Err(DownloadsError::Invalid(_))
        ));

        // Update preserves omitted fields and can toggle enabled/priority/port.
        let updated = service
            .update_client_config(
                &created.id,
                ClientConfigInput {
                    enabled: Some(false),
                    port: Some(9090),
                    password: Some("pw".to_owned()),
                    ..ClientConfigInput::default()
                },
            )
            .await
            .unwrap();
        assert!(!updated.enabled);
        assert_eq!(updated.port, Some(9090));
        assert_eq!(updated.host.as_deref(), Some("sab.lan"));
        assert_eq!(updated.password.as_deref(), Some("pw"));
        assert_eq!(updated.priority, 2);

        let list = service.list_client_configs().await.unwrap();
        assert_eq!(list.len(), 3);
        assert!(service.get_client_config(&created.id).await.is_ok());

        service.delete_client_config(&created.id).await.unwrap();
        assert!(matches!(
            service.get_client_config(&created.id).await,
            Err(DownloadsError::NotFound(_))
        ));
        assert!(matches!(
            service.delete_client_config(&created.id).await,
            Err(DownloadsError::NotFound(_))
        ));
    }
}

#[tokio::test]
async fn runtime_download_clients_come_from_env_and_are_read_only() {
    for backend in backends() {
        let ctx = ctx_with_env(
            backend,
            &[
                ("DOWNLOAD_CLIENT_1_NAME", "env-qbit"),
                ("DOWNLOAD_CLIENT_1_TYPE", "qbittorrent"),
                ("DOWNLOAD_CLIENT_1_HOST", "qbit.lan"),
                ("DOWNLOAD_CLIENT_1_PORT", "8080"),
                ("DOWNLOAD_CLIENT_1_PRIORITY", "2"),
                ("DOWNLOAD_CLIENT_1_WEB_UI_URL", "https://qbit.example/"),
            ],
        )
        .await;
        let service = &ctx.service;
        let list = service.list_client_configs().await.unwrap();
        assert_eq!(list.len(), 1, "{backend:?}");
        let runtime = &list[0];
        assert!(runtime.runtime);
        assert_eq!(runtime.id, "runtime::download_client::env-qbit");
        assert_eq!(runtime.name, "env-qbit");
        assert_eq!(runtime.client_type, ClientType::Qbittorrent);
        assert_eq!(runtime.priority, 2);
        assert_eq!(runtime.web_ui_url.as_deref(), Some("https://qbit.example/"));

        assert!(service.get_client_config(&runtime.id).await.is_ok());
        assert!(matches!(
            service.delete_client_config(&runtime.id).await,
            Err(DownloadsError::Invalid(_))
        ));
        assert!(matches!(
            service
                .update_client_config(&runtime.id, ClientConfigInput::default())
                .await,
            Err(DownloadsError::Invalid(_))
        ));
    }
}

#[tokio::test]
async fn path_mapping_crud_validates_and_rewrites_longest_prefix() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;

        let first = service
            .create_path_mapping(PathMappingInput {
                remote_prefix: Some("/downloads/complete/".to_owned()),
                local_prefix: Some("/data/torrents/".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(first.remote_prefix, "/downloads/complete");
        assert_eq!(first.local_prefix, "/data/torrents");
        let second = service
            .create_path_mapping(PathMappingInput {
                remote_prefix: Some("/downloads/complete/tv".to_owned()),
                local_prefix: Some("/data/tv".to_owned()),
            })
            .await
            .unwrap();

        for (remote, local) in [
            ("/", "/data"),
            ("/.", "/data"),
            ("//./", "/data"),
            ("downloads/complete", "/data"),
            ("/downloads/../etc", "/data"),
            ("/downloads/complete", "/downloads/complete"),
        ] {
            assert!(
                matches!(
                    service
                        .create_path_mapping(PathMappingInput {
                            remote_prefix: Some(remote.to_owned()),
                            local_prefix: Some(local.to_owned()),
                        })
                        .await,
                    Err(DownloadsError::Invalid(_))
                ),
                "{remote} -> {local}, {backend:?}"
            );
        }
        assert!(matches!(
            service
                .create_path_mapping(PathMappingInput {
                    remote_prefix: Some("/downloads/complete".to_owned()),
                    local_prefix: Some("/other".to_owned()),
                })
                .await,
            Err(DownloadsError::Conflict(_))
        ));

        let list = service.list_path_mappings().await.unwrap();
        assert_eq!(list[0].remote_prefix, "/downloads/complete/tv");
        assert_eq!(list[1].remote_prefix, "/downloads/complete");
        assert_eq!(
            rewritten(service, "/downloads/complete/tv/Show.mkv").await,
            "/data/tv/Show.mkv"
        );
        assert_eq!(
            rewritten(service, "/downloads/complete/Movie.mkv").await,
            "/data/torrents/Movie.mkv"
        );
        assert_eq!(
            rewritten(service, "/elsewhere/file.mkv").await,
            "/elsewhere/file.mkv"
        );
        // A single folder can be mapped too; a longer prefix still wins.
        let single = service
            .create_path_mapping(PathMappingInput {
                remote_prefix: Some("/downloads".to_owned()),
                local_prefix: Some("/media/downloads".to_owned()),
            })
            .await
            .unwrap();
        for (path, mapped) in [
            ("/downloads/Movie.mkv", "/media/downloads/Movie.mkv"),
            ("/downloads/complete/Movie.mkv", "/data/torrents/Movie.mkv"),
            ("/downloads-old/Movie.mkv", "/downloads-old/Movie.mkv"),
        ] {
            assert_eq!(rewritten(service, path).await, mapped);
        }
        service.delete_path_mapping(&single.id).await.unwrap();

        let updated = service
            .update_path_mapping(
                &second.id,
                PathMappingInput {
                    local_prefix: Some("/mnt/tv".to_owned()),
                    ..PathMappingInput::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.local_prefix, "/mnt/tv");
        assert_eq!(updated.remote_prefix, "/downloads/complete/tv");
        assert_eq!(
            service.get_path_mapping(&first.id).await.unwrap().id,
            first.id
        );

        service.delete_path_mapping(&second.id).await.unwrap();
        assert!(matches!(
            service.get_path_mapping(&second.id).await,
            Err(DownloadsError::NotFound(_))
        ));
    }
}

#[tokio::test]
async fn count_downloads_for_client_excludes_imported_rows() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let pending = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Pending".to_owned(),
                download_client: Some("qbit-main".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let imported = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Imported".to_owned(),
                download_client: Some("qbit-main".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(imported, |active| {
                active.imported_at = Set(Some(UtcSeconds::new(ctx.clock.now())));
            })
            .await
            .unwrap();
        service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Other".to_owned(),
                download_client: Some("other-client".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let _ = pending;
        assert_eq!(
            service
                .count_downloads_for_client("qbit-main")
                .await
                .unwrap(),
            1,
            "{backend:?}"
        );
        assert_eq!(
            service
                .count_downloads_for_client("other-client")
                .await
                .unwrap(),
            1,
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn path_mapping_suggestions_and_backfill_job() {
    for backend in backends() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("downloads/complete/Release")).unwrap();
        let root_str = root.path().to_string_lossy().into_owned();
        let ctx = ctx_with_env(backend, &[("MYDIA_PATH_MAPPING_ROOTS", &root_str)]).await;
        let service = &ctx.service;

        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Release".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let failed_at = UtcSeconds::new(ctx.clock.now());
        service
            .update_download(row.clone(), |active| {
                active.import_failure_reason = Set(Some("path_mapping_mismatch".to_owned()));
                active.import_reported_path =
                    Set(Some("/remote/downloads/complete/Release".to_owned()));
                active.import_failed_at = Set(Some(failed_at));
            })
            .await
            .unwrap();

        assert_eq!(
            service.list_failed_remote_paths().await.unwrap(),
            vec!["/remote/downloads/complete/Release".to_owned()]
        );

        let worker = jobs::PathMappingSuggestionBackfill::new(service.clone());
        let job = make_job("Mydia.Jobs.PathMappingSuggestionBackfill", json!({}), 1, 3);
        assert_eq!(worker.perform(&job).await, mydia_jobs::Outcome::Ok);

        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.path_mapping_remote_prefix.as_deref(),
            Some("/remote/downloads/complete")
        );
        let expected_local = format!(
            "{}/downloads/complete",
            mydia_core::paths::to_stored(root.path())
        );
        assert_eq!(
            updated.path_mapping_local_prefix.as_deref(),
            Some(expected_local.as_str())
        );
        assert!(updated.path_mapping_searched_at.is_some());
        assert!(
            jobs::path_mapping_suggestion_backfill::pending_ids(service, 25)
                .await
                .unwrap()
                .is_empty()
        );

        let rows = job_rows(&ctx.db).await;
        let followup = rows
            .iter()
            .find(|(worker, queue, _, _)| {
                worker == "Mydia.Jobs.PathMappingSuggestionBackfill" && queue == "maintenance"
            })
            .expect("followup job scheduled");
        assert_eq!(followup.2, "scheduled");
    }
}

#[tokio::test]
async fn release_blacklist_crud_cleanup_and_lookup() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;

        let row = service
            .add_blacklist(
                "Prowlarr",
                "guid-1",
                "Release 1",
                "no_peers",
                &BanOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(row.indexer, "prowlarr");
        assert_eq!(row.expires_at, Some(ctx.clock.now() + Duration::days(30)));
        assert!(service.is_blacklisted("Prowlarr", "guid-1").await.unwrap());
        assert!(!service.is_blacklisted("prowlarr", "other").await.unwrap());

        // Upsert updates title/reason and preserves/adds known keys.
        let updated = service
            .add_blacklist(
                "prowlarr",
                "guid-1",
                "Release 1 (renamed)",
                "missing_files",
                &BanOptions {
                    expires_at: Some(None),
                    info_hash: Some("ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned()),
                    fallback_guid: Some("sha256:legacy".to_owned()),
                    ..BanOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.id, row.id);
        assert_eq!(updated.title, "Release 1 (renamed)");
        assert_eq!(updated.failure_reason, "missing_files");
        assert_eq!(updated.expires_at, None);
        assert_eq!(
            updated.info_hash.as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef01")
        );
        assert!(
            service
                .is_blacklisted("prowlarr", "sha256:legacy")
                .await
                .unwrap()
        );
        assert_eq!(
            service
                .active_blacklist_by_info_hash("ABCDEF0123456789ABCDEF0123456789ABCDEF01")
                .await
                .unwrap()
                .map(|row| row.id),
            Some(row.id)
        );

        let other = service
            .add_blacklist(
                "IndexerB",
                "guid-2",
                "Release 2",
                "stalled",
                &BanOptions {
                    expires_at: Some(Some(ctx.clock.now() - Duration::days(1))),
                    ..BanOptions::default()
                },
            )
            .await
            .unwrap();
        assert!(!service.is_blacklisted("indexerb", "guid-2").await.unwrap());
        let list = service
            .list_blacklist(Some("missing_files"), 10, 0)
            .await
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            service
                .count_blacklist(Some("missing_files"))
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            service.list_blacklist_failure_reasons().await.unwrap(),
            vec!["missing_files".to_owned(), "stalled".to_owned()]
        );
        assert_eq!(service.cleanup_expired_blacklist().await.unwrap(), 1);
        assert!(matches!(
            service.remove_blacklist(other.id).await,
            Err(DownloadsError::NotFound(_))
        ));

        let forever = service.block_blacklist_forever(row.id).await.unwrap();
        assert_eq!(forever.expires_at, None);

        service.remove_blacklist(row.id).await.unwrap();
        assert!(matches!(
            service.remove_blacklist(row.id).await,
            Err(DownloadsError::NotFound(_))
        ));

        // Pure helpers.
        let fallback = bl::fallback_guid(Some("idx"), Some("Title"), Some(10));
        assert!(fallback.starts_with("sha256:"));
        assert_eq!(path_mapping::normalize_prefix("/a/b/"), "/a/b");
    }
}

#[tokio::test]
async fn search_hook_rejects_releases_banned_by_guid_fallback_or_hash() {
    const HASH: &str = "abcdef0123456789abcdef0123456789abcdef01";
    for backend in backends() {
        let ctx = ctx(backend).await;
        let hook = DownloadsReleaseBlacklist::new(ctx.service.clone());
        for (guid, info_hash) in [
            ("guid-1".to_owned(), None),
            (
                bl::fallback_guid(Some("Prowlarr"), Some("Legacy"), Some(10)),
                None,
            ),
            ("elsewhere".to_owned(), Some(HASH.to_owned())),
        ] {
            let opts = BanOptions {
                info_hash,
                ..BanOptions::default()
            };
            ctx.service
                .add_blacklist("Prowlarr", &guid, "Banned", "stalled", &opts)
                .await
                .unwrap();
        }
        let release = |title: &str, url: &str, guid: &str| {
            let mut result = SearchResult::new(title, 10, None, None, url, "Prowlarr");
            result.guid = Some(guid.to_owned());
            result
        };
        let magnet = format!("magnet:?xt=urn:btih:{HASH}");
        let kept = hook
            .reject(vec![
                release("By guid", "https://lantern.invalid/1", "guid-1"),
                release("Legacy", "https://lantern.invalid/2", "guid-2"),
                release("By hash", &magnet, "guid-3"),
                release("Clean", "https://lantern.invalid/4", "guid-4"),
            ])
            .await
            .unwrap();
        let titles: Vec<&str> = kept.iter().map(|result| result.title.as_str()).collect();
        assert_eq!(titles, ["Clean"], "{backend:?}");
    }
}

#[tokio::test]
async fn blacklist_cleanup_job_deletes_only_expired_rows() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        service
            .add_blacklist(
                "idx",
                "expired",
                "Expired",
                "stalled",
                &BanOptions {
                    expires_at: Some(Some(ctx.clock.now() - Duration::seconds(1))),
                    ..BanOptions::default()
                },
            )
            .await
            .unwrap();
        service
            .add_blacklist("idx", "active", "Active", "stalled", &BanOptions::default())
            .await
            .unwrap();
        let worker = jobs::BlacklistCleanup::new(service.clone());
        let job = make_job("Mydia.Jobs.BlacklistCleanup", json!({}), 1, 3);
        assert_eq!(worker.perform(&job).await, mydia_jobs::Outcome::Ok);
        let list = service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].guid, "active");
    }
}

#[tokio::test]
async fn removal_request_and_clear_all_completed() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Movie".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();

        // A clear whose client is not configured still deletes the row.
        let outcome = service
            .request_removal(row.id.0, RemovalKind::Clear, false)
            .await
            .unwrap();
        let mydia_downloads::removal::RemovalOutcome::Requested(updated) = outcome else {
            panic!("expected requested");
        };
        assert_eq!(updated.removal_kind.as_deref(), Some("clear"));
        assert!(updated.removal_requested_at.is_some());

        // A second request while pending reports already pending.
        assert!(matches!(
            service
                .request_removal(row.id.0, RemovalKind::Clear, false)
                .await
                .unwrap(),
            mydia_downloads::removal::RemovalOutcome::AlreadyPending
        ));
        assert_eq!(
            job_rows(&ctx.db)
                .await
                .iter()
                .filter(|(worker, _, _, _)| worker == "Mydia.Jobs.RemoveDownload")
                .count(),
            1
        );

        service.perform_removal(row.id.0, true).await.unwrap();
        assert!(service.get_download(row.id.0).await.unwrap().is_none());

        // A cancel without a configured client keeps the row and records why.
        let cancel_row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Cancel".to_owned(),
                download_client: Some("missing-client".to_owned()),
                download_client_id: Some("abc".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .request_removal(cancel_row.id.0, RemovalKind::Cancel, false)
            .await
            .unwrap();
        service
            .perform_removal(cancel_row.id.0, true)
            .await
            .unwrap();
        let kept = service
            .get_download(cancel_row.id.0)
            .await
            .unwrap()
            .unwrap();
        assert!(kept.removal_requested_at.is_none());
        assert_eq!(
            kept.removal_error.as_deref(),
            Some("the client is disabled or no longer configured in Mydia")
        );

        // An import that is in no client is history, which the bulk clear keeps.
        let imported = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Imported".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(ctx.clock.now());
        service
            .update_download(imported, |active| {
                active.imported_at = Set(Some(now));
            })
            .await
            .unwrap();
        assert_eq!(
            service
                .clear_all_completed(false, "user", "1")
                .await
                .unwrap(),
            mydia_downloads::queue::ClearedCompleted::default()
        );
    }
}

#[tokio::test]
async fn retry_import_enqueues_media_import_and_clears_failure_fields() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Retry".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(ctx.clock.now());
        service
            .update_download(row.clone(), |active| {
                active.import_failed_at = Set(Some(now));
                active.import_last_error = Set(Some("bad".to_owned()));
                active.import_failure_reason = Set(Some("path_mapping_mismatch".to_owned()));
                active.path_mapping_remote_prefix = Set(Some("/r".to_owned()));
                active.path_mapping_local_prefix = Set(Some("/l".to_owned()));
                active.path_mapping_searched_at = Set(Some(now));
                active.import_retry_count = Set(Some(3));
            })
            .await
            .unwrap();
        let updated = service.retry_download(row.id.0, None).await.unwrap();
        assert_eq!(updated.import_failed_at, None);
        assert_eq!(updated.import_last_error, None);
        assert_eq!(updated.import_failure_reason, None);
        assert_eq!(updated.path_mapping_remote_prefix, None);
        assert_eq!(updated.import_retry_count, Some(0));
        let jobs = job_rows(&ctx.db).await;
        let media = jobs
            .iter()
            .find(|(worker, _, _, _)| worker == "Mydia.Jobs.MediaImport")
            .expect("MediaImport enqueued");
        assert_eq!(media.1, "default");
        assert_eq!(media.3["download_id"], json!(row.id.0));
        assert_eq!(media.3["partial"], json!(false));

        // Regrab refuses an imported download.
        let imported = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Imported".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let imported = service
            .update_download(imported, |active| {
                active.imported_at = Set(Some(now));
            })
            .await
            .unwrap();
        assert!(matches!(
            service.regrab_download(imported).await,
            Err(DownloadsError::Conflict(_))
        ));
    }
}

#[tokio::test]
async fn path_mapping_apply_retries_affected_downloads_and_stamps_affected_count() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let now = UtcSeconds::new(ctx.clock.now());
        let mut rows = Vec::new();
        for path in [
            "/downloads/complete/Movie.mkv",
            "/downloads/complete/Show/ep.mkv",
            "/elsewhere/file.mkv",
        ] {
            let row = service
                .create_download(mydia_downloads::history::NewDownload {
                    title: path.to_owned(),
                    ..Default::default()
                })
                .await
                .unwrap();
            service
                .update_download(row.clone(), |active| {
                    active.import_failure_reason = Set(Some("path_mapping_mismatch".to_owned()));
                    active.import_reported_path = Set(Some(path.to_owned()));
                    active.import_failed_at = Set(Some(now));
                })
                .await
                .unwrap();
            rows.push(row);
        }
        // The first row carries the stored suggestion; the affected count is
        // computed for its remote prefix (both downloads under it).
        service
            .update_download(rows[0].clone(), |active| {
                active.path_mapping_remote_prefix = Set(Some("/downloads/complete".to_owned()));
                active.path_mapping_local_prefix = Set(Some("/data".to_owned()));
                active.path_mapping_searched_at = Set(Some(now));
            })
            .await
            .unwrap();
        let views = service
            .list_downloads_with_status(&mydia_downloads::history::ListDownloads::default())
            .await
            .unwrap();
        let view = views.iter().find(|view| view.id == rows[0].id.0).unwrap();
        assert_eq!(view.path_mapping_affected_count, Some(2), "{backend:?}");

        let retried = service
            .retry_path_mapping_mismatches("/downloads/complete")
            .await
            .unwrap();
        assert_eq!(retried, 2, "{backend:?}");
        for row in &rows[..2] {
            let updated = service.get_download(row.id.0).await.unwrap().unwrap();
            assert!(updated.import_failed_at.is_none(), "{backend:?}");
            assert!(updated.import_failure_reason.is_none(), "{backend:?}");
            assert!(updated.path_mapping_remote_prefix.is_none(), "{backend:?}");
        }
        let untouched = service.get_download(rows[2].id.0).await.unwrap().unwrap();
        assert!(untouched.import_failed_at.is_some(), "{backend:?}");
        let jobs = job_rows(&ctx.db).await;
        let imports = jobs
            .iter()
            .filter(|(worker, _, _, _)| worker == "Mydia.Jobs.MediaImport")
            .count();
        assert_eq!(imports, 2, "{backend:?}");

        // A mapping whose local side is `/` rewrites through the service too.
        service
            .create_path_mapping(PathMappingInput {
                remote_prefix: Some("/downloads/complete".to_owned()),
                local_prefix: Some("/".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(
            rewritten(service, "/downloads/complete/Movie.mkv").await,
            "/Movie.mkv",
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn remote_fetch_client_settings_validate_like_elixir() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let base = |name: &str, connection_settings: serde_json::Value| ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some("qbittorrent".to_owned()),
            host: Some("qbit.lan".to_owned()),
            port: Some(8080),
            connection_settings: Some(connection_settings),
            ..ClientConfigInput::default()
        };
        let cases = [
            (
                json!({"remote_fetch": {"enabled": "maybe"}}),
                "remote_fetch.enabled must be a boolean",
            ),
            (
                json!({"remote_fetch": "nope"}),
                "remote_fetch.enabled must be a boolean",
            ),
            (
                json!({"remote_fetch": {"enabled": "true", "username": "u", "auth_method": "password", "password": "p"}}),
                "remote_fetch.host can't be blank",
            ),
            (
                json!({"remote_fetch": {"enabled": true, "host": "box", "username": "u", "auth_method": "password"}}),
                "remote_fetch.password can't be blank",
            ),
            (
                json!({"remote_fetch": {"enabled": true, "host": "box", "username": "u", "auth_method": "ssh_key"}}),
                "remote_fetch.private_key can't be blank",
            ),
            (
                json!({"remote_fetch": {"enabled": true, "host": "box", "username": "u", "auth_method": "telnet"}}),
                "remote_fetch.auth_method must be one of: password, ssh_key (got \"telnet\")",
            ),
        ];
        for (index, (settings, expected)) in cases.into_iter().enumerate() {
            let error = service
                .create_client_config(base(&format!("bad-{index}"), settings))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), expected, "{backend:?}");
        }
        // Disabled and absent enabled are both fine, even for a client type
        // that does not support remote_fetch.
        for (index, settings) in [
            json!({"remote_fetch": {"enabled": false}}),
            json!({"remote_fetch": {"host": "box"}}),
            json!({"remote_fetch": {"enabled": "false"}}),
        ]
        .into_iter()
        .enumerate()
        {
            service
                .create_client_config(base(&format!("off-{index}"), settings))
                .await
                .unwrap();
        }
        service
            .create_client_config(base(
                "seedbox",
                json!({"remote_fetch": {
                    "enabled": "true",
                    "host": "seedbox.example",
                    "username": "u",
                    "auth_method": "ssh_key",
                    "private_key": "-----BEGIN KEY-----"
                }}),
            ))
            .await
            .unwrap();
        let error = service
            .create_client_config(ClientConfigInput {
                name: Some("hole".to_owned()),
                client_type: Some("blackhole".to_owned()),
                connection_settings: Some(json!({
                    "watch_folder": "/w",
                    "completed_folder": "/c",
                    "remote_fetch": {
                        "enabled": true,
                        "host": "box",
                        "username": "u",
                        "auth_method": "password",
                        "password": "p"
                    }
                })),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "remote_fetch is only supported for qbittorrent, transmission, rqbit, rtorrent clients",
            "{backend:?}"
        );
    }
}
