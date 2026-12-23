//! `update_check_test.exs`, plus the changeset's field order, `Version`
//! parsing and ordering, and the poller job.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use crate::support;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{NaiveDate, TimeZone as _, Utc};
use mydia_relay::db::entities::update_checks as checks;
use mydia_relay::jobs::Jobs;
use mydia_relay::update_check::releases::{self, Latest, RefreshError, Release};
use mydia_relay::update_check::{self, Field, RecordError, version::Version};
use sea_orm::{EntityTrait as _, PaginatorTrait as _};
use serde_json::{Value, json};
use support::{TestRelay, TestResponse};

fn install_a() -> String {
    "a".repeat(64)
}

fn install_b() -> String {
    "b".repeat(64)
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "reads as a call with a json! literal"
)]
fn check(overrides: Value) -> Value {
    let mut base = json!({
        "install_id": install_a(),
        "version": "0.16.0",
        "arch": "x86_64",
        "db": "sqlite"
    });
    for (k, v) in overrides.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

async fn post(relay: &TestRelay, body: &Value) -> TestResponse {
    relay
        .request(
            Request::post("/update-check")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
}

async fn count(relay: &TestRelay) -> u64 {
    checks::Entity::find()
        .count(relay.state.db.conn())
        .await
        .unwrap()
}

fn at(y: i32, m: u32, d: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, 9, 0, 0).unwrap()
}

fn rel(version: &str, url: &str) -> Release {
    Release {
        version: version.to_owned(),
        url: json!(url),
    }
}

fn release(tag: &str, draft: bool, prerelease: bool) -> Value {
    json!({"tag_name": tag, "draft": draft, "prerelease": prerelease,
           "html_url": format!("https://example.test/{tag}")})
}

// ---- record/2 ----

#[tokio::test]
async fn update_check_test__record_keeps_one_row_per_install_per_week_holding_the_latest_check() {
    let relay = TestRelay::new().await;
    let db = &relay.state.db;
    let monday = at(2026, 10, 12);
    let friday = at(2026, 10, 16);
    let next_week = at(2026, 10, 19);

    update_check::record(db, &check(json!({})), monday)
        .await
        .unwrap();
    update_check::record(db, &check(json!({"version": "0.16.1"})), friday)
        .await
        .unwrap();
    update_check::record(db, &check(json!({"install_id": install_b()})), friday)
        .await
        .unwrap();
    update_check::record(db, &check(json!({})), next_week)
        .await
        .unwrap();

    let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    assert_eq!(
        update_check::weekly_counts(db, 12).await.unwrap(),
        vec![(d(2026, 10, 19), 1), (d(2026, 10, 12), 2)]
    );
    assert_eq!(
        update_check::breakdown(db, d(2026, 10, 12), Field::Version)
            .await
            .unwrap(),
        vec![("0.16.0".to_owned(), 1), ("0.16.1".to_owned(), 1)]
    );
}

#[tokio::test]
async fn update_check_test__record_rejects_anything_that_is_not_the_documented_shape() {
    let relay = TestRelay::new().await;
    for bad in [
        json!({"install_id": "not-hex"}),
        json!({"install_id": "A".repeat(64)}),
        json!({"version": "latest"}),
        json!({"arch": "x86 64; rm -rf"}),
        json!({"db": "mysql"}),
        json!({"version": 16}),
    ] {
        let result = update_check::record(&relay.state.db, &check(bad.clone()), Utc::now()).await;
        assert!(matches!(result, Err(RecordError::Invalid(_))), "{bad}");
    }
    assert_eq!(count(&relay).await, 0);
}

#[tokio::test]
async fn update_check_test__record_ignores_fields_it_does_not_know() {
    let relay = TestRelay::new().await;
    update_check::record(
        &relay.state.db,
        &check(json!({"hostname": "nas.local"})),
        Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(count(&relay).await, 1);
}

#[tokio::test]
async fn record_stores_the_week_as_the_monday_and_checked_at_to_the_second() {
    let relay = TestRelay::new().await;
    // A Sunday: its ISO week started on Monday the 12th.
    let sunday = Utc.with_ymd_and_hms(2026, 10, 18, 23, 59, 59).unwrap()
        + chrono::Duration::milliseconds(900);
    let row = update_check::record(&relay.state.db, &check(json!({})), sunday)
        .await
        .unwrap();
    assert_eq!(row.week, "2026-10-12");
    let stored = checks::Entity::find()
        .one(relay.state.db.conn())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.week, "2026-10-12");
    assert_eq!(
        stored.checked_at.get(),
        Utc.with_ymd_and_hms(2026, 10, 18, 23, 59, 59).unwrap()
    );
}

/// Every case is `Record.changeset/2`'s `Keyword.keys(errors) |> Enum.uniq`
/// from a run against Elixir at the pin.
#[tokio::test]
async fn invalid_fields_come_in_changeset_error_order() {
    let relay = TestRelay::new().await;
    let cases: Vec<(Value, Vec<&str>)> = vec![
        (
            json!({"db": "mysql", "arch": "a b", "version": "x", "install_id": "zz"}),
            vec!["db", "arch", "version", "install_id"],
        ),
        (
            json!({"db": 5, "arch": 5, "version": 5, "install_id": 5}),
            vec!["install_id", "version", "arch", "db"],
        ),
        (
            json!({"db": 5, "version": "x", "install_id": null}),
            vec!["version", "install_id", "db"],
        ),
        (
            json!({"install_id": "", "version": "  "}),
            vec!["install_id", "version"],
        ),
        (json!({"version": "1".repeat(65)}), vec!["version"]),
        (
            json!({"version": format!("1.0.0-{}", "a".repeat(70))}),
            vec!["version"],
        ),
        (
            json!({"arch": "a".repeat(65), "db": null}),
            vec!["arch", "db"],
        ),
        (
            json!({"arch": true, "db": ["sqlite"], "version": {"a": 1}}),
            vec!["version", "arch", "db"],
        ),
        (
            json!({"install_id": "A", "version": 1.5}),
            vec!["install_id", "version"],
        ),
        (
            json!({"install_id": "g", "arch": "é", "db": "Sqlite", "version": "1.0.0+"}),
            vec!["db", "arch", "version", "install_id"],
        ),
        (
            json!({"install_id": format!("{}\n", "a".repeat(63))}),
            vec!["install_id"],
        ),
        (json!({"version": "1.0.0 "}), vec!["version"]),
    ];
    for (overrides, expected) in cases {
        let mut params = check(json!({}));
        for (k, v) in overrides.as_object().unwrap() {
            params[k] = v.clone();
        }
        let got = update_check::record(&relay.state.db, &params, Utc::now()).await;
        assert_eq!(got, Err(RecordError::Invalid(expected)), "{overrides}");
    }
    // Nothing sent at all: every field is required.
    assert_eq!(
        update_check::record(&relay.state.db, &json!({}), Utc::now()).await,
        Err(RecordError::Invalid(vec![
            "install_id",
            "version",
            "arch",
            "db"
        ]))
    );
    // "postgres" is the other database.
    update_check::record(
        &relay.state.db,
        &check(json!({"db": "postgres"})),
        Utc::now(),
    )
    .await
    .unwrap();
}

// ---- POST /update-check ----

fn offered() -> Latest {
    Latest {
        stable: Some(rel("0.16.1", "https://example.test/v0.16.1")),
        any: Some(rel("0.17.0-beta.2", "https://example.test/v0.17.0-beta.2")),
    }
}

#[tokio::test]
async fn update_check_test__post_records_the_check_and_offers_the_newest_stable_release_to_a_stable_install()
 {
    let relay = TestRelay::new().await;
    relay.state.releases.put(offered());

    let resp = post(&relay, &check(json!({}))).await;

    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        resp.json(),
        json!({"latest_version": "0.16.1", "release_url": "https://example.test/v0.16.1"})
    );
    assert_eq!(
        resp.headers["content-type"],
        "application/json; charset=utf-8"
    );
    let rows = checks::Entity::find()
        .all(relay.state.db.conn())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].install_id, install_a());
    assert_eq!(rows[0].db, "sqlite");
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_update_checks_total 1")
    );
}

