//! Cardigann login (`login:` methods, post-login checks, stored sessions) and
//! FlareSolverr clearance against a fake tracker and a fake FlareSolverr.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::items_after_statements,
    clippy::field_reassign_with_default,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use common::{FakeServer, RequestRecord};
use mydia_core::clock::Clock as _;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_indexers::SearchAllOptions;
use mydia_indexers::adapters::SearchOptions;
use mydia_indexers::adapters::cardigann::{
    CardigannConfig, FlareSolverrOptions, search_defined, search_defined_with_session,
};
use mydia_indexers::cardigann::flaresolverr::FlareSolverrSettings;
use mydia_indexers::cardigann::login::{self, LoginBegin};
use mydia_indexers::cardigann::parse_definition;
use mydia_indexers::definitions::Definitions;
use mydia_indexers::entities::{cardigann_definitions, cardigann_search_sessions};
use mydia_indexers::login_flow::{IndexerLoginAnswers, IndexerLoginStatus};
use mydia_indexers::service::IndexersService;
use mydia_net::Client;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

const RESULTS_PAGE: &str = r#"<html><body><a href="/logout">Log out</a><table>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/1">The Matrix 1999 1080p BluRay x264</a></td>
  <td class="dl"><a href="/download/1.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">42</td>
</tr>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/2">The Matrix Reloaded 2003 1080p BluRay x264</a></td>
  <td class="dl"><a href="/download/2.torrent">dl</a></td>
  <td class="size">512 MB</td>
  <td class="seed">7</td>
</tr>
</table></body></html>"#;

const RENDERED_PAGE: &str = r#"<html><body><table>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/9">The Matrix Rendered 1080p BluRay x264</a></td>
  <td class="dl"><a href="/download/9.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">12</td>
</tr>
</table></body></html>"#;

const LOGIN_FORM_PAGE: &str = r#"<html><head><meta name="csrf-token" content="meta-token"></head><body>
<form action="/login/do" method="post">
  <input type="hidden" name="csrf" value="xyz">
  <input id="username" name="username" type="text">
  <input id="password" name="password" type="password">
  <input type="checkbox" name="remember" value="1">
  <input type="checkbox" name="remembered" value="1" checked>
  <button type="submit">Log in</button>
</form></body></html>"#;

const LOGGED_IN_PAGE: &str = r#"<html><body><a href="/logout">Log out</a></body></html>"#;
const LOGGED_OUT_PAGE: &str = r"<html><body>Please sign in</body></html>";

fn html(status: u16, body: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    (
        status,
        vec![(
            "content-type".to_owned(),
            "text/html; charset=utf-8".to_owned(),
        )],
        body.as_bytes().to_vec(),
    )
}

fn redirect(location: &str, cookies: &[&str]) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut headers = vec![("location".to_owned(), location.to_owned())];
    for cookie in cookies {
        headers.push(("set-cookie".to_owned(), (*cookie).to_owned()));
    }
    (302, headers, Vec::new())
}

fn cookie_of<'a>(request: &'a RequestRecord, name: &str) -> Option<&'a str> {
    let header = request.headers.get("cookie")?;
    header
        .split(';')
        .map(str::trim)
        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
}

/// A fake tracker that authenticates `user`/`pass` into the `session=fresh`
/// cookie and answers searches only to a logged-in visitor.
fn login_tracker() -> impl Fn(&RequestRecord) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync
{
    |request: &RequestRecord| match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/login") => html(200, LOGIN_FORM_PAGE),
        ("POST", "/login/do") => {
            let logged_in = request.body.contains("username=user")
                && request.body.contains("password=pass")
                && (request.body.contains("csrf=meta-token") || request.body.contains("csrf=xyz"));
            if logged_in {
                redirect("/", &["session=fresh; Path=/; HttpOnly"])
            } else {
                html(
                    200,
                    r#"<html><body><div class="error"><span class="msg">Bad credentials</span></div></body></html>"#,
                )
            }
        }
        ("GET", "/") => {
            if cookie_of(request, "session") == Some("fresh") {
                html(200, LOGGED_IN_PAGE)
            } else {
                html(200, LOGGED_OUT_PAGE)
            }
        }
        ("GET", path) if path.starts_with("/search") => {
            if cookie_of(request, "session") == Some("fresh") {
                html(200, RESULTS_PAGE)
            } else {
                redirect("/login", &[])
            }
        }
        _ => FakeServer::text(404, "not found"),
    }
}

fn definition_yaml(base: &str, login_yaml: &str) -> String {
    format!(
        r#"---
id: fakelogin
name: FakeLoginTracker
description: A fake tracker behind a login
language: en-US
type: private
encoding: UTF-8
links:
  - {base}/
{login_yaml}caps:
  categorymappings:
    - {{id: "10", cat: "Movies/HD", desc: "HD"}}
  modes:
    search: [q]
search:
  paths:
    - path: search/{{{{ .Keywords }}}}
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
  rows:
    selector: "table tr.row"
  fields:
    category:
      selector: td.cat
    title:
      selector: td.title
    download:
      selector: td.dl a
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#
    )
}

const FORM_LOGIN: &str = r##"login:
  method: form
  path: login
  submitpath: login/do
  selectors: true
  inputs:
    "#username": "{{ .Config.username }}"
    "#password": "{{ .Config.password }}"
  selectorinputs:
    csrf:
      selector: 'meta[name="csrf-token"]'
      attribute: content
  error:
    - selector: div.error
      message:
        selector: span.msg
  test:
    path: /
    selector: a[href="/logout"]
"##;

