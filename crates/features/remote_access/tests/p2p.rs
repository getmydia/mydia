//! Requests over p2p, through [`RequestHandler`] directly (no network) on
//! every backend: GraphQL through an executor built as the server builds
//! its own (complexity limit included), byte streams, the relay limit and
//! restrictions. `two_hosts_end_to_end_graphql` runs two real iroh hosts on
//! loopback with no relay, only when `MYDIA_TEST_P2P=1`.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_graphql::{EmptySubscription, MergedObject, Schema};
use async_trait::async_trait;
use chrono::Utc;
use mydia_accounts::{Accounts, AccountsFeature};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::Principal;
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_graphql::errors::{self, ComplexityLimit};
use mydia_graphql::{GqlCtx, GraphqlExecutor, GraphqlHandle, Source};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::test_support::FakeS3;
use mydia_p2p_core::{
    GraphQLRequest, GraphQLResponse, HlsRequest, Host, HostConfig, MydiaRequest, MydiaResponse,
    PeerConnectionType, ReadMediaRequest,
};
use mydia_remote_access::direct_urls::DirectUrlSettings;
use mydia_remote_access::p2p::{HlsBody, HlsReply, P2pReply};
use mydia_remote_access::{P2pHost, Peer, RemoteAccessFeature, RequestHandler};
use mydia_streaming::StreamingFeature;
use mydia_streaming::graphql::{StreamingMutation, StreamingQuery};
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";
const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

/// 1000 bytes: byte `i` is `i % 251`.
fn content() -> Vec<u8> {
    (0..1000u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(StreamingQuery);

#[derive(MergedObject, Default)]
#[graphql(name = "RootMutationType")]
struct Mutation(StreamingMutation);

/// The server's executor, over this test's schema: the same context,
/// complexity limit and Absinthe error rewrite.
struct Executor {
    schema: Schema<Query, Mutation, EmptySubscription>,
    state: AppState,
}

#[async_trait]
impl GraphqlExecutor for Executor {
    async fn execute(
        &self,
        req: async_graphql::Request,
        principal: Option<Principal>,
        source: Source,
        device_profile: Option<String>,
    ) -> async_graphql::Response {
        let ctx = GqlCtx::new(self.state.clone(), principal, source, device_profile);
        let mut resp = self.schema.execute(req.data(ctx)).await;
        errors::absinthe_compat(&mut resp);
        resp
    }
}

/// The test's local directory and the fake bucket's library root.
struct Roots(HashMap<Uuid, String>);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![])
    }

    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|root| (*id, root.clone())))
            .collect())
    }
}

struct Env {
    db: TestDb,
    state: AppState,
    executor: Arc<Executor>,
    library: Uuid,
    s3: Uuid,
    /// The bucket behind the `s3://bucket/media` library.
    bucket: FakeS3,
    dir: tempfile::TempDir,
}