#[tokio::test]
async fn update_check_test__post_offers_the_newest_release_of_any_kind_to_a_beta_install() {
    let relay = TestRelay::new().await;
    relay.state.releases.put(offered());

    let resp = post(&relay, &check(json!({"version": "0.17.0-beta.1"}))).await;

    assert_eq!(resp.json()["latest_version"], "0.17.0-beta.2");
}

#[tokio::test]
async fn update_check_test__post_answers_with_nulls_while_no_release_is_known() {
    let relay = TestRelay::new().await;

    let resp = post(&relay, &check(json!({}))).await;

    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), r#"{"latest_version":null,"release_url":null}"#);
}

#[tokio::test]
async fn update_check_test__post_rejects_an_invalid_body_without_recording_it() {
    let relay = TestRelay::new().await;

    let resp = post(&relay, &check(json!({"db": "mysql"}))).await;

    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.json()["fields"], json!(["db"]));
    assert_eq!(
        resp.text(),
        r#"{"error":"Validation failed","fields":["db"]}"#
    );
    assert_eq!(count(&relay).await, 0);
    assert!(
        !relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_update_checks_total")
    );
}

#[tokio::test]
async fn post_without_a_body_names_every_field() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(Request::post("/update-check").body(Body::empty()).unwrap())
        .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.text(),
        r#"{"error":"Validation failed","fields":["install_id","version","arch","db"]}"#
    );
}