async fn insert_definition(
    db: &TestDb,
    base: &str,
    yaml: &str,
    config: Value,
    flaresolverr: (bool, bool),
) -> cardigann_definitions::Model {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let model = cardigann_definitions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        indexer_id: Set("fakelogin".to_owned()),
        name: Set("FakeLoginTracker".to_owned()),
        description: Set(None),
        language: Set(Some("en-US".to_owned())),
        r#type: Set("private".to_owned()),
        encoding: Set(Some("UTF-8".to_owned())),
        links: Set(json!({"default": format!("{base}/")}).to_string()),
        capabilities: Set(json!({}).to_string()),
        definition: Set(yaml.to_owned()),
        schema_version: Set("v11".to_owned()),
        enabled: Set(true),
        config: Set(Some(config.to_string())),
        last_synced_at: Set(Some(UtcSeconds::new(now))),
        inserted_at: Set(UtcSeconds::new(now)),
        updated_at: Set(UtcSeconds::new(now)),
        health_status: Set(Some("unknown".to_owned())),
        last_health_check_at: Set(None),
        last_successful_query_at: Set(None),
        consecutive_failures: Set(Some(0)),
        flaresolverr_required: Set(Some(flaresolverr.0)),
        flaresolverr_enabled: Set(Some(flaresolverr.1)),
        active_link: Set(None),
        link_status: Set(None),
        in_library: Set(true),
    };
    model.insert(db.db().conn()).await.unwrap()
}

async fn insert_session(db: &TestDb, definition: &cardigann_definitions::Model, cookies: &[&str]) {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    cardigann_search_sessions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        cardigann_definition_id: Set(definition.id),
        cookies: Set(serde_json::to_string(cookies).unwrap()),
        expires_at: Set(None),
        inserted_at: Set(UtcSeconds::new(now)),
        updated_at: Set(UtcSeconds::new(now)),
    }
    .insert(db.db().conn())
    .await
    .unwrap();
}

async fn stored_cookies(
    db: &TestDb,
    definition: &cardigann_definitions::Model,
) -> Option<Vec<String>> {
    let row = cardigann_search_sessions::Entity::find()
        .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(definition.id))
        .one(db.db().conn())
        .await
        .unwrap()?;
    Some(serde_json::from_str(&row.cookies).unwrap())
}

async fn health_status(db: &TestDb, definition: &cardigann_definitions::Model) -> String {
    cardigann_definitions::Entity::find_by_id(definition.id)
        .one(db.db().conn())
        .await
        .unwrap()
        .unwrap()
        .health_status
        .unwrap_or_default()
}

fn search_config(name: &str, definition_config: Value) -> CardigannConfig {
    CardigannConfig::new(name, Some(definition_config))
}

#[tokio::test]
async fn cardigann_cookie_login_uses_the_pasted_cookie_header() {
    let net = Client::direct();
    let tracker = FakeServer::start(FakeServer::handler(login_tracker())).await;
    let yaml = definition_yaml(
        &tracker.base,
        "login:\n  method: cookie\n  test:\n    path: /\n    selector: a[href=\"/logout\"]\n",
    );
    let parsed = parse_definition(&yaml).unwrap();

    let LoginBegin::Session(session) =
        login::begin(&net, &parsed, &json!({"cookie": "uid=7; pass=abc"}), None)
            .await
            .unwrap()
    else {
        panic!("cookie login never waits for a person");
    };
    assert_eq!(
        session.cookies,
        vec!["pass=abc".to_owned(), "uid=7".to_owned()]
    );

    let error = login::begin(&net, &parsed, &json!({}), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Paste the Cookie header from a logged-in browser into this indexer's cookie setting"
    );
    assert!(tracker.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cardigann_get_and_post_logins_send_credentials_and_check_the_logged_in_page() {
    let net = Client::direct();
    // GET: the credentials ride the query string, the cookie jar follows the
    // redirect to the logged-in page.
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/login") => {
                if request.query_value("u") == Some("user")
                    && request.query_value("p") == Some("pass")
                {
                    redirect("/", &["session=fresh; Path=/"])
                } else {
                    html(401, "<html><body>Unauthorized</body></html>")
                }
            }
            ("GET", "/") => {
                if cookie_of(request, "session") == Some("fresh") {
                    html(200, LOGGED_IN_PAGE)
                } else {
                    html(200, LOGGED_OUT_PAGE)
                }
            }
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let yaml = definition_yaml(
        &tracker.base,
        "login:\n  method: get\n  path: \"login?u={{ .Config.username }}&p={{ .Config.password }}\"\n  test:\n    path: /\n    selector: a[href=\"/logout\"]\n",
    );
    let parsed = parse_definition(&yaml).unwrap();
    let LoginBegin::Session(session) = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "pass"}),
        None,
    )
    .await
    .unwrap() else {
        panic!("get login never waits for a person");
    };
    assert_eq!(session.cookies, vec!["session=fresh".to_owned()]);

    // A 401 is a rejected login, not a malformed one.
    let error = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "wrong"}),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "The tracker rejected the login (HTTP 401)"
    );

    // POST: the credentials ride the form body.
    let tracker = FakeServer::start(FakeServer::handler(login_tracker())).await;
    let yaml = definition_yaml(
        &tracker.base,
        "login:\n  method: post\n  path: login/do\n  inputs:\n    username: \"{{ .Config.username }}\"\n    password: \"{{ .Config.password }}\"\n    csrf: xyz\n  test:\n    path: /\n    selector: a[href=\"/logout\"]\n",
    );
    let parsed = parse_definition(&yaml).unwrap();
    let LoginBegin::Session(session) = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "pass"}),
        None,
    )
    .await
    .unwrap() else {
        panic!("post login never waits for a person");
    };
    assert_eq!(session.cookies, vec!["session=fresh".to_owned()]);

    // A login test selector the logged-in page does not show fails the login.
    let yaml = definition_yaml(
        &tracker.base,
        "login:\n  method: post\n  path: login/do\n  inputs:\n    username: \"{{ .Config.username }}\"\n    password: \"{{ .Config.password }}\"\n    csrf: xyz\n  test:\n    path: /\n    selector: a[href=\"/missing\"]\n",
    );
    let parsed = parse_definition(&yaml).unwrap();
    let error = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "pass"}),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Logged in, but the tracker does not show a logged-in page"
    );
}

