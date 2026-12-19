//! `/api/v1/subtitles/*` (`SubDL`): `subdl/client_test.exs`,
//! `subdl/configuration_test.exs` (the `/health` and boot-logging cases are in
//! `ops.rs`), `subdl/file_id_test.exs`, `subdl/handler_test.exs`,
//! `subdl/router_test.exs`, `subtitles/archive_test.exs` and the functional
//! subtitle case of `atom_exhaustion_test.exs`. The Elixir suite stubs Req;
//! here both `SubDL` hosts are the upstream stub, so client and handler tests
//! call the module functions with the test relay's state, and router tests go
//! through the whole app.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::support;

use std::io::{Cursor, Write};
use std::sync::{Arc, Mutex};

use axum::body::Body as HttpBody;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use flate2::Crc;
use mydia_relay::cache::layer::{
    SUBTITLE_WIRE_FORMAT_VERSION, body_fingerprint, subtitle_search_cache_key,
};
use mydia_relay::subtitles::archive::{self, ArchiveError};
use mydia_relay::subtitles::client::{self, Body, ClientError};
use mydia_relay::subtitles::file_id;
use mydia_relay::subtitles::handler::{self, SubtitleError};
use serde_json::{Value, json};
use support::{TestRelay, TestResponse};

const SEARCH: &str = "/api/v1/subtitles?*";
const ARCHIVE: &str = "/subtitle/3602674-8520054.zip";

async fn relay() -> TestRelay {
    TestRelay::with_env(&[
        ("SUBDL_API_KEY", "test_key"),
        ("PHX_HOST", "relay.example.test"),
    ])
    .await
}

/// The search host answers `status` with `body` as JSON.
fn search_json(relay: &TestRelay, status: u16, body: &Value) {
    let body = Bytes::from(body.to_string());
    relay.upstream.on_fn("GET", SEARCH, move |_| {
        (
            status,
            vec![("content-type".into(), "application/json".into())],
            body.clone(),
        )
    });
}

fn search_queries(relay: &TestRelay) -> Vec<String> {
    relay
        .upstream
        .requests()
        .into_iter()
        .filter(|r| r.path_and_query.starts_with("/api/v1/subtitles?"))
        .map(|r| r.path_and_query)
        .collect()
}

/// `:zip.create(name, entries, [:memory])`: deflated entries.
fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, content) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn crc32(content: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(content);
    crc.sum()
}

fn u16le(v: usize) -> [u8; 2] {
    u16::try_from(v).unwrap().to_le_bytes()
}

fn u32le(v: usize) -> [u8; 4] {
    u32::try_from(v).unwrap().to_le_bytes()
}

/// A stored local file header and its data.
fn raw_local_entry(name: &[u8], content: &[u8]) -> Vec<u8> {
    let mut out = vec![0x50, 0x4B, 0x03, 0x04];
    out.extend(u16le(20));
    out.extend([0; 8]); // flags, method, time, date
    out.extend(crc32(content).to_le_bytes());
    out.extend(u32le(content.len()));
    out.extend(u32le(content.len()));
    out.extend(u16le(name.len()));
    out.extend(u16le(0));
    out.extend(name);
    out.extend(content);
    out
}

/// A central directory header; `declared` is the uncompressed size it claims.
fn raw_central_entry(name: &[u8], content: &[u8], declared: usize) -> Vec<u8> {
    let mut out = vec![0x50, 0x4B, 0x01, 0x02];
    out.extend(u16le(20));
    out.extend(u16le(20));
    out.extend([0; 8]); // flags, method, time, date
    out.extend(crc32(content).to_le_bytes());
    out.extend(u32le(content.len()));
    out.extend(u32le(declared));
    out.extend(u16le(name.len()));
    out.extend([0; 12]); // extra, comment, disk, internal attrs, external attrs
    out.extend(u32le(0)); // local header offset
    out.extend(name);
    out
}

fn end_of_central_directory(central: usize, local: usize) -> Vec<u8> {
    let mut out = vec![0x50, 0x4B, 0x05, 0x06, 0, 0, 0, 0];
    out.extend(u16le(1));
    out.extend(u16le(1));
    out.extend(u32le(central));
    out.extend(u32le(local));
    out.extend(u16le(0));
    out
}

/// `raw_zip/2`: one stored entry whose name is written as given (a
/// traversal name survives).
fn raw_zip(name: &str, content: &[u8]) -> Vec<u8> {
    lying_size_zip(name, content, content.len())
}

/// `lying_size_zip/3`: the central directory claims `declared` bytes.
fn lying_size_zip(name: &str, content: &[u8], declared: usize) -> Vec<u8> {
    let local = raw_local_entry(name.as_bytes(), content);
    let central = raw_central_entry(name.as_bytes(), content, declared);
    let mut out = local.clone();
    out.extend(&central);
    out.extend(end_of_central_directory(central.len(), local.len()));
    out
}

fn archive_on(relay: &TestRelay, path: &str, status: u16, body: Vec<u8>) {
    relay.upstream.on("GET", path, status, body);
}

