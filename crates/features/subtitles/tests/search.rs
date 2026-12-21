//! Provider search and download against local mock providers: every
//! integration (relay, `OpenSubtitles`, Gestdown, `SubDL`), the chain (timeouts,
//! circuit breaker, dedupe) and the player GraphQL end to end.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::unused_async,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use common::{Env, Options, endpoints_at, serve};
use mydia_db::harness::backends;
use mydia_db::types::DbUuid;
use mydia_subtitles::entities::subtitles;
use mydia_subtitles::providers::ProviderType;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

const SRT: &str =
    "1\n00:00:01,000 --> 00:00:02,000\nHello\n\n2\n00:00:03,000 --> 00:00:04,000\nWorld\n";

/// One request a mock saw.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    host: String,
    body: Value,
}

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

fn json_reply(status: u16, body: &Value) -> Reply {
    Reply {
        status,
        headers: vec![("content-type", "application/json".into())],
        body: body.to_string().into_bytes(),
    }
}

fn bytes_reply(body: &[u8]) -> Reply {
    Reply {
        status: 200,
        headers: vec![],
        body: body.to_vec(),
    }
}

type Responder = Arc<dyn Fn(&Seen) -> Reply + Send + Sync>;
type RawResponder = Arc<dyn Fn(&Seen) -> Option<Reply> + Send + Sync>;

/// A mock provider world answering through `respond`; its base URL and the
/// requests it saw.
async fn mock(
    respond: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let respond: Responder = Arc::new(respond);
    let seen_log = log.clone();
    let router = Router::new().fallback(move |req: Request<Body>| {
        let (respond, log) = (respond.clone(), seen_log.clone());
        async move {
            let (parts, body) = req.into_parts();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let query = parts
                .uri
                .query()
                .map(|q| {
                    url::form_urlencoded::parse(q.as_bytes())
                        .into_owned()
                        .collect()
                })
                .unwrap_or_default();
            let headers: HashMap<String, String> = parts
                .headers
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                .collect();
            let seen = Seen {
                method: parts.method.to_string(),
                path: parts.uri.path().to_owned(),
                query,
                host: headers.get("host").cloned().unwrap_or_default(),
                headers,
                body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            };
            log.lock().unwrap().push(seen.clone());
            let delay = seen.path.contains("/slow/");
            if delay {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            let reply = respond(&seen);
            let mut res = Response::builder().status(reply.status);
            for (k, v) in reply.headers {
                res = res.header(k, v);
            }
            res.body(Body::from(reply.body)).unwrap()
        }
    });
    (serve(router).await, log)
}

/// A bare HTTP/1.1 mock: one request per connection, closed after each
/// answer. `respond` returns `None` to drop the connection without answering.
async fn raw_mock(
    respond: impl Fn(&Seen) -> Option<Reply> + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let respond: RawResponder = Arc::new(respond);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log_in = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let respond = respond.clone();
            let log = log_in.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 1024];
                let head_end = loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.lines();
                let mut request_line = lines.next().unwrap_or("").split_whitespace();
                let method = request_line.next().unwrap_or("").to_owned();
                let target = request_line.next().unwrap_or("");
                let (path, query_raw) = target.split_once('?').unwrap_or((target, ""));
                let headers: HashMap<String, String> = lines
                    .take_while(|line| !line.is_empty())
                    .filter_map(|line| {
                        line.split_once(':')
                            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                    })
                    .collect();
                let length = headers
                    .get("content-length")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = buf
                    .get(head_end..head_end + length)
                    .map_or(&[][..], |bytes| bytes);
                let seen = Seen {
                    method,
                    path: path.to_owned(),
                    query: url::form_urlencoded::parse(query_raw.as_bytes())
                        .into_owned()
                        .collect(),
                    host: headers.get("host").cloned().unwrap_or_default(),
                    headers,
                    body: serde_json::from_slice(body).unwrap_or(Value::Null),
                };
                log.lock().unwrap().push(seen.clone());
                if let Some(reply) = respond(&seen) {
                    let mut out = format!(
                        "HTTP/1.1 {} X\r\nConnection: close\r\nContent-Length: {}\r\n",
                        reply.status,
                        reply.body.len()
                    )
                    .into_bytes();
                    for (k, v) in reply.headers {
                        out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
                    }
                    out.extend_from_slice(b"\r\n");
                    out.extend_from_slice(&reply.body);
                    let _ = socket.write_all(&out).await;
                }
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), log)
}