impl Env {
    async fn new(backend: Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let bucket = FakeS3::start("bucket").await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::from([
                ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
                ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
                ("PUBLIC_IP_ENABLED".to_owned(), "false".to_owned()),
                ("STORAGE_BACKEND_1_NAME".to_owned(), "bucket".to_owned()),
                ("STORAGE_BACKEND_1_BUCKET".to_owned(), "bucket".to_owned()),
                (
                    "STORAGE_BACKEND_1_ENDPOINT".to_owned(),
                    bucket.endpoint().to_owned(),
                ),
                (
                    "STORAGE_BACKEND_1_ACCESS_KEY_ID".to_owned(),
                    "AK".to_owned(),
                ),
                (
                    "STORAGE_BACKEND_1_SECRET_ACCESS_KEY".to_owned(),
                    "SK".to_owned(),
                ),
            ]),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(64);
        let (library, s3) = (Uuid::new_v4(), Uuid::new_v4());
        let ctx = ProvideCtx {
            db: db.db().clone(),
            events: events.clone(),
            clock: clock.clone(),
            config: config.clone(),
        };
        let mut services = ServicesBuilder::default();
        services.insert(Arc::new(GraphqlHandle::default())).unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(HashMap::from([
                (library, dir.path().to_str().unwrap().to_owned()),
                (s3, "s3://bucket/media".to_owned()),
            ]))))
            .unwrap();
        AccountsFeature.provide(&ctx, &mut services).unwrap();
        RemoteAccessFeature.provide(&ctx, &mut services).unwrap();
        StreamingFeature.provide(&ctx, &mut services).unwrap();
        let state = AppState {
            db: db.db().clone(),
            events,
            config,
            clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        // Picks up the device directory.
        AccountsFeature.start(&state);
        let schema = Schema::build(Query::default(), Mutation::default(), EmptySubscription)
            .disable_suggestions()
            .extension(ComplexityLimit::default())
            .finish();
        let executor = Arc::new(Executor {
            schema,
            state: state.clone(),
        });
        assert!(
            state
                .services
                .get::<GraphqlHandle>()
                .unwrap()
                .set(executor.clone())
        );
        let env = Env {
            db,
            state,
            executor,
            library,
            s3,
            bucket,
            dir,
        };
        env.sql(&[
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{library}', '{}', 'mixed', '{TS}', '{TS}')",
                env.dir.path().display()
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{s3}', 's3://bucket/media', 'mixed', '{TS}', '{TS}')"
            ),
        ])
        .await;
        env
    }

    fn handler(&self) -> RequestHandler {
        RequestHandler::new(self.state.clone())
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    fn accounts(&self) -> Arc<Accounts> {
        self.state.services.get::<Accounts>().unwrap()
    }

    /// A new user allowed only `categories` (all when empty); returns its
    /// id and an access token.
    async fn user(&self, categories: &[&str]) -> (Uuid, String) {
        let id = Uuid::new_v4();
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{id}', 'user', '{TS}', '{TS}')"
        )])
        .await;
        if !categories.is_empty() {
            self.accounts()
                .set_restrictions(
                    id,
                    categories.iter().map(|c| (*c).to_owned()).collect(),
                    None,
                )
                .await
                .unwrap();
        }
        let (token, _) = self.accounts().issue_access_token(id, None);
        (id, token)
    }

    /// A movie in `category` with one H.264/AAC mkv file holding
    /// [`content`]; returns (movie, file).
    async fn movie(&self, category: &str) -> (Uuid, Uuid) {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let relative = format!("{file}.mkv");
        std::fs::write(self.dir.path().join(&relative), content()).unwrap();
        self.movie_file(movie, file, category, &relative, self.library)
            .await;
        (movie, file)
    }

    /// A movie on an S3-backed library, its object holding [`content`].
    async fn s3_movie(&self, category: &str) -> (Uuid, Uuid) {
        self.s3_movie_with_object(category, Some(content())).await
    }

    async fn s3_movie_with_object(&self, category: &str, object: Option<Vec<u8>>) -> (Uuid, Uuid) {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let relative = format!("{file}.mkv");
        if let Some(bytes) = object {
            self.bucket.put(&format!("media/{relative}"), bytes);
        }
        self.movie_file(movie, file, category, &relative, self.s3)
            .await;
        (movie, file)
    }

    async fn movie_file(
        &self,
        movie: Uuid,
        file: Uuid,
        category: &str,
        relative: &str,
        library: Uuid,
    ) {
        let metadata = json!({"container": "mkv", "duration": 12.0, "width": 1280, "height": 720});
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', '{category}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 resolution, bitrate, codec, audio_codec, metadata, inserted_at, updated_at) \
                 VALUES ('{file}', '{movie}', '{library}', '{relative}', '720p', 5000000, \
                 'H.264 (High)', 'AAC', '{metadata}', '{TS}', '{TS}')"
            ),
        ])
        .await;
    }

    /// A ready download job of `file` whose output holds [`content`].
    async fn ready_job(&self, file: Uuid) -> Uuid {
        let id = Uuid::new_v4();
        let output = self.dir.path().join(format!("{id}.mp4"));
        std::fs::write(&output, content()).unwrap();
        self.sql(&[format!(
            "INSERT INTO transcode_jobs (id, media_file_id, resolution, status, type, \
             output_path, inserted_at, updated_at) VALUES ('{id}', '{file}', '720p', 'ready', \
             'download', '{}', '{TS}', '{TS}')",
            output.display()
        )])
        .await;
        id
    }

    async fn graphql(&self, query: &str, token: Option<&str>, peer: &Peer) -> GraphQLResponse {
        let request = MydiaRequest::GraphQL(GraphQLRequest {
            query: query.to_owned(),
            variables: None,
            operation_name: None,
            auth_token: token.map(str::to_owned),
            device_profile: None,
        });
        match self.handler().handle(request, peer).await {
            P2pReply::Response(MydiaResponse::GraphQL(response)) => response,
            other => panic!("not a GraphQL response: {other:?}"),
        }
    }

    async fn stream(
        &self,
        session_id: &str,
        range: (Option<u64>, Option<u64>),
        token: Option<&str>,
    ) -> HlsReply {
        let request = MydiaRequest::HlsStream(HlsRequest {
            session_id: session_id.to_owned(),
            path: "file".to_owned(),
            range_start: range.0,
            range_end: range.1,
            auth_token: token.map(str::to_owned),
        });
        match self
            .handler()
            .handle(request, &peer(PeerConnectionType::None))
            .await
        {
            P2pReply::Stream(reply) => reply,
            other @ P2pReply::Response(_) => panic!("not a stream: {other:?}"),
        }
    }
}

