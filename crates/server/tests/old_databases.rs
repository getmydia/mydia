//! The whole server on the oldest databases Elixir mydia left behind: it shows
//! what they hold and can write to every area of them. A database from 0.1
//! keeps the tables, and the inline constraints, that release created.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::http::{StatusCode, Uri};
use base64::Engine as _;
use chrono::Utc;
use mydia_accounts::Accounts;
use mydia_core::paths::to_stored;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::UtcSeconds;
use mydia_downloads::Downloads;
use mydia_downloads::client_removal::RemovalResult;
use mydia_net::{Client, Method, RawRequest};
use mydia_server::BoundServer;
use sea_orm::Set;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;

use crate::boot::{elixir_release, execute, start_with};

/// The seeded admin, `harbormaster`.
const ADMIN: &str = "5eed0000-0000-4000-8000-000000000001";
/// The seeded user `lamplighter`.
const USER: &str = "5eed0000-0000-4000-8000-000000000002";
const PASSWORD: &str = "a-new-password";
/// Where nothing listens.
const NOWHERE: &str = "http://127.0.0.1:9";

/// A proxy that refuses everything and notes what was asked of it. Requests to
/// this machine do not go through it.
async fn refusing_proxy() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = vec![0; 1024];
            let read = stream.read(&mut head).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&head[..read]);
            let line = head.lines().next().unwrap_or_default().to_owned();
            log.lock().unwrap().push(line);
        }
    });
    (url, asked)
}