async fn env_at(backend: mydia_db::Backend, base: &str) -> Env {
    Env::with(
        backend,
        Options {
            endpoints: Some(endpoints_at(base)),
            ..Options::default()
        },
    )
    .await
}

fn relay_hit(id: i64, release: &str) -> Value {
    json!({
        "id": id, "language": "en", "format": "srt", "release": release,
        "rating": 8.5, "download_count": 1000, "hearing_impaired": false,
        "moviehash_match": false, "source": "opensubtitles"
    })
}

/// The relay: a search answering `hits`, download URLs on the mock itself.
fn relay(seen: &Seen, hits: &Value) -> Option<Reply> {
    match (seen.method.as_str(), seen.path.as_str()) {
        ("POST", "/relay/api/v1/subtitles/search") => {
            Some(json_reply(200, &json!({ "subtitles": hits })))
        }
        ("GET", p) if p.starts_with("/relay/api/v1/subtitles/download-url/") => {
            let id = p.rsplit('/').next().unwrap();
            Some(json_reply(
                200,
                &json!({"download_url": format!("http://{}/files/{id}.srt", seen.host)}),
            ))
        }
        ("GET", p) if p.starts_with("/files/") => Some(bytes_reply(SRT.as_bytes())),
        _ => None,
    }
}

fn not_found() -> Reply {
    json_reply(404, &json!({"error": "not found"}))
}

/// The subtitle rows of a media file.
async fn stored(env: &Env, file: Uuid) -> Vec<subtitles::Model> {
    subtitles::Entity::find()
        .filter(subtitles::Column::MediaFileId.eq(DbUuid(file)))
        .all(env.db.db().conn())
        .await
        .unwrap()
}

/// Turns the default relay off with a disabled row of its type.
async fn relay_off(env: &Env) {
    env.provider_row("Relay off", "relay", 0, &[]).await;
    env.sql(&[
        "UPDATE subtitle_provider_configs SET enabled = FALSE WHERE name = 'Relay off'".into(),
    ])
    .await;
}

