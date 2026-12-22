//! `Mydia.Media.RemoteFilter` / `RemoteSignals` over the fake relay.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::{FakeRelay, service};
use mydia_core::auth::Restrictions;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_metadata::{MediaKind, Metadata, Provider, SearchResult};

fn movie(id: &str, genre_ids: Vec<i64>, language: Option<&str>) -> SearchResult {
    SearchResult {
        provider_id: id.to_owned(),
        provider: Provider::Tmdb,
        media_type: MediaKind::Movie,
        title: Some(format!("Movie {id}")),
        name: None,
        original_title: None,
        original_name: None,
        year: Some(2000),
        release_date: None,
        first_air_date: None,
        poster_path: None,
        backdrop_path: None,
        id: id.parse().ok(),
        imdb_id: None,
        overview: None,
        popularity: None,
        vote_average: None,
        vote_count: None,
        original_language: language.map(str::to_owned),
        content_rating: None,
        genre_ids,
        origin_country: Vec::new(),
    }
}

async fn setup() -> (TestDb, FakeRelay, Metadata) {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let relay = FakeRelay::start().await;
    let metadata = service(&db, &relay, &[]).await;
    (db, relay, metadata)
}

fn restricted(categories: Option<&[&str]>, max_age: Option<i32>) -> Restrictions {
    Restrictions::new(
        categories.map(|c| c.iter().map(|s| (*s).to_owned()).collect()),
        max_age,
    )
}

#[tokio::test]
async fn unrestricted_scopes_keep_every_hit_without_lookups() {
    let (_db, relay, metadata) = setup().await;
    let hits = vec![
        movie("603", Vec::new(), None),
        movie("603", vec![28], Some("en")),
    ];
    let kept = metadata
        .filter_results(hits.clone(), &Restrictions::default())
        .await;
    assert_eq!(kept, hits);
    assert!(relay.seen().is_empty(), "{:?}", relay.seen());
}

#[tokio::test]
async fn category_limits_classify_from_the_hit_without_detail_fetches() {
    let (_db, relay, metadata) = setup().await;
    let hits = vec![movie("603", vec![28, 878], Some("en"))];

    let kept = metadata
        .filter_results(hits.clone(), &restricted(Some(&["movie"]), None))
        .await;
    assert_eq!(kept.len(), 1);
    assert!(
        relay.hits("/tmdb/movies/603").is_empty(),
        "category came from the hit's genres: {:?}",
        relay.seen()
    );

    let hidden = metadata
        .filter_results(hits, &restricted(Some(&["anime_movie"]), None))
        .await;
    assert!(hidden.is_empty());
}

#[tokio::test]
async fn age_limits_fetch_certification_once_and_fail_closed() {
    let (_db, relay, metadata) = setup().await;
    let hits = vec![movie("603", vec![28, 878], Some("en"))];

    let hidden = metadata
        .filter_results(hits.clone(), &restricted(None, Some(12)))
        .await;
    assert!(hidden.is_empty(), "The Matrix is R (17), hidden from 12");

    let visible = metadata
        .filter_results(hits, &restricted(None, Some(18)))
        .await;
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].content_rating.as_deref(), Some("R"));
    assert_eq!(
        relay.hits("/tmdb/movies/603").len(),
        1,
        "the second scope used the cached signals"
    );

    // An unknown title has no certification: an age limit hides it.
    let unknown = vec![movie("999", Vec::new(), Some("en"))];
    let hidden = metadata
        .filter_results(unknown, &restricted(None, Some(18)))
        .await;
    assert!(hidden.is_empty());
}

#[tokio::test]
async fn missing_signals_need_a_lookup_and_fall_back_to_the_hit_when_it_fails() {
    let (_db, _relay, metadata) = setup().await;
    let bare = vec![movie("603", Vec::new(), None)];
    let kept = metadata
        .filter_results(bare, &restricted(Some(&["movie"]), None))
        .await;
    assert_eq!(
        kept.len(),
        1,
        "detail genres Action/Science Fiction -> movie"
    );

    let unknown = vec![movie("999", Vec::new(), None)];
    let hidden = metadata
        .filter_results(unknown, &restricted(Some(&["movie"]), None))
        .await;
    assert!(
        hidden.is_empty(),
        "no signals and a failed lookup is hidden"
    );

    // A hit with its own signals still classifies when the lookup fails,
    // and fails closed only under an age limit.
    let with_signals = vec![movie("999", vec![28], Some("en"))];
    let kept = metadata
        .filter_results(with_signals.clone(), &restricted(Some(&["movie"]), None))
        .await;
    assert_eq!(kept.len(), 1);
    let hidden = metadata
        .filter_results(with_signals, &restricted(None, Some(18)))
        .await;
    assert!(hidden.is_empty());
}