fn peer(connection_type: PeerConnectionType) -> Peer {
    Peer {
        id: "peer".to_owned(),
        connection_type,
    }
}

/// The response as one JSON object, `data` and `errors` decoded.
fn decode(response: &GraphQLResponse) -> Value {
    let field = |raw: &Option<String>| {
        raw.as_deref()
            .map_or(Value::Null, |raw| serde_json::from_str(raw).unwrap())
    };
    json!({ "data": field(&response.data), "errors": field(&response.errors) })
}

/// The bytes a reply's body stands for.
async fn bytes(reply: &HlsReply) -> Vec<u8> {
    match &reply.body {
        HlsBody::Bytes(bytes) => bytes.clone(),
        HlsBody::File {
            path,
            offset,
            length,
        } => {
            let all = std::fs::read(path).unwrap();
            let start = usize::try_from(*offset).unwrap();
            all[start..start + usize::try_from(*length).unwrap()].to_vec()
        }
        HlsBody::Storage {
            source,
            offset,
            length,
        } => {
            if *length == 0 {
                Vec::new()
            } else {
                source.read_range(*offset, *length).await.unwrap()
            }
        }
    }
}

fn candidates_query(movie: Uuid) -> String {
    format!(
        "{{ streamingCandidates(contentType: \"movie\", id: \"{movie}\") \
         {{ candidates {{ strategy }} }} }}"
    )
}