#[tokio::test]
async fn relay_search_and_download_through_graphql() {
    let (base, log) = mock(|seen| {
        relay(
            seen,
            &json!([relay_hit(123, "Film.2019.1080p.BluRay.x264-GRP")]),
        )
        .unwrap_or_else(not_found)
    })
    .await;
    for backend in backends() {
        let env = env_at(backend, &base).await;
        let user = env.user(None).await;
        let movie = env.movie_ids(Some("tt0111161"), Some(278)).await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let other = env.file(movie, Some(b"video"), "{}").await;

        let search = format!(
            r#"{{ subtitleSearch(mediaFileId: "{file}", languages: ["en"]) {{
                results {{ token language releaseName format rating downloadCount hearingImpaired hashMatch score providerName }}
                providers {{ name quotaRemaining quotaTotal error }} }} }}"#
        );
        let body = env.gql(Some(&user), &search).await;
        let payload = &body["data"]["subtitleSearch"];
        assert_eq!(
            payload["providers"],
            json!([{"name": "Mydia Relay", "quotaRemaining": null, "quotaTotal": null, "error": null}]),
            "{body}"
        );
        let hit = &payload["results"][0];
        assert_eq!(hit["language"], "en");
        assert_eq!(hit["releaseName"], "Film.2019.1080p.BluRay.x264-GRP");
        assert_eq!(hit["format"], "srt");
        assert_eq!(hit["rating"], 8.5);
        assert_eq!(hit["downloadCount"], 1000);
        assert_eq!(hit["hashMatch"], false);
        // The upstream the relay reached names the result.
        assert_eq!(hit["providerName"], "opensubtitles");
        // Metadata match (50) + rating round(8.5 * 2) + popularity 30.
        assert_eq!(hit["score"], 50 + 17 + 30);
        let sent = log
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|s| s.path == "/relay/api/v1/subtitles/search")
            .cloned()
            .unwrap();
        assert_eq!(
            sent.body,
            json!({"languages": "en", "imdb_id": "tt0111161", "tmdb_id": 278, "media_type": "movie"})
        );
        let token = hit["token"].as_str().unwrap().to_owned();

        let download = |id: Uuid, token: &str| {
            format!(
                r#"mutation {{ downloadSubtitle(mediaFileId: "{id}", token: "{token}") {{
                    trackId language title format embedded forced hearingImpaired }} }}"#
            )
        };
        let wrong_file = env.gql(Some(&user), &download(other, &token)).await;
        assert_eq!(
            wrong_file["errors"][0]["message"],
            "This result is not valid for this file. Search again."
        );

        let done = env.gql(Some(&user), &download(file, &token)).await;
        let track = &done["data"]["downloadSubtitle"];
        assert_eq!(track["language"], "en", "{done}");
        assert_eq!(track["format"], "srt");
        assert_eq!(track["embedded"], false);
        let track_id = track["trackId"].as_str().unwrap().to_owned();
        let row_id = Uuid::parse_str(&track_id).unwrap();

        let path = env.dir.path().join(file.to_string()).join("film.en.srt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SRT);
        let rows = stored(&env, file).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provider, "relay");
        assert_eq!(rows[0].origin, "provider");
        assert_eq!(rows[0].id.0, row_id);
        assert_eq!(rows[0].file_path, mydia_core::paths::to_stored(&path));

        // The same candidate again returns the stored row.
        let again = env.gql(Some(&user), &download(file, &token)).await;
        assert_eq!(
            again["data"]["downloadSubtitle"]["trackId"],
            track_id.as_str()
        );

        env.clock.advance(chrono::TimeDelta::minutes(16));
        let expired = env.gql(Some(&user), &download(file, &token)).await;
        assert_eq!(
            expired["errors"][0]["message"],
            "These search results expired. Search again."
        );
    }
}

#[tokio::test]
async fn opensubtitles_logs_in_searches_by_hash_and_downloads() {
    let (base, log) = mock(|seen| match (seen.method.as_str(), seen.path.as_str()) {
        ("POST", "/os/api/v1/login") => json_reply(200, &json!({"token": "jwt-1"})),
        ("GET", "/os/api/v1/subtitles") => json_reply(
            200,
            &json!({"data": [{
                "id": "9", "attributes": {
                    "language": "en", "ratings": 6.0, "download_count": 10,
                    "hearing_impaired": true, "moviehash_match": true,
                    "files": [{"file_id": 777, "file_name": "Film.2019.720p.WEB-DL.srt"}]
                }
            }]}),
        ),
        ("POST", "/os/api/v1/download") => json_reply(
            200,
            &json!({"link": format!("http://{}/os-files/777.srt", seen.host)}),
        ),
        ("GET", "/os-files/777.srt") => bytes_reply(SRT.as_bytes()),
        _ => relay(seen, &json!([])).unwrap_or_else(not_found),
    })
    .await;
    for backend in backends() {
        let env = env_at(backend, &base).await;
        env.provider_row(
            "OS",
            "opensubtitles",
            50,
            &[
                ("api_key", "'key-1'"),
                ("username", "'u'"),
                ("password", "'p'"),
            ],
        )
        .await;
        let movie = env.movie_ids(Some("tt0111161"), None).await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        env.media_hash(file, "8e245d9679d31e12", 12_909_756).await;

        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert!(
            found.providers.iter().all(|p| p.error.is_none()),
            "{:?}",
            found.providers
        );
        assert_eq!(found.results.len(), 1);
        let hit = &found.results[0];
        assert_eq!(hit.tagged.provider_type, ProviderType::Opensubtitles);
        assert_eq!(hit.tagged.provider_name, "OS");
        assert!(hit.tagged.result.moviehash_match);
        assert!(hit.tagged.result.hearing_impaired);
        // Hash 100 + metadata 50 + rating 12 + popularity 10.
        assert_eq!(hit.score, 172);

        let seen = log.lock().unwrap().clone();
        let login = seen.iter().rfind(|s| s.path == "/os/api/v1/login").unwrap();
        assert_eq!(login.headers["api-key"], "key-1");
        assert_eq!(login.body, json!({"username": "u", "password": "p"}));
        let query = seen
            .iter()
            .rfind(|s| s.path == "/os/api/v1/subtitles")
            .unwrap();
        assert_eq!(query.headers["authorization"], "Bearer jwt-1");
        assert_eq!(query.query["moviehash"], "8e245d9679d31e12");
        assert_eq!(query.query["moviebytesize"], "12909756");
        assert_eq!(query.query["imdb_id"], "tt0111161");
        assert_eq!(query.query["languages"], "en");
        assert_eq!(query.query["type"], "movie");

        let row = env
            .search()
            .download(&hit.payload(file), file)
            .await
            .unwrap();
        assert_eq!(row.provider, "opensubtitles");
        assert!(row.hearing_impaired);
        let download = log
            .lock()
            .unwrap()
            .iter()
            .rfind(|s| s.path == "/os/api/v1/download")
            .cloned()
            .unwrap();
        assert_eq!(download.body, json!({"file_id": 777}));
        assert!(std::path::Path::new(&row.file_path).ends_with(format!("{file}/film.en.srt")));
    }
}