#[tokio::test]
async fn post_answers_a_validated_check_when_the_write_fails() {
    let relay = TestRelay::new().await;
    relay.state.releases.put(offered());
    // The table is gone: storage trouble is ours, the answer still comes.
    sea_orm::ConnectionTrait::execute_unprepared(relay.state.db.conn(), "DROP TABLE update_checks")
        .await
        .unwrap();

    let resp = post(&relay, &check(json!({"version": "0.17.0-beta.1"}))).await;

    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json()["latest_version"], "0.17.0-beta.2");
}

#[tokio::test]
async fn post_offers_a_release_url_that_is_not_a_string_as_it_is() {
    let relay = TestRelay::new().await;
    relay.state.releases.put(Latest {
        stable: Some(Release {
            version: "1.0.0".to_owned(),
            url: Value::Null,
        }),
        any: None,
    });
    let resp = post(&relay, &check(json!({}))).await;
    assert_eq!(
        resp.text(),
        r#"{"latest_version":"1.0.0","release_url":null}"#
    );
}

// ---- Releases.parse/1 ----

#[test]
fn update_check_test__parse_considers_only_v_prefixed_server_releases_and_skips_drafts() {
    let list = vec![
        release("plugins-v2026.10.3", false, false),
        release("metadata-relay-v0.20.0", false, false),
        release("cardigann-guest-b5f4a2a9d0948caa", false, true),
        release("v0.18.0", true, false),
        release("v0.17.0-beta.2", false, true),
        release("v0.17.0-beta.10", false, true),
        release("v0.16.0", false, false),
        release("v0.9.0", false, false),
    ];
    let latest = releases::parse(&list).unwrap();
    assert_eq!(
        latest.stable,
        Some(rel("0.16.0", "https://example.test/v0.16.0"))
    );
    assert_eq!(latest.any.unwrap().version, "0.17.0-beta.10");
}

#[test]
fn update_check_test__parse_a_stable_release_outranks_its_own_betas_for_a_beta_install() {
    let latest = releases::parse(&[
        release("v0.17.0-beta.2", false, false),
        release("v0.17.0", false, false),
    ])
    .unwrap();
    assert_eq!(latest.any.unwrap().version, "0.17.0");
}

#[test]
fn update_check_test__parse_an_empty_list_knows_nothing() {
    assert_eq!(releases::parse(&[]).unwrap(), Latest::default());
}