fn subtitle_fixture() -> Value {
    json!({
        "release_name": "Matrix (1999) DVD.US.Retail",
        "name": "Matrix (1999) DVD.US.Retail.zip",
        "lang": "English",
        "author": "Andurach",
        "url": "/subtitle/3602674-8520054.zip?api_key=secret_key_value",
        "subtitlePage": "/s/info/g2B1Xv4pU5",
        "season": 0,
        "episode": null,
        "language": "EN",
        "hi": false
    })
}

async fn post_search(relay: &TestRelay, body: &Value) -> TestResponse {
    relay
        .request(
            Request::post("/api/v1/subtitles/search")
                .header("content-type", "application/json")
                .body(HttpBody::from(body.to_string()))
                .unwrap(),
        )
        .await
}

fn b64(path: &str) -> String {
    URL_SAFE_NO_PAD.encode(path)
}

/// Captures what the relay logs while `f` runs.
async fn capture_logs<F: Future>(f: F) -> (F::Output, String) {
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl Write for Buf {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let writer = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let out = f.await;
    drop(guard);
    let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    (out, text)
}

// ---- subdl/client_test.exs ----

#[tokio::test]
async fn client_test__sends_the_api_key_and_returns_the_decoded_body() {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": true, "subtitles": []}));
    let body = client::search(&relay.state, &[("imdb_id", "tt0133093".into())])
        .await
        .unwrap();
    let Body::Json(body) = body else {
        panic!("a decoded body")
    };
    assert_eq!(body["status"], json!(true));
    let queries = search_queries(&relay);
    assert_eq!(queries.len(), 1);
    assert!(queries[0].contains("api_key=test_key"));
}

#[tokio::test]
async fn client_test__reports_a_missing_api_key_as_not_configured() {
    let relay = TestRelay::new().await;
    let err = client::search(&relay.state, &[("imdb_id", "tt0133093".into())])
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::NotConfigured));
    assert!(relay.upstream.requests().is_empty());
}

#[tokio::test]
async fn client_test__treats_an_empty_api_key_as_not_configured() {
    let relay = TestRelay::with_env(&[("SUBDL_API_KEY", "")]).await;
    let err = client::search(&relay.state, &[("imdb_id", "tt0133093".into())])
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::NotConfigured));
}

#[tokio::test]
async fn client_test__surfaces_a_rate_limit_with_its_retry_after() {
    let relay = relay().await;
    relay.upstream.on_fn("GET", SEARCH, |_| {
        (429, vec![("retry-after".into(), "30".into())], Bytes::new())
    });
    let err = client::search(&relay.state, &[("imdb_id", "tt0133093".into())])
        .await
        .unwrap_err();
    let ClientError::RateLimited(retry_after) = err else {
        panic!("rate limited, got {err:?}")
    };
    assert_eq!(retry_after, "30");
}

#[tokio::test]
async fn client_test__fetches_an_archive_without_sending_the_api_key() {
    let relay = relay().await;
    archive_on(
        &relay,
        "/subtitle/1-2.zip",
        200,
        b"PK\x03\x04binary".to_vec(),
    );
    let body = client::fetch_archive(&relay.state, "/subtitle/1-2.zip")
        .await
        .unwrap();
    assert_eq!(&body[..], b"PK\x03\x04binary");
    let requests = relay.upstream.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path_and_query, "/subtitle/1-2.zip");
}

#[tokio::test]
async fn client_test__reports_an_archive_that_is_not_available() {
    let relay = relay().await;
    archive_on(&relay, "/subtitle/1-2.zip", 404, Vec::new());
    let err = client::fetch_archive(&relay.state, "/subtitle/1-2.zip")
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::HttpError { status: 404, .. }));
}

// ---- subdl/configuration_test.exs (Client.configured?/0) ----

#[tokio::test]
async fn configuration_test__client_configured_0_is_false_when_the_key_is_missing_or_blank() {
    let relay = TestRelay::new().await;
    assert!(!client::configured(&relay.state));
    let relay = TestRelay::with_env(&[("SUBDL_API_KEY", "")]).await;
    assert!(!client::configured(&relay.state));
}

#[tokio::test]
async fn configuration_test__client_configured_0_is_true_when_the_key_is_set() {
    let relay = TestRelay::with_env(&[("SUBDL_API_KEY", "test_key")]).await;
    assert!(client::configured(&relay.state));
}

// ---- subdl/file_id_test.exs ----

#[test]
fn file_id_test__round_trips_an_archive_path() {
    let id = file_id::encode("/subtitle/3602674-8520054.zip");
    assert_eq!(
        file_id::decode(id.as_bytes()).unwrap(),
        "/subtitle/3602674-8520054.zip"
    );
}

#[test]
fn file_id_test__strips_the_api_key_query_subdl_appends_to_the_url() {
    let id = file_id::encode("/subtitle/3602674-8520054.zip?api_key=subdl_secret_value");
    assert_eq!(
        file_id::decode(id.as_bytes()).unwrap(),
        "/subtitle/3602674-8520054.zip"
    );
    let decoded = URL_SAFE_NO_PAD.decode(&id).unwrap();
    assert!(
        !String::from_utf8(decoded)
            .unwrap()
            .contains("subdl_secret_value")
    );
}