#[tokio::test]
async fn opensubtitles_failures_become_statuses_and_open_the_circuit() {
    let mode = Arc::new(Mutex::new(0u16));
    let m = mode.clone();
    let (base, _log) = mock(move |seen| {
        let mode = *m.lock().unwrap();
        match seen.path.as_str() {
            "/os/api/v1/login" if mode == 401 => json_reply(401, &json!({})),
            "/os/api/v1/login" => json_reply(200, &json!({"token": "t"})),
            "/os/api/v1/subtitles" => json_reply(mode, &json!({"data": []})),
            _ => not_found(),
        }
    })
    .await;
    for backend in backends() {
        let env = env_at(backend, &base).await;
        relay_off(&env).await;
        env.provider_row(
            "OS",
            "opensubtitles",
            50,
            &[("api_key", "'k'"), ("username", "'u'"), ("password", "'p'")],
        )
        .await;
        let movie = env.movie_ids(Some("tt1"), None).await;
        let file = env.file(movie, None, "{}").await;
        for (status, message) in [
            (401, "Search failed: :authentication_failed"),
            (406, "Daily quota exhausted"),
            (429, "Rate limited, try again shortly"),
        ] {
            *mode.lock().unwrap() = status;
            let found = env.search().search_candidates(file, "en").await.unwrap();
            assert!(found.results.is_empty());
            assert_eq!(found.providers.len(), 1);
            assert_eq!(found.providers[0].name, "OS");
            assert_eq!(found.providers[0].error.as_deref(), Some(message));
        }
        // Three failures in a row: the provider is skipped while open.
        assert!(!env.health().available(ProviderType::Opensubtitles));
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert!(found.providers.is_empty());
        env.health().expire_cooldown(ProviderType::Opensubtitles);
        *mode.lock().unwrap() = 200;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.providers[0].error, None);
        assert!(env.health().available(ProviderType::Opensubtitles));
    }
}

#[tokio::test]
async fn opensubtitles_retries_transient_get_responses() {
    let calls = Arc::new(Mutex::new(0u32));
    let counter = calls.clone();
    let (base, log) = mock(
        move |seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("POST", "/os/api/v1/login") => json_reply(200, &json!({"token": "jwt-1"})),
            ("GET", "/os/api/v1/subtitles") => {
                let n = {
                    let mut n = counter.lock().unwrap();
                    *n += 1;
                    *n
                };
                match n {
                    1 => json_reply(503, &json!({})),
                    2 => Reply {
                        status: 429,
                        headers: vec![("retry-after", "0".into())],
                        body: vec![],
                    },
                    _ => json_reply(
                        200,
                        &json!({"data": [{
                            "id": "9", "attributes": {
                                "language": "en", "format": "srt",
                                "files": [{"file_id": 777, "file_name": "Film.srt"}]
                            }
                        }]}),
                    ),
                }
            }
            _ => not_found(),
        },
    )
    .await;
    for backend in backends() {
        *calls.lock().unwrap() = 0;
        log.lock().unwrap().clear();
        let env = env_at(backend, &base).await;
        relay_off(&env).await;
        env.provider_row(
            "OS",
            "opensubtitles",
            50,
            &[("api_key", "'k'"), ("username", "'u'"), ("password", "'p'")],
        )
        .await;
        let movie = env.movie_ids(Some("tt1"), None).await;
        let file = env.file(movie, None, "{}").await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.results.len(), 1, "{:?}", found.providers);
        assert!(found.providers[0].error.is_none(), "{:?}", found.providers);
        assert_eq!(*calls.lock().unwrap(), 3);
        let login = log
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path == "/os/api/v1/login")
            .count();
        assert_eq!(login, 1);
    }
}

