//! Relay replay support: signed and raw requests, captures, the fake
//! upstream and `relay-state`.

#![allow(clippy::unwrap_used, reason = "test code")]
#![cfg_attr(
    not(unix),
    allow(
        unused_imports,
        dead_code,
        reason = "the fake upstream tests run on Unix only"
    )
)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use mydia_parity::keys::{self, hex};
use mydia_parity::relay_state::{StateConfig, compare, fetch_counts};
use mydia_parity::relay_upstream::{FakeUpstream, Options};
use mydia_parity::replay::{Outcome, Replay, RequestFile, run};
use sea_orm::{ConnectionTrait, Database};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";

/// Serves `router` on a free local port and returns its base URL.
async fn serve(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

/// Answers every request with what it received.
async fn echo(method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> impl IntoResponse {
    let header = |n: &str| {
        headers
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map_or(Value::Null, |v| Value::String(v.to_owned()))
    };
    axum::Json(json!({
        "method": method.as_str(),
        "path": uri.path(),
        "authorization": header("authorization"),
        "content_type": header("content-type"),
        "body_hex": hex(&body),
    }))
}

async fn echo_server() -> String {
    serve(Router::new().fallback(echo)).await
}

fn replay_config(left: String, right: String, root: &Path) -> Replay {
    Replay {
        left,
        right,
        api_key: None,
        vars: BTreeMap::new(),
        documents_root: root.to_owned(),
        basic_auth: Some("admin:secret".to_owned()),
        keys_dir: root.join("keys"),
    }
}

async fn replay(cfg: &Replay, toml: &str) -> Vec<Outcome> {
    let file = RequestFile::parse(toml).unwrap();
    run(cfg, &file).await.unwrap().outcomes
}

#[tokio::test]
async fn signed_request_verifies() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("keys")).unwrap();
    std::fs::write(dir.path().join("keys/alice.key"), format!("{SEED}\n")).unwrap();
    let alice = keys::parse_key(SEED).unwrap();
    let cfg = replay_config(echo_server().await, echo_server().await, dir.path());
    let outcomes = replay(
        &cfg,
        r#"
auth = false

[[request]]
name = "create vault"
method = "POST"
path = "/backup/v1/vaults?x=1"
content_type = "application/vnd.mydia.backup"
body = { signer = "{key_alice}", slot = "00ff" }
sign = "alice"
ignore = ["$.authorization"]
"#,
    )
    .await;
    assert!(outcomes[0].matched(), "{outcomes:#?}");
    for side in [&outcomes[0].left, &outcomes[0].right] {
        let body = side.body["body_hex"].as_str().unwrap();
        let body: Vec<u8> = (0..body.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&body[i..i + 2], 16).unwrap())
            .collect();
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sent["signer"], keys::public_b64url(&alice));
        assert_eq!(side.body["content_type"], "application/vnd.mydia.backup");
        let header = side.body["authorization"].as_str().unwrap();
        let signer = mydia_relay::backup::auth::verify(
            Some(header),
            "POST",
            "/backup/v1/vaults",
            &body,
            keys::now_ms(),
        )
        .unwrap();
        assert_eq!(&signer, alice.verifying_key().as_bytes());
        // The signature covers the exact bytes and path.
        assert!(
            mydia_relay::backup::auth::verify(
                Some(header),
                "POST",
                "/backup/v1/vaults",
                b"other",
                keys::now_ms()
            )
            .is_err()
        );
    }
}