#[tokio::test]
async fn cardigann_form_login_scrapes_fills_and_submits_the_form() {
    let net = Client::direct();
    let tracker = FakeServer::start(FakeServer::handler(login_tracker())).await;
    let yaml = definition_yaml(&tracker.base, FORM_LOGIN);
    let parsed = parse_definition(&yaml).unwrap();
    let LoginBegin::Session(session) = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "pass"}),
        None,
    )
    .await
    .unwrap() else {
        panic!("a form login without a captcha or 2FA needs no person");
    };
    assert_eq!(session.cookies, vec!["session=fresh".to_owned()]);

    let requests = tracker.requests.lock().unwrap().clone();
    let submitted = requests
        .iter()
        .find(|request| request.method == "POST" && request.path == "/login/do")
        .expect("the form was submitted");
    // The selectorinputs value wins over the scraped hidden input, the checked
    // checkbox is kept and the unchecked one dropped.
    assert!(
        submitted.body.contains("csrf=meta-token"),
        "{}",
        submitted.body
    );
    assert!(
        submitted.body.contains("username=user"),
        "{}",
        submitted.body
    );
    assert!(
        submitted.body.contains("password=pass"),
        "{}",
        submitted.body
    );
    assert!(
        submitted.body.contains("remembered=1"),
        "{}",
        submitted.body
    );
    assert!(!submitted.body.contains("remember="), "{}", submitted.body);

    // Bad credentials surface the login error block's message.
    let error = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "wrong"}),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "Login failed: Bad credentials");
}

#[tokio::test]
async fn cardigann_form_login_uses_login_headers_seed_cookies_and_get_selector_inputs() {
    let net = Client::direct();
    // The login page is fetched with the login's own headers and seed cookies,
    // and the form posts back to its own action with `getselectorinputs`
    // appended as a query string.
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/login") => html(200, LOGIN_FORM_PAGE),
            ("POST", "/login/do") => redirect("/", &["session=fresh; Path=/"]),
            ("GET", "/") => html(200, LOGGED_IN_PAGE),
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let yaml = definition_yaml(
        &tracker.base,
        r##"login:
  method: form
  path: login
  selectors: true
  headers:
    X-Login-Agent: ["LoginUA/1.0"]
  cookies: ["seed=1"]
  inputs:
    "#username": "{{ .Config.username }}"
    "#password": "{{ .Config.password }}"
  getselectorinputs:
    token:
      selector: 'meta[name="csrf-token"]'
      attribute: content
  test:
    path: /
    selector: a[href="/logout"]
"##,
    );
    let parsed = parse_definition(&yaml).unwrap();
    let LoginBegin::Session(session) = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "pass"}),
        None,
    )
    .await
    .unwrap() else {
        panic!("no person is needed for a form without a captcha or 2FA");
    };
    // The seed cookie is part of the session the login establishes.
    assert_eq!(
        session.cookies,
        vec!["seed=1".to_owned(), "session=fresh".to_owned()]
    );

    let requests = tracker.requests.lock().unwrap().clone();
    let landing = requests
        .iter()
        .find(|request| request.method == "GET" && request.path == "/login")
        .unwrap();
    assert_eq!(
        landing.headers.get("x-login-agent").map(String::as_str),
        Some("LoginUA/1.0")
    );
    assert_eq!(
        landing.headers.get("cookie").map(String::as_str),
        Some("seed=1")
    );
    let submitted = requests
        .iter()
        .find(|request| request.method == "POST")
        .unwrap();
    assert_eq!(submitted.path, "/login/do");
    assert_eq!(submitted.query_value("token"), Some("meta-token"));
    assert!(
        submitted.body.contains("username=user"),
        "{}",
        submitted.body
    );
}

