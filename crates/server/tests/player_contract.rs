//! The whole-schema gate: the assembled player schema against Elixir's SDL
//! and the player's own documents (`parity/graphql`, synced from the
//! player at `parity/graphql/COMMIT`): the SDL is Elixir's, every player
//! operation validates, every non-public root field needs a user (except the three
//! anonymous-empty rails), and the
//! documents the player opens with run cleanly on the Phase 1 fixture
//! library (`web/e2e/fixtures/library.sql`) for an admin and for a
//! restricted user, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_graphql::extensions::{Extension, ExtensionContext, ExtensionFactory, NextExecute};
use async_graphql::parser::types::{
    BaseType, DocumentOperations, ServiceDocument, Type, TypeKind, TypeSystemDefinition,
};
use async_graphql::{EmptySubscription, Schema};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_graphql::errors::ComplexityLimit;
use mydia_graphql::sdl;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_server::graphql::{RootMutation, RootQuery};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

/// The root fields Elixir serves without a user (introspection aside).
const PUBLIC_ROOT_FIELDS: &[&str] = &[
    "login",
    "verifyTotp",
    "refreshMediaToken",
    "refreshAccessToken",
    "serverCompatibility",
];

/// The rails Elixir's `DiscoveryResolver` answers `[]` to anonymously (no
/// auth middleware), while every other non-public field refuses.
const ANONYMOUS_EMPTY_ROOT_FIELDS: &[&str] = &["continueWatching", "upNext", "unwatched"];

/// `parity/graphql` at the workspace root.
fn contract_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parity/graphql")
}

#[test]
fn sdl_equals_elixir() {
    let theirs = std::fs::read_to_string(contract_dir().join("schema.graphql")).unwrap();
    let ours = sdl::canonicalize(&mydia_server::graphql::sdl()).unwrap();
    let theirs = sdl::canonicalize(&theirs).unwrap();
    if ours != theirs {
        let (only_ours, only_theirs) = sdl::diff(&ours, &theirs);
        panic!(
            "the player schema differs from Elixir's\n\nonly in ours:\n  {}\n\nonly in Elixir's:\n  {}\n",
            only_ours.join("\n  "),
            only_theirs.join("\n  ")
        );
    }
}

// ---------------------------------------------------------------------------
// Player documents
// ---------------------------------------------------------------------------

/// One player document file with its `#import`ed fragments appended, as
/// the player's build resolves them.
struct Document {
    /// Relative to `parity/graphql/player`.
    name: String,
    source: String,
    operations: Vec<String>,
}

/// Every operation file under `player/{queries,mutations}`.
fn player_documents() -> Vec<Document> {
    let root = contract_dir().join("player");
    let mut out = Vec::new();
    for dir in ["queries", "mutations"] {
        let mut files: Vec<PathBuf> = std::fs::read_dir(root.join(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "graphql"))
            .collect();
        files.sort();
        for file in files {
            let mut seen = HashSet::new();
            let source = resolve_imports(&file, &mut seen);
            let doc = async_graphql::parser::parse_query(&source)
                .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            let operations = match doc.operations {
                DocumentOperations::Single(_) => vec![],
                DocumentOperations::Multiple(ops) => ops.keys().map(ToString::to_string).collect(),
            };
            out.push(Document {
                name: file.strip_prefix(&root).unwrap().display().to_string(),
                source,
                operations,
            });
        }
    }
    assert!(
        !out.is_empty(),
        "no player documents under {}",
        root.display()
    );
    out
}

/// `file` followed by each `#import '<path>'` it names (recursively, each
/// file once).
fn resolve_imports(file: &Path, seen: &mut HashSet<PathBuf>) -> String {
    let file = file.canonicalize().unwrap();
    if !seen.insert(file.clone()) {
        return String::new();
    }
    let text = std::fs::read_to_string(&file).unwrap();
    let mut out = text.clone();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("#import") else {
            continue;
        };
        let rel = rest.trim().trim_matches(|c| c == '\'' || c == '"');
        out.push('\n');
        out.push_str(&resolve_imports(&file.parent().unwrap().join(rel), seen));
    }
    out
}