#[tokio::test]
async fn raw_body_sent_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    // Gzip bytes: not UTF-8, not JSON.
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(b"{\"t\":1}\n\xff\xfe").unwrap();
    let raw = gz.finish().unwrap();
    std::fs::write(dir.path().join("upload.ndjson.gz"), &raw).unwrap();
    let cfg = replay_config(echo_server().await, echo_server().await, dir.path());
    let outcomes = replay(
        &cfg,
        r#"
auth = false

[[request]]
name = "raw"
method = "POST"
path = "/player-logs"
raw_body_file = "upload.ndjson.gz"
content_type = "application/x-ndjson"

[[request]]
name = "text body"
method = "POST"
path = "/backup/v1/lookup"
content_type = "text/plain"
body = "not json {"

[[request]]
name = "dashboard"
method = "POST"
path = "/feedback/1/read"
basic_auth = true
content_type = "application/x-www-form-urlencoded"
body = "a=1&b=2"
"#,
    )
    .await;
    assert!(outcomes.iter().all(Outcome::matched), "{outcomes:#?}");
    let raw_side = &outcomes[0].left.body;
    assert_eq!(raw_side["body_hex"], hex(&raw));
    assert_eq!(raw_side["content_type"], "application/x-ndjson");
    assert_eq!(raw_side["authorization"], Value::Null);
    assert_eq!(outcomes[1].left.body["body_hex"], hex(b"not json {"));
    assert_eq!(outcomes[1].left.body["content_type"], "text/plain");
    assert_eq!(
        outcomes[2].right.body["authorization"],
        "Basic YWRtaW46c2VjcmV0"
    );
    assert_eq!(outcomes[2].right.body["body_hex"], hex(b"a=1&b=2"));
}

#[tokio::test]
async fn captures_fill_each_side_separately() {
    let side = |id: &'static str| {
        Router::new()
            .route(
                "/feedback",
                axum::routing::post(move || async move {
                    (
                        [("location", format!("/f/{id}"))],
                        axum::Json(json!({"id": id})),
                    )
                }),
            )
            .fallback(echo)
    };
    let dir = tempfile::tempdir().unwrap();
    let cfg = replay_config(serve(side("L")).await, serve(side("R")).await, dir.path());
    let outcomes = replay(
        &cfg,
        r#"
auth = false

[[request]]
name = "create"
method = "POST"
path = "/feedback"
body = {}
ignore = ["$.id"]
capture = { id = "$.id", loc = "header:location" }

[[request]]
name = "use"
method = "POST"
path = "/feedback/{id}/read{loc}"
ignore = ["$.path"]
"#,
    )
    .await;
    assert!(outcomes.iter().all(Outcome::matched), "{outcomes:#?}");
    assert_eq!(outcomes[1].left.body["path"], "/feedback/L/read/f/L");
    assert_eq!(outcomes[1].right.body["path"], "/feedback/R/read/f/R");
}

async fn two_listeners() -> (TcpListener, TcpListener) {
    (
        TcpListener::bind("127.0.0.1:0").await.unwrap(),
        TcpListener::bind("127.0.0.1:0").await.unwrap(),
    )
}

#[expect(
    deprecated,
    reason = "ring's provider lacks post-quantum key exchange; no TLS is ever negotiated here"
)]
fn client() -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::new()
}