#[tokio::test]
async fn cardigann_search_renews_the_session_when_the_results_page_is_logged_out() {
    let net = Client::direct();
    // Every search answers 200, but only the second login's session gets a
    // page with the login test's selector.
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/login") => html(200, LOGIN_FORM_PAGE),
            ("POST", "/login/do") => redirect("/", &["session=fresh2; Path=/"]),
            ("GET", "/") => {
                if cookie_of(request, "session") == Some("fresh2") {
                    html(200, LOGGED_IN_PAGE)
                } else {
                    html(200, LOGGED_OUT_PAGE)
                }
            }
            ("GET", path) if path.starts_with("/search") => {
                if cookie_of(request, "session") == Some("fresh2") {
                    html(200, RESULTS_PAGE)
                } else {
                    // A 200 logged-out search page: no logout link for login.test.
                    html(200, "<html><body>Sign in to search</body></html>")
                }
            }
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let yaml = definition_yaml(&tracker.base, FORM_LOGIN);
    let parsed = parse_definition(&yaml).unwrap();
    let model = insert_definition(
        &env.db,
        &tracker.base,
        &yaml,
        json!({"username": "user", "password": "pass"}),
        (false, false),
    )
    .await;
    insert_session(&env.db, &model, &["session=fresh"]).await;
    let outcome = search_defined_with_session(
        env.db.db(),
        &net,
        &parsed,
        &model,
        &search_config(
            "FakeLoginTracker",
            json!({"username": "user", "password": "pass"}),
        ),
        "matrix",
        &SearchOptions::default(),
        env.clock.now(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
    assert_eq!(
        stored_cookies(&env.db, &model).await,
        Some(vec!["session=fresh2".to_owned()])
    );
    let logins = tracker
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path == "/login/do")
        .count();
    assert_eq!(logins, 1);
}

#[tokio::test]
async fn cardigann_form_login_pauses_for_a_captcha_and_a_two_factor_code() {
    let net = Client::direct();
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/login") => html(
                200,
                r#"<html><body>
<form action="/login/do" method="post">
  <input type="hidden" name="csrf" value="xyz">
  <input id="username" name="username" type="text">
  <input id="password" name="password" type="password">
  <input id="captchatoken" name="captcha" type="text">
  <input id="twofa" name="twofa" type="text">
  <img class="captcha" src="/captcha.png">
</form></body></html>"#,
            ),
            ("GET", "/captcha.png") => (
                200,
                vec![("content-type".to_owned(), "image/png".to_owned())],
                b"PNGDATA".to_vec(),
            ),
            ("POST", "/login/do") => {
                if request.body.contains("captcha=1234") && request.body.contains("twofa=999999") {
                    redirect("/", &["session=fresh; Path=/"])
                } else {
                    html(
                        200,
                        r#"<html><body><div class="error">Bad code</div></body></html>"#,
                    )
                }
            }
            ("GET", "/") => {
                if cookie_of(request, "session") == Some("fresh") {
                    html(200, LOGGED_IN_PAGE)
                } else {
                    html(200, LOGGED_OUT_PAGE)
                }
            }
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let yaml = definition_yaml(
        &tracker.base,
        r##"login:
  method: form
  path: login
  submitpath: login/do
  selectors: true
  inputs:
    "#username": "{{ .Config.username }}"
    "#password": "{{ .Config.password }}"
    "#twofa": "{{ .Config.2facode }}"
  captcha:
    type: image
    selector: img.captcha
    input: "#captchatoken"
  error:
    - selector: div.error
  test:
    path: /
    selector: a[href="/logout"]
"##,
    );
    let parsed = parse_definition(&yaml).unwrap();
    let LoginBegin::NeedsInput(challenge) = login::begin(
        &net,
        &parsed,
        &json!({"username": "user", "password": "pass"}),
        None,
    )
    .await
    .unwrap() else {
        panic!("an image captcha and a 2FA code need a person");
    };
    assert_eq!(challenge.fields, vec!["captcha", "2facode"]);
    assert_eq!(challenge.image.as_deref(), Some(b"PNGDATA".as_slice()));
    assert_eq!(challenge.image_type.as_deref(), Some("image/png"));

    let answers = BTreeMap::from([
        ("captcha".to_owned(), "1234".to_owned()),
        ("2facode".to_owned(), "999999".to_owned()),
    ]);
    let session = login::complete(&net, &challenge, &answers).await.unwrap();
    assert_eq!(session.cookies, vec!["session=fresh".to_owned()]);

    // The captcha answer was wrong: the error block's text is the failure.
    let answers = BTreeMap::from([
        ("captcha".to_owned(), "0000".to_owned()),
        ("2facode".to_owned(), "999999".to_owned()),
    ]);
    let error = login::complete(&net, &challenge, &answers)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Login failed: Bad code");
}

#[tokio::test]
async fn cardigann_login_rejects_an_unsupported_method() {
    let net = Client::direct();
    let tracker = FakeServer::start(FakeServer::handler(login_tracker())).await;
    let yaml = definition_yaml(&tracker.base, "login:\n  method: oneurl\n  path: x\n");
    let parsed = parse_definition(&yaml).unwrap();
    let error = login::begin(&net, &parsed, &json!({}), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Login method \"oneurl\" is not supported"
    );
    assert_eq!(error.kind_name(), "invalid_config");
}