#[tokio::test]
async fn opensubtitles_posts_are_not_retried() {
    let login_calls = Arc::new(Mutex::new(0u32));
    let download_calls = Arc::new(Mutex::new(0u32));
    let fail_login = Arc::new(Mutex::new(true));
    let (logins, downloads, failing) = (
        login_calls.clone(),
        download_calls.clone(),
        fail_login.clone(),
    );
    let (base, _log) = mock(
        move |seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("POST", "/os/api/v1/login") => {
                *logins.lock().unwrap() += 1;
                if *failing.lock().unwrap() {
                    json_reply(503, &json!({}))
                } else {
                    json_reply(200, &json!({"token": "jwt-1"}))
                }
            }
            ("GET", "/os/api/v1/subtitles") => json_reply(
                200,
                &json!({"data": [{
                    "id": "9", "attributes": {
                        "language": "en", "format": "srt",
                        "files": [{"file_id": 777, "file_name": "Film.srt"}]
                    }
                }]}),
            ),
            ("POST", "/os/api/v1/download") => {
                *downloads.lock().unwrap() += 1;
                json_reply(503, &json!({}))
            }
            _ => not_found(),
        },
    )
    .await;
    for backend in backends() {
        *login_calls.lock().unwrap() = 0;
        *download_calls.lock().unwrap() = 0;
        *fail_login.lock().unwrap() = true;
        let env = env_at(backend, &base).await;
        relay_off(&env).await;
        env.provider_row(
            "OS",
            "opensubtitles",
            50,
            &[("api_key", "'k'"), ("username", "'u'"), ("password", "'p'")],
        )
        .await;
        let movie = env.movie_ids(Some("tt1"), None).await;
        let file = env.file(movie, None, "{}").await;

        let failed = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(
            failed.providers[0].error.as_deref(),
            Some("Search failed: {:login_failed, 503}")
        );
        assert_eq!(*login_calls.lock().unwrap(), 1);

        *fail_login.lock().unwrap() = false;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.results.len(), 1, "{:?}", found.providers);
        let downloaded = env
            .search()
            .download(&found.results[0].payload(file), file)
            .await;
        assert!(downloaded.is_err(), "{downloaded:?}");
        assert_eq!(*download_calls.lock().unwrap(), 1);
    }
}