// Recordings are named after the request query (`?`), which Windows forbids;
// the relay replay runs on Linux only.
#[cfg(unix)]
#[tokio::test]
async fn fake_upstream_counts_per_side() {
    let dir = tempfile::tempdir().unwrap();
    let stem = dir.path().join("tmdb/GET/movie/550@language=en");
    std::fs::create_dir_all(stem.parent().unwrap()).unwrap();
    std::fs::write(
        dir.path().join("tmdb/GET/movie/550@language=en.status"),
        "200\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("tmdb/GET/movie/550@language=en.headers"),
        "content-type: application/json; charset=utf-8\nx-upstream: tmdb\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("tmdb/GET/movie/550@language=en.body"),
        r#"{"id":550}"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("github/GET")).unwrap();
    std::fs::write(dir.path().join("github/GET/_.status"), "503").unwrap();

    let (l, r) = two_listeners().await;
    let fake = FakeUpstream::start(Options::new(dir.path()), l, r).unwrap();
    let http = client();
    let get = |url: String| {
        let http = http.clone();
        async move { http.get(url).send().await.unwrap() }
    };
    for _ in 0..2 {
        let resp = get(format!(
            "{}/tmdb/movie/550?api_key=secret&language=en",
            fake.left_url()
        ))
        .await;
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()["x-upstream"], "tmdb");
        assert_eq!(
            resp.headers()["content-type"],
            "application/json; charset=utf-8"
        );
        assert_eq!(resp.text().await.unwrap(), r#"{"id":550}"#);
    }
    // Another key and order: the same recording and count key.
    let resp = get(format!(
        "{}/tmdb/movie/550?language=en&api_key=other",
        fake.right_url()
    ))
    .await;
    assert_eq!(resp.status(), 200);
    let resp = get(format!("{}/github", fake.right_url())).await;
    assert_eq!(resp.status(), 503);
    let resp = get(format!("{}/tmdb/movie/1", fake.right_url())).await;
    assert_eq!(resp.status(), 404);
    assert_eq!(resp.headers()["x-fake-upstream"], "miss");

    let counts = fetch_counts(&fake.left_url()).await.unwrap();
    assert_eq!(counts, fake.counts());
    assert_eq!(
        counts.left,
        BTreeMap::from([("GET /tmdb/movie/550?language=en".to_owned(), 2)])
    );
    assert_eq!(
        counts.right,
        BTreeMap::from([
            ("GET /github".to_owned(), 1),
            ("GET /tmdb/movie/1".to_owned(), 1),
            ("GET /tmdb/movie/550?language=en".to_owned(), 1),
        ])
    );
    assert_eq!(
        counts.missed.into_iter().collect::<Vec<_>>(),
        ["GET /tmdb/movie/1"]
    );

    // The counts differ by route, which relay-state reports.
    let (left, right) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    for d in [&left, &right] {
        sqlite(&d.path().join("relay.db"), &["CREATE TABLE t (a TEXT)"]).await;
    }
    let cfg = StateConfig::parse("").unwrap();
    let report = compare(left.path(), right.path(), &cfg, Some(&fake.counts()))
        .await
        .unwrap();
    let differ = report.differences();
    assert_eq!(differ.len(), 1, "{report:#?}");
    assert_eq!(differ[0].name, "upstream requests");
    let diff = differ[0].diff.as_deref().unwrap();
    assert!(
        diff.contains("-   2  GET /tmdb/movie/550?language=en"),
        "{diff}"
    );
    assert!(diff.contains("+   1  GET /tmdb/movie/1"), "{diff}");
    assert_eq!(report.warnings.len(), 1, "{report:#?}");
}

// Recordings are named after the request query (`?`), which Windows forbids;
// the relay replay runs on Linux only.
#[cfg(unix)]
#[tokio::test]
async fn fake_upstream_records_misses() {
    let hits = Arc::new(AtomicUsize::new(0));
    let real = {
        let hits = Arc::clone(&hits);
        serve(Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let hits = Arc::clone(&hits);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::CREATED,
                    [("x-real", "yes"), ("date", "Wed, 16 Dec 2026 00:00:00 GMT")],
                    format!(
                        "{}?{} auth={}",
                        uri.path(),
                        uri.query().unwrap_or_default(),
                        headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                    ),
                )
            }
        }))
        .await
    };
    let dir = tempfile::tempdir().unwrap();
    let mut opts = Options::new(dir.path());
    opts.record.insert("tvdb".to_owned(), format!("{real}/v4"));
    let (l, r) = two_listeners().await;
    let fake = FakeUpstream::start(opts, l, r).unwrap();
    let http = client();
    for url in [fake.left_url(), fake.right_url()] {
        let resp = http
            .get(format!("{url}/tvdb/series/1?apikey=k&b=2&a=x+y"))
            .header("authorization", "Bearer t")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 201);
        assert_eq!(resp.headers()["x-real"], "yes");
        assert_eq!(
            resp.text().await.unwrap(),
            "/v4/series/1?apikey=k&b=2&a=x+y auth=Bearer t"
        );
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1, "the second side replays");
    let stem = "tvdb/GET/series/1@a=x+y&b=2";
    assert_eq!(
        std::fs::read_to_string(dir.path().join(format!("{stem}.status"))).unwrap(),
        "201\n"
    );
    let headers = std::fs::read_to_string(dir.path().join(format!("{stem}.headers"))).unwrap();
    assert!(headers.contains("x-real: yes\n"), "{headers}");
    assert!(!headers.contains("date:"), "{headers}");
    assert!(fake.counts().missed.is_empty());
}