#[test]
fn file_id_test__rejects_ids_that_decode_to_somewhere_other_than_a_subdl_archive() {
    for path in [
        "https://evil.example.com/payload.zip",
        "//evil.example.com/payload.zip",
        "/subtitle/../../etc/passwd",
        "/subtitle/foo.srt",
        "/other/foo.zip",
        "/subtitle/foo.zip/../bar",
    ] {
        assert!(
            file_id::decode(b64(path).as_bytes()).is_err(),
            "accepted {path}"
        );
    }
}

#[test]
fn file_id_test__rejects_malformed_ids() {
    assert!(file_id::decode(b"not!base64!").is_err());
    assert!(file_id::decode(b"").is_err());
}

// ---- subdl/handler_test.exs ----

async fn handler_search(relay: &TestRelay, params: Value) -> Result<Value, SubtitleError> {
    handler::search(&relay.state, &params).await
}

fn only_subtitle(result: Result<Value, SubtitleError>) -> Value {
    let body = result.unwrap();
    let subtitles = body["subtitles"].as_array().unwrap();
    assert_eq!(subtitles.len(), 1);
    subtitles[0].clone()
}

#[tokio::test]
async fn handler_test__translates_a_subdl_result_into_the_relay_s_wire_format() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": [subtitle_fixture()]}),
    );
    let subtitle = only_subtitle(
        handler_search(
            &relay,
            json!({"imdb_id": "0133093", "languages": "en", "media_type": "movie"}),
        )
        .await,
    );
    assert_eq!(subtitle["language"], "en");
    assert_eq!(subtitle["release"], "Matrix (1999) DVD.US.Retail");
    assert_eq!(subtitle["format"], "srt");
    assert_eq!(subtitle["moviehash_match"], false);
    assert_eq!(subtitle["hearing_impaired"], false);
    assert_eq!(
        file_id::decode(subtitle["id"].as_str().unwrap().as_bytes()).unwrap(),
        "/subtitle/3602674-8520054.zip"
    );
    assert_eq!(
        search_queries(&relay),
        vec![
            "/api/v1/subtitles?api_key=test_key&languages=EN&subs_per_page=30&imdb_id=tt0133093&type=movie"
        ]
    );
}

#[tokio::test]
async fn handler_test__names_subdl_as_the_source_on_every_emitted_subtitle() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": [subtitle_fixture()]}),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    assert_eq!(subtitle["source"], "SubDL");
}

#[tokio::test]
async fn handler_test__reports_rating_and_download_count_as_unknown_rather_than_zero() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": [subtitle_fixture()]}),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    let map = subtitle.as_object().unwrap();
    assert_eq!(map["rating"], Value::Null);
    assert_eq!(map["download_count"], Value::Null);
}

#[tokio::test]
async fn handler_test__never_leaks_the_api_key_into_the_emitted_id() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": [subtitle_fixture()]}),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    let decoded = URL_SAFE_NO_PAD
        .decode(subtitle["id"].as_str().unwrap())
        .unwrap();
    assert!(
        !String::from_utf8(decoded)
            .unwrap()
            .contains("secret_key_value")
    );
}

#[tokio::test]
async fn handler_test__sends_an_imdb_id_with_the_tt_prefix_subdl_expects() {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": true, "subtitles": []}));
    let body = handler_search(&relay, json!({"imdb_id": "0133093"}))
        .await
        .unwrap();
    assert_eq!(body, json!({"subtitles": []}));
    assert!(search_queries(&relay)[0].contains("imdb_id=tt0133093"));
}

#[tokio::test]
async fn handler_test__prefers_a_tmdb_id_and_upcases_languages() {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": true, "subtitles": []}));
    handler_search(
        &relay,
        json!({"tmdb_id": 603, "imdb_id": "0133093", "languages": "en,es"}),
    )
    .await
    .unwrap();
    let query = &search_queries(&relay)[0];
    assert!(query.contains("tmdb_id=603"));
    assert!(query.contains("languages=EN%2CES"));
    assert!(!query.contains("imdb_id"));
}

#[tokio::test]
async fn handler_test__maps_an_episode_search_onto_subdl_s_tv_parameters() {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": true, "subtitles": []}));
    handler_search(
        &relay,
        json!({"tmdb_id": 1399, "media_type": "episode", "season_number": 2, "episode_number": 5}),
    )
    .await
    .unwrap();
    let query = &search_queries(&relay)[0];
    assert!(query.contains("type=tv"));
    assert!(query.contains("season_number=2"));
    assert!(query.contains("episode_number=5"));
}

#[tokio::test]
async fn handler_test__treats_a_subdl_miss_as_an_empty_result() {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": false, "error": "not found"}));
    let body = handler_search(&relay, json!({"imdb_id": "0133093"}))
        .await
        .unwrap();
    assert_eq!(body, json!({"subtitles": []}));
}