#[tokio::test]
async fn gestdown_searches_an_episode_by_tvdb_and_downloads() {
    let (base, log) = mock(|seen| match seen.path.as_str() {
        "/gestdown/shows/external/tvdb/121361" => {
            json_reply(200, &json!({"shows": [{"id": "show-uuid"}]}))
        }
        "/gestdown/subtitles/get/show-uuid/1/2/English" => json_reply(
            200,
            &json!({"matchingSubtitles": [
                {"subtitleId": "s1", "version": "KILLERS", "downloadCount": 5,
                 "hearingImpaired": false, "completed": true},
                {"subtitleId": "s2", "version": "WIP", "completed": false}
            ]}),
        ),
        "/gestdown/subtitles/get/show-uuid/1/2/French" => not_found(),
        "/gestdown/subtitles/download/s1" => bytes_reply(SRT.as_bytes()),
        _ => relay(seen, &json!([])).unwrap_or_else(not_found),
    })
    .await;
    for backend in backends() {
        log.lock().unwrap().clear();
        let env = env_at(backend, &base).await;
        let file = env.episode_file(121_361, 1, 2).await;
        let found = env.search().search_candidates(file, "en,fr").await.unwrap();
        let gestdown: Vec<_> = found
            .results
            .iter()
            .filter(|r| r.tagged.provider_type == ProviderType::Gestdown)
            .collect();
        assert_eq!(gestdown.len(), 1, "{:?}", found.results);
        assert_eq!(
            gestdown[0].tagged.result.file_name.as_deref(),
            Some("KILLERS")
        );
        assert_eq!(gestdown[0].tagged.result.download_count, Some(5));
        assert!(found.providers.iter().all(|p| p.error.is_none()));
        // The relay takes no TVDB id: only Gestdown is consulted.
        let names: Vec<_> = found.providers.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Gestdown"]);
        assert!(
            !log.lock()
                .unwrap()
                .iter()
                .any(|s| s.path.starts_with("/relay"))
        );
        let languages: Vec<_> = log
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path.starts_with("/gestdown/subtitles/get/"))
            .map(|s| s.path.rsplit('/').next().unwrap().to_owned())
            .collect();
        assert_eq!(languages, ["English", "French"]);

        let row = env
            .search()
            .download(&gestdown[0].payload(file), file)
            .await
            .unwrap();
        assert_eq!(row.provider, "gestdown");
        assert!(
            row.file_path.ends_with("show.s01e02.en.srt"),
            "{}",
            row.file_path
        );
        assert_eq!(std::fs::read_to_string(&row.file_path).unwrap(), SRT);
    }
}

#[tokio::test]
async fn gestdown_retries_transient_get_responses() {
    let calls = Arc::new(Mutex::new(0u32));
    let counter = calls.clone();
    let (base, log) = mock(move |seen| match seen.path.as_str() {
        "/gestdown/shows/external/tvdb/121361" => {
            let n = {
                let mut n = counter.lock().unwrap();
                *n += 1;
                *n
            };
            match n {
                1 => json_reply(503, &json!({})),
                2 => Reply {
                    status: 429,
                    headers: vec![("retry-after", "0".into())],
                    body: vec![],
                },
                _ => json_reply(200, &json!({"shows": [{"id": "show-uuid"}]})),
            }
        }
        "/gestdown/subtitles/get/show-uuid/1/2/English" => json_reply(
            200,
            &json!({"matchingSubtitles": [
                {"subtitleId": "s1", "version": "KILLERS", "downloadCount": 5,
                 "hearingImpaired": false, "completed": true}
            ]}),
        ),
        _ => not_found(),
    })
    .await;
    for backend in backends() {
        *calls.lock().unwrap() = 0;
        log.lock().unwrap().clear();
        let env = env_at(backend, &base).await;
        let file = env.episode_file(121_361, 1, 2).await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.results.len(), 1, "{:?}", found.providers);
        assert_eq!(found.providers[0].name, "Gestdown");
        assert!(found.providers[0].error.is_none(), "{:?}", found.providers);
        assert_eq!(*calls.lock().unwrap(), 3);
        let shows = log
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path == "/gestdown/shows/external/tvdb/121361")
            .count();
        assert_eq!(shows, 3);
    }
}

#[tokio::test]
async fn gestdown_retries_a_dropped_connection() {
    let calls = Arc::new(Mutex::new(0u32));
    let counter = calls.clone();
    let (base, log) = raw_mock(move |seen| match seen.path.as_str() {
        "/gestdown/shows/external/tvdb/121361" => {
            let n = {
                let mut n = counter.lock().unwrap();
                *n += 1;
                *n
            };
            match n {
                1 => None,
                _ => Some(json_reply(200, &json!({"shows": [{"id": "show-uuid"}]}))),
            }
        }
        "/gestdown/subtitles/get/show-uuid/1/2/English" => Some(json_reply(
            200,
            &json!({"matchingSubtitles": [
                {"subtitleId": "s1", "version": "KILLERS", "downloadCount": 5,
                 "hearingImpaired": false, "completed": true}
            ]}),
        )),
        _ => Some(not_found()),
    })
    .await;
    for backend in backends() {
        *calls.lock().unwrap() = 0;
        log.lock().unwrap().clear();
        let env = env_at(backend, &base).await;
        let file = env.episode_file(121_361, 1, 2).await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.results.len(), 1, "{:?}", found.providers);
        assert!(found.providers[0].error.is_none(), "{:?}", found.providers);
        assert_eq!(*calls.lock().unwrap(), 2);
    }
}