#[test]
fn parse_follows_the_generator_patterns_and_the_tag_regex() {
    let list = vec![
        json!("not a map"),
        json!({"tag_name": "v9.0.0"}),                   // no draft key
        json!({"tag_name": "v9.0.0", "draft": null}),    // not false
        json!({"tag_name": "v9.0.0", "draft": "false"}), // not false
        json!({"tag_name": "v9.0", "draft": false}),     // two numbers
        json!({"tag_name": "V9.0.0", "draft": false}),   // capital V
        json!({"tag_name": "v9.0.0-", "draft": false}),  // empty pre-release
        json!({"tag_name": "v9.0.0+build", "draft": false}), // build is not in the regex
        json!({"tag_name": "v9.0.0-a_b", "draft": false}), // underscore
        json!({"tag_name": "v1.0.0-01", "draft": false}), // regex ok, Version.parse not
        json!({"tag_name": "v01.0.0", "draft": false}),  // leading zero
        json!({"tag_name": "v1.2.3", "draft": false, "html_url": 7}),
        json!({"tag_name": "v1.2.3", "draft": false, "html_url": "second"}), // equal: first wins
    ];
    let latest = releases::parse(&list).unwrap();
    assert_eq!(
        latest.stable,
        Some(Release {
            version: "1.2.3".to_owned(),
            url: json!(7)
        })
    );
    assert_eq!(latest.any, latest.stable);
}

#[test]
fn parse_a_tag_that_is_not_a_string_makes_the_refresh_raise() {
    let list = vec![json!({"tag_name": 5, "draft": false})];
    assert!(matches!(
        releases::parse(&list),
        Err(RefreshError::Raised(_))
    ));
    // A draft is skipped by the generator before its tag is looked at.
    let list = vec![json!({"tag_name": 5, "draft": true})];
    assert_eq!(releases::parse(&list).unwrap(), Latest::default());
}

// ---- Version ----

/// From `Version.parse/1` at the pin's Elixir.
#[test]
fn version_parse_matches_elixir() {
    let ok = [
        "1.0.0",
        "0.0.0-0",
        "1.0.0-beta.1",
        "1.0.0-rc.-1",
        "1.0.0--",
        "1.0.0-0a",
        "10.20.30-alpha.-.1",
        "1.0.0+x",
        "1.0.0+a.b-c",
        "1.0.0+01",
        "1.0.0-0.0",
    ];
    let bad = [
        "01.0.0",
        "1.0.0-01",
        "1.0.0-beta..1",
        "1.0.0-",
        "1.0.0-a_b",
        "1.00.0",
        "1.0.0-é",
        "1.0.0+",
        "1.0.0+a..b",
        "1.0.0+a b",
        "1.0.0+a+b",
        "1.0.0-+a",
        "1.0.0-a+",
        "1.0",
        "1.0.0.0",
        " 1.0.0",
        "1.0.0\n",
        "1.0.0-a.b.",
        "1.0.0-.a",
        "+1",
        "-1.0.0",
        "1.0.0-00",
        "latest",
        "",
    ];
    for v in ok {
        assert!(Version::parse(v).is_some(), "{v}");
    }
    for v in bad {
        assert!(Version::parse(v).is_none(), "{v}");
    }
}

/// From `Version.compare/2` at the pin's Elixir: `(a, b, a < b)`.
#[test]
fn version_compare_matches_elixir() {
    use std::cmp::Ordering::{Greater, Less};
    let cases = [
        ("1.0.0-alpha", "1.0.0-alpha.1", Less),
        ("1.0.0-alpha.1", "1.0.0-alpha.beta", Less),
        ("1.0.0-1", "1.0.0-a", Less),
        ("1.0.0-a", "1.0.0-B", Greater),
        ("1.0.0-beta.2", "1.0.0-beta.10", Less),
        ("1.0.0", "1.0.0-rc.1", Greater),
        ("1.10.0", "1.9.0", Greater),
    ];
    for (a, b, expected) in cases {
        let (a, b) = (Version::parse(a).unwrap(), Version::parse(b).unwrap());
        assert_eq!(a.cmp(&b), expected);
    }
    // Numbers of any size.
    let big = Version::parse("99999999999999999999999999.0.0").unwrap();
    let small = Version::parse("100000000000000000000.0.0").unwrap();
    assert_eq!(big.cmp(&small), Greater);
}

// ---- Releases.refresh/0 ----