/// Stops every request after validation: the operation is checked, never
/// run.
struct ValidateOnly;

impl ExtensionFactory for ValidateOnly {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(ValidateOnlyExt)
    }
}

struct ValidateOnlyExt;

#[async_trait::async_trait]
impl Extension for ValidateOnlyExt {
    async fn execute(
        &self,
        _ctx: &ExtensionContext<'_>,
        _operation_name: Option<&str>,
        _next: NextExecute<'_>,
    ) -> async_graphql::Response {
        async_graphql::Response::default()
    }
}

#[tokio::test]
async fn every_player_document_validates() {
    // The served schema's validation (no suggestions, Absinthe's complexity
    // limit for HTTP), without execution.
    let schema = Schema::build(
        RootQuery::default(),
        RootMutation::default(),
        EmptySubscription,
    )
    .disable_suggestions()
    .extension(ComplexityLimit::default())
    .extension(ValidateOnly)
    .finish();

    let mut failures = Vec::new();
    let mut checked = 0;
    for doc in player_documents() {
        for op in &doc.operations {
            checked += 1;
            let resp = schema
                .execute(async_graphql::Request::new(&doc.source).operation_name(op))
                .await;
            for error in resp.errors {
                failures.push(format!("{} {op}: {}", doc.name, error.message));
            }
        }
    }
    assert!(checked > 40, "only {checked} operations found");
    assert!(
        failures.is_empty(),
        "player operations that do not validate:\n  {}",
        failures.join("\n  ")
    );
}

// ---------------------------------------------------------------------------
// The full app
// ---------------------------------------------------------------------------

struct App {
    router: Router,
    state: AppState,
    clock: Arc<FixedClock>,
    _db: TestDb,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        let test_db = TestDb::migrated(backend).await;
        let env = HashMap::from([
            // No p2p node in tests (Elixir's `start_remote_access: false`).
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            (
                "METADATA_RELAY_URL".to_owned(),
                "http://127.0.0.1:9".to_owned(),
            ),
            ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
            ("DATABASE_URL".to_owned(), test_db.url().to_owned()),
        ]);
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let features = mydia_server::features();
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(256),
            clock: clock.clone(),
            config,
        };
        let mut services = ServicesBuilder::default();
        for f in &features {
            f.provide(&ctx, &mut services).unwrap();
        }
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(mydia_server::settings_registry(&features).unwrap()),
        };
        let router = mydia_server::app(state.clone(), &features);
        App {
            router,
            state,
            clock,
            _db: test_db,
        }
    }

    /// POSTs `query` (as operation `operation`, when given) with
    /// `variables`, as `bearer` when given.
    async fn graphql(
        &self,
        query: &str,
        operation: Option<&str>,
        variables: Value,
        bearer: Option<&str>,
    ) -> Value {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/graphql")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(token) = bearer {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = json!({"query": query, "operationName": operation, "variables": variables});
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{query}");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn accounts(&self) -> Arc<Accounts> {
        self.state.services.get::<Accounts>().unwrap()
    }

    /// A user's access token.
    async fn user(&self, username: &str, role: Role) -> (Uuid, String) {
        let user = self
            .accounts()
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap()
            .id;
        let (token, _) = self.accounts().issue_access_token(user, None);
        (user, token)
    }

    /// Loads `web/e2e/fixtures/library.sql`, with its SQLite `now`
    /// expressions evaluated at the test clock so it runs on every backend.
    async fn load_fixture_library(&self) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/fixtures/library.sql");
        let sql = portable_fixture(&std::fs::read_to_string(path).unwrap(), self.clock_now());
        let statements: Vec<&str> = sql
            .split(";\n")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        execute_all(&self.state.db, &statements).await;
    }

    fn clock_now(&self) -> DateTime<Utc> {
        mydia_core::clock::Clock::now(self.clock.as_ref())
    }
}