#[tokio::test]
async fn handler_test__reports_a_search_with_no_usable_identity() {
    let relay = relay().await;
    let err = handler_search(&relay, json!({"languages": "en"}))
        .await
        .unwrap_err();
    assert!(matches!(err, SubtitleError::InsufficientSearchCriteria));
}

#[tokio::test]
async fn handler_test__passes_the_not_configured_error_through() {
    let relay = TestRelay::new().await;
    let err = handler_search(&relay, json!({"imdb_id": "0133093"}))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        SubtitleError::Client(ClientError::NotConfigured)
    ));
}

#[tokio::test]
async fn handler_test__reports_an_unexpected_response_shape_as_an_upstream_error() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": "not a list"}),
    );
    let err = handler_search(&relay, json!({"imdb_id": "0133093"}))
        .await
        .unwrap_err();
    assert!(matches!(err, SubtitleError::UnexpectedUpstreamResponse));
}

#[tokio::test]
async fn handler_test__does_not_leak_api_key_when_logging_unexpected_response() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({
            "status": true,
            "subtitles": "not a list",
            "url": "/subtitle/test.zip?api_key=secret_key_value"
        }),
    );
    let (result, log) = capture_logs(handler_search(&relay, json!({"imdb_id": "0133093"}))).await;
    assert!(matches!(
        result,
        Err(SubtitleError::UnexpectedUpstreamResponse)
    ));
    assert!(log.contains("Unexpected SubDL search response"));
    assert!(!log.contains("secret_key_value"));
}

#[tokio::test]
async fn handler_test__normalizes_language_from_lang_field_when_language_is_absent() {
    let relay = relay().await;
    let mut subtitle = subtitle_fixture();
    subtitle.as_object_mut().unwrap().remove("language");
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": [subtitle], "results": []}),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    assert_eq!(subtitle["language"], "en");
}

#[tokio::test]
async fn handler_test__defaults_to_en_language_when_both_language_and_lang_are_absent() {
    let relay = relay().await;
    let mut subtitle = subtitle_fixture();
    subtitle.as_object_mut().unwrap().remove("language");
    subtitle.as_object_mut().unwrap().remove("lang");
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": [subtitle], "results": []}),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    assert_eq!(subtitle["language"], "en");
}

#[tokio::test]
async fn handler_test__populates_feature_context_keys_from_results_array() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({
            "status": true,
            "subtitles": [subtitle_fixture()],
            "results": [{
                "type": "movie",
                "name": "The Matrix",
                "year": 1999,
                "imdb_id": "tt0133093",
                "tmdb_id": 603
            }]
        }),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    assert_eq!(subtitle["feature_type"], "movie");
    assert_eq!(subtitle["title"], "The Matrix");
    assert_eq!(subtitle["year"], 1999);
    assert_eq!(subtitle["imdb_id"], "tt0133093");
    assert_eq!(subtitle["tmdb_id"], 603);
}

#[tokio::test]
async fn handler_test__emits_nil_for_feature_context_keys_when_results_is_empty() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": [subtitle_fixture()], "results": []}),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    for key in ["feature_type", "title", "year", "imdb_id", "tmdb_id"] {
        assert_eq!(subtitle[key], Value::Null, "{key}");
        assert!(subtitle.as_object().unwrap().contains_key(key));
    }
}

#[tokio::test]
async fn handler_test__reports_a_non_map_response_body_as_an_upstream_error_without_crashing() {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        SEARCH,
        200,
        "<html>Captcha challenge api_key=secret_key_value</html>",
    );
    let (result, log) = capture_logs(handler_search(&relay, json!({"imdb_id": "0133093"}))).await;
    assert!(matches!(
        result,
        Err(SubtitleError::UnexpectedUpstreamResponse)
    ));
    assert!(log.contains("Unexpected non-JSON SubDL response"));
    assert!(!log.contains("secret_key_value"));
    assert!(!log.contains("Captcha challenge"));
}

#[tokio::test]
async fn handler_test__handles_malformed_results_array_without_crashing() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({
            "status": true,
            "subtitles": [subtitle_fixture()],
            "results": ["not", "a", "map"]
        }),
    );
    let subtitle = only_subtitle(handler_search(&relay, json!({"imdb_id": "0133093"})).await);
    assert_eq!(subtitle["feature_type"], Value::Null);
    assert_eq!(subtitle["title"], Value::Null);
}

#[test]
fn handler_test__get_download_url_2_points_back_at_the_relay_rather_than_at_subdl() {
    let id = file_id::encode("/subtitle/3602674-8520054.zip");
    let result = handler::get_download_url(id.as_bytes(), "https://relay.mydia.dev").unwrap();
    assert_eq!(
        result["download_url"],
        format!("https://relay.mydia.dev/api/v1/subtitles/download/{id}")
    );
    assert_eq!(result["file_name"], "3602674-8520054.srt");
    let map = result.as_object().unwrap();
    assert_eq!(map["requests_used"], Value::Null);
    assert_eq!(map["requests_remaining"], Value::Null);
}

#[test]
fn handler_test__get_download_url_2_refuses_an_id_that_is_not_a_subdl_archive() {
    let id = b64("https://evil.example.com/x.zip");
    let err = handler::get_download_url(id.as_bytes(), "https://relay.mydia.dev").unwrap_err();
    assert!(matches!(err, SubtitleError::InvalidFileId));
}