#[tokio::test]
async fn cardigann_search_logs_in_stores_the_session_and_retries_once_when_logged_out() {
    for backend in backends() {
        let net = Client::direct();
        let tracker = FakeServer::start(FakeServer::handler(login_tracker())).await;
        let env = common::test_env(backend, &[], "").await;
        let yaml = definition_yaml(&tracker.base, FORM_LOGIN);
        let parsed = parse_definition(&yaml).unwrap();
        let model = insert_definition(
            &env.db,
            &tracker.base,
            &yaml,
            json!({"username": "user", "password": "pass"}),
            (false, false),
        )
        .await;
        let now = env.clock.now();
        let definition_config = search_config(
            "FakeLoginTracker",
            json!({"username": "user", "password": "pass"}),
        );

        // No session yet: the search logs in, stores the session and succeeds.
        let outcome = search_defined_with_session(
            env.db.db(),
            &net,
            &parsed,
            &model,
            &definition_config,
            "matrix",
            &SearchOptions::default(),
            now,
        )
        .await
        .unwrap();
        assert_eq!(outcome.results.len(), 2, "{backend:?}");
        assert_eq!(
            stored_cookies(&env.db, &model).await,
            Some(vec!["session=fresh".to_owned()])
        );
        let logins = || {
            tracker
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.path == "/login/do")
                .count()
        };
        assert_eq!(logins(), 1, "{backend:?}");
        let search_requests = || {
            tracker
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.path.starts_with("/search"))
                .count()
        };
        let searched = search_requests();

        // The stored session is reused: a second search does not log in again.
        let outcome = search_defined_with_session(
            env.db.db(),
            &net,
            &parsed,
            &model,
            &definition_config,
            "matrix",
            &SearchOptions::default(),
            now,
        )
        .await
        .unwrap();
        assert_eq!(outcome.results.len(), 2, "{backend:?}");
        assert_eq!(logins(), 1, "{backend:?}");
        assert_eq!(search_requests(), searched + 1, "{backend:?}");

        // A stale stored session is rejected by the tracker: the search logs in
        // once more and retries page 1.
        cardigann_search_sessions::Entity::delete_many()
            .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(model.id))
            .exec(env.db.db().conn())
            .await
            .unwrap();
        insert_session(&env.db, &model, &["session=stale"]).await;
        let outcome = search_defined_with_session(
            env.db.db(),
            &net,
            &parsed,
            &model,
            &definition_config,
            "matrix",
            &SearchOptions::default(),
            now,
        )
        .await
        .unwrap();
        assert_eq!(outcome.results.len(), 2, "{backend:?}");
        assert_eq!(logins(), 2, "{backend:?}");
        assert_eq!(
            stored_cookies(&env.db, &model).await,
            Some(vec!["session=fresh".to_owned()])
        );
    }
}