/// A metadata relay that knows one movie and one show.
async fn fake_relay() -> String {
    let router = Router::new().fallback(|uri: Uri| async move {
        match uri.path() {
            "/tmdb/movies/930001" => (
                StatusCode::OK,
                Json(json!({
                    "id": 930_001,
                    "title": "The Copper Almanac",
                    "release_date": "2021-03-04",
                    "overview": "An invented film.",
                    "credits": {"cast": [], "crew": []},
                    "genres": []
                })),
            ),
            "/tvdb/series/930002/extended" => (
                StatusCode::OK,
                Json(json!({
                    "status": "success",
                    "data": {
                        "id": 930_002,
                        "name": "Lanternfish Bay",
                        "firstAired": "2011-04-17",
                        "seasons": [],
                        "remoteIds": []
                    }
                })),
            ),
            _ => (StatusCode::NOT_FOUND, Json(json!({}))),
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// A signed-in admin of a booted server.
struct Admin {
    client: Client,
    base: String,
    cookie: String,
    release: &'static str,
}

impl Admin {
    /// Signs in as the seeded admin, whose stored password is no real hash.
    async fn sign_in(server: &BoundServer, release: &'static str) -> Admin {
        let accounts = server.services.get::<Accounts>().unwrap();
        accounts
            .set_password(ADMIN.parse().unwrap(), PASSWORD)
            .await
            .unwrap();
        let mut admin = Admin {
            client: Client::direct(),
            base: format!("http://{}", server.addr),
            cookie: String::new(),
            release,
        };
        admin.cookie = admin.session("harbormaster", PASSWORD).await;
        admin
    }

    /// The session cookie of a user who signs in.
    async fn session(&self, username: &str, password: &str) -> String {
        let mut request = self.request(Method::Post, "/api/v1/accounts/session");
        request.json = Some(json!({"username": username, "password": password}));
        let reply = self.client.raw(request).await.unwrap();
        assert_eq!(reply.status, 200, "{}: {username}", self.release);
        let (_, cookie) = reply
            .headers
            .iter()
            .find(|(name, value)| name == "set-cookie" && value.starts_with("mydia_session="))
            .unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    fn request(&self, method: Method, path: &str) -> RawRequest {
        let url = format!("{}{path}", self.base);
        let mut request = RawRequest::method(method, url, Duration::from_secs(30));
        request.headers = vec![
            ("cookie".to_owned(), self.cookie.clone()),
            ("x-mydia-csrf".to_owned(), "1".to_owned()),
        ];
        request
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let mut request = self.request(method, path);
        request.json = body;
        let reply = self.client.raw(request).await.unwrap();
        let text = String::from_utf8_lossy(&reply.body);
        assert!(
            (200..300).contains(&reply.status),
            "{} {method:?} {path}: {} {text}",
            self.release,
            reply.status
        );
        serde_json::from_slice(&reply.body).unwrap_or(Value::Null)
    }

    async fn get(&self, path: &str) -> Value {
        self.call(Method::Get, path, None).await
    }

    /// Creates a record and changes it, then finds both in the list.
    async fn create_and_update(&self, path: &str, create: Value, update: Value) {
        let created = self.call(Method::Post, path, Some(create.clone())).await;
        let created = created.get("data").unwrap_or(&created);
        let id = created["id"].as_str().unwrap().to_owned();
        self.call(Method::Patch, &format!("{path}/{id}"), Some(update.clone()))
            .await;
        let list = self.get(path).await;
        let row = rows(&list).iter().find(|row| row["id"] == json!(id));
        let row = row.unwrap_or_else(|| panic!("{path}: {list}"));
        let mut wanted = create;
        let changes = update.as_object().unwrap().clone();
        wanted.as_object_mut().unwrap().extend(changes);
        for (field, value) in wanted.as_object().unwrap() {
            assert_eq!(&row[field], value, "{} {path} {field}", self.release);
        }
    }
}

/// The rows of a list, which some endpoints wrap.
fn rows(list: &Value) -> &[Value] {
    ["data", "rows", "users", "profiles"]
        .iter()
        .find_map(|key| list[key].as_array())
        .or_else(|| list.as_array())
        .unwrap_or_else(|| panic!("no list: {list}"))
}

fn values<'a>(list: &'a Value, field: &str) -> Vec<&'a str> {
    rows(list)
        .iter()
        .filter_map(|row| row[field].as_str())
        .collect()
}

/// What the release stored is there.
async fn shows_the_seeded_rows(admin: &Admin) {
    let movies = admin.get("/api/v1/library/items?type=movie").await;
    let movies = values(&movies, "title");
    assert!(movies.contains(&"Quillfeather Harbor"), "{movies:?}");
    assert!(movies.contains(&"The Ninth Tidewright"), "{movies:?}");
    let shows = admin.get("/api/v1/library/items?type=tv_show").await;
    let shows = values(&shows, "title");
    assert!(shows.contains(&"Marrowgate Junction"), "{shows:?}");
    let users = admin.get("/api/v1/accounts/users").await;
    let users = values(&users, "username");
    assert!(users.contains(&"lamplighter"), "{users:?}");
    let host = admin.get("/api/v1/settings/general/server.url_host").await;
    assert_eq!(host["value"], "mydia.example.test");
    let paths = admin.get("/api/v1/settings/library-paths").await;
    let paths = values(&paths, "path");
    assert!(paths.contains(&"/seed/movies"), "{paths:?}");
    let profiles = admin.get("/api/v1/quality/profiles").await;
    let profiles = values(&profiles, "name");
    assert!(profiles.contains(&"Harbor Discs"), "{profiles:?}");
    let clients = admin.get("/api/v1/downloads/clients").await;
    assert!(values(&clients, "name").contains(&"Seedbox"), "{clients}");
}

/// A user of every role, by creation and by change.
async fn writes_users(admin: &Admin) {
    for role in ["admin", "user", "readonly", "guest"] {
        let created = json!({
            "username": format!("new-{role}"),
            "email": format!("new-{role}@example.test"),
            "role": role,
            "password_mode": "manual",
            "password": PASSWORD,
            "password_confirmation": PASSWORD,
        });
        admin
            .call(Method::Post, "/api/v1/accounts/users", Some(created))
            .await;
        admin.session(&format!("new-{role}"), PASSWORD).await;
        let path = format!("/api/v1/accounts/users/{USER}/role");
        let changed = admin
            .call(Method::Patch, &path, Some(json!({"role": role})))
            .await;
        assert_eq!(changed["role"], role, "{}", admin.release);
    }
    let path = format!("/api/v1/accounts/users/{USER}/restrictions");
    admin
        .call(Method::Put, &path, Some(json!({"max_content_age": 12})))
        .await;
}

/// One setting of each category, the first of them stored already.
async fn writes_settings(admin: &Admin) {
    for (key, value) in [
        ("server.url_host", "harbor.example.test"),
        ("auth.oidc_link_by_email", "true"),
        ("downloads.min_seeders", "3"),
        ("feedback.enabled", "false"),
        ("flaresolverr.timeout", "45000"),
        ("media.trash_retention_days", "21"),
        ("metadata.language", "de-DE"),
        ("plugins.pool_size", "2"),
        ("streaming.max_transcode_height", "720"),
        ("ui.default_locale", "sr"),
    ] {
        let path = format!("/api/v1/settings/general/{key}");
        for _ in 0..2 {
            admin
                .call(Method::Put, &path, Some(json!({"value": value})))
                .await;
        }
        let stored = admin.get(&path).await;
        assert_eq!(stored["source"], "database", "{}: {stored}", admin.release);
    }
}

async fn writes_configuration(admin: &Admin) {
    let folder = tempfile::tempdir().unwrap();
    admin
        .create_and_update(
            "/api/v1/settings/library-paths",
            json!({"path": to_stored(folder.path()), "type": "movies", "monitored": false}),
            json!({"scan_interval": 7200}),
        )
        .await;
    admin
        .create_and_update(
            "/api/v1/quality/profiles",
            json!({
                "name": "New Harbor",
                "upgrades_allowed": false,
                "quality_standards": {"preferred_resolutions": ["1080p"]},
            }),
            json!({"name": "Newer Harbor", "upgrades_allowed": true}),
        )
        .await;
    // Off, so that nothing is asked of them.
    admin
        .create_and_update(
            "/api/v1/downloads/clients",
            json!({
                "name": "New Client",
                "type": "transmission",
                "enabled": false,
                "host": "client.example.test",
                "port": 9091,
            }),
            json!({"priority": 7}),
        )
        .await;
    admin
        .create_and_update(
            "/api/v1/indexers",
            json!({
                "name": "New Indexer",
                "type": "newznab",
                "enabled": false,
                "base_url": NOWHERE,
            }),
            json!({"priority": 7}),
        )
        .await;
}

async fn writes_library_items(admin: &Admin) {
    let movie = json!({"tmdb_id": 930_001, "search_now": false});
    let show = json!({"tvdb_id": 930_002, "search_now": false});
    for (path, kind, body, title) in [
        ("movie", "movie", movie, "The Copper Almanac"),
        ("tv-show", "tv_show", show, "Lanternfish Bay"),
    ] {
        let path = format!("/api/v1/library/add/{path}");
        let added = admin.call(Method::Post, &path, Some(body)).await;
        assert_eq!(added["created"], true, "{}: {added}", admin.release);
        let id = added["media_item"]["id"].as_str().unwrap();
        admin
            .call(
                Method::Patch,
                &format!("/api/v1/library/items/{id}"),
                Some(json!({"monitored": false})),
            )
            .await;
        let list = admin
            .get(&format!("/api/v1/library/items?type={kind}"))
            .await;
        assert!(values(&list, "title").contains(&title), "{list}");
        let item = admin.get(&format!("/api/v1/library/items/{id}")).await;
        assert_eq!(item["monitored"], false, "{}: {item}", admin.release);
    }
}

/// The same subtitle for two seeded movies, whose library moves to a real
/// folder.
async fn stores_a_subtitle_for_two_files(admin: &Admin, db: &TestDb) {
    let folder = tempfile::tempdir().unwrap();
    let library = "5eed0000-0000-4000-8000-000000000011";
    let path = to_stored(folder.path());
    let moved = format!("UPDATE library_paths SET path = '{path}' WHERE id = '{library}'");
    execute(db, &moved).await;
    let content = "1\n00:00:01,000 --> 00:00:02,000\nThe tide is late.\n";
    let content = base64::engine::general_purpose::STANDARD.encode(content);
    for (file, name) in [
        (
            "5eed0000-0000-4000-8000-000000000041",
            "Quillfeather Harbor (2021)",
        ),
        (
            "5eed0000-0000-4000-8000-000000000042",
            "The Ninth Tidewright (2023)",
        ),
    ] {
        let movie = folder.path().join(name);
        std::fs::create_dir(&movie).unwrap();
        std::fs::write(movie.join(format!("{name} 1080p.mkv")), "").unwrap();
        let upload = json!({"media_file_id": file, "language": "en", "content_base64": content});
        admin
            .call(Method::Post, "/api/v1/subtitles/upload", Some(upload))
            .await;
        assert!(movie.join(format!("{name} 1080p.en.srt")).exists());
    }
}

/// Boots the server on a release's database, shows its rows and writes to it.
async fn serves(release: &'static str, backend: Backend) {
    let db: TestDb = elixir_release(release, backend).await;
    // The list of indexers asks the ones that are off too.
    let nowhere = format!("UPDATE indexer_configs SET base_url = '{NOWHERE}'");
    execute(&db, &nowhere).await;
    let data = tempfile::tempdir().unwrap();
    let (proxy, asked) = refusing_proxy().await;
    let env = [
        ("MYDIA_DATA_DIR", data.path().to_str().unwrap()),
        ("METADATA_RELAY_URL", &fake_relay().await),
        ("MYDIA_PROXY_URL", &proxy),
    ];
    let (server, stop) = start_with(&db, &env).await;
    let admin = Admin::sign_in(&server, release).await;
    shows_the_seeded_rows(&admin).await;
    writes_users(&admin).await;
    writes_settings(&admin).await;
    writes_configuration(&admin).await;
    writes_library_items(&admin).await;
    stores_a_subtitle_for_two_files(&admin, &db).await;
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
    let asked = asked.lock().unwrap();
    assert!(
        !asked.iter().any(|line| line.contains("example.test")),
        "a configured server was called: {asked:?}"
    );
}

#[tokio::test]
async fn serves_an_upgraded_0_1_0_database() {
    serves("0.1.0", Backend::Sqlite).await;
}

/// Its table of subtitles took each subtitle once.
#[tokio::test]
async fn serves_an_upgraded_0_5_3_database() {
    serves("0.5.3", Backend::Sqlite).await;
}

/// The first release with a PostgreSQL image.
#[tokio::test]
async fn serves_an_upgraded_0_6_0_database() {
    if backends().contains(&Backend::Postgres) {
        serves("0.6.0", Backend::Postgres).await;
    }
}

/// The media page lists what Elixir stored about a file's subtitles, also on a
/// server whose player is off (`ENABLE_PLAYER=false`).
#[tokio::test]
async fn lists_the_subtitles_elixir_stored_with_the_player_off() {
    const FILE: &str = "5eed0000-0000-4000-8000-000000000041";
    const SIDECAR: &str = "5eed0000-0000-4000-8000-0000000000d1";
    for backend in backends() {
        let db: TestDb = elixir_release("0.20.0", backend).await;
        // As `FileMetadata.to_map/1` and `Subtitle.changeset/2` write them.
        execute(
            &db,
            &format!(
                r#"UPDATE media_files SET analyzed_at = '2026-10-01 12:00:00', metadata =
                   '{{"container":"mkv","width":1920,"height":1080,"streams":[
                      {{"index":0,"type":"video","codec":"h264","is_default":true}},
                      {{"index":2,"type":"subtitle","codec":"subrip","language":"eng",
                        "is_default":false,"is_forced":false}}]}}'
                   WHERE id = '{FILE}'"#
            ),
        )
        .await;
        execute(
            &db,
            &format!(
                "INSERT INTO subtitles (id, media_file_id, language, provider, subtitle_hash, \
                 file_path, format, rating, download_count, inserted_at, updated_at) VALUES \
                 ('{SIDECAR}', '{FILE}', 'fr', 'relay', 'abc', '/seed/movies/a.fr.srt', 'srt', \
                 9, 12, '2026-10-01 12:00:00', '2026-10-01 12:00:00')"
            ),
        )
        .await;
        let data = tempfile::tempdir().unwrap();
        let env = [("MYDIA_DATA_DIR", data.path().to_str().unwrap())];
        let (server, stop) = start_with(&db, &env).await;
        let admin = Admin::sign_in(&server, "0.20.0").await;
        for player in [true, false] {
            mydia_streaming::player_switch::set_for_test(player);
            let tracks = admin
                .get(&format!("/api/v1/subtitles/files/{FILE}/tracks"))
                .await;
            assert_eq!(values(&tracks, "language"), ["eng", "fr"], "{tracks}");
            assert_eq!(values(&tracks, "origin"), ["embedded", "provider"]);
        }
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

/// A Transmission without limits that seeds the seeded download's torrent, and
/// how often it was told to remove it.
async fn fake_transmission() -> (u16, Arc<AtomicUsize>) {
    let removed = Arc::new(AtomicUsize::new(0));
    let count = removed.clone();
    let rpc = move |Json(body): Json<Value>| async move {
        let arguments = match body["method"].as_str().unwrap() {
            "torrent-get" => json!({"torrents": [{
                "id": 1, "hashString": "5151515151515151515151515151515151515151",
                "name": "Quillfeather Harbor", "status": 6, "percentDone": 1.0,
                "uploadRatio": 0.1, "downloadDir": "/downloads", "addedDate": 1, "doneDate": 2,
                "secondsSeeding": 600, "isPrivate": false, "seedRatioMode": 0, "seedIdleMode": 0
            }]}),
            "session-get" => {
                json!({"seedRatioLimited": false, "idle-seeding-limit-enabled": false})
            }
            "torrent-remove" => {
                count.fetch_add(1, Ordering::SeqCst);
                json!({})
            }
            _ => json!({}),
        };
        Json(json!({"result": "success", "arguments": arguments}))
    };
    let router = Router::new().fallback(rpc);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (port, removed)
}

/// Remove After Import keeps a torrent Elixir imported and kept, and removes
/// one that is imported after the upgrade.
#[tokio::test]
async fn keeps_the_torrents_elixir_imported() {
    const DOWNLOAD: &str = "5eed0000-0000-4000-8000-000000000051";
    for backend in backends() {
        let db: TestDb = elixir_release("0.20.0", backend).await;
        let imported = format!(
            "UPDATE downloads SET imported_at = '2026-10-01 12:00:00', \
             download_client = 'Old Transmission' WHERE id = '{DOWNLOAD}'"
        );
        execute(&db, &imported).await;
        let data = tempfile::tempdir().unwrap();
        let env = [("MYDIA_DATA_DIR", data.path().to_str().unwrap())];
        let (server, stop) = start_with(&db, &env).await;
        let (port, removed) = fake_transmission().await;
        let admin = Admin::sign_in(&server, "0.20.0").await;
        let client = json!({
            "name": "Old Transmission",
            "type": "transmission",
            "host": "127.0.0.1",
            "port": port,
            "remove_completed": true,
        });
        admin
            .call(Method::Post, "/api/v1/downloads/clients", Some(client))
            .await;
        let downloads = server.services.get::<Downloads>().unwrap();
        let pending = async || {
            let rows = downloads.pending_client_removals().await.unwrap();
            rows.into_iter()
                .find(|row| row.id.0.to_string() == DOWNLOAD)
        };
        let configs = downloads.list_client_configs().await.unwrap();
        let row = pending().await.unwrap();
        let result = downloads.finish_pending_client_removal(&row, &configs);
        assert_eq!(result.await.unwrap(), RemovalResult::StillSeeding);
        assert_eq!(removed.load(Ordering::SeqCst), 0, "{backend:?}");

        let imported_now = downloads
            .update_download(row, |row| {
                let later = Utc::now() + chrono::Duration::minutes(1);
                row.imported_at = Set(Some(UtcSeconds::new(later)));
            })
            .await
            .unwrap();
        let result = downloads.finish_pending_client_removal(&imported_now, &configs);
        assert_eq!(result.await.unwrap(), RemovalResult::Removed);
        assert!(removed.load(Ordering::SeqCst) > 0, "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}