fn strategies(v: &Value) -> Vec<String> {
    v["data"]["streamingCandidates"]["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("no candidates: {v}"))
        .iter()
        .map(|c| c["strategy"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn graphql_over_p2p_has_no_complexity_limit_for_a_signed_in_peer() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, token) = env.user(&[]).await;
        let fields: Vec<String> = (0..250).map(|i| format!("f{i}: __typename")).collect();
        let query = format!("{{ {} }}", fields.join(" "));

        // Over HTTP the same document is refused.
        let http = env
            .executor
            .execute(
                async_graphql::Request::new(query.clone()),
                None,
                Source::Http {
                    ip: std::net::Ipv4Addr::LOCALHOST.into(),
                },
                None,
            )
            .await;
        assert_eq!(
            errors::to_json(&http)["errors"][0]["message"],
            "Operation is too complex: complexity is 250 and maximum is 200",
            "{backend:?}"
        );

        // And to a peer that has not signed in.
        let peer = peer(PeerConnectionType::None);
        let response = decode(&env.graphql(&query, None, &peer).await);
        assert_eq!(
            response["errors"][0]["message"],
            "Operation is too complex: complexity is 250 and maximum is 200",
            "{backend:?}"
        );

        let response = env.graphql(&query, Some(&token), &peer).await;
        assert_eq!(response.errors, None, "{backend:?}");
        let data: Value = serde_json::from_str(response.data.as_deref().unwrap()).unwrap();
        assert_eq!(data.as_object().unwrap().len(), 250);
        assert_eq!(data["f249"], "RootQueryType");
    }
}

#[tokio::test]
async fn graphql_over_p2p_invalid_token_is_anonymous() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, token) = env.user(&[]).await;
        let (movie, file) = env.movie("movie").await;
        let query = candidates_query(movie);

        for bad in [None, Some("not-a-token"), Some("")] {
            let response = decode(
                &env.graphql(&query, bad, &peer(PeerConnectionType::None))
                    .await,
            );
            // Elixir's shape: data, then errors with message, locations and
            // path only.
            assert_eq!(
                response,
                json!({
                    "data": {"streamingCandidates": null},
                    "errors": [{
                        "message": "Authentication required",
                        "locations": [{"line": 1, "column": 3}],
                        "path": ["streamingCandidates"],
                    }],
                }),
                "{backend:?} {bad:?}"
            );
        }

        let response = decode(
            &env.graphql(&query, Some(&token), &peer(PeerConnectionType::None))
                .await,
        );
        assert_eq!(response["errors"], Value::Null, "{backend:?} {response}");
        assert_eq!(
            strategies(&response),
            ["REMUX", "HLS_COPY", "TRANSCODE"],
            "{backend:?}"
        );

        // Variables and the operation name travel too.
        let request = MydiaRequest::GraphQL(GraphQLRequest {
            query: "query A($id: ID!) { streamingCandidates(contentType: \"movie\", id: $id) \
                    { fileId } } query B { __typename }"
                .to_owned(),
            variables: Some(json!({"id": movie.to_string()}).to_string()),
            operation_name: Some("A".to_owned()),
            auth_token: Some(token.clone()),
            device_profile: None,
        });
        let P2pReply::Response(MydiaResponse::GraphQL(response)) = env
            .handler()
            .handle(request, &peer(PeerConnectionType::None))
            .await
        else {
            panic!("not a GraphQL response");
        };
        assert_eq!(
            decode(&response)["data"],
            json!({"streamingCandidates": {"fileId": file.to_string()}}),
            "{backend:?}"
        );

        // A document that does not parse: errors only.
        let response = env
            .graphql("{", Some(&token), &peer(PeerConnectionType::None))
            .await;
        assert_eq!(response.data, None, "{backend:?}");
        assert!(response.errors.is_some(), "{backend:?}");
    }
}

#[tokio::test]
async fn relay_peer_candidates_transcode_only() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, token) = env.user(&[]).await;
        let (movie, _) = env.movie("movie").await;
        let query = candidates_query(movie);
        for (connection, want) in [
            (PeerConnectionType::Relay, vec!["TRANSCODE"]),
            (
                PeerConnectionType::Direct,
                vec!["REMUX", "HLS_COPY", "TRANSCODE"],
            ),
            (
                PeerConnectionType::None,
                vec!["REMUX", "HLS_COPY", "TRANSCODE"],
            ),
        ] {
            let response = decode(&env.graphql(&query, Some(&token), &peer(connection)).await);
            assert_eq!(strategies(&response), want, "{backend:?} {connection:?}");
        }
    }
}

