//! Bundled changelog and `/api/v1/system/changelog`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, api_router};
use mydia_system::SystemFeature;
use mydia_system::changelog;
use mydia_system::hooks::ChangelogSeen;
use serde_json::Value;
use tower::ServiceExt as _;
use uuid::Uuid;

const PROOF_MARKDOWN: &str = r"## Highlights

> Mydia renders release notes with the full Markdown renderer.

```bash
docker pull ghcr.io/getmydia/mydia:0.20.0
```

1. First step
2. Second step
3. Third step

See [the release notes](https://example.com/releases) or https://example.com/compare/v0.19.0-v0.20.0 for details.

Raw HTML stays escaped: <script>alert(1)</script> & <b>bold</b>
";

// Earmark 1.4.50: `Earmark.as_html(markdown, %Earmark.Options{escape: true})`.
const ELIXIR_PROOF_HTML: &str = r#"<h2>
Highlights</h2>
<blockquote>
  <p>
Mydia renders release notes with the full Markdown renderer.  </p>
</blockquote>
<pre><code class="bash">docker pull ghcr.io/getmydia/mydia:0.20.0</code></pre>
<ol>
  <li>
First step  </li>
  <li>
Second step  </li>
  <li>
Third step  </li>
</ol>
<p>
See <a href="https://example.com/releases">the release notes</a> or <a href="https://example.com/compare/v0.19.0-v0.20.0">https://example.com/compare/v0.19.0-v0.20.0</a> for details.</p>
<p>
Raw HTML stays escaped: &lt;script&gt;alert(1)&lt;/script&gt; &amp; &lt;b&gt;bold&lt;/b&gt;</p>
"#;

/// The newest bundled version. Read, not written out, so release notes can be
/// added without touching these tests.
fn newest() -> &'static str {
    changelog::latest().unwrap()
}

/// The entry of `version` and its position in the newest-first list.
fn entry<'a>(body: &'a Value, version: &str) -> (usize, &'a Value) {
    body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .find(|(_, e)| e["version"] == version)
        .unwrap()
}

fn attr(tag: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(tag[start..end].to_owned())
}

fn canonical_tag(raw: &str) -> String {
    let raw = raw.trim();
    let closing = raw.starts_with('/');
    let body = raw.trim_start_matches('/').trim_end_matches('/').trim();
    let name = body
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if closing {
        return format!("</{name}>");
    }
    let mut out = format!("<{name}");
    if name == "a"
        && let Some(href) = attr(body, "href")
    {
        let _ = write!(out, " href=\"{href}\"");
    }
    if name == "code"
        && let Some(class) = attr(body, "class")
    {
        let class = class.strip_prefix("language-").unwrap_or(&class);
        if class != "inline" {
            let _ = write!(out, " class=\"{class}\"");
        }
    }
    out.push('>');
    out
}

fn push_text(tokens: &mut Vec<String>, text: &str) {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed.is_empty() {
        tokens.push(format!("text:{collapsed}"));
    }
}

/// Tokenizes HTML into tags and whitespace-collapsed text, ignoring Earmark's
/// indentation and the equivalent code/attribute spellings of the two
/// renderers (`class="bash"`/`class="language-bash"`, `class="inline"`).
fn canonical_html(html: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        push_text(&mut tokens, &rest[..start]);
        let Some(offset) = rest[start..].find('>') else {
            break;
        };
        let end = start + offset;
        tokens.push(canonical_tag(&rest[start + 1..end]));
        rest = &rest[end + 1..];
    }
    push_text(&mut tokens, rest);
    tokens
}

struct StubAuth;

fn principal(role: Role) -> Principal {
    Principal::new(
        Uuid::nil(),
        role,
        Restrictions::default(),
        None,
        AuthMethod::Bearer,
    )
}

#[async_trait::async_trait]
impl Authenticator for StubAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        match c.bearer.as_deref() {
            Some("user-token") => Ok(Some(principal(Role::User))),
            Some(_) => Err(AuthFailure::InvalidToken),
            None => Ok(None),
        }
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

async fn make_app_with_hook(test_db: &TestDb, hook: Option<Arc<dyn ChangelogSeen>>) -> Router {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Authenticator>(Arc::new(StubAuth))
        .unwrap();
    if let Some(hook) = hook {
        services.insert::<dyn ChangelogSeen>(hook).unwrap();
    }
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config,
        clock: Arc::new(FixedClock::new(now)),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let features: Vec<Arc<dyn mydia_http::Feature>> = vec![Arc::new(SystemFeature)];
    api_router(state, &features)
}

async fn make_app(test_db: &TestDb) -> Router {
    make_app_with_hook(test_db, None).await
}