#[tokio::test]
async fn handler_test__download_1_returns_the_subtitle_from_inside_the_archive() {
    let relay = relay().await;
    archive_on(
        &relay,
        ARCHIVE,
        200,
        zip(&[("movie.srt", b"subtitle body")]),
    );
    let id = file_id::encode(ARCHIVE);
    let (name, content) = handler::download(&relay.state, id.as_bytes())
        .await
        .unwrap();
    assert_eq!(name, "movie.srt");
    assert_eq!(content, b"subtitle body");
    assert_eq!(relay.upstream.requests()[0].path_and_query, ARCHIVE);
}

#[tokio::test]
async fn handler_test__download_1_refuses_to_fetch_an_id_that_is_not_a_subdl_archive() {
    let relay = relay().await;
    let id = b64("https://evil.example.com/x.zip");
    let err = handler::download(&relay.state, id.as_bytes())
        .await
        .unwrap_err();
    assert!(matches!(err, SubtitleError::InvalidFileId));
    assert!(relay.upstream.requests().is_empty());
}

#[tokio::test]
async fn handler_test__download_1_reports_an_archive_holding_no_subtitle() {
    let relay = relay().await;
    archive_on(&relay, ARCHIVE, 200, zip(&[("readme.txt", b"nope")]));
    let id = file_id::encode(ARCHIVE);
    let err = handler::download(&relay.state, id.as_bytes())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        SubtitleError::Archive(ArchiveError::NoSubtitleInArchive)
    ));
}

#[tokio::test]
async fn handler_test__download_1_sanitises_an_entry_name_carrying_a_header_injection() {
    let relay = relay().await;
    archive_on(
        &relay,
        ARCHIVE,
        200,
        zip(&[("a\r\nX-Evil: 1.srt", b"body")]),
    );
    let id = file_id::encode(ARCHIVE);
    let (name, _) = handler::download(&relay.state, id.as_bytes())
        .await
        .unwrap();
    assert!(!name.contains('\r'));
    assert!(!name.contains('\n'));
    assert_eq!(name, "a__X-Evil__1.srt");
}

// ---- subdl/router_test.exs ----

#[tokio::test]
async fn router_test__search_returns_subdl_results_in_the_existing_wire_shape() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({
            "status": true,
            "subtitles": [{
                "release_name": "R",
                "url": "/subtitle/1-2.zip?api_key=k",
                "language": "EN",
                "hi": false
            }]
        }),
    );
    let resp = post_search(&relay, &json!({"imdb_id": "0133093", "languages": "en"})).await;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json();
    let subtitles = body["subtitles"].as_array().unwrap();
    assert_eq!(subtitles.len(), 1);
    assert_eq!(subtitles[0]["release"], "R");
    // Jason writes a map of up to 32 keys in key order.
    let id = file_id::encode("/subtitle/1-2.zip");
    assert_eq!(
        resp.text(),
        format!(
            r#"{{"subtitles":[{{"download_count":null,"episode":null,"feature_type":null,"foreign_parts_only":false,"format":"srt","hearing_impaired":false,"id":"{id}","imdb_id":null,"language":"en","moviehash_match":false,"rating":null,"release":"R","season":null,"source":"SubDL","title":null,"tmdb_id":null,"uploader":"","year":null}}]}}"#
        )
    );
    assert_eq!(
        resp.headers["content-type"],
        "application/json; charset=utf-8"
    );
}

#[tokio::test]
async fn router_test__download_url_advertises_the_relay_s_own_host() {
    let relay = relay().await;
    let id = file_id::encode("/subtitle/1-2.zip");
    let resp = relay
        .get(&format!("/api/v1/subtitles/download-url/{id}"))
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        resp.json()["download_url"],
        format!("https://relay.example.test/api/v1/subtitles/download/{id}")
    );
    assert_eq!(
        resp.text(),
        format!(
            r#"{{"download_url":"https://relay.example.test/api/v1/subtitles/download/{id}","file_name":"1-2.srt","requests_remaining":null,"requests_used":null}}"#
        )
    );
}

#[tokio::test]
async fn router_test__download_returns_plain_subtitle_bytes_not_the_archive() {
    let relay = relay().await;
    archive_on(
        &relay,
        "/subtitle/1-2.zip",
        200,
        zip(&[("m.srt", b"plain text")]),
    );
    let id = file_id::encode("/subtitle/1-2.zip");
    let resp = relay.get(&format!("/api/v1/subtitles/download/{id}")).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), "plain text");
    assert_eq!(
        resp.headers["content-type"],
        "application/octet-stream; charset=utf-8"
    );
}

#[tokio::test]
async fn router_test__download_rejects_an_id_that_is_not_a_subdl_archive() {
    let relay = relay().await;
    let id = b64("https://evil.example.com/x.zip");
    let resp = relay.get(&format!("/api/v1/subtitles/download/{id}")).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.text(), r#"{"error":"Invalid subtitle id"}"#);
    assert!(relay.upstream.requests().is_empty());
}