/// `sql` without comment lines, with `strftime('%Y-%m-%dT%H:%M:%SZ',
/// 'now', '<n> days')` and `date('now', '<n> days')` replaced by literals
/// relative to `now`.
fn portable_fixture(sql: &str, now: DateTime<Utc>) -> String {
    let re = regex::Regex::new(
        r"(?:strftime\('%Y-%m-%dT%H:%M:%SZ', 'now', '([+-]?\d+) days'\)|date\('now', '([+-]?\d+) days'\))",
    )
    .unwrap();
    let body: String = sql
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .flat_map(|l| [l, "\n"])
        .collect();
    let out = re.replace_all(&body, |c: &regex::Captures<'_>| {
        if let Some(days) = c.get(1) {
            let at = now + TimeDelta::days(days.as_str().parse().unwrap());
            format!("'{}'", at.format("%Y-%m-%dT%H:%M:%SZ"))
        } else {
            let days: i64 = c[2].parse().unwrap();
            format!("'{}'", (now + TimeDelta::days(days)).format("%Y-%m-%d"))
        }
    });
    assert!(!out.contains("'now'"), "unhandled now expression:\n{out}");
    out.into_owned()
}

// ---------------------------------------------------------------------------
// Auth sweep
// ---------------------------------------------------------------------------

/// A value for a required argument of type `ty` (only non-null inputs get
/// one; enums take their first value, input objects their required
/// fields).
fn dummy_value(ty: &Type, types: &BTreeMap<String, TypeKind>) -> String {
    match &ty.base {
        BaseType::List(_) => "[]".to_owned(),
        BaseType::Named(name) => match name.as_str() {
            "ID" => format!("\"{}\"", Uuid::nil()),
            "String" => "\"x\"".to_owned(),
            "Int" => "1".to_owned(),
            "Float" => "1.0".to_owned(),
            "Boolean" => "true".to_owned(),
            "Date" => "\"2026-01-01\"".to_owned(),
            "DateTime" => "\"2026-01-01T00:00:00Z\"".to_owned(),
            other => match types.get(other) {
                Some(TypeKind::Enum(e)) => e.values[0].node.value.node.to_string(),
                Some(TypeKind::InputObject(input)) => {
                    let fields: Vec<String> = input
                        .fields
                        .iter()
                        .filter(|f| !f.node.ty.node.nullable && f.node.default_value.is_none())
                        .map(|f| {
                            format!(
                                "{}: {}",
                                f.node.name.node,
                                dummy_value(&f.node.ty.node, types)
                            )
                        })
                        .collect();
                    format!("{{{}}}", fields.join(", "))
                }
                _ => panic!("no dummy value for type {other}"),
            },
        },
    }
}

/// The innermost named type of `ty`.
fn named(ty: &Type) -> &str {
    match &ty.base {
        BaseType::Named(name) => name.as_str(),
        BaseType::List(inner) => named(inner),
    }
}