#[tokio::test]
async fn changelog_lists_bundled_entries_and_unseen_flag() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let router = make_app(&test_db).await;

    // Requires signed-in user.
    let unauth = router
        .clone()
        .oneshot(
            Request::get("/api/v1/system/changelog")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Signed-in regular user gets all bundled entries newest first.
    let res = router
        .clone()
        .oneshot(
            Request::get("/api/v1/system/changelog?since=0.19.0")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["latest"], newest());
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries[0]["version"], newest());
    assert_eq!(entries[0]["unseen"], true);
    let (at, notes) = entry(&body, "0.20.0");
    assert_eq!(notes["unseen"], true);
    assert_eq!(entries[at + 1]["version"], "0.19.1");
    assert_eq!(entries[at + 1]["unseen"], true);
    assert_eq!(entries[at + 2]["version"], "0.19.0");
    assert_eq!(entries[at + 2]["unseen"], false);
    assert_eq!(entries[at..].len(), 44);
    assert_eq!(entries.last().unwrap()["version"], "0.2.0");

    let html = notes["html"].as_str().unwrap();
    assert!(
        html.contains("<h2>Built-in VPN and downloads</h2>"),
        "{html}"
    );
    assert!(html.contains("<strong>"), "{html}");
    assert!(html.contains("<code>"), "{html}");

    // Unparseable `since` marks nothing unseen (Elixir `Changelog.unseen/1`).
    let invalid = changelog::entries(Some("not-a-version"));
    assert!(invalid.entries.iter().all(|e| !e.unseen));
}

#[test]
fn markdown_renderer_matches_earmark_for_blockquote_fence_and_ordered_list() {
    let rendered = changelog::render_markdown(PROOF_MARKDOWN);
    assert_eq!(canonical_html(&rendered), canonical_html(ELIXIR_PROOF_HTML));
    assert!(rendered.contains("<blockquote>\n<p>"), "{rendered}");
    assert!(
        rendered.contains("<pre><code class=\"language-bash\">"),
        "{rendered}"
    );
    assert!(rendered.contains("<ol>\n<li>First step</li>"), "{rendered}");
    assert!(
        rendered.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "{rendered}"
    );
    assert!(!rendered.contains("<script>"), "{rendered}");
}

struct FakeSeen {
    seen: Mutex<Option<String>>,
    marked: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ChangelogSeen for FakeSeen {
    async fn last_seen(&self, _user_id: Uuid) -> Result<Option<String>, String> {
        Ok(self.seen.lock().unwrap().clone())
    }

    async fn mark_seen(&self, _user_id: Uuid, version: &str) -> Result<(), String> {
        *self.seen.lock().unwrap() = Some(version.to_owned());
        self.marked.lock().unwrap().push(version.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn changelog_reads_and_updates_last_seen_version_through_hook() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let hook = Arc::new(FakeSeen {
        seen: Mutex::new(Some("0.19.0".to_owned())),
        marked: Mutex::new(Vec::new()),
    });
    let router = make_app_with_hook(&test_db, Some(hook.clone())).await;

    let first = router
        .clone()
        .oneshot(
            Request::get("/api/v1/system/changelog")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(first.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["entries"][0]["version"], newest());
    assert_eq!(body["entries"][0]["unseen"], true);
    assert_eq!(entry(&body, "0.19.1").1["unseen"], true);
    assert_eq!(entry(&body, "0.19.0").1["unseen"], false);
    assert_eq!(*hook.marked.lock().unwrap(), vec![newest().to_owned()]);

    // The next read uses the stored version, so nothing is unseen and the
    // preference is not rewritten.
    let second = router
        .oneshot(
            Request::get("/api/v1/system/changelog")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["unseen"] == false)
    );
    assert_eq!(hook.marked.lock().unwrap().len(), 1);
}

async fn notice_of(router: &Router) -> Value {
    let res = router
        .clone()
        .oneshot(
            Request::get("/api/v1/system/changelog/notice")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn changelog_notice_stays_until_the_notes_are_marked_seen() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let hook = Arc::new(FakeSeen {
        seen: Mutex::new(Some("0.19.0".to_owned())),
        marked: Mutex::new(Vec::new()),
    });
    let router = make_app_with_hook(&test_db, Some(hook.clone())).await;

    // Reading the notice does not dismiss it.
    let all = serde_json::to_value(changelog::entries(None)).unwrap();
    let older_count = entry(&all, "0.19.0").0 - 1;
    for _ in 0..2 {
        assert_eq!(
            notice_of(&router).await,
            serde_json::json!({"version": newest(), "older_count": older_count})
        );
    }
    assert!(hook.marked.lock().unwrap().is_empty());

    let res = router
        .clone()
        .oneshot(
            Request::post("/api/v1/system/changelog/seen")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(notice_of(&router).await, Value::Null);
}

#[tokio::test]
async fn a_user_without_a_last_seen_version_adopts_the_newest_silently() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let hook = Arc::new(FakeSeen {
        seen: Mutex::new(None),
        marked: Mutex::new(Vec::new()),
    });
    let router = make_app_with_hook(&test_db, Some(hook.clone())).await;

    assert_eq!(notice_of(&router).await, Value::Null);
    assert_eq!(*hook.marked.lock().unwrap(), vec![newest().to_owned()]);
}