#[tokio::test]
async fn cardigann_search_gives_up_when_the_tracker_still_answers_logged_out() {
    let net = Client::direct();
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/login") => html(200, LOGIN_FORM_PAGE),
            ("POST", "/login/do") => redirect("/", &["session=fresh; Path=/"]),
            ("GET", "/") => html(200, LOGGED_IN_PAGE),
            ("GET", path) if path.starts_with("/search") => redirect("/login", &[]),
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let yaml = definition_yaml(&tracker.base, FORM_LOGIN);
    let parsed = parse_definition(&yaml).unwrap();
    let model = insert_definition(
        &env.db,
        &tracker.base,
        &yaml,
        json!({"username": "user", "password": "pass"}),
        (false, false),
    )
    .await;
    insert_session(&env.db, &model, &["session=fresh"]).await;
    let error = search_defined_with_session(
        env.db.db(),
        &net,
        &parsed,
        &model,
        &search_config(
            "FakeLoginTracker",
            json!({"username": "user", "password": "pass"}),
        ),
        "matrix",
        &SearchOptions::default(),
        env.clock.now(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Logged in, but FakeLoginTracker still treats searches as logged out"
    );
    assert_eq!(error.kind_name(), "authentication_failed");
}

#[tokio::test]
async fn cardigann_login_needing_a_person_parks_the_definition_as_needs_login() {
    let net = Client::direct();
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/login") => html(
                200,
                r#"<html><body><form action="/login/do" method="post">
  <input id="username" name="username" type="text">
  <input id="captcha" name="captcha" type="text">
  <img class="captcha" src="/captcha.png">
</form></body></html>"#,
            ),
            ("GET", "/captcha.png") => (
                200,
                vec![("content-type".to_owned(), "image/png".to_owned())],
                b"PNGDATA".to_vec(),
            ),
            ("GET", path) if path.starts_with("/search") => html(200, RESULTS_PAGE),
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let yaml = definition_yaml(
        &tracker.base,
        r##"login:
  method: form
  path: login
  submitpath: login/do
  selectors: true
  inputs:
    "#username": "{{ .Config.username }}"
    "#captcha": "{{ .Config.captcha }}"
  captcha:
    type: image
    selector: img.captcha
    input: "#captcha"
  test:
    path: /
    selector: a[href="/logout"]
"##,
    );
    let parsed = parse_definition(&yaml).unwrap();
    let model = insert_definition(
        &env.db,
        &tracker.base,
        &yaml,
        json!({"username": "user", "captcha": ""}),
        (false, false),
    )
    .await;

    let error = search_defined_with_session(
        env.db.db(),
        &net,
        &parsed,
        &model,
        &search_config(
            "FakeLoginTracker",
            json!({"username": "user", "captcha": ""}),
        ),
        "matrix",
        &SearchOptions::default(),
        env.clock.now(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind_name(), "login_required");
    assert_eq!(
        error.to_string(),
        "FakeLoginTracker needs someone to log in from the Indexers page"
    );
    assert_eq!(health_status(&env.db, &model).await, "needs_login");
    assert!(
        tracker
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !request.path.starts_with("/search"))
    );

    // While parked, searches report the same error and the health check
    // reports needs_login without probing the tracker.
    let error = search_defined_with_session(
        env.db.db(),
        &net,
        &parsed,
        &model,
        &search_config(
            "FakeLoginTracker",
            json!({"username": "user", "captcha": ""}),
        ),
        "matrix",
        &SearchOptions::default(),
        env.clock.now(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind_name(), "login_required");

    let definitions = Definitions::new(env.db.db().clone());
    let runtime = mydia_indexers::health::RuntimeState::new(env.clock.clone());
    let result = definitions
        .check_definition(
            &net,
            &env.config,
            &runtime,
            &model.id.0.to_string(),
            env.clock.now(),
        )
        .await
        .unwrap();
    assert!(!result.success);
    assert_eq!(result.status, "needs_login");
    assert_eq!(result.message, "Needs login");
    assert!(result.error.is_none());
    assert_eq!(health_status(&env.db, &model).await, "needs_login");
}

/// A fake FlareSolverr that answers every solve with `cf_clearance` for
/// 127.0.0.1 and the user-agent Cloudflare bound it to.
fn flare_server(rendered: &'static str) -> FakeHandlerKind {
    FakeServer::handler(move |request| {
        let body: Value = serde_json::from_str(&request.body).unwrap();
        FakeServer::json(
            200,
            &json!({
                "status": "ok",
                "message": "Challenge solved!",
                "solution": {
                    "url": body["url"],
                    "status": 200,
                    "headers": {"content-type": "text/html"},
                    "response": rendered,
                    "cookies": [
                        {"name": "cf_clearance", "value": "xyz", "domain": "127.0.0.1", "path": "/", "expires": -1}
                    ],
                    "userAgent": "SolvedUA/1.0"
                }
            }),
        )
    })
}

type FakeHandlerKind = common::FakeHandler;

fn flare_options(flare_base: &str, definition_enabled: bool) -> FlareSolverrOptions {
    FlareSolverrOptions {
        definition_enabled,
        settings: FlareSolverrSettings {
            enabled: true,
            url: Some(flare_base.to_owned()),
            timeout_ms: 5_000,
            max_timeout_ms: 5_000,
            max_concurrent: 1,
        },
    }
}

#[tokio::test]
async fn cardigann_flaresolverr_solves_a_challenge_caches_clearance_and_repeats() {
    let net = Client::direct();
    let flare = FakeServer::start(flare_server(RENDERED_PAGE)).await;
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        let cleared = cookie_of(request, "cf_clearance") == Some("xyz")
            && request.headers.get("user-agent").map(String::as_str) == Some("SolvedUA/1.0");
        if cleared {
            html(200, RESULTS_PAGE)
        } else {
            (403, Vec::new(), b"cf_clearance required".to_vec())
        }
    }))
    .await;
    let yaml = definition_yaml(&tracker.base, "");
    let parsed = parse_definition(&yaml).unwrap();
    let mut cardigann_config = search_config("FlareTracker", json!({}));
    cardigann_config.flaresolverr = Some(flare_options(&flare.base, false));

    let outcome = search_defined(
        &net,
        &parsed,
        &cardigann_config,
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
    assert!(outcome.flaresolverr_required);

    // FlareSolverr got the bare request, never cookies, to earn the clearance.
    let solves = flare.requests.lock().unwrap().clone();
    assert_eq!(solves.len(), 1);
    let solve: Value = serde_json::from_str(&solves[0].body).unwrap();
    assert_eq!(solve["cmd"], "request.get");
    assert_eq!(
        solve["url"],
        format!("{}/search/matrix?q=matrix", tracker.base)
    );
    assert!(solve.get("cookies").is_none());

    // The direct attempt was challenged; the repeat carried the clearance.
    let attempts = tracker.requests.lock().unwrap().clone();
    assert_eq!(attempts.len(), 2);
    assert!(!attempts[0].headers.contains_key("cookie"));
    assert!(
        attempts[1]
            .headers
            .get("cookie")
            .is_some_and(|cookie| cookie.contains("cf_clearance=xyz"))
    );
    assert_eq!(
        attempts[1].headers.get("user-agent").map(String::as_str),
        Some("SolvedUA/1.0")
    );

    // The clearance is cached per host: the next search goes direct.
    let outcome = search_defined(
        &net,
        &parsed,
        &cardigann_config,
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
    assert!(!outcome.flaresolverr_required);
    assert_eq!(flare.requests.lock().unwrap().len(), 1);
    assert_eq!(tracker.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn cardigann_flaresolverr_falls_back_to_the_rendered_page_and_posts_challenged_requests() {
    let net = Client::direct();
    let flare = FakeServer::start(flare_server(RENDERED_PAGE)).await;
    // This tracker answers every request as a Cloudflare challenge, so Chrome's
    // rendered page is the fallback for the repeat.
    let tracker = FakeServer::start(FakeServer::handler(|_| {
        (403, Vec::new(), b"cf_clearance required".to_vec())
    }))
    .await;
    let yaml = definition_yaml(&tracker.base, "");
    let parsed = parse_definition(&yaml).unwrap();
    let mut cardigann_config = search_config("FlareTracker", json!({}));
    cardigann_config.flaresolverr = Some(flare_options(&flare.base, true));

    let outcome = search_defined(
        &net,
        &parsed,
        &cardigann_config,
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 1);
    assert_eq!(
        outcome.results[0].title,
        "The Matrix Rendered 1080p BluRay x264"
    );
    // The clearance did not carry over, so it is not cached: the next search
    // solves again.
    search_defined(
        &net,
        &parsed,
        &cardigann_config,
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(flare.requests.lock().unwrap().len(), 2);

    // A challenged POST search is solved with FlareSolverr's request.post.
    let flare = FakeServer::start(flare_server(RENDERED_PAGE)).await;
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        let cleared = cookie_of(request, "cf_clearance") == Some("xyz")
            && request.headers.get("user-agent").map(String::as_str) == Some("SolvedUA/1.0");
        if cleared {
            html(200, RESULTS_PAGE)
        } else {
            (403, Vec::new(), b"Cloudflare challenge".to_vec())
        }
    }))
    .await;
    let yaml = definition_yaml(&tracker.base, "").replace(
        "    - path: search/{{ .Keywords }}\n      response:\n        type: html",
        "    - path: search/{{ .Keywords }}\n      method: post\n      response:\n        type: html",
    );
    let parsed = parse_definition(&yaml).unwrap();
    let mut cardigann_config = search_config("FlareTracker", json!({}));
    cardigann_config.flaresolverr = Some(flare_options(&flare.base, true));
    let outcome = search_defined(
        &net,
        &parsed,
        &cardigann_config,
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
    let solves = flare.requests.lock().unwrap().clone();
    assert_eq!(solves.len(), 1);
    let solve: Value = serde_json::from_str(&solves[0].body).unwrap();
    assert_eq!(solve["cmd"], "request.post");
    assert_eq!(solve["url"], format!("{}/search/matrix", tracker.base));
    assert_eq!(solve["postData"], "q=matrix");
}

#[tokio::test]
async fn cardigann_flaresolverr_solve_first_and_failure_text() {
    let net = Client::direct();
    let flare = FakeServer::start(flare_server(RENDERED_PAGE)).await;
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        let cleared = cookie_of(request, "cf_clearance") == Some("xyz")
            && request.headers.get("user-agent").map(String::as_str) == Some("SolvedUA/1.0");
        if cleared {
            html(200, RESULTS_PAGE)
        } else {
            (403, Vec::new(), b"Cloudflare challenge".to_vec())
        }
    }))
    .await;
    let yaml = definition_yaml(&tracker.base, "");
    let parsed = parse_definition(&yaml).unwrap();
    let mut cardigann_config = search_config("FlareTracker", json!({}));
    cardigann_config.flaresolverr = Some(flare_options(&flare.base, true));

    // An indexer flagged as needing FlareSolverr skips the doomed direct
    // request when no clearance is cached for the host.
    let outcome = search_defined(
        &net,
        &parsed,
        &cardigann_config,
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
    assert_eq!(flare.requests.lock().unwrap().len(), 1);
    let attempts = tracker.requests.lock().unwrap().clone();
    assert_eq!(attempts.len(), 1);
    assert!(
        attempts[0]
            .headers
            .get("cookie")
            .is_some_and(|cookie| cookie.contains("cf_clearance=xyz"))
    );

    // A FlareSolverr error keeps its operator-facing text.
    let flare = FakeServer::start(FakeServer::handler(|_| {
        FakeServer::json(
            500,
            &json!({
                "status": "error",
                "message": "Error: Error solving the challenge. Message: invalid cookie domain foo"
            }),
        )
    }))
    .await;
    let tracker = FakeServer::start(FakeServer::handler(|_| {
        (403, Vec::new(), b"Cloudflare challenge".to_vec())
    }))
    .await;
    let yaml = definition_yaml(&tracker.base, "");
    let parsed = parse_definition(&yaml).unwrap();
    let mut cardigann_config = search_config("FlareTracker", json!({}));
    cardigann_config.flaresolverr = Some(flare_options(&flare.base, true));
    let error = search_defined(
        &net,
        &parsed,
        &cardigann_config,
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "FlareSolverr: Chrome rejected a cookie (invalid cookie domain foo)"
    );
    assert_eq!(error.kind_name(), "connection_failed");

    // Without FlareSolverr the challenge is the configuration hint it was.
    let tracker = FakeServer::start(FakeServer::handler(|_| {
        (403, Vec::new(), b"Cloudflare challenge".to_vec())
    }))
    .await;
    let yaml = definition_yaml(&tracker.base, "");
    let parsed = parse_definition(&yaml).unwrap();
    let error = search_defined(
        &net,
        &parsed,
        &search_config("FlareTracker", json!({})),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Cloudflare protection detected. Configure FlareSolverr to access this indexer."
    );
}