#[tokio::test]
async fn every_non_public_root_field_requires_auth() {
    let doc: ServiceDocument =
        async_graphql::parser::parse_schema(mydia_server::graphql::sdl()).unwrap();
    let types: BTreeMap<String, TypeKind> = doc
        .definitions
        .iter()
        .filter_map(|d| match d {
            TypeSystemDefinition::Type(t) => {
                Some((t.node.name.node.to_string(), t.node.kind.clone()))
            }
            _ => None,
        })
        .collect();

    // `(operation keyword, field, document)` for every root field.
    let mut cases = Vec::new();
    for (root, keyword) in [("RootQueryType", "query"), ("RootMutationType", "mutation")] {
        let Some(TypeKind::Object(obj)) = types.get(root) else {
            panic!("no {root}");
        };
        for field in &obj.fields {
            let field = &field.node;
            let args: Vec<String> = field
                .arguments
                .iter()
                .filter(|a| !a.node.ty.node.nullable && a.node.default_value.is_none())
                .map(|a| {
                    format!(
                        "{}: {}",
                        a.node.name.node,
                        dummy_value(&a.node.ty.node, &types)
                    )
                })
                .collect();
            let args = if args.is_empty() {
                String::new()
            } else {
                format!("({})", args.join(", "))
            };
            let selection = match types.get(named(&field.ty.node)) {
                Some(TypeKind::Object(_) | TypeKind::Interface(_) | TypeKind::Union(_)) => {
                    " { __typename }"
                }
                _ => "",
            };
            let name = field.name.node.to_string();
            cases.push((
                keyword,
                name.clone(),
                format!("{keyword} {{ {name}{args}{selection} }}"),
            ));
        }
    }
    assert!(cases.len() > 50, "only {} root fields", cases.len());

    for backend in backends() {
        let app = App::new(backend).await;
        let mut failures = Vec::new();
        for (keyword, field, document) in &cases {
            let body = app.graphql(document, None, json!({}), None).await;
            let messages: Vec<&str> = body["errors"]
                .as_array()
                .map(|errors| {
                    errors
                        .iter()
                        .filter_map(|e| e["message"].as_str())
                        .collect()
                })
                .unwrap_or_default();
            let refused = body["errors"].as_array().is_some_and(|errors| {
                errors.iter().any(|e| {
                    e["message"] == "Authentication required" && e["path"] == json!([field])
                })
            });
            let name = field.as_str();
            let public = PUBLIC_ROOT_FIELDS.contains(&name);
            let anonymous_empty = ANONYMOUS_EMPTY_ROOT_FIELDS.contains(&name);
            let wrong = if public {
                refused
            } else if anonymous_empty {
                refused || body.get("errors").is_some() || body["data"][name] != json!([])
            } else {
                !refused
            };
            if wrong {
                failures.push(format!(
                    "{keyword} {field} ({}): {document} -> {messages:?} {}",
                    if public {
                        "public"
                    } else if anonymous_empty {
                        "anonymous-empty"
                    } else {
                        "non-public"
                    },
                    body["data"]
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "{backend:?}: root fields with the wrong anonymous answer:\n  {}",
            failures.join("\n  ")
        );
    }
}

// ---------------------------------------------------------------------------
// Player documents on the fixture library
// ---------------------------------------------------------------------------

const MATRIX: &str = "00000000-0000-4000-8000-00000000e101";
const AKIRA: &str = "00000000-0000-4000-8000-00000000e102";
const BREAKING_BAD: &str = "00000000-0000-4000-8000-00000000e201";
const PILOT: &str = "00000000-0000-4000-8000-00000000e311";

/// The resolved source of the player document `rel` (under `player/`).
fn player_document(rel: &str) -> String {
    let mut seen = HashSet::new();
    resolve_imports(&contract_dir().join("player").join(rel), &mut seen)
}

/// Runs player operation `op` from `rel` as `token`; it must succeed.
async fn run(app: &App, rel: &str, op: &str, variables: Value, token: &str, who: &str) -> Value {
    let body = app
        .graphql(&player_document(rel), Some(op), variables, Some(token))
        .await;
    assert!(
        body.get("errors").is_none(),
        "{who} {op}: {}",
        serde_json::to_string_pretty(&body).unwrap()
    );
    body["data"].clone()
}

fn ids(list: &Value, pointer: &str) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|v| v.pointer(pointer).unwrap().as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn player_documents_execute_on_fixture_library() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.load_fixture_library().await;
        let (_, admin) = app.user("admin", Role::Admin).await;
        let (kid_id, kid) = app.user("kid", Role::User).await;

        // Both start Akira, The Matrix and Breaking Bad's pilot, so both
        // Continue Watching rails have them before the kid is restricted.
        for token in [&admin, &kid] {
            for movie in [MATRIX, AKIRA] {
                run(
                    &app,
                    "mutations/update_movie_progress.graphql",
                    "UpdateMovieProgress",
                    json!({"movieId": movie, "positionSeconds": 600, "durationSeconds": 7200}),
                    token,
                    "setup",
                )
                .await;
            }
            run(
                &app,
                "mutations/update_episode_progress.graphql",
                "UpdateEpisodeProgress",
                json!({"episodeId": PILOT, "positionSeconds": 300, "durationSeconds": 3000}),
                token,
                "setup",
            )
            .await;
        }
        // The kid sees movies and TV shows only: Akira (anime) is hidden.
        app.accounts()
            .set_restrictions(kid_id, vec!["movie".to_owned(), "tv_show".to_owned()], None)
            .await
            .unwrap();

        for (who, token, restricted) in [("admin", &admin, false), ("kid", &kid, true)] {
            let tag = format!("{backend:?} {who}");
            let data = run(
                &app,
                "queries/server_compatibility.graphql",
                "ServerCompatibility",
                json!({}),
                token,
                &tag,
            )
            .await;
            assert_eq!(data["serverCompatibility"]["minPlayerVersion"], "0.9.0");

            let data = run(
                &app,
                "queries/library_filtered.graphql",
                "MoviesFiltered",
                json!({"first": 50}),
                token,
                &tag,
            )
            .await;
            let movies = ids(&data["movies"]["edges"], "/node/id");
            assert!(movies.contains(&MATRIX.to_owned()), "{tag}: {movies:?}");
            assert_eq!(
                movies.contains(&AKIRA.to_owned()),
                !restricted,
                "{tag}: {movies:?}"
            );

            let data = run(
                &app,
                "queries/movie_detail.graphql",
                "MovieDetail",
                json!({"id": MATRIX}),
                token,
                &tag,
            )
            .await;
            assert_eq!(data["movie"]["title"], "The Matrix", "{tag}");
            if restricted {
                // A hidden movie is not found, as an unknown one.
                let body = app
                    .graphql(
                        &player_document("queries/movie_detail.graphql"),
                        Some("MovieDetail"),
                        json!({"id": AKIRA}),
                        Some(token),
                    )
                    .await;
                assert_eq!(body["data"]["movie"], Value::Null, "{tag}: {body}");
                assert_eq!(body["errors"][0]["path"], json!(["movie"]), "{tag}: {body}");
            }

            let data = run(
                &app,
                "queries/show_detail.graphql",
                "TvShowDetail",
                json!({"id": BREAKING_BAD}),
                token,
                &tag,
            )
            .await;
            assert_eq!(data["tvShow"]["title"], "Breaking Bad", "{tag}");

            // The fixture has no TMDB ids, so nothing is looked up or listed.
            for (op, field, id) in [
                ("SimilarMovies", "movie", MATRIX),
                ("SimilarShows", "tvShow", BREAKING_BAD),
            ] {
                let data = run(
                    &app,
                    "queries/similar.graphql",
                    op,
                    json!({"id": id}),
                    token,
                    &tag,
                )
                .await;
                assert_eq!(data[field], json!({"id": id, "similar": []}), "{tag}");
            }

            let data = run(
                &app,
                "queries/season_episodes.graphql",
                "SeasonEpisodes",
                json!({"showId": BREAKING_BAD, "seasonNumber": 1}),
                token,
                &tag,
            )
            .await;
            assert_eq!(
                ids(&data["seasonEpisodes"], "/id"),
                [PILOT, "00000000-0000-4000-8000-00000000e312"],
                "{tag}"
            );

            let data = run(
                &app,
                "queries/streaming_candidates.graphql",
                "StreamingCandidates",
                json!({"contentType": "movie", "id": MATRIX}),
                token,
                &tag,
            )
            .await;
            assert_eq!(
                data["streamingCandidates"]["fileId"], "00000000-0000-4000-8000-00000000e401",
                "{tag}"
            );

            let data = run(
                &app,
                "queries/mydia_documents.graphql",
                "MydiaContinueWatching",
                json!({"first": 20}),
                token,
                &tag,
            )
            .await;
            let rail = ids(&data["continueWatching"], "/id");
            assert!(rail.contains(&MATRIX.to_owned()), "{tag}: {rail:?}");
            assert!(rail.contains(&PILOT.to_owned()), "{tag}: {rail:?}");
            assert_eq!(
                rail.contains(&AKIRA.to_owned()),
                !restricted,
                "{tag}: {rail:?}"
            );

            for (query, hidden) in [("matrix", false), ("akira", restricted)] {
                let data = run(
                    &app,
                    "queries/search.graphql",
                    "Search",
                    json!({"query": query, "first": 10}),
                    token,
                    &tag,
                )
                .await;
                let total = data["search"]["totalCount"].as_i64().unwrap();
                assert_eq!(total == 0, hidden, "{tag} search {query}: {data}");
            }
        }
    }
}