/// Creates the SQLite file at `path` and runs `sql`.
async fn sqlite(path: &Path, sql: &[&str]) {
    let db = Database::connect(format!("sqlite:{}?mode=rwc", path.display()))
        .await
        .unwrap();
    for s in sql {
        db.execute_unprepared(s).await.unwrap();
    }
    db.close().await.unwrap();
}

const TABLE: &str = "CREATE TABLE feedback_submissions (id TEXT PRIMARY KEY, message TEXT, meta TEXT, inserted_at TEXT)";

#[tokio::test]
async fn relay_state_reports_row_difference() {
    let (left, right) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    sqlite(
        &left.path().join("relay.db"),
        &[
            TABLE,
            r#"INSERT INTO feedback_submissions VALUES ('a1', 'hello', '{"b":1,"a":2,"at":"x"}', '2026-12-16T00:00:00Z')"#,
            "INSERT INTO feedback_submissions VALUES ('a2', 'same', NULL, '2026-12-16T00:00:01Z')",
        ],
    )
    .await;
    sqlite(
        &right.path().join("relay.db"),
        &[
            TABLE,
            // Other ids and times, keys in another order: not differences.
            r#"INSERT INTO feedback_submissions VALUES ('b1', 'hello', '{"a":2,"b":1,"at":"y"}', '2026-12-16T00:00:09Z')"#,
            "INSERT INTO feedback_submissions VALUES ('b2', 'changed', NULL, '2026-12-16T00:00:08Z')",
        ],
    )
    .await;
    let cfg = StateConfig::parse(
        r#"
[table.feedback_submissions]
ignore = { id = "random UUID", inserted_at = "server clock" }
json_ignore = { meta = { "$.at" = "server clock" } }
"#,
    )
    .unwrap();
    let report = compare(left.path(), right.path(), &cfg, None)
        .await
        .unwrap();
    let differ = report.differences();
    assert_eq!(differ.len(), 1, "{report:#?}");
    assert_eq!(differ[0].name, "table feedback_submissions");
    let diff = differ[0].diff.as_deref().unwrap();
    assert!(
        diff.contains(r#"-{"message":"same","meta":null}"#),
        "{diff}"
    );
    assert!(
        diff.contains(r#"+{"message":"changed","meta":null}"#),
        "{diff}"
    );
    // The row with other ids, times and key order is context, not a change.
    assert!(
        diff.contains(r#" {"message":"hello","meta":{"a":2,"b":1}}"#),
        "{diff}"
    );

    // A reason is required, and an ignored column must exist.
    assert!(StateConfig::parse("[table.t]\nignore = { id = \"\" }\n").is_err());
    let stale =
        StateConfig::parse("[table.feedback_submissions]\nignore = { nope = \"x\" }\n").unwrap();
    assert!(
        compare(left.path(), right.path(), &stale, None)
            .await
            .is_err()
    );
}

fn gzip(data: &[u8], level: u32) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(level));
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

#[tokio::test]
async fn relay_state_normalises_random_file_names() {
    let (left, right) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let chunk = "CREATE TABLE player_log_chunks (id INTEGER PRIMARY KEY, path TEXT, bytes INTEGER)";
    for (dir, rand, level, json, bytes) in [
        (&left, "0a1b2c3d", 6, r#"{"t":1,"msg":"a"}"#, 40),
        (&right, "ffee0011", 1, r#"{"msg":"a","t":1}"#, 41),
    ] {
        let rel = format!("stream/dev-1/2026-12-16/100-{rand}.ndjson.gz");
        let file = dir.path().join("player_logs").join(&rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, gzip(format!("{json}\n").as_bytes(), level)).unwrap();
        let slot = dir.path().join(format!("backup/ab/01-1-{rand}{rand}.bin"));
        std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
        std::fs::write(&slot, b"\x00\x01sealed").unwrap();
        sqlite(
            &dir.path().join("relay.db"),
            &[
                chunk,
                &format!("INSERT INTO player_log_chunks VALUES (1, '{rel}', {bytes})"),
            ],
        )
        .await;
    }
    let rules = r#"
trees = ["player_logs", "backup"]

[[normalise]]
pattern = '-[0-9a-f]{8}\.ndjson\.gz$'
replace = "-RAND.ndjson.gz"
reason = "Store.rand_suffix: 4 random bytes"

[[normalise]]
pattern = '-[0-9a-f]{16}\.bin$'
replace = "-GEN.bin"
reason = "Store.new_gen: 8 random bytes"

[table.player_log_chunks]
ignore = { bytes = "R26: gzip output differs from Erlang zlib" }
"#;
    let cfg = StateConfig::parse(rules).unwrap();
    let report = compare(left.path(), right.path(), &cfg, None)
        .await
        .unwrap();
    assert!(report.differences().is_empty(), "{report:#?}");
    assert_eq!(report.sections.len(), 3, "{report:#?}");

    // Without the rules, the names differ; with different content, too.
    let bare = StateConfig::parse("trees = [\"player_logs\", \"backup\"]").unwrap();
    let report = compare(left.path(), right.path(), &bare, None)
        .await
        .unwrap();
    let names: Vec<&str> = report
        .differences()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "table player_log_chunks",
            "files player_logs/",
            "files backup/"
        ]
    );
    let other = right
        .path()
        .join("player_logs/stream/dev-1/2026-12-16/100-ffee0011.ndjson.gz");
    std::fs::write(&other, gzip(b"{\"t\":2}\n", 6)).unwrap();
    let report = compare(left.path(), right.path(), &cfg, None)
        .await
        .unwrap();
    let names: Vec<&str> = report
        .differences()
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["files player_logs/"]);
}

#[test]
fn relay_state_config_parses() {
    let text =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/relay/state.toml")).unwrap();
    let cfg = StateConfig::parse(&text).unwrap();
    assert_eq!(cfg.trees, ["player_logs", "backup"]);
}

#[test]
fn replay_patch_covers_every_upstream_override() {
    let patch = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/relay/replay.patch"))
        .unwrap();
    for var in [
        "TMDB",
        "TVDB",
        "MUSICBRAINZ",
        "COVERART",
        "OPENLIBRARY",
        "SUBDL_API",
        "SUBDL_DL",
        "GITHUB",
    ] {
        assert!(
            patch.contains(&format!("\"RELAY_UPSTREAM_{var}_URL\"")),
            "{var}"
        );
    }
}

/// R37: a request's own `headers` override the defaults of the same name
/// and keep the others (the API key, the content type).
#[tokio::test]
async fn request_headers_merge_over_the_defaults() {
    async fn headers_echo(headers: HeaderMap) -> impl IntoResponse {
        let header = |n: &str| {
            let all: Vec<&str> = headers
                .get_all(n)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect();
            json!(all)
        };
        axum::Json(json!({
            "accept": header("accept"),
            "x-api-key": header("x-api-key"),
            "content-type": header("content-type"),
            "x-extra": header("x-extra"),
        }))
    }
    let side = || serve(Router::new().fallback(headers_echo));
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = replay_config(side().await, side().await, dir.path());
    cfg.api_key = Some("key".to_owned());
    let outcomes = replay(
        &cfg,
        r#"
[[request]]
name = "merged"
method = "POST"
path = "/x"
body = { a = 1 }
headers = { accept = "text/html", X-Extra = "1" }

[[request]]
name = "defaults"
method = "GET"
path = "/x"
"#,
    )
    .await;
    assert!(outcomes.iter().all(Outcome::matched), "{outcomes:#?}");
    let merged = &outcomes[0].left.body;
    assert_eq!(merged["accept"], json!(["text/html"]));
    assert_eq!(merged["x-api-key"], json!(["key"]));
    assert_eq!(merged["content-type"], json!(["application/json"]));
    assert_eq!(merged["x-extra"], json!(["1"]));
    let defaults = &outcomes[1].right.body;
    assert_eq!(defaults["accept"], json!(["application/json"]));
    assert_eq!(defaults["x-api-key"], json!(["key"]));
}

/// The request files in `parity/replay` all parse.
#[test]
fn every_replay_file_parses() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/replay");
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "toml") {
            let text = std::fs::read_to_string(&path).unwrap();
            RequestFile::parse(&text).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
            seen += 1;
        }
    }
    assert!(seen >= 3, "{seen} request files");
}