fn app_state(env: &common::Env) -> AppState {
    let services = ServicesBuilder::default();
    let events = EventBus::with_clock(64, env.clock.clone());
    AppState {
        db: env.db.db().clone(),
        events,
        config: env.config.clone(),
        clock: env.clock.clone(),
        services: services.build(),
        settings: Arc::new(mydia_config::SettingsRegistry::default()),
    }
}

#[tokio::test]
async fn cardigann_search_marks_the_definition_as_requiring_flaresolverr() {
    let flare = FakeServer::start(flare_server(RENDERED_PAGE)).await;
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        let cleared = cookie_of(request, "cf_clearance") == Some("xyz")
            && request.headers.get("user-agent").map(String::as_str) == Some("SolvedUA/1.0");
        if cleared {
            html(200, RESULTS_PAGE)
        } else {
            (403, Vec::new(), b"Cloudflare challenge".to_vec())
        }
    }))
    .await;
    let env = common::test_env(
        mydia_db::Backend::Sqlite,
        &[
            ("ENABLE_CARDIGANN", "true"),
            ("FLARESOLVERR_ENABLED", "true"),
            ("FLARESOLVERR_URL", &flare.base),
        ],
        "",
    )
    .await;
    let yaml = definition_yaml(&tracker.base, "");
    let model = insert_definition(&env.db, &tracker.base, &yaml, json!({}), (false, false)).await;
    let service = IndexersService::from_state(&app_state(&env));
    let result = service
        .search_all("matrix", &SearchAllOptions::default())
        .await
        .unwrap();
    assert_eq!(result.results.len(), 2);
    assert!(result.indexer_errors.is_empty());
    let row = cardigann_definitions::Entity::find_by_id(model.id)
        .one(env.db.db().conn())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.flaresolverr_required, Some(true));
    assert_eq!(row.flaresolverr_enabled, Some(true));
}