#[tokio::test]
async fn gestdown_does_not_retry_a_bad_request() {
    let calls = Arc::new(Mutex::new(0u32));
    let counter = calls.clone();
    let (base, _log) = mock(move |_seen| {
        *counter.lock().unwrap() += 1;
        json_reply(400, &json!({}))
    })
    .await;
    for backend in backends() {
        *calls.lock().unwrap() = 0;
        let env = env_at(backend, &base).await;
        let file = env.episode_file(121_361, 1, 2).await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert!(found.results.is_empty());
        assert_eq!(
            found.providers[0].error.as_deref(),
            Some("Search failed: {:http_error, 400}")
        );
        assert_eq!(*calls.lock().unwrap(), 1);
    }
}

#[tokio::test]
async fn gestdown_gives_up_after_three_retries() {
    let calls = Arc::new(Mutex::new(0u32));
    let counter = calls.clone();
    let (base, _log) = mock(move |_seen| {
        *counter.lock().unwrap() += 1;
        json_reply(503, &json!({}))
    })
    .await;
    for backend in backends() {
        *calls.lock().unwrap() = 0;
        let env = env_at(backend, &base).await;
        let file = env.episode_file(121_361, 1, 2).await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert!(found.results.is_empty());
        assert_eq!(
            found.providers[0].error.as_deref(),
            Some("Search failed: {:http_error, 503}")
        );
        assert_eq!(*calls.lock().unwrap(), 4);
    }
}

#[tokio::test]
async fn provider_deadline_bounds_retry_waits() {
    let (base, _log) = mock(|_seen| Reply {
        status: 429,
        headers: vec![("retry-after", "5".into())],
        body: vec![],
    })
    .await;
    let mut endpoints = endpoints_at(&base);
    endpoints.backoff_scale = 1.0;
    for backend in backends() {
        let env = Env::with(
            backend,
            Options {
                endpoints: Some(endpoints.clone()),
                ..Options::default()
            },
        )
        .await;
        env.provider_row(
            "Short",
            "gestdown",
            10,
            &[("connection_settings", r#"'{"timeout": 200}'"#)],
        )
        .await;
        let file = env.episode_file(121_361, 1, 2).await;
        let started = std::time::Instant::now();
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            found.providers[0].error.as_deref(),
            Some("The provider did not respond in time")
        );
    }
}

fn zip_with(name: &str, body: &[u8]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body).unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

#[tokio::test]
async fn subdl_searches_by_tmdb_and_unzips_the_download() {
    let archive = zip_with("Fight.Club.1999.srt", SRT.as_bytes());
    let (base, log) = mock(move |seen| match seen.path.as_str() {
        "/subdl/api/v1/subtitles" if seen.query.get("api_key").map(String::as_str) == Some("bad") => {
            json_reply(401, &json!({}))
        }
        "/subdl/api/v1/subtitles" => json_reply(
            200,
            &json!({"status": true, "subtitles": [
                {"url": "/subtitle/abc.zip", "language": "EN", "release_name": "Fight.Club.1999.1080p", "hi": false}
            ]}),
        ),
        "/subdl-dl/subtitle/abc.zip" => bytes_reply(&archive),
        _ => not_found(),
    })
    .await;
    for backend in backends() {
        let env = env_at(backend, &base).await;
        relay_off(&env).await;
        let row = env
            .provider_row("SubDL", "subdl", 10, &[("api_key", "'k1'")])
            .await;
        let movie = env.movie_ids(None, Some(550)).await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.results.len(), 1, "{:?}", found.providers);
        let hit = &found.results[0];
        assert_eq!(hit.tagged.result.language, "en");
        let query = log
            .lock()
            .unwrap()
            .iter()
            .rfind(|s| s.path == "/subdl/api/v1/subtitles")
            .map(|s| s.query.clone())
            .unwrap();
        assert_eq!(query["api_key"], "k1");
        assert_eq!(query["languages"], "EN");
        assert_eq!(query["tmdb_id"], "550");
        assert_eq!(query["type"], "movie");
        assert_eq!(query["subs_per_page"], "30");

        let stored = env
            .search()
            .download(&hit.payload(file), file)
            .await
            .unwrap();
        assert_eq!(stored.provider, "subdl");
        assert_eq!(std::fs::read_to_string(&stored.file_path).unwrap(), SRT);

        env.sql(&[format!(
            "UPDATE subtitle_provider_configs SET api_key = 'bad' WHERE id = '{row}'"
        )])
        .await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(
            found.providers[0].error.as_deref(),
            Some("Credentials rejected")
        );
    }
}