#[tokio::test]
async fn router_test__download_reports_an_archive_holding_no_subtitle() {
    let relay = relay().await;
    archive_on(&relay, "/subtitle/1-2.zip", 200, zip(&[("r.txt", b"no")]));
    let id = file_id::encode("/subtitle/1-2.zip");
    let resp = relay.get(&format!("/api/v1/subtitles/download/{id}")).await;
    assert_eq!(resp.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        resp.text(),
        r#"{"error":"Subtitle unavailable","message":"The subtitle could not be retrieved from the provider."}"#
    );
}

#[tokio::test]
async fn router_test__download_surfaces_a_subdl_rate_limit_as_429_with_retry_after() {
    let relay = relay().await;
    relay.upstream.on_fn("GET", "/subtitle/1-2.zip", |_| {
        (429, vec![("retry-after".into(), "42".into())], Bytes::new())
    });
    let id = file_id::encode("/subtitle/1-2.zip");
    let resp = relay.get(&format!("/api/v1/subtitles/download/{id}")).await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    let values: Vec<_> = resp.headers.get_all("retry-after").iter().collect();
    assert_eq!(values, vec!["42"]);
    assert_eq!(
        resp.text(),
        r#"{"error":"Too many requests","message":"Rate limit exceeded. Please try again later."}"#
    );
}

#[tokio::test]
async fn router_test__download_is_never_cached_so_content_disposition_survives_every_request() {
    let relay = relay().await;
    archive_on(
        &relay,
        "/subtitle/1-2.zip",
        200,
        zip(&[("m.srt", b"plain text")]),
    );
    let id = file_id::encode("/subtitle/1-2.zip");
    for _ in 0..2 {
        let resp = relay.get(&format!("/api/v1/subtitles/download/{id}")).await;
        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(resp.text(), "plain text");
        let values: Vec<_> = resp.headers.get_all("content-disposition").iter().collect();
        assert_eq!(values, vec![r#"attachment; filename="m.srt""#]);
    }
    assert_eq!(relay.upstream.requests().len(), 2);
}

#[tokio::test]
async fn router_test__search_never_forwards_an_upstream_error_body() {
    let relay = relay().await;
    search_json(
        &relay,
        500,
        &json!({"error": "invalid api_key: secret_key_value"}),
    );
    let resp = post_search(&relay, &json!({"imdb_id": "0133093"})).await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!resp.text().contains("secret_key_value"));
    assert_eq!(
        resp.text(),
        r#"{"error":"Subtitle provider error","message":"The subtitle provider returned an error."}"#
    );
}

#[tokio::test]
async fn router_test__search_survives_an_upstream_body_that_is_not_valid_utf_8() {
    let relay = relay().await;
    relay
        .upstream
        .on("GET", SEARCH, 500, vec![0xFF_u8, 0xFE, 0x00]);
    let resp = post_search(&relay, &json!({"imdb_id": "0133093"})).await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.json()["error"], "Subtitle provider error");
}

#[tokio::test]
async fn router_test__a_subdl_key_rejection_is_not_reported_to_the_client_as_its_own_auth_failure()
{
    let relay = relay().await;
    search_json(&relay, 401, &json!({"error": "bad key secret_key_value"}));
    let resp = post_search(&relay, &json!({"imdb_id": "0133093"})).await;
    assert_eq!(resp.status, StatusCode::BAD_GATEWAY);
    assert!(!resp.text().contains("secret_key_value"));
}

#[tokio::test]
async fn router_test__download_of_a_subtitle_removed_upstream_is_a_404_not_a_502() {
    let relay = relay().await;
    archive_on(&relay, "/subtitle/1-2.zip", 404, b"not found".to_vec());
    let id = file_id::encode("/subtitle/1-2.zip");
    let resp = relay.get(&format!("/api/v1/subtitles/download/{id}")).await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(
        resp.text(),
        r#"{"error":"Subtitle not found","message":"This subtitle is no longer available from the provider."}"#
    );
}

#[tokio::test]
async fn router_test__search_answers_a_non_2xx_when_the_upstream_body_is_anomalous() {
    let relay = relay().await;
    relay
        .upstream
        .on("GET", SEARCH, 200, "<html>Just a moment...</html>");
    let resp = post_search(&relay, &json!({"imdb_id": "0133093"})).await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal server error"}"#);
}