/// FlareSolverr never answers. The check gives up after two minutes, without
/// asking it for the next mirror, and blames FlareSolverr and not the tracker.
#[tokio::test]
async fn cardigann_health_check_stops_waiting_for_flaresolverr() {
    let hour = std::time::Duration::from_hours(1);
    let flare = FakeServer::start_delayed(hour, flare_server(RENDERED_PAGE)).await;
    let env = common::test_env(
        mydia_db::Backend::Sqlite,
        &[
            ("ENABLE_CARDIGANN", "true"),
            ("FLARESOLVERR_ENABLED", "true"),
            ("FLARESOLVERR_URL", &flare.base),
        ],
        "",
    )
    .await;
    let base = "http://127.0.0.1:9";
    let mirrors = format!("  - {base}/\n  - http://localhost:9/\n");
    let yaml = definition_yaml(base, "").replace(&format!("  - {base}/\n"), &mirrors);
    let model = insert_definition(&env.db, base, &yaml, json!({}), (true, true)).await;
    let service = IndexersService::from_state(&app_state(&env));
    let id = model.id.0.to_string();
    let check = tokio::spawn(async move { service.test_cardigann_definition(&id).await });
    while flare.requests.lock().unwrap().is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_mins(2)).await;
    tokio::time::resume();
    let soon = std::time::Duration::from_secs(10);
    let health = tokio::time::timeout(soon, check).await.unwrap();
    let health = health.unwrap().unwrap();
    assert_eq!(health.status, "degraded");
    let expected = "FlareSolverr: request timed out";
    assert_eq!(health.error.as_deref(), Some(expected));
    assert_eq!(health_status(&env.db, &model).await, "degraded");
    let asked = flare.requests.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    let body: Value = serde_json::from_str(&asked[0].body).unwrap();
    assert!(body["maxTimeout"].as_u64().unwrap() <= 120_000);
}

/// A person logs in to a parked definition: the captcha is shown, a wrong
/// answer fails and spends the attempt, a right one stores the session.
#[tokio::test]
async fn cardigann_login_by_a_person_unparks_the_definition() {
    let tracker = FakeServer::start(FakeServer::handler(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/login") => html(
                200,
                r#"<html><body><form action="/login/do" method="post">
  <input id="username" name="username" type="text">
  <input id="captcha" name="captcha" type="text">
  <img class="captcha" src="/captcha.png">
</form></body></html>"#,
            ),
            ("GET", "/captcha.png") => (
                200,
                vec![("content-type".to_owned(), "image/png".to_owned())],
                b"PNGDATA".to_vec(),
            ),
            ("POST", "/login/do") if request.body.contains("captcha=1234") => {
                redirect("/", &["session=fresh; Path=/"])
            }
            ("POST", "/login/do") => html(
                200,
                r#"<html><body><div class="error">Bad code</div></body></html>"#,
            ),
            ("GET", "/") if cookie_of(request, "session") == Some("fresh") => {
                html(200, LOGGED_IN_PAGE)
            }
            ("GET", "/") => html(200, LOGGED_OUT_PAGE),
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let env = common::test_env(
        mydia_db::Backend::Sqlite,
        &[("ENABLE_CARDIGANN", "true")],
        "",
    )
    .await;
    let yaml = definition_yaml(
        &tracker.base,
        r##"login:
  method: form
  path: login
  submitpath: login/do
  selectors: true
  inputs:
    "#username": "{{ .Config.username }}"
  captcha:
    type: image
    selector: img.captcha
    input: "#captcha"
  error:
    - selector: div.error
  test:
    path: /
    selector: a[href="/logout"]
"##,
    );
    let model = insert_definition(
        &env.db,
        &tracker.base,
        &yaml,
        json!({"username": "user"}),
        (false, false),
    )
    .await;
    let service = IndexersService::from_state(&app_state(&env));
    let id = model.id.0.to_string();
    let parked = service.test_cardigann_definition(&id).await.unwrap();
    assert_eq!(parked.status, "needs_login");

    let answer = async |challenge_id, captcha: &str| {
        service
            .complete_definition_login(
                &id,
                &IndexerLoginAnswers {
                    challenge_id,
                    answers: BTreeMap::from([("captcha".to_owned(), captcha.to_owned())]),
                },
            )
            .await
            .unwrap()
    };

    let begun = service.begin_definition_login(&id).await.unwrap();
    assert_eq!(begun.status, IndexerLoginStatus::NeedsInput);
    let challenge = begun.challenge.unwrap();
    assert_eq!(challenge.fields, vec!["captcha"]);
    assert_eq!(
        challenge.image.as_deref(),
        Some("data:image/png;base64,UE5HREFUQQ==")
    );
    let wrong = answer(challenge.id, "0000").await;
    assert_eq!(wrong.status, IndexerLoginStatus::Failed);
    assert_eq!(wrong.error.as_deref(), Some("Login failed: Bad code"));
    assert_eq!(health_status(&env.db, &model).await, "needs_login");
    let spent = answer(challenge.id, "1234").await;
    assert_eq!(spent.status, IndexerLoginStatus::Failed);

    let expired = service.begin_definition_login(&id).await.unwrap();
    env.clock.advance(chrono::Duration::minutes(11));
    let late = answer(expired.challenge.unwrap().id, "1234").await;
    assert_eq!(late.status, IndexerLoginStatus::Failed);

    let begun = service.begin_definition_login(&id).await.unwrap();
    let done = answer(begun.challenge.unwrap().id, "1234").await;
    assert_eq!(done.status, IndexerLoginStatus::LoggedIn);
    assert_eq!(
        stored_cookies(&env.db, &model).await,
        Some(vec!["session=fresh".to_owned()])
    );
    assert_eq!(health_status(&env.db, &model).await, "healthy");
}