/// `unfill` puts a side's captured value back as its placeholder,
/// `sort_lines` compares a text body as sorted lines, and `ignore_headers`
/// leaves a compared header out of one request.
#[tokio::test]
async fn unfill_sort_lines_and_ignore_headers() {
    let side = |code: &'static str, lines: &'static str, etag: &'static str| {
        Router::new()
            .route(
                "/report",
                axum::routing::post(move || async move { axum::Json(json!({"code": code})) }),
            )
            .route(
                "/raw",
                axum::routing::get(move || async move {
                    ([("etag", etag)], format!("# report {code}\nb\na\n{lines}"))
                }),
            )
    };
    let dir = tempfile::tempdir().unwrap();
    let cfg = replay_config(
        serve(side("LOG-AAAAAA", "z\ny", "\"1\"")).await,
        serve(side("LOG-BBBBBB", "y\nz", "\"2\"")).await,
        dir.path(),
    );
    let toml = |extra: &str| {
        format!(
            r#"
auth = false
compare_headers = ["etag"]

[[request]]
name = "report"
method = "POST"
path = "/report"
ignore = ["$.code"]
capture = {{ code = "$.code" }}

[[request]]
name = "raw"
method = "GET"
path = "/raw?code={{code}}"
{extra}
"#
        )
    };
    let plain = replay(&cfg, &toml("")).await;
    assert!(!plain[1].matched());
    let normalised = replay(
        &cfg,
        &toml("unfill = [\"code\"]\nsort_lines = true\nignore_headers = [\"etag\"]"),
    )
    .await;
    assert!(normalised.iter().all(Outcome::matched), "{normalised:#?}");
    // A variable that has no value yet cannot be unfilled.
    assert!(
        run(
            &cfg,
            &RequestFile::parse(
                "auth = false\n[[request]]\nname = \"x\"\nmethod = \"GET\"\npath = \"/raw\"\nunfill = [\"nope\"]\n"
            )
            .unwrap()
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn relay_state_excludes_rows_with_a_reason() {
    let (left, right) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let table = "CREATE TABLE error_tracker_errors (id INTEGER PRIMARY KEY, kind TEXT)";
    sqlite(
        &left.path().join("relay.db"),
        &[
            table,
            "INSERT INTO error_tracker_errors VALUES (1, 'RuntimeError')",
            "INSERT INTO error_tracker_errors VALUES (2, 'Elixir.Plug.Parsers.UnsupportedMediaTypeError')",
        ],
    )
    .await;
    sqlite(
        &right.path().join("relay.db"),
        &[
            table,
            "INSERT INTO error_tracker_errors VALUES (1, 'RuntimeError')",
        ],
    )
    .await;
    let rule = |reason: &str| {
        format!(
            "[table.error_tracker_errors]\nexclude_rows = [{{ column = \"kind\", pattern = '^Elixir\\.', reason = \"{reason}\" }}]\n"
        )
    };
    let none = StateConfig::parse("").unwrap();
    let report = compare(left.path(), right.path(), &none, None)
        .await
        .unwrap();
    assert_eq!(report.differences().len(), 1, "{report:#?}");
    let cfg = StateConfig::parse(&rule("R29")).unwrap();
    let report = compare(left.path(), right.path(), &cfg, None)
        .await
        .unwrap();
    assert!(report.differences().is_empty(), "{report:#?}");
    assert!(StateConfig::parse(&rule(" ")).is_err());
}
