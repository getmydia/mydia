use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::extract::{Path as UrlPath, Query as UrlQuery, State};
use axum::http::StatusCode;
use axum::routing::get;
use mydia_cardigann_bench::corpus::{
    Corpus, CorpusOptions, Definition, Query, Skipped, load, parse_credentials,
};
use mydia_net::Client;
use serde_json::{Value, json};

use crate::common::serve;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const FILES: [(&str, &str, &str); 6] = [
    ("movie-site", "public", "search, movie-search"),
    ("tv-site", "public", "search, tv-search"),
    ("plain-site", "public", "search"),
    ("priv-site", "private", "search"),
    ("both-site", "public", "search, tv-search, movie-search"),
    ("gone-site", "public", "search"),
];

/// A GitHub that counts the definitions it hands out.
struct GitHub {
    base: String,
    fetched: Arc<AtomicUsize>,
    cache: tempfile::TempDir,
}

impl GitHub {
    async fn start() -> Self {
        let fetched = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .route(
                "/repos/Prowlarr/Indexers/commits/{name}",
                get(|UrlPath(name): UrlPath<String>| async move {
                    assert_eq!(name, "master");
                    axum::Json(json!({"sha": COMMIT}))
                }),
            )
            .route(
                "/repos/Prowlarr/Indexers/contents/definitions/v11",
                get(listing),
            )
            .route("/raw/{name}", get(raw))
            .with_state(Arc::clone(&fetched));
        Self {
            base: serve(router).await,
            fetched,
            cache: tempfile::tempdir().unwrap(),
        }
    }

    fn options(&self) -> CorpusOptions {
        CorpusOptions {
            cache_dir: self.cache.path().to_owned(),
            ..CorpusOptions::default()
        }
    }

    async fn load(&self, options: CorpusOptions) -> Corpus {
        load(&Client::direct(), &self.base, &options).await.unwrap()
    }
}

async fn listing(
    UrlQuery(query): UrlQuery<Vec<(String, String)>>,
    headers: axum::http::HeaderMap,
) -> axum::Json<Value> {
    assert_eq!(query, [("ref".to_owned(), COMMIT.to_owned())]);
    let host = headers["host"].to_str().unwrap();
    let file = |name: &str, kind: &str| json!({"name": name, "type": kind, "download_url": format!("http://{host}/raw/{name}")});
    let mut files: Vec<Value> = FILES
        .iter()
        .map(|(id, ..)| file(&format!("{id}.yml"), "file"))
        .collect();
    files.extend([file("README.md", "file"), file("old.yml", "dir")]);
    axum::Json(files.into())
}

async fn raw(
    State(fetched): State<Arc<AtomicUsize>>,
    UrlPath(name): UrlPath<String>,
) -> Result<String, StatusCode> {
    fetched.fetch_add(1, Ordering::Relaxed);
    let (id, kind, modes) = FILES
        .iter()
        .find(|(id, ..)| *id != "gone-site" && name == format!("{id}.yml"))
        .ok_or(StatusCode::NOT_FOUND)?;
    let modes: Vec<String> = modes
        .split(", ")
        .map(|mode| format!("    {mode}: [q]"))
        .collect();
    let modes = modes.join("\n");
    let delay = if *id == "tv-site" {
        "requestDelay: 2.5\n"
    } else {
        ""
    };
    Ok(format!(
        "id: {id}\nname: {id} name\ntype: {kind}\n{delay}caps:\n  modes:\n{modes}"
    ))
}

fn ids(corpus: &Corpus) -> Vec<&str> {
    corpus.definitions.iter().map(|d| d.id.as_str()).collect()
}

fn get_one<'a>(corpus: &'a Corpus, id: &str) -> &'a Definition {
    corpus.definitions.iter().find(|d| d.id == id).unwrap()
}

#[tokio::test]
async fn queries_follow_capabilities_and_end_with_the_empty_one() {
    let github = GitHub::start().await;
    let corpus = github.load(github.options()).await;
    assert_eq!(corpus.commit, COMMIT);
    for (id, label, term) in [
        ("movie-site", "movie", "1080p"),
        ("both-site", "movie", "1080p"),
        ("tv-site", "tv", "S01E01"),
        ("plain-site", "generic", "2024"),
    ] {
        let expected = [
            Query { label, term },
            Query {
                label: "rss",
                term: "",
            },
        ];
        assert_eq!(get_one(&corpus, id).queries, expected, "{id}");
    }
    assert!(get_one(&corpus, "tv-site").delayed);
    assert!(!get_one(&corpus, "movie-site").delayed);
}

#[tokio::test]
async fn private_definitions_need_credentials_and_failed_downloads_are_reported() {
    let github = GitHub::start().await;
    let corpus = github.load(github.options()).await;
    assert_eq!(
        ids(&corpus),
        ["both-site", "movie-site", "plain-site", "tv-site"]
    );
    let skipped = |id: &str, reason: &str| Skipped {
        id: id.to_owned(),
        reason: reason.to_owned(),
    };
    assert_eq!(
        corpus.skipped,
        [
            skipped("gone-site", "not downloaded: HTTP 404"),
            skipped("priv-site", "private, and no credentials given"),
        ]
    );

    let mut options = github.options();
    options.credentials = parse_credentials("priv-site: {username: u, pin: 12}").unwrap();
    let corpus = github.load(options).await;
    let private = get_one(&corpus, "priv-site");
    assert_eq!(private.kind, "private");
    assert_eq!(private.settings["username"], "u");
    assert_eq!(private.settings["pin"], "12");
}

#[tokio::test]
async fn limit_and_only_apply_in_id_order() {
    let github = GitHub::start().await;
    let limited = CorpusOptions {
        limit: Some(2),
        ..github.options()
    };
    assert_eq!(
        ids(&github.load(limited).await),
        ["both-site", "movie-site"]
    );
    let only = Some(["tv-site", "plain-site"].map(str::to_owned).to_vec());
    let chosen = CorpusOptions {
        only,
        ..github.options()
    };
    assert_eq!(ids(&github.load(chosen).await), ["plain-site", "tv-site"]);
}

#[tokio::test]
async fn an_unknown_id_in_only_is_an_error() {
    let github = GitHub::start().await;
    let only = Some(["tv-site", "nope"].map(str::to_owned).to_vec());
    let options = CorpusOptions {
        only,
        ..github.options()
    };
    let error = load(&Client::direct(), &github.base, &options)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("nope"), "{error}");
}

#[tokio::test]
async fn definitions_are_cached_under_the_commit() {
    let github = GitHub::start().await;
    let chosen = CorpusOptions {
        only: Some(vec!["movie-site".to_owned()]),
        ..github.options()
    };
    github.load(chosen.clone()).await;
    assert!(
        Path::new(&chosen.cache_dir)
            .join(COMMIT)
            .join("movie-site.yml")
            .exists()
    );
    github.load(chosen).await;
    assert_eq!(github.fetched.load(Ordering::Relaxed), 1);
}

#[test]
fn unreadable_credentials_are_refused_without_quoting_them() {
    for text in [
        "priv-site: hunter2",
        "priv-site: {a: [hunter2]}",
        "a: {b: \"hunter2",
    ] {
        let error = format!("{:#}", parse_credentials(text).unwrap_err());
        assert!(
            error.contains("credentials") && !error.contains("hunter2"),
            "{error}"
        );
    }
}