#[tokio::test]
async fn update_check_test__refresh_stores_the_parsed_answer() {
    let relay = TestRelay::new().await;
    relay.upstream.on(
        "GET",
        "/?per_page=50",
        200,
        json!([release("v0.16.0", false, false)]).to_string(),
    );
    // GitHub answers JSON.
    relay.upstream.on_fn("GET", "/?per_page=50", |_| {
        (
            200,
            vec![("content-type".to_owned(), "application/json".to_owned())],
            json!([release("v0.16.0", false, false)]).to_string().into(),
        )
    });

    relay
        .state
        .releases
        .refresh(&relay.state.upstreams.github)
        .await
        .unwrap();

    assert_eq!(
        relay
            .state
            .releases
            .latest_for(Some("0.15.0"))
            .unwrap()
            .version,
        "0.16.0"
    );
    let requests = relay.upstream.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path_and_query, "/?per_page=50");
    assert_eq!(requests[0].headers["accept"], "application/vnd.github+json");
}

#[tokio::test]
async fn update_check_test__refresh_keeps_the_previous_answer_when_github_fails() {
    let relay = TestRelay::new().await;
    relay.state.releases.put(Latest {
        stable: Some(rel("0.16.0", "u")),
        any: None,
    });
    relay.upstream.on("GET", "/?per_page=50", 503, "{}");

    let result = relay
        .state
        .releases
        .refresh(&relay.state.upstreams.github)
        .await;

    assert_eq!(result, Err(RefreshError::Http(503)));
    assert_eq!(
        relay
            .state
            .releases
            .latest_for(Some("0.15.0"))
            .unwrap()
            .version,
        "0.16.0"
    );
    // The client does not retry (`retry: false`).
    assert_eq!(relay.upstream.requests().len(), 1);
}

#[tokio::test]
async fn refresh_keeps_the_previous_answer_for_a_body_that_is_not_a_list() {
    let relay = TestRelay::new().await;
    relay.state.releases.put(Latest {
        stable: Some(rel("0.16.0", "u")),
        any: None,
    });
    relay.upstream.on_fn("GET", "/?per_page=50", |_| {
        (
            200,
            vec![("content-type".to_owned(), "application/json".to_owned())],
            r#"{"message":"rate limited"}"#.into(),
        )
    });
    let result = relay
        .state
        .releases
        .refresh(&relay.state.upstreams.github)
        .await;
    assert_eq!(result, Err(RefreshError::Http(200)));
    assert!(relay.state.releases.latest().is_none());
    assert_eq!(
        relay
            .state
            .releases
            .latest_for(Some("0.15.0"))
            .unwrap()
            .version,
        "0.16.0"
    );
}

// ---- the poller job ----

#[tokio::test]
async fn register_jobs_schedules_the_releases_poller_hourly() {
    let relay = TestRelay::new().await;
    let mut jobs = Jobs::new();
    mydia_relay::register_jobs(&relay.state, &mut jobs);
    assert!(
        jobs.names().contains(&"releases_poller"),
        "{:?}",
        jobs.names()
    );
    assert_eq!(releases::REFRESH_INTERVAL, Duration::from_hours(1));
    // Test never polls (`releases_refresh_ms: nil`).
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(relay.upstream.requests().is_empty());
    jobs.shutdown().await;
}

#[tokio::test]
async fn the_releases_poller_reads_github_as_soon_as_it_starts() {
    let relay = TestRelay::with_env(&[("MYDIA_RELAY_ENV", "dev")]).await;
    relay.upstream.on_fn("GET", "/?per_page=50", |_| {
        (
            200,
            vec![("content-type".to_owned(), "application/json".to_owned())],
            json!([release("v0.16.0", false, false)]).to_string().into(),
        )
    });
    assert!(relay.state.releases.latest().is_none());
    let mut jobs = Jobs::new();
    mydia_relay::register_jobs(&relay.state, &mut jobs);
    let mut known = None;
    for _ in 0..100 {
        known = relay.state.releases.latest();
        if known.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    jobs.shutdown().await;
    assert_eq!(known.unwrap().version, "0.16.0");
}