#[tokio::test]
async fn hls_direct_range_header_and_bytes() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, token) = env.user(&[]).await;
        let (_, file) = env.movie("movie").await;
        let id = format!("direct:{file}");
        let all = content();

        let reply = env.stream(&id, (None, None), Some(&token)).await;
        assert_eq!(reply.header.status, 200, "{backend:?}");
        assert_eq!(reply.header.content_type, "video/x-matroska");
        assert_eq!(reply.header.content_length, 1000);
        assert_eq!(reply.header.content_range, None);
        assert_eq!(reply.header.cache_control, None);
        assert_eq!(bytes(&reply).await, all);

        for (range, (start, end)) in [
            ((Some(0), Some(9)), (0, 9)),
            ((Some(990), None), (990, 999)),
            ((None, Some(9)), (0, 9)),
            ((Some(500), Some(5000)), (500, 999)),
            ((Some(0), Some(0)), (0, 0)),
        ] {
            let reply = env.stream(&id, range, Some(&token)).await;
            assert_eq!(reply.header.status, 206, "{backend:?} {range:?}");
            assert_eq!(
                reply.header.content_range.as_deref(),
                Some(format!("bytes {start}-{end}/1000").as_str())
            );
            assert_eq!(reply.header.content_length, end - start + 1);
            assert_eq!(
                bytes(&reply).await,
                all[usize::try_from(start).unwrap()..=usize::try_from(end).unwrap()]
            );
        }

        let reply = env.stream(&id, (Some(1000), None), Some(&token)).await;
        assert_eq!(reply.header.status, 416, "{backend:?}");
        assert_eq!(reply.header.content_range.as_deref(), Some("bytes */1000"));

        // A ready download job's output streams the same way.
        let job = env.ready_job(file).await;
        let reply = env
            .stream(&format!("download:{job}"), (Some(0), Some(9)), Some(&token))
            .await;
        assert_eq!(reply.header.status, 206, "{backend:?}");
        assert_eq!(reply.header.content_type, "video/mp4");
        assert_eq!(bytes(&reply).await, all[..10]);

        // No token, a bad token: 401; unknown sessions and artwork: 404.
        for bad in [None, Some("nope")] {
            let reply = env.stream(&id, (None, None), bad).await;
            assert_eq!(reply.header.status, 401, "{backend:?}");
            assert_eq!(reply.header.content_type, "text/plain");
            assert_eq!(bytes(&reply).await, b"Unauthorized");
        }
        for (session, message) in [
            (format!("{}", Uuid::new_v4()), "Session not found"),
            ("not-a-session".to_owned(), "Session not found"),
            ("artwork:../secret.jpg".to_owned(), "Not found"),
            (format!("download:{}", Uuid::new_v4()), "Job not found"),
            (format!("direct:{}", Uuid::new_v4()), "Media file not found"),
        ] {
            let reply = env.stream(&session, (None, None), Some(&token)).await;
            assert_eq!(reply.header.status, 404, "{backend:?} {session}");
            assert_eq!(bytes(&reply).await, message.as_bytes(), "{session}");
            assert_eq!(reply.header.content_length, message.len() as u64);
        }
    }
}