#[tokio::test]
async fn router_test__search_answers_a_non_2xx_when_the_upstream_shape_is_unexpected() {
    let relay = relay().await;
    search_json(
        &relay,
        200,
        &json!({"status": true, "subtitles": "not a list"}),
    );
    let resp = post_search(&relay, &json!({"imdb_id": "0133093"})).await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn router_test__search_reports_not_configured_when_the_key_is_absent() {
    let relay = TestRelay::new().await;
    let resp = post_search(&relay, &json!({"imdb_id": "0133093"})).await;
    assert_eq!(resp.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp.text(),
        r#"{"error":"Service not configured","message":"SubDL integration is not configured. Please set the SUBDL_API_KEY environment variable."}"#
    );
}

// ---- subtitles/archive_test.exs ----

#[test]
fn archive_test__extracts_the_first_subtitle_entry() {
    let binary = zip(&[
        ("readme.txt", b"ignore me"),
        ("movie.srt", b"1\n00:00:01,000 --> 00:00:02,000\nhi\n"),
    ]);
    let (name, content) = archive::unwrap(&binary).unwrap();
    assert_eq!(name, "movie.srt");
    assert!(String::from_utf8(content).unwrap().contains("hi"));
}

#[test]
fn archive_test__reports_an_archive_holding_no_subtitle() {
    let binary = zip(&[("readme.txt", b"nothing here")]);
    assert_eq!(
        archive::unwrap(&binary),
        Err(ArchiveError::NoSubtitleInArchive)
    );
}

#[test]
fn archive_test__rejects_a_non_archive() {
    assert_eq!(
        archive::unwrap(b"not a zip at all"),
        Err(ArchiveError::InvalidArchive)
    );
}

#[test]
fn archive_test__recognises_the_zip_magic() {
    assert!(archive::is_zip(&zip(&[("a.srt", b"x")])));
    assert!(!archive::is_zip(b"plain text"));
}

#[test]
fn archive_test__rejects_an_entry_escaping_via_a_parent_path() {
    let binary = raw_zip("../../etc/passwd.srt", b"malicious");
    assert_eq!(
        archive::unwrap(&binary),
        Err(ArchiveError::UnsafeArchiveEntry)
    );
}

#[test]
fn archive_test__rejects_an_entry_with_an_absolute_path() {
    let binary = raw_zip("/etc/passwd.srt", b"malicious");
    assert_eq!(
        archive::unwrap(&binary),
        Err(ArchiveError::UnsafeArchiveEntry)
    );
}

#[test]
fn archive_test__rejects_an_archive_that_expands_beyond_the_size_cap() {
    let binary = zip(&[("huge.srt", &vec![b'0'; 20_000_000])]);
    assert_eq!(archive::unwrap(&binary), Err(ArchiveError::ArchiveTooLarge));
}

#[test]
fn archive_test__rejects_an_archive_where_declared_size_lies_but_actual_expands_past_cap() {
    let binary = lying_size_zip("bomb.srt", &vec![b'0'; 20_000_000], 100);
    assert_eq!(archive::unwrap(&binary), Err(ArchiveError::ArchiveTooLarge));
}

// ---- atom_exhaustion_test.exs (the functional subtitle case) ----

#[tokio::test]
async fn atom_exhaustion_test__the_allowlisted_identity_field_is_still_honored_alongside_unknown_extra_fields()
 {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": true, "subtitles": []}));
    let resp = post_search(
        &relay,
        &json!({"imdb_id": "0133093", "languages": "en", "novel_param_42_7": "ignored"}),
    )
    .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert!(search_queries(&relay)[0].contains("imdb_id=tt0133093"));
}

// ---- added for the port ----

/// An anomalous 200 is an error, never an empty result, so the response
/// cache does not store it and the next search asks `SubDL` again. (Elixir
/// answers it 500 through `handle_subtitles_request/2`'s catch-all.)
#[tokio::test]
async fn subdl_anomaly_is_error_not_empty() {
    let relay = relay().await;
    relay
        .upstream
        .on("GET", SEARCH, 200, "<html>Just a moment...</html>");
    let body = json!({"imdb_id": "0133093"});
    for _ in 0..2 {
        let resp = post_search(&relay, &body).await;
        assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    assert_eq!(search_queries(&relay).len(), 2);
}

#[tokio::test]
async fn download_never_sends_key_to_dl_host() {
    let relay = relay().await;
    archive_on(&relay, "/subtitle/1-2.zip", 200, zip(&[("m.srt", b"x")]));
    let id = file_id::encode("/subtitle/1-2.zip");
    let resp = relay.get(&format!("/api/v1/subtitles/download/{id}")).await;
    assert_eq!(resp.status, StatusCode::OK);
    let requests = relay.upstream.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path_and_query, "/subtitle/1-2.zip");
    for (name, value) in &requests[0].headers {
        let value = String::from_utf8_lossy(value.as_bytes());
        assert!(!value.contains("test_key"), "{name}: {value}");
    }
    assert!(requests[0].body.is_empty());
}

#[tokio::test]
async fn health_reports_subtitles_configured() {
    let relay = relay().await;
    assert_eq!(
        relay.get("/health").await.json()["subtitles_configured"],
        true
    );
    let relay = TestRelay::new().await;
    assert_eq!(
        relay.get("/health").await.json()["subtitles_configured"],
        false
    );
}

/// A genuine empty result is cached for an hour, not the search TTL: the
/// cache layer reads the route's `{"subtitles": []}` as `Plug.Cache.put_opts`
/// does.
#[tokio::test]
async fn an_empty_search_result_is_cached_for_an_hour() {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": false, "error": "not found"}));
    let params = json!({"imdb_id": "0133093"});
    let resp = post_search(&relay, &params).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), r#"{"subtitles":[]}"#);
    let key = subtitle_search_cache_key(&body_fingerprint(&params), SUBTITLE_WIRE_FORMAT_VERSION);
    let entry = relay.state.cache.get(&key).await.expect("a cached search");
    assert_eq!(entry.ttl_ms, 3_600_000);

    // Served from the cache: SubDL is asked once.
    assert_eq!(post_search(&relay, &params).await.status, StatusCode::OK);
    assert_eq!(search_queries(&relay).len(), 1);
}

