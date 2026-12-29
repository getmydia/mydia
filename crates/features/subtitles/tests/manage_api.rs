//! The subtitle management REST API under `/api/v1/subtitles`: search and
//! download candidates, upload, delete, offsets, resync, rescan and season
//! fetch, with Elixir's auth roles and error shapes.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::unused_async,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use base64::Engine as _;
use common::{Env, Options, endpoints_at, serve};
use mydia_core::auth::Role;
use mydia_db::harness::backends;
use mydia_subtitles::Subtitles;
use mydia_subtitles::entities::subtitles;
use serde_json::{Value, json};
use uuid::Uuid;

const SRT: &str =
    "1\n00:00:01,000 --> 00:00:02,000\nHello\n\n2\n00:00:03,000 --> 00:00:04,000\nWorld\n";

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    host: String,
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

type Responder = Arc<dyn Fn(&Seen) -> Reply + Send + Sync>;

async fn mock(
    respond: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let respond: Responder = Arc::new(respond);
    let seen_log = log.clone();
    let router = Router::new().fallback(move |req: Request<Body>| {
        let (respond, log) = (respond.clone(), seen_log.clone());
        async move {
            let (parts, _body) = req.into_parts();
            let host = parts
                .headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            let seen = Seen {
                method: parts.method.to_string(),
                path: parts.uri.path().to_owned(),
                host,
            };
            log.lock().unwrap().push(seen.clone());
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

fn relay_hit(id: i64, release: &str) -> Value {
    json!({
        "id": id, "language": "en", "format": "srt", "release": release,
        "rating": 8.5, "download_count": 1000, "hearing_impaired": false,
        "moviehash_match": false, "source": "opensubtitles"
    })
}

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
        ("GET", p) if p.starts_with("/files/") => Some(Reply {
            status: 200,
            headers: vec![],
            body: SRT.as_bytes().to_vec(),
        }),
        _ => None,
    }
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

async fn stored(env: &Env, file: Uuid) -> Vec<subtitles::Model> {
    use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
    subtitles::Entity::find()
        .filter(subtitles::Column::MediaFileId.eq(mydia_db::types::DbUuid(file)))
        .all(env.db.db().conn())
        .await
        .unwrap()
}

fn api_error_message(body: &Value) -> &str {
    body["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("not an ApiError body: {body}"))
}

#[tokio::test]
async fn search_and_download_candidates_over_rest() {
    let base_mock = mock(|seen| {
        relay(
            seen,
            &json!([relay_hit(123, "Film.2019.1080p.BluRay.x264-GRP")]),
        )
        .unwrap_or_else(|| json_reply(404, &json!({"error": "not found"})))
    })
    .await;
    for backend in backends() {
        let env = env_at(backend, &base_mock.0).await;
        let user = env.user(None).await;
        let readonly = env.user_with_role(Role::Readonly, None).await;
        let restricted = env.user_with_role(Role::User, Some(&["anime"])).await;
        let movie = env.movie_ids(Some("tt0111161"), Some(278)).await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let other = env.file(movie, Some(b"video"), "{}").await;

        // Signed-in users may search; anonymous and hidden files do not.
        let res = env
            .send(
                "POST",
                "/api/v1/subtitles/search",
                Some(&user),
                Some(json!({"media_file_id": file, "languages": ["en"]})),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        let body = res.json();
        let hit = &body["results"][0];
        assert_eq!(hit["language"], "en");
        assert_eq!(hit["release_name"], "Film.2019.1080p.BluRay.x264-GRP");
        assert_eq!(hit["format"], "srt");
        assert_eq!(hit["rating"], 8.5);
        assert_eq!(hit["download_count"], 1000);
        assert_eq!(hit["hearing_impaired"], false);
        assert_eq!(hit["hash_match"], false);
        assert_eq!(hit["score"], 50 + 17 + 30);
        assert_eq!(hit["provider_name"], "opensubtitles");
        assert!(hit["token"].as_str().is_some_and(|t| !t.is_empty()));
        assert_eq!(
            body["providers"],
            json!([{"name": "Mydia Relay", "quota_remaining": null, "quota_total": null, "error": null}])
        );
        let token = hit["token"].as_str().unwrap().to_owned();

        let anon = env
            .send(
                "POST",
                "/api/v1/subtitles/search",
                None,
                Some(json!({"media_file_id": file, "languages": ["en"]})),
            )
            .await;
        assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
        let hidden = env
            .send(
                "POST",
                "/api/v1/subtitles/search",
                Some(&restricted),
                Some(json!({"media_file_id": file, "languages": ["en"]})),
            )
            .await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
        assert_eq!(api_error_message(&hidden.json()), "Media file not found");
        let missing = env
            .send(
                "POST",
                "/api/v1/subtitles/search",
                Some(&user),
                Some(json!({"media_file_id": Uuid::new_v4(), "languages": ["en"]})),
            )
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
        assert_eq!(api_error_message(&missing.json()), "Media file not found");

        // Downloading a candidate needs an editor and a token for that file.
        let forbidden = download_req(&env, Some(&readonly), file, &token).await;
        assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
        let mismatch = download_req(&env, Some(&user), other, &token).await;
        assert_eq!(mismatch.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            api_error_message(&mismatch.json()),
            "This result is not valid for this file. Search again."
        );
        let bogus = download_req(&env, Some(&user), file, "not-a-token").await;
        assert_eq!(bogus.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            api_error_message(&bogus.json()),
            "This result is not valid. Search again."
        );
        let ok = download_req(&env, Some(&user), file, &token).await;
        assert_eq!(ok.status, StatusCode::CREATED, "{backend:?}");
        let track = ok.json();
        assert_eq!(track["language"], "en");
        assert_eq!(track["format"], "srt");
        assert_eq!(track["origin"], "provider");
        assert_eq!(track["embedded"], false);
        assert_eq!(track["deliverable"], true);
        assert_eq!(track["title"], "English");
        let rows = stored(&env, file).await;
        assert_eq!(rows.len(), 1, "{backend:?}");
        let path = &rows[0].file_path;
        assert!(path.ends_with("/film.en.srt"), "{path}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), SRT);
        // The download queued the track's timing re-sync.
        let resync = rust_jobs(&env, "Mydia.Jobs.SubtitleResync").await;
        assert_eq!(resync.len(), 1, "{resync:?}");
    }
}

async fn rust_jobs(env: &Env, worker: &str) -> Vec<Value> {
    use sea_orm::{ConnectionTrait as _, DbBackend, Statement};
    let sql = match env.db.db().backend() {
        mydia_db::Backend::Sqlite => "SELECT args FROM oban_jobs WHERE worker = ?1 ORDER BY id",
        mydia_db::Backend::Postgres => {
            "SELECT args::text FROM oban_jobs WHERE worker = $1 ORDER BY id"
        }
    };
    let backend = match env.db.db().backend() {
        mydia_db::Backend::Sqlite => DbBackend::Sqlite,
        mydia_db::Backend::Postgres => DbBackend::Postgres,
    };
    let rows = env
        .db
        .db()
        .conn()
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            sql,
            [worker.into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            let text: String = row.try_get_by_index(0).unwrap();
            serde_json::from_str(&text).unwrap_or(Value::Null)
        })
        .collect()
}

#[tokio::test]
async fn upload_and_delete_subtitle_over_rest() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let editor = env.user(None).await;
        let readonly = env.user_with_role(Role::Readonly, None).await;
        let restricted = env.user_with_role(Role::User, Some(&["anime"])).await;
        let movie = env.movie_ids(Some("tt0111161"), Some(278)).await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let folder = env.dir.path().join(file.to_string());
        let content = base64::engine::general_purpose::STANDARD.encode(SRT.as_bytes());

        let res = env
            .send(
                "POST",
                "/api/v1/subtitles/upload",
                Some(&editor),
                Some(json!({
                    "media_file_id": file, "language": "en",
                    "content_base64": content, "forced": true, "hearing_impaired": true,
                })),
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{backend:?}");
        let track = res.json();
        assert_eq!(track["language"], "en");
        assert_eq!(track["format"], "srt");
        assert_eq!(track["origin"], "upload");
        assert_eq!(track["forced"], true);
        assert_eq!(track["hearing_impaired"], true);
        assert_eq!(track["title"], "English (Forced)");
        let track_id = track["track_id"].as_str().unwrap().to_owned();
        let beside = folder.join("film.en.srt");
        assert_eq!(std::fs::read_to_string(&beside).unwrap(), SRT);
        let rows = stored(&env, file).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].provider.as_str(), rows[0].origin.as_str()),
            ("upload", "upload")
        );

        // Invalid language, unrecognized bytes, existing path and duplicate
        // content are refused without writing a file.
        let bad_lang = env
            .send(
                "POST",
                "/api/v1/subtitles/upload",
                Some(&editor),
                Some(json!({
                    "media_file_id": file, "language": "../en",
                    "content_base64": content,
                })),
            )
            .await;
        assert_eq!(bad_lang.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            api_error_message(&bad_lang.json()),
            "That is not a valid language code"
        );
        let bad_bytes = base64::engine::general_purpose::STANDARD.encode(b"not subtitles");
        let unrecognized = env
            .send(
                "POST",
                "/api/v1/subtitles/upload",
                Some(&editor),
                Some(json!({
                    "media_file_id": file, "language": "es",
                    "content_base64": bad_bytes,
                })),
            )
            .await;
        assert_eq!(unrecognized.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            api_error_message(&unrecognized.json()),
            "That file is not a subtitle Mydia can read"
        );
        let exists = env
            .send(
                "POST",
                "/api/v1/subtitles/upload",
                Some(&editor),
                Some(json!({
                    "media_file_id": file, "language": "en",
                    "content_base64": content,
                })),
            )
            .await;
        assert_eq!(exists.status, StatusCode::CONFLICT);
        assert_eq!(
            api_error_message(&exists.json()),
            "There is already a subtitle for that language. Delete it first."
        );
        // Same bytes under another language collide on (media_file_id,
        // subtitle_hash); the written file is removed again.
        let duplicate = env
            .send(
                "POST",
                "/api/v1/subtitles/upload",
                Some(&editor),
                Some(json!({
                    "media_file_id": file, "language": "es",
                    "content_base64": content,
                })),
            )
            .await;
        assert_eq!(duplicate.status, StatusCode::CONFLICT);
        assert_eq!(
            api_error_message(&duplicate.json()),
            "Mydia already has a subtitle with identical content for this file"
        );
        assert!(!folder.join("film.es.srt").exists());
        assert_eq!(stored(&env, file).await.len(), 1);
        let forbidden = env
            .send(
                "POST",
                "/api/v1/subtitles/upload",
                Some(&readonly),
                Some(json!({
                    "media_file_id": file, "language": "fr",
                    "content_base64": content,
                })),
            )
            .await;
        assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
        let hidden = env
            .send(
                "POST",
                "/api/v1/subtitles/upload",
                Some(&restricted),
                Some(json!({
                    "media_file_id": file, "language": "fr",
                    "content_base64": content,
                })),
            )
            .await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);

        // Delete removes the row, its file and its stored offset.
        Subtitles::from_state(&env.state)
            .set_offset(file, &track_id, 500)
            .await
            .unwrap();
        assert_eq!(env.offsets_of(file).await.len(), 1);
        let uri = format!("/api/v1/subtitles/{track_id}");
        let denied = env.send("DELETE", &uri, Some(&readonly), None).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        let hidden_delete = env.send("DELETE", &uri, Some(&restricted), None).await;
        assert_eq!(hidden_delete.status, StatusCode::NOT_FOUND);
        let deleted = env.send("DELETE", &uri, Some(&editor), None).await;
        assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{backend:?}");
        assert!(!beside.exists());
        assert!(stored(&env, file).await.is_empty());
        assert!(env.offsets_of(file).await.is_empty());
        let again = env.send("DELETE", &uri, Some(&editor), None).await;
        assert_eq!(again.status, StatusCode::NOT_FOUND);
        assert_eq!(api_error_message(&again.json()), "Subtitle not found");
        let bad_id = env
            .send(
                "DELETE",
                "/api/v1/subtitles/not-a-uuid",
                Some(&editor),
                None,
            )
            .await;
        assert_eq!(bad_id.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn offsets_resync_and_season_fetch_over_rest() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let editor = env.user(None).await;
        let readonly = env.user_with_role(Role::Readonly, None).await;
        let restricted = env.user_with_role(Role::User, Some(&["anime"])).await;
        let movie = env.movie_ids(Some("tt0111161"), Some(278)).await;
        let file = env.file(movie, Some(b"video"), "{}").await;

        // Offsets: set, replace, range-check, auth and visibility.
        let res = offset_req(
            &env,
            Some(&editor),
            json!({"media_file_id": file, "track_ref": "3", "offset_ms": 500}),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        assert_eq!(res.json(), json!({"track_ref": "3", "offset_ms": 500}));
        assert_eq!(env.offsets_of(file).await, vec![("3".to_owned(), 500)]);
        let res = offset_req(
            &env,
            Some(&editor),
            json!({"media_file_id": file, "track_ref": "3", "offset_ms": -250}),
        )
        .await;
        assert_eq!(res.json(), json!({"track_ref": "3", "offset_ms": -250}));
        assert_eq!(env.offsets_of(file).await, vec![("3".to_owned(), -250)]);
        let range = offset_req(
            &env,
            Some(&editor),
            json!({"media_file_id": file, "track_ref": "3", "offset_ms": 600_001}),
        )
        .await;
        assert_eq!(range.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(api_error_message(&range.json()).contains("600000"));
        let denied = offset_req(
            &env,
            Some(&readonly),
            json!({"media_file_id": file, "track_ref": "3", "offset_ms": 1}),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        let hidden = offset_req(
            &env,
            Some(&restricted),
            json!({"media_file_id": file, "track_ref": "3", "offset_ms": 1}),
        )
        .await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
        let malformed = offset_req(
            &env,
            Some(&editor),
            json!({"media_file_id": "nope", "track_ref": "3", "offset_ms": 1}),
        )
        .await;
        assert_eq!(malformed.status, StatusCode::NOT_FOUND);

        // Resync: queued once, deduped, editor only.
        let queued = resync_req(&env, Some(&editor), file, "3").await;
        assert_eq!(queued.status, StatusCode::ACCEPTED, "{backend:?}");
        let first = queued.json();
        assert_eq!(first["conflict"], false);
        let job = env
            .jobs
            .get(first["job_id"].as_i64().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.worker, "Mydia.Jobs.SubtitleResync");
        assert_eq!(
            job.args,
            json!({"media_file_id": file.to_string(), "track_ref": "3"})
        );
        let dup = resync_req(&env, Some(&editor), file, "3").await;
        assert_eq!(dup.status, StatusCode::ACCEPTED);
        assert_eq!(dup.json()["conflict"], true);
        assert_eq!(dup.json()["job_id"], first["job_id"]);
        let denied = resync_req(&env, Some(&readonly), file, "3").await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);

        // Season fetch enqueues SubtitleSearch with Elixir's args.
        let show = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
             VALUES ('{show}', 'tv_show', 'Show', 'tv', '{}', '{}')",
            common::TS,
            common::TS
        )])
        .await;
        let queued = season_req(&env, Some(&editor), show, 2).await;
        assert_eq!(queued.status, StatusCode::ACCEPTED, "{backend:?}");
        let first = queued.json();
        assert_eq!(first["conflict"], false);
        let job = env
            .jobs
            .get(first["job_id"].as_i64().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.worker, "Mydia.Jobs.SubtitleSearch");
        assert_eq!(job.queue, "search");
        assert_eq!(
            job.args,
            json!({"mode": "season", "media_item_id": show.to_string(), "season_number": 2})
        );
        let dup = season_req(&env, Some(&editor), show, 2).await;
        assert_eq!(dup.json()["conflict"], true);
        assert_eq!(dup.json()["job_id"], first["job_id"]);
        let denied = season_req(&env, Some(&readonly), show, 2).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        let anon = season_req(&env, None, show, 2).await;
        assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
        let missing = env
            .send(
                "POST",
                "/api/v1/subtitles/seasons/2/fetch",
                Some(&editor),
                Some(json!({"media_item_id": Uuid::new_v4()})),
            )
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
        assert_eq!(api_error_message(&missing.json()), "Media item not found");
        let hidden_show = season_req(&env, Some(&restricted), show, 2).await;
        assert_eq!(hidden_show.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn rescan_adopts_and_reaps_sidecars_over_rest() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let editor = env.user(None).await;
        let readonly = env.user_with_role(Role::Readonly, None).await;
        let restricted = env.user_with_role(Role::User, Some(&["anime"])).await;
        let movie = env.movie_ids(Some("tt0111161"), Some(278)).await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let folder = env.dir.path().join(file.to_string());
        let sidecar = folder.join("film.en.srt");
        std::fs::write(&sidecar, SRT).unwrap();

        let res = rescan_req(&env, Some(&editor), file).await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        assert_eq!(
            res.json(),
            json!({"adopted": 1, "reaped": 0, "skipped": 0, "errors": []})
        );
        let tracks = Subtitles::from_state(&env.state)
            .try_tracks(&env.playable(&editor, file).await)
            .await
            .unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(
            (tracks[0].language.as_str(), tracks[0].origin.as_str()),
            ("en", "sidecar")
        );
        let rows = stored(&env, file).await;
        assert_eq!(rows.len(), 1);
        let adopted = rows[0].id.0.to_string();
        Subtitles::from_state(&env.state)
            .set_offset(file, &adopted, 250)
            .await
            .unwrap();

        // Removing the file reaps the row and its stored offset.
        std::fs::remove_file(&sidecar).unwrap();
        let res = rescan_req(&env, Some(&editor), file).await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        assert_eq!(
            res.json(),
            json!({"adopted": 0, "reaped": 1, "skipped": 0, "errors": []})
        );
        assert!(stored(&env, file).await.is_empty());
        assert!(env.offsets_of(file).await.is_empty());

        let denied = rescan_req(&env, Some(&readonly), file).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        let hidden = rescan_req(&env, Some(&restricted), file).await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
        let missing = env
            .send(
                "POST",
                "/api/v1/subtitles/rescan",
                Some(&editor),
                Some(json!({"media_file_id": Uuid::new_v4()})),
            )
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }
}

async fn download_req(
    env: &Env,
    who: Option<&mydia_core::auth::Principal>,
    file: Uuid,
    token: &str,
) -> common::Reply {
    env.send(
        "POST",
        "/api/v1/subtitles/download",
        who,
        Some(json!({"media_file_id": file, "token": token})),
    )
    .await
}

async fn offset_req(
    env: &Env,
    who: Option<&mydia_core::auth::Principal>,
    body: Value,
) -> common::Reply {
    env.send("PUT", "/api/v1/subtitles/offset", who, Some(body))
        .await
}

async fn resync_req(
    env: &Env,
    who: Option<&mydia_core::auth::Principal>,
    file: Uuid,
    track_ref: &str,
) -> common::Reply {
    env.send(
        "POST",
        "/api/v1/subtitles/resync",
        who,
        Some(json!({"media_file_id": file, "track_ref": track_ref})),
    )
    .await
}

async fn season_req(
    env: &Env,
    who: Option<&mydia_core::auth::Principal>,
    media_item_id: Uuid,
    season: i32,
) -> common::Reply {
    env.send(
        "POST",
        &format!("/api/v1/subtitles/seasons/{season}/fetch"),
        who,
        Some(json!({"media_item_id": media_item_id})),
    )
    .await
}

async fn rescan_req(
    env: &Env,
    who: Option<&mydia_core::auth::Principal>,
    file: Uuid,
) -> common::Reply {
    env.send(
        "POST",
        "/api/v1/subtitles/rescan",
        who,
        Some(json!({"media_file_id": file})),
    )
    .await
}

/// The media page's track list: embedded and sidecar tracks, for an extra too
/// (the player's route serves versions only), and nothing for a hidden file.
#[tokio::test]
async fn tracks_are_listed_for_versions_and_extras() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let streams = json!({"streams": [
            {"index": 0, "type": "video", "codec": "h264"},
            {"index": 2, "type": "subtitle", "codec": "subrip", "language": "eng"},
        ]});
        let file = env.file(movie, None, &streams.to_string()).await;
        let sidecar = env.sidecar(file, "srt", SRT).await;
        let path = format!("/api/v1/subtitles/files/{file}/tracks");
        let refs = json!([2, sidecar.to_string()]);

        let version = env.get(&path, Some(&ann)).await;
        env.sql(&[format!(
            "UPDATE media_files SET extra_kind = 'other' WHERE id = '{file}'"
        )])
        .await;
        let extra = env.get(&path, Some(&ann)).await;
        for reply in [version, extra] {
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
            let data = reply.json()["data"].clone();
            let ids: Vec<&Value> = data
                .as_array()
                .unwrap()
                .iter()
                .map(|t| &t["track_id"])
                .collect();
            assert_eq!(json!(ids), refs);
        }

        assert_eq!(env.get(&path, None).await.status, StatusCode::UNAUTHORIZED);
        let kid = env.user(Some(&["cartoon_movie"])).await;
        assert_eq!(
            env.get(&path, Some(&kid)).await.status,
            StatusCode::NOT_FOUND
        );
    }
}