#[tokio::test]
async fn hls_direct_streams_an_s3_backed_file_with_ranges() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, token) = env.user(&[]).await;
        let (_, file) = env.s3_movie("movie").await;
        let id = format!("direct:{file}");
        let all = content();

        let reply = env.stream(&id, (None, None), Some(&token)).await;
        assert_eq!(reply.header.status, 200, "{backend:?}");
        assert_eq!(reply.header.content_type, "video/x-matroska");
        assert_eq!(reply.header.content_length, 1000);
        assert_eq!(reply.header.content_range, None);
        assert_eq!(reply.header.cache_control, None);
        assert!(matches!(&reply.body, HlsBody::Storage { .. }));
        assert_eq!(bytes(&reply).await, all);

        for (range, (start, end)) in [
            ((Some(0), Some(9)), (0, 9)),
            ((Some(990), None), (990, 999)),
            ((None, Some(9)), (0, 9)),
            ((Some(500), Some(5000)), (500, 999)),
            ((Some(0), Some(0)), (0, 0)),
        ] {
            let reply = env.stream(&id, range, Some(&token)).await;
            assert_eq!(reply.header.status, 206, "{backend:?} {range:?}");
            assert!(matches!(&reply.body, HlsBody::Storage { .. }));
            assert_eq!(
                reply.header.content_range.as_deref(),
                Some(format!("bytes {start}-{end}/1000").as_str())
            );
            assert_eq!(reply.header.content_length, end - start + 1);
            assert_eq!(
                bytes(&reply).await,
                all[usize::try_from(start).unwrap()..=usize::try_from(end).unwrap()]
            );
        }

        let reply = env.stream(&id, (Some(1000), None), Some(&token)).await;
        assert_eq!(reply.header.status, 416, "{backend:?}");
        assert_eq!(reply.header.content_type, "text/plain");
        assert_eq!(reply.header.content_range, None);
        assert_eq!(bytes(&reply).await, b"Range not satisfiable");

        assert!(
            env.bucket
                .log()
                .iter()
                .any(|(method, key)| { method == "GET" && key == &format!("media/{file}.mkv") }),
            "{:?}",
            env.bucket.log()
        );

        // No object in the bucket: `exists?` answers 404 before reading.
        let (_, missing) = env.s3_movie_with_object("movie", None).await;
        let reply = env
            .stream(&format!("direct:{missing}"), (None, None), Some(&token))
            .await;
        assert_eq!(reply.header.status, 404, "{backend:?}");
        assert_eq!(bytes(&reply).await, b"File not found on disk");
    }
}

#[tokio::test]
async fn restricted_user_p2p_direct_is_404() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, kid) = env.user(&["tv_show"]).await;
        let (_, ann) = env.user(&[]).await;
        let (movie, file) = env.movie("movie").await;
        let job = env.ready_job(file).await;

        let direct = format!("direct:{file}");
        let reply = env.stream(&direct, (Some(0), Some(9)), Some(&ann)).await;
        assert_eq!(reply.header.status, 206, "{backend:?}");

        let reply = env.stream(&direct, (Some(0), Some(9)), Some(&kid)).await;
        assert_eq!(reply.header.status, 404, "{backend:?}");
        assert_eq!(bytes(&reply).await, b"Media file not found");

        let reply = env
            .stream(&format!("download:{job}"), (None, None), Some(&kid))
            .await;
        assert_eq!(reply.header.status, 404, "{backend:?}");
        assert_eq!(bytes(&reply).await, b"Job not found");

        let response = decode(
            &env.graphql(
                &candidates_query(movie),
                Some(&kid),
                &peer(PeerConnectionType::None),
            )
            .await,
        );
        assert_eq!(
            response["data"]["streamingCandidates"],
            Value::Null,
            "{backend:?}"
        );
        assert!(response["errors"][0]["message"].is_string(), "{response}");
    }
}

#[tokio::test]
async fn unknown_variant_unsupported() {
    let env = Env::new(Backend::Sqlite).await;
    for request in [
        MydiaRequest::Custom(vec![1, 2, 3]),
        MydiaRequest::ReadMedia(ReadMediaRequest {
            file_path: "/etc/passwd".to_owned(),
            offset: 0,
            length: 10,
        }),
    ] {
        assert_eq!(
            env.handler()
                .handle(request, &peer(PeerConnectionType::None))
                .await,
            P2pReply::Response(MydiaResponse::Error("unsupported_request_type".to_owned()))
        );
    }
}