/// Without `PHX_HOST` the URL is built from the request: `http`, the `Host`
/// header's host, and its port or 80.
#[tokio::test]
async fn download_url_without_phx_host_uses_the_request_host() {
    let relay = TestRelay::with_env(&[("SUBDL_API_KEY", "test_key")]).await;
    let id = file_id::encode("/subtitle/1-2.zip");
    for (host, base) in [
        ("localhost:4001", "http://localhost:4001"),
        ("relay.local", "http://relay.local:80"),
    ] {
        let resp = relay
            .request(
                Request::get(format!("/api/v1/subtitles/download-url/{id}"))
                    .header("host", host)
                    .body(HttpBody::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(
            resp.json()["download_url"],
            format!("{base}/api/v1/subtitles/download/{id}")
        );
    }
}

/// A body the router passes through unread leaves `body_params` unfetched,
/// and the Elixir handler raises reading it: Plug's 500, no upstream call.
#[tokio::test]
async fn a_search_with_an_octet_stream_body_is_a_500() {
    let relay = relay().await;
    let resp = relay
        .request(
            Request::post("/api/v1/subtitles/search")
                .header("content-type", "application/octet-stream")
                .body(HttpBody::from("x"))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
    assert!(relay.upstream.requests().is_empty());
}

#[tokio::test]
async fn search_metrics_count_ok_and_error() {
    let relay = relay().await;
    search_json(&relay, 200, &json!({"status": true, "subtitles": []}));
    post_search(&relay, &json!({"imdb_id": "1"})).await;
    post_search(&relay, &json!({"languages": "en"})).await;
    let metrics = relay.get("/metrics").await.text();
    assert!(metrics.contains(r#"metadata_relay_requests_total{service="subdl",status="ok"} 1"#));
    assert!(metrics.contains(r#"metadata_relay_requests_total{service="subdl",status="error"} 1"#));
}

#[tokio::test]
async fn an_id_with_a_malformed_escape_is_an_invalid_id() {
    // Pinned relay (Bandit, SUBDL_API_KEY set): `URI.decode/1` keeps the
    // escape, and the id does not decode, for both routes and `%ff` too.
    let relay = relay().await;
    for path in [
        "/api/v1/subtitles/download/%zz",
        "/api/v1/subtitles/download/a%2",
        "/api/v1/subtitles/download/%ff",
        "/api/v1/subtitles/download-url/%zz",
    ] {
        let resp = relay.get(path).await;
        assert_eq!(resp.status, 400, "{path}");
        assert_eq!(resp.text(), r#"{"error":"Invalid subtitle id"}"#, "{path}");
    }
    assert!(relay.upstream.requests().is_empty());
}

#[tokio::test]
async fn an_id_is_percent_decoded_once() {
    // One `URI.decode/1`: `%2541` is `%41`, not `A`, so a valid id with its
    // first character written that way is no longer valid.
    let relay = relay().await;
    let id = file_id::encode("/subtitle/3602674-8520054.zip");
    let ok = relay
        .get(&format!("/api/v1/subtitles/download-url/{id}"))
        .await;
    assert_eq!(ok.status, 200, "{}", ok.text());
    let first = id.as_bytes()[0];
    let escaped = format!("%25{first:02X}{}", &id[1..]);
    let resp = relay
        .get(&format!("/api/v1/subtitles/download-url/{escaped}"))
        .await;
    assert_eq!(resp.status, 400);
    assert_eq!(resp.text(), r#"{"error":"Invalid subtitle id"}"#);
    // A single escape of the same character decodes to the valid id.
    let once = format!("%{first:02X}{}", &id[1..]);
    let resp = relay
        .get(&format!("/api/v1/subtitles/download-url/{once}"))
        .await;
    assert_eq!(resp.status, 200);
}

#[tokio::test]
async fn a_large_archive_is_unwrapped_off_the_async_workers() {
    let relay = relay().await;
    // 19 MB that inflates slowly enough to show (pseudo-random text).
    let mut content = Vec::with_capacity(19_000_000);
    let mut x: u32 = 1;
    while content.len() < 19_000_000 {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        content.push(b'a' + u8::try_from((x >> 16) % 26).unwrap());
    }
    archive_on(&relay, ARCHIVE, 200, zip(&[("movie.srt", &content)]));
    let id = b64(ARCHIVE);
    let (result, took, stall) =
        support::with_stall(handler::download(&relay.state, id.as_bytes())).await;
    let (name, bytes) = result.unwrap();
    assert_eq!(name, "movie.srt");
    assert_eq!(bytes.len(), content.len());
    assert!(
        stall < took / 2,
        "the runtime stalled {stall:?} of {took:?}: unwrap ran inline"
    );
}