#[tokio::test]
async fn relay_retries_server_errors_and_rate_limits() {
    let calls = Arc::new(Mutex::new(0u32));
    let c = calls.clone();
    let (base, _log) = mock(move |seen| {
        if seen.path != "/relay/api/v1/subtitles/search" {
            return not_found();
        }
        let n = {
            let mut n = c.lock().unwrap();
            *n += 1;
            *n
        };
        match n {
            1 => json_reply(503, &json!({})),
            2 => Reply {
                status: 429,
                headers: vec![("retry-after", "0".into())],
                body: vec![],
            },
            3 => json_reply(200, &json!({"subtitles": [relay_hit(5, "Film")]})),
            _ => json_reply(500, &json!({})),
        }
    })
    .await;
    for backend in backends() {
        *calls.lock().unwrap() = 0;
        let env = env_at(backend, &base).await;
        let movie = env.movie_ids(Some("tt1"), None).await;
        let file = env.file(movie, None, "{}").await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.results.len(), 1, "{:?}", found.providers);
        assert_eq!(*calls.lock().unwrap(), 3);

        // Server errors past the retries are the provider's error.
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert!(found.results.is_empty());
        assert_eq!(
            found.providers[0].error.as_deref(),
            Some("Search failed: {:http_error, 500}")
        );
        assert_eq!(*calls.lock().unwrap(), 7);
    }
}

#[tokio::test]
async fn chain_dedupes_by_priority_and_times_out_slow_providers() {
    let (base, _log) =
        mock(|seen| relay(seen, &json!([relay_hit(1, "Same")])).unwrap_or_else(not_found)).await;
    for backend in backends() {
        let env = env_at(backend, &base).await;
        env.provider_row("Low", "relay", 5, &[]).await;
        env.provider_row("High", "relay", 10, &[]).await;
        let movie = env.movie_ids(Some("tt1"), None).await;
        let file = env.file(movie, None, "{}").await;
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert_eq!(found.results.len(), 1);
        assert_eq!(found.results[0].tagged.provider_priority, 10);
        let names: Vec<_> = found.providers.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["High", "Low"]);
    }

    // A provider past its configured timeout is cut off.
    let mut endpoints = endpoints_at(&base);
    endpoints.relay = Some(format!("{base}/slow/relay"));
    for backend in backends() {
        let env = Env::with(
            backend,
            Options {
                endpoints: Some(endpoints.clone()),
                ..Options::default()
            },
        )
        .await;
        env.provider_row(
            "Slow",
            "relay",
            10,
            &[("connection_settings", r#"'{"timeout": 200}'"#)],
        )
        .await;
        let movie = env.movie_ids(Some("tt1"), None).await;
        let file = env.file(movie, None, "{}").await;
        let started = std::time::Instant::now();
        let found = env.search().search_candidates(file, "en").await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            found.providers[0].error.as_deref(),
            Some("The provider did not respond in time")
        );
    }
}

#[tokio::test]
async fn search_of_a_missing_file_fails() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let missing = env
            .search()
            .search_candidates(Uuid::new_v4(), "en")
            .await
            .unwrap_err();
        assert_eq!(missing.to_string(), "Media file not found");
    }
}