/// Polls `f` until it returns `Some`, for up to 10 s.
async fn eventually<T, F, Fut>(mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    for _ in 0..100 {
        if let Some(value) = f().await {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out");
}

/// Two iroh hosts on loopback, no relay: the server's `P2pHost` with the
/// request handler installed, and a player's core host that dials it,
/// queries GraphQL and streams a direct-play range. Opt in with
/// `MYDIA_TEST_P2P=1`; otherwise the test returns at once.
#[tokio::test(flavor = "multi_thread")]
async fn two_hosts_end_to_end_graphql() {
    if std::env::var("MYDIA_TEST_P2P").as_deref() != Ok("1") {
        return;
    }
    let env = Env::new(Backend::Sqlite).await;
    let (_, token) = env.user(&[]).await;
    let (movie, file) = env.movie("movie").await;
    let (_, s3_file) = env.s3_movie("movie").await;

    let server = P2pHost::new();
    server.set_handler(Arc::new(env.handler()));
    let (core, server_id) = Host::new_offline(HostConfig::default());
    server
        .start_host(
            core,
            DirectUrlSettings {
                http_port: 4000,
                https_port: 4443,
                public_ip_enabled: false,
                external_url: None,
                additional: vec![],
            },
        )
        .await;
    let server_core = server.core().await.unwrap();
    let server_addr = eventually(|| {
        let core = server_core.clone();
        async move {
            let addr = core.get_node_addr().await;
            (!addr.is_empty() && addr != "null").then_some(addr)
        }
    })
    .await;

    let (client, _) = Host::new_offline(HostConfig::default());
    client.dial(server_addr).await.unwrap();

    let response = tokio::time::timeout(
        Duration::from_secs(30),
        client.send_request(
            server_id.clone(),
            MydiaRequest::GraphQL(GraphQLRequest {
                query: candidates_query(movie),
                variables: None,
                operation_name: None,
                auth_token: Some(token.clone()),
                device_profile: None,
            }),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let MydiaResponse::GraphQL(response) = response else {
        panic!("not a GraphQL response: {response:?}");
    };
    let snapshot = server.snapshot();
    assert_eq!(snapshot.connected_peers, 1);
    assert_eq!(snapshot.connection_type.as_deref(), Some("direct"));
    assert_eq!(snapshot.node_id.as_deref(), Some(server_id.as_str()));
    assert!(snapshot.node_addr.is_some());
    // The loopback connection is direct, so nothing is held back.
    assert_eq!(
        strategies(&decode(&response)),
        ["REMUX", "HLS_COPY", "TRANSCODE"]
    );

    let mut stream = tokio::time::timeout(
        Duration::from_secs(30),
        client.send_hls_request(
            server_id.clone(),
            HlsRequest {
                session_id: format!("direct:{file}"),
                path: "file".to_owned(),
                range_start: Some(10),
                range_end: Some(29),
                auth_token: Some(token.clone()),
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(stream.header.status, 206);
    assert_eq!(
        stream.header.content_range.as_deref(),
        Some("bytes 10-29/1000")
    );
    let mut body = Vec::new();
    while let Some(chunk) = stream.chunk_rx.recv().await {
        body.extend(chunk);
    }
    assert_eq!(body, content()[10..30]);
    assert_eq!(stream.outcome.await.unwrap(), Ok(()));

    // The same range of an S3-backed file travels in storage chunks.
    let mut stream = tokio::time::timeout(
        Duration::from_secs(30),
        client.send_hls_request(
            server_id.clone(),
            HlsRequest {
                session_id: format!("direct:{s3_file}"),
                path: "file".to_owned(),
                range_start: Some(100),
                range_end: Some(199),
                auth_token: Some(token),
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(stream.header.status, 206);
    assert_eq!(
        stream.header.content_range.as_deref(),
        Some("bytes 100-199/1000")
    );
    let mut body = Vec::new();
    while let Some(chunk) = stream.chunk_rx.recv().await {
        body.extend(chunk);
    }
    assert_eq!(body, content()[100..200]);
    assert_eq!(stream.outcome.await.unwrap(), Ok(()));

    client.shutdown().await;
    server.stop().await;
}
