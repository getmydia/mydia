//! The relay client against a fake relay serving recorded TMDB and TVDB
//! answers: requests sent, parsing, caching, errors and the TVDB transform.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::float_cmp,
    clippy::similar_names,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::{Failure, FakeRelay, service};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_metadata::{
    CuratedList, DiscoverOptions, FetchOptions, ImageOptions, MediaKind, Metadata, MetadataError,
    Provider, Ref, SearchOptions, SeasonOptions, SeasonOrder, default_append_to_response,
};

async fn setup(env: &[(&str, &str)]) -> (TestDb, FakeRelay, Metadata) {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let relay = FakeRelay::start().await;
    let metadata = service(&db, &relay, env).await;
    (db, relay, metadata)
}

fn movie() -> FetchOptions {
    FetchOptions {
        media_type: Some(MediaKind::Movie),
        ..FetchOptions::default()
    }
}

fn show() -> FetchOptions {
    FetchOptions {
        media_type: Some(MediaKind::TvShow),
        ..FetchOptions::default()
    }
}

#[tokio::test]
async fn searches_tmdb_movies_and_drops_hits_without_an_id() {
    let (_db, relay, metadata) = setup(&[]).await;
    let results = metadata
        .search(
            "The Matrix",
            &SearchOptions {
                media_type: Some(MediaKind::Movie),
                year: Some(1999),
                ..SearchOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(results.len(), 2);
    let first = &results[0];
    assert_eq!(first.provider_id, "603");
    assert_eq!(first.provider, Provider::Tmdb);
    assert_eq!(first.media_type, MediaKind::Movie);
    assert_eq!(first.title.as_deref(), Some("The Matrix"));
    assert_eq!(first.year, Some(1999));
    assert_eq!(first.vote_average, Some(7.9));
    assert_eq!(first.genre_ids, vec![28, 878]);

    let hit = &relay.hits("/tmdb/movies/search")[0];
    assert_eq!(hit.param("query"), Some("The Matrix"));
    assert_eq!(hit.param("language"), Some("en-US"));
    assert_eq!(hit.param("include_adult"), Some("false"));
    assert_eq!(hit.param("page"), Some("1"));
    assert_eq!(hit.param("year"), Some("1999"));

    // Cached for an hour: the same search asks the relay nothing.
    metadata
        .search(
            "The Matrix",
            &SearchOptions {
                media_type: Some(MediaKind::Movie),
                year: Some(1999),
                ..SearchOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(relay.hits("/tmdb/movies/search").len(), 1);
}

#[tokio::test]
async fn searches_shows_on_tvdb_unless_tmdb_is_asked() {
    let (_db, relay, metadata) = setup(&[]).await;
    let tvdb = metadata
        .search(
            "Breaking Bad",
            &SearchOptions {
                media_type: Some(MediaKind::TvShow),
                year: Some(2008),
                ..SearchOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(tvdb.len(), 2);
    assert_eq!(tvdb[0].provider, Provider::Tvdb);
    assert_eq!(tvdb[0].provider_id, "81189");
    assert_eq!(tvdb[0].title.as_deref(), Some("Breaking Bad"));
    assert_eq!(tvdb[0].overview.as_deref(), Some("A chemistry teacher..."));
    assert_eq!(tvdb[0].year, Some(2008));
    assert_eq!(tvdb[1].year, Some(2011), "year from first_air_time");
    let hit = &relay.hits("/tvdb/search")[0];
    assert_eq!(hit.param("type"), Some("series"));
    assert_eq!(hit.param("year"), Some("2008"));

    let tmdb = metadata
        .search(
            "Breaking Bad",
            &SearchOptions {
                media_type: Some(MediaKind::TvShow),
                provider: Some(Provider::Tmdb),
                ..SearchOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(tmdb[0].provider, Provider::Tmdb);
    assert_eq!(tmdb[0].media_type, MediaKind::TvShow);
    assert_eq!(tmdb[0].title.as_deref(), Some("Breaking Bad"));
    assert_eq!(tmdb[0].year, Some(2008));

    let err = metadata
        .search("", &SearchOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, MetadataError::InvalidRequest(_)), "{err:?}");
}

#[tokio::test]
async fn fetches_a_movie_with_every_field() {
    let (_db, relay, metadata) = setup(&[]).await;
    let m = metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap();
    assert_eq!(m.provider_id, "603");
    assert_eq!(m.provider, Provider::Tmdb);
    assert_eq!(m.title.as_deref(), Some("The Matrix"));
    assert_eq!(m.year, Some(1999));
    assert_eq!(m.release_date.as_deref(), Some("1999-03-30"));
    assert_eq!(m.runtime, Some(136));
    assert_eq!(m.content_rating.as_deref(), Some("R"), "US preferred");
    assert_eq!(m.genres, vec!["Action", "Science Fiction"]);
    assert_eq!(m.imdb_id.as_deref(), Some("tt0133093"));
    assert_eq!(m.production_countries, vec!["AU", "US"]);
    assert_eq!(m.spoken_languages, vec!["en"]);
    assert_eq!(m.cast.len(), 2);
    assert_eq!(m.cast[0].name.as_deref(), Some("Keanu Reeves"));
    assert_eq!(m.cast[0].tmdb_person_id, Some(6384));
    assert_eq!(m.crew.len(), 2, "only directors, producers and writers");
    assert_eq!(m.alternative_titles, vec!["Matrix", "マトリックス"]);
    let keys: Vec<_> = m.videos.iter().map(|v| v.key.as_deref().unwrap()).collect();
    assert_eq!(keys, vec!["newtrailer", "oldtrailer", "fan", "teaserkey"]);
    assert_eq!(m.collection_id, Some(2344));
    assert_eq!(m.collection_name.as_deref(), Some("The Matrix Collection"));
    assert_eq!(m.digital_release_date.as_deref(), Some("2000-11-20"));
    assert_eq!(m.physical_release_date.as_deref(), Some("1999-09-21"));
    assert_eq!(m.recommended_tmdb_ids, vec![604, 605]);
    assert_eq!(m.schema_version, 3);
    assert!(m.seasons.is_none());

    let hit = &relay.hits("/tmdb/movies/603")[0];
    assert_eq!(
        hit.param("append_to_response"),
        Some("credits,alternative_titles,videos,external_ids,release_dates")
    );

    // The serialized form uses Elixir's field names.
    let json = serde_json::to_value(&m).unwrap();
    assert_eq!(json["media_type"], "movie");
    assert_eq!(json["provider"], "tmdb");
    assert_eq!(json["videos"][0]["type"], "Trailer");

    // A full-detail fetch asks for the default resources.
    metadata
        .fetch(
            Ref::tmdb(603),
            &FetchOptions {
                media_type: Some(MediaKind::Movie),
                append_to_response: Some(default_append_to_response(MediaKind::Movie)),
                ..FetchOptions::default()
            },
        )
        .await
        .unwrap();
    let hits = relay.hits("/tmdb/movies/603");
    assert_eq!(hits.len(), 2, "a different append list is another entry");
    assert_eq!(
        hits[1].param("append_to_response"),
        Some(
            "credits,images,videos,keywords,recommendations,external_ids,alternative_titles,release_dates"
        )
    );
}

#[tokio::test]
async fn fetches_a_tmdb_show() {
    let (_db, relay, metadata) = setup(&[]).await;
    let m = metadata.fetch(Ref::tmdb(1396), &show()).await.unwrap();
    assert_eq!(m.media_type, MediaKind::TvShow);
    assert_eq!(m.title.as_deref(), Some("Breaking Bad"));
    assert_eq!(m.runtime, Some(45));
    assert_eq!(m.content_rating.as_deref(), Some("TV-MA"));
    assert_eq!(m.number_of_seasons, Some(5));
    assert_eq!(m.first_air_date.as_deref(), Some("2008-01-20"));
    assert_eq!(m.in_production, Some(false));
    let seasons = m.seasons.unwrap();
    assert_eq!(seasons.len(), 2);
    assert_eq!(seasons[1].season_number, Some(1));
    assert_eq!(seasons[1].episode_count, Some(7));
    assert_eq!(m.external_ids.unwrap().tvdb, Some(81189));
    assert!(
        relay.hits("/tmdb/tv/shows/1396")[0]
            .param("append_to_response")
            .unwrap()
            .ends_with(",content_ratings")
    );
}

#[tokio::test]
async fn caches_answers_but_not_failures() {
    let (_db, relay, metadata) = setup(&[]).await;
    metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap();
    metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap();
    assert_eq!(relay.hits("/tmdb/movies/603").len(), 1);

    let missing = metadata.fetch(Ref::tmdb(42), &movie()).await.unwrap_err();
    assert!(matches!(missing, MetadataError::NotFound(ref m) if m == "Media not found: 42"));
    assert_eq!(
        relay.hits("/tmdb/movies/42").len(),
        1,
        "404 is not transient"
    );

    relay.fail("/tmdb/movies/550", 500);
    let err = metadata.fetch(Ref::tmdb(550), &movie()).await.unwrap_err();
    assert!(matches!(err, MetadataError::Api(ref m) if m == "Fetch failed with status 500"));
    metadata.fetch(Ref::tmdb(550), &movie()).await.unwrap_err();
    assert_eq!(
        relay.hits("/tmdb/movies/550").len(),
        8,
        "each failed call tried the four attempts and failures are not cached"
    );
}

#[tokio::test]
async fn retries_transient_relay_failures_then_answers() {
    let (_db, relay, metadata) = setup(&[]).await;
    relay.fail_sequence(
        "/tmdb/movies/603",
        &[
            Failure::new(503).header("retry-after", "0"),
            Failure::new(500),
        ],
    );
    let m = metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap();
    assert_eq!(m.title.as_deref(), Some("The Matrix"));
    assert_eq!(
        relay.hits("/tmdb/movies/603").len(),
        3,
        "two failures then the answer"
    );
}

#[tokio::test]
async fn retries_transient_failures_at_most_three_times() {
    let (_db, relay, metadata) = setup(&[]).await;
    relay.fail("/tmdb/movies/603", 503);
    let err = metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap_err();
    assert!(matches!(err, MetadataError::Api(ref m) if m == "Fetch failed with status 503"));
    assert_eq!(
        relay.hits("/tmdb/movies/603").len(),
        4,
        "the first request plus three retries"
    );
}

#[tokio::test]
async fn does_not_retry_non_transient_failures() {
    let (_db, relay, metadata) = setup(&[]).await;
    relay.fail("/tmdb/movies/603", 400);
    let err = metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap_err();
    assert!(matches!(err, MetadataError::Api(ref m) if m == "Fetch failed with status 400"));
    assert_eq!(relay.hits("/tmdb/movies/603").len(), 1);
}

#[tokio::test]
async fn fetch_by_ref_bypasses_the_warm_cache_while_fetch_stays_cached() {
    let (_db, relay, metadata) = setup(&[]).await;
    // Normal reads use the one-hour cache: the second fetch asks nothing.
    metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap();
    metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap();
    assert_eq!(relay.hits("/tmdb/movies/603").len(), 1);

    // The uncached path (Refresh.fetch/5, EpisodeSync, Media.Add) always
    // goes to the relay, even with a warm cache entry for the same key.
    metadata
        .fetch_by_ref(Ref::tmdb(603), &movie())
        .await
        .unwrap();
    assert_eq!(relay.hits("/tmdb/movies/603").len(), 2);
    metadata
        .fetch_by_ref(Ref::tmdb(603), &movie())
        .await
        .unwrap();
    assert_eq!(relay.hits("/tmdb/movies/603").len(), 3);

    // The warm entry still answers the cached wrapper afterwards.
    metadata.fetch(Ref::tmdb(603), &movie()).await.unwrap();
    assert_eq!(relay.hits("/tmdb/movies/603").len(), 3);
}

#[tokio::test]
async fn a_guessed_type_is_vetted_against_known_ids() {
    let (_db, relay, metadata) = setup(&[]).await;
    // Listing 1396 as a show records its type.
    metadata
        .curated(CuratedList::Trending, MediaKind::TvShow, 1)
        .await
        .unwrap();
    let err = metadata
        .fetch(Ref::tmdb(1396), &FetchOptions::default())
        .await
        .unwrap_err();
    assert!(
        matches!(err, MetadataError::InvalidRequest(ref m) if m == "Provider ID 1396 is a tv_show, not a movie"),
        "{err:?}"
    );
    assert!(relay.hits("/tmdb/movies/1396").is_empty());
}

#[tokio::test]
async fn fetches_a_tvdb_show_in_tmdb_shape() {
    let (_db, relay, metadata) = setup(&[]).await;
    let m = metadata.fetch(Ref::tvdb(81189), &show()).await.unwrap();
    assert_eq!(m.provider, Provider::Tvdb);
    assert_eq!(m.provider_id, "81189");
    assert_eq!(
        m.title.as_deref(),
        Some("Breaking Bad"),
        "English translation"
    );
    assert_eq!(
        m.overview.as_deref(),
        Some("A high school chemistry teacher...")
    );
    assert_eq!(m.year, Some(2008));
    assert_eq!(m.status.as_deref(), Some("Ended"));
    assert_eq!(m.in_production, Some(false));
    assert_eq!(m.genres, vec!["Drama", "Thriller"]);
    assert_eq!(
        m.poster_path.as_deref(),
        Some("https://artworks.thetvdb.com/banners/posters/81189-10.jpg")
    );
    assert_eq!(
        m.backdrop_path.as_deref(),
        Some("https://artworks.thetvdb.com/banners/fanart.jpg")
    );
    assert_eq!(m.content_rating.as_deref(), Some("TV-MA"));
    assert_eq!(m.origin_country, vec!["usa"]);
    // TVDB has no viewer rating: TMDB's, through the cross-reference.
    assert_eq!(m.vote_average, Some(8.9));
    assert_eq!(m.vote_count, Some(13000));
    assert_eq!(m.number_of_seasons, Some(2), "official ordering only");
    assert_eq!(m.number_of_episodes, Some(3));
    let seasons = m.seasons.clone().unwrap();
    assert_eq!(seasons[0].season_number, Some(0));
    assert_eq!(seasons[1].tvdb_season_id, Some(30272));
    assert_eq!(seasons[1].name.as_deref(), Some("Season 1"));
    let ext = m.external_ids.clone().unwrap();
    assert_eq!(ext.tmdb, Some(1396));
    assert_eq!(m.imdb_id.as_deref(), Some("tt0903747"));
    assert_eq!(m.alternative_titles, vec!["BB", "Breaking Bad DE"]);
    // Cast in TVDB's sort order, linked to TMDB people through the show's
    // TMDB cross-reference; an ambiguous name stays unlinked.
    let cast: Vec<_> = m
        .cast
        .iter()
        .map(|c| (c.name.clone().unwrap(), c.tmdb_person_id))
        .collect();
    assert_eq!(
        cast,
        vec![
            ("Bryan Cranston".to_owned(), Some(17419)),
            ("Aaron Paul".to_owned(), Some(84497)),
            ("Dup Name".to_owned(), None),
        ]
    );
    assert_eq!(m.schema_version, 3);
    // No TVDB trailer: TMDB's videos through the cross-reference.
    assert_eq!(m.videos[0].key.as_deref(), Some("bbtrailer"));
    assert_eq!(
        relay.hits("/tvdb/series/81189/extended")[0].param("meta"),
        Some("translations")
    );

    // The DVD ordering groups the seasons differently.
    let dvd = metadata
        .fetch(
            Ref::tvdb(81189),
            &FetchOptions {
                media_type: Some(MediaKind::TvShow),
                season_order: Some(SeasonOrder::Dvd),
                ..FetchOptions::default()
            },
        )
        .await
        .unwrap();
    let numbers: Vec<_> = dvd
        .seasons
        .unwrap()
        .iter()
        .map(|s| s.tvdb_season_id.unwrap())
        .collect();
    assert_eq!(numbers, vec![40001, 40002]);
}

#[tokio::test]
async fn a_tvdb_show_without_tmdb_votes_or_answer_has_no_rating() {
    let (_db, relay, metadata) = setup(&[]).await;
    let mut unvoted: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/relay/tmdb/tv/shows/1396.json")).unwrap();
    unvoted["vote_average"] = serde_json::json!(0.0);
    unvoted["vote_count"] = serde_json::json!(0);
    relay.answer("/tmdb/tv/shows/1396", unvoted);
    let m = metadata.fetch(Ref::tvdb(81189), &show()).await.unwrap();
    assert_eq!((m.vote_average, m.vote_count), (None, None));

    // A TMDB failure leaves the show unrated instead of failing the fetch.
    let (_db, relay, metadata) = setup(&[]).await;
    relay.fail("/tmdb/tv/shows/1396", 404);
    let m = metadata.fetch(Ref::tvdb(81189), &show()).await.unwrap();
    assert_eq!(m.title.as_deref(), Some("Breaking Bad"));
    assert_eq!(m.content_rating.as_deref(), Some("TV-MA"));
    assert_eq!(m.vote_average, None);
}

#[tokio::test]
async fn tvdb_titles_follow_the_configured_language() {
    let (_db, _relay, metadata) = setup(&[("METADATA_LANGUAGE", "de-DE")]).await;
    assert_eq!(metadata.language(), "de-DE");
    let m = metadata.fetch(Ref::tvdb(81189), &show()).await.unwrap();
    assert_eq!(m.title.as_deref(), Some("Breaking Bad DE"));
    // No German overview: English, the next choice.
    assert_eq!(
        m.overview.as_deref(),
        Some("A high school chemistry teacher...")
    );
}

#[tokio::test]
async fn fetches_seasons_from_both_providers() {
    let (_db, relay, metadata) = setup(&[]).await;
    let tmdb = metadata
        .fetch_season(Ref::tmdb(1396), 1, &SeasonOptions::default())
        .await
        .unwrap();
    assert_eq!(tmdb.season_number, Some(1));
    assert_eq!(tmdb.episode_count, 2);
    assert_eq!(tmdb.episodes[0].name.as_deref(), Some("Pilot"));
    assert_eq!(tmdb.episodes[0].air_date.as_deref(), Some("2008-01-20"));
    assert_eq!(tmdb.episodes[0].runtime, Some(58));
    assert_eq!(
        relay.hits("/tmdb/tv/shows/1396/1")[0].param("language"),
        Some("en-US")
    );

    let err = metadata
        .fetch_season(Ref::tvdb(81189), 1, &SeasonOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, MetadataError::InvalidConfig(_)));

    let tvdb = metadata
        .fetch_season(
            Ref::tvdb(81189),
            1,
            &SeasonOptions {
                tvdb_season_id: Some(30272),
                ..SeasonOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(tvdb.name.as_deref(), Some("Season 1"));
    assert_eq!(tvdb.episode_count, 3);
    let pilot = &tvdb.episodes[0];
    assert_eq!(pilot.name.as_deref(), Some("Pilot"), "translated");
    assert_eq!(
        pilot.overview.as_deref(),
        Some("Walter White, a chemistry teacher...")
    );
    assert_eq!(pilot.absolute_number, Some(1));
    assert_eq!(pilot.provider_episode_id.as_deref(), Some("349232"));
    // Its translation fetch 404s: the native name stays.
    assert_eq!(
        tvdb.episodes[1].name.as_deref(),
        Some("Cat's in the Bag...")
    );
    assert_eq!(relay.hits("/tvdb/episodes/349233/extended").len(), 1);

    // Cached for a day.
    metadata
        .fetch_season(Ref::tmdb(1396), 1, &SeasonOptions::default())
        .await
        .unwrap();
    assert_eq!(relay.hits("/tmdb/tv/shows/1396/1").len(), 1);
    metadata.invalidate_season(1396, 1, None, None);
    metadata
        .fetch_season(Ref::tmdb(1396), 1, &SeasonOptions::default())
        .await
        .unwrap();
    assert_eq!(relay.hits("/tmdb/tv/shows/1396/1").len(), 2);
}

#[tokio::test]
async fn fetches_images_from_both_providers() {
    let (_db, _relay, metadata) = setup(&[]).await;
    let tmdb = metadata
        .fetch_images(Ref::tmdb(603), &ImageOptions::default())
        .await
        .unwrap();
    assert_eq!(tmdb.posters[0].file_path.as_deref(), Some("/poster-en.jpg"));
    assert_eq!(tmdb.posters[0].language.as_deref(), Some("en"));
    assert_eq!(tmdb.backdrops.len(), 1);
    assert_eq!(tmdb.logos.len(), 1);

    let tvdb = metadata
        .fetch_images(Ref::tvdb(81189), &ImageOptions::default())
        .await
        .unwrap();
    assert_eq!(tvdb.posters.len(), 1);
    assert_eq!(tvdb.backdrops.len(), 1);
    assert!(tvdb.logos.is_empty());
}

#[tokio::test]
async fn curated_lists_discover_and_genres() {
    let (_db, relay, metadata) = setup(&[]).await;
    for (list, kind, path) in [
        (
            CuratedList::Trending,
            MediaKind::Movie,
            "/tmdb/movies/trending",
        ),
        (
            CuratedList::Popular,
            MediaKind::Movie,
            "/tmdb/movies/popular",
        ),
        (
            CuratedList::Upcoming,
            MediaKind::Movie,
            "/tmdb/movies/upcoming",
        ),
        (
            CuratedList::NowPlaying,
            MediaKind::Movie,
            "/tmdb/movies/now_playing",
        ),
        (
            CuratedList::Trending,
            MediaKind::TvShow,
            "/tmdb/tv/trending",
        ),
        (CuratedList::Popular, MediaKind::TvShow, "/tmdb/tv/popular"),
        (
            CuratedList::OnTheAir,
            MediaKind::TvShow,
            "/tmdb/tv/on_the_air",
        ),
        (
            CuratedList::AiringToday,
            MediaKind::TvShow,
            "/tmdb/tv/airing_today",
        ),
    ] {
        let page = metadata.curated(list, kind, 1).await.unwrap();
        assert!(!page.results.is_empty(), "{path}");
        assert!(page.results.iter().all(|r| r.media_type == kind));
        assert_eq!(relay.hits(path).len(), 1, "{path}");
    }
    let trending = metadata
        .curated(CuratedList::Trending, MediaKind::Movie, 1)
        .await
        .unwrap();
    assert_eq!(trending.total_pages, 2);
    assert_eq!(relay.hits("/tmdb/movies/trending").len(), 1, "cached");

    let found = metadata
        .discover(
            MediaKind::Movie,
            &DiscoverOptions {
                genres: Some("28,878".into()),
                original_language: Some("en".into()),
                min_rating: Some("7".into()),
                release_date_gte: Some("1980-01-01".into()),
                release_date_lte: Some("1999-12-31".into()),
                sort_by: Some("vote_average.desc".into()),
                page: Some(2),
                ..DiscoverOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(found.page, 2);
    let hit = &relay.hits("/tmdb/movies/discover")[0];
    assert_eq!(hit.param("with_genres"), Some("28,878"));
    assert_eq!(hit.param("with_original_language"), Some("en"));
    assert_eq!(hit.param("vote_average.gte"), Some("7"));
    assert_eq!(hit.param("primary_release_date.gte"), Some("1980-01-01"));
    assert_eq!(hit.param("primary_release_date.lte"), Some("1999-12-31"));
    assert_eq!(hit.param("sort_by"), Some("vote_average.desc"));
    assert_eq!(hit.param("page"), Some("2"));

    metadata
        .discover(
            MediaKind::TvShow,
            &DiscoverOptions {
                year: Some(2011),
                release_date_gte: Some("2011-01-01".into()),
                ..DiscoverOptions::default()
            },
        )
        .await
        .unwrap();
    let hit = &relay.hits("/tmdb/tv/discover")[0];
    assert_eq!(hit.param("first_air_date_year"), Some("2011"));
    assert_eq!(hit.param("first_air_date.gte"), Some("2011-01-01"));
    assert_eq!(hit.param("sort_by"), Some("popularity.desc"));

    let genres = metadata.genres(MediaKind::Movie).await.unwrap();
    assert_eq!(genres.len(), 3);
    assert_eq!(genres[0].name.as_deref(), Some("Action"));

    let trending = metadata.trending(MediaKind::Movie).await.unwrap();
    assert_eq!(trending[0].provider_id, "603");
}

#[tokio::test]
async fn collections_recommendations_and_watch_providers() {
    let (_db, _relay, metadata) = setup(&[]).await;
    let c = metadata.fetch_collection(2344, None).await.unwrap();
    assert_eq!(c.name.as_deref(), Some("The Matrix Collection"));
    assert_eq!(c.parts.len(), 3);
    assert_eq!(c.parts[0].release_date.as_deref(), Some("1999-03-30"));
    assert_eq!(c.parts[2].release_date, None);
    let missing = metadata.fetch_collection(1, None).await.unwrap_err();
    assert!(matches!(missing, MetadataError::NotFound(_)));

    let pools = metadata
        .fetch_recommendations(603, MediaKind::Movie, None)
        .await
        .unwrap();
    assert_eq!(pools.recommendations.len(), 2);
    assert_eq!(pools.similar[0].provider_id, "1858");

    let providers = metadata
        .watch_providers(MediaKind::Movie, "CA")
        .await
        .unwrap();
    let names: Vec<_> = providers.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Netflix", "Disney Plus", "Prime"]);
    assert_eq!(providers[2].display_priority, 9_999);
}

#[tokio::test]
async fn tvdb_orderings() {
    let (_db, _relay, metadata) = setup(&[]).await;
    let raw = metadata.tvdb_raw_seasons(81189).await.unwrap();
    let orderings = Metadata::available_orderings(&raw);
    assert_eq!(orderings.get("official"), Some(&2));
    assert_eq!(orderings.get("dvd"), Some(&2));
    assert_eq!(orderings.get("absolute"), Some(&1));

    let episodes = metadata
        .tvdb_ordering_episodes(81189, SeasonOrder::Dvd, &raw)
        .await
        .unwrap();
    let coords: Vec<_> = episodes
        .iter()
        .map(|e| (e.season_number, e.episode_number))
        .collect();
    assert_eq!(coords, vec![(Some(1), 1), (Some(1), 2), (Some(2), 1)]);
}

#[tokio::test]
async fn connection_test_and_unreachable_relay() {
    let (db, relay, metadata) = setup(&[]).await;
    metadata.test_connection().await.unwrap();
    relay.fail("/configuration", 503);
    let err = metadata.test_connection().await.unwrap_err();
    assert!(matches!(err, MetadataError::Network(ref m) if m == "Relay returned status 503"));

    // A relay nobody listens on.
    let config = common::config(&db, None, &[("METADATA_RELAY_URL", "http://127.0.0.1:9/")]).await;
    let dead = Metadata::new(
        db.db().clone(),
        std::sync::Arc::new(mydia_core::clock::FixedClock::new(common::now())),
        config,
    )
    .with_retry_backoff_scale(0.0);
    assert_eq!(dead.relay_url(), "http://127.0.0.1:9");
    let err = dead.genres(MediaKind::Movie).await.unwrap_err();
    assert!(matches!(err, MetadataError::Network(_)), "{err:?}");
}

#[tokio::test]
async fn language_and_relay_defaults() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let config = common::config(&db, None, &[]).await;
    let metadata = Metadata::new(
        db.db().clone(),
        std::sync::Arc::new(mydia_core::clock::FixedClock::new(common::now())),
        config,
    );
    assert_eq!(metadata.language(), "en-US");
    assert_eq!(metadata.relay_url(), "https://relay.mydia.dev");
    let too_long = common::config(&db, None, &[("METADATA_LANGUAGE", "x")]).await;
    assert_eq!(
        mydia_metadata::settings::language(&too_long.current()),
        "en-US"
    );
}

#[tokio::test]
async fn curated_hook_reads_trending_pages() {
    use mydia_library::hooks::{CuratedListKind, CuratedLists as _};

    let (_db, relay, metadata) = setup(&[]).await;
    let page = metadata
        .page(CuratedListKind::Trending, "movie", 1)
        .await
        .unwrap();
    assert_eq!(page.tmdb_ids.first(), Some(&603));
    assert!(page.tmdb_ids.contains(&27205));
    assert_eq!(page.total_pages, Some(2));
    assert_eq!(relay.seen().last().unwrap().path, "/tmdb/movies/trending");

    let page = metadata
        .page(CuratedListKind::Popular, "tv_show", 1)
        .await
        .unwrap();
    assert!(!page.tmdb_ids.is_empty());
    assert_eq!(relay.seen().last().unwrap().path, "/tmdb/tv/popular");

    assert!(
        metadata
            .page(CuratedListKind::Trending, "episode", 1)
            .await
            .is_err()
    );
    relay.fail("/tmdb/movies/trending", 503);
    assert!(
        metadata
            .page(CuratedListKind::Trending, "movie", 2)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn recommendations_hook_lists_recommended_then_similar_ids() {
    use mydia_library::hooks::Recommendations as _;

    let (_db, relay, metadata) = setup(&[]).await;
    let pools = metadata
        .fetch_recommendations(603, MediaKind::Movie, None)
        .await
        .unwrap();
    let expected: Vec<i64> = pools
        .recommendations
        .iter()
        .chain(&pools.similar)
        .map(|r| r.provider_id.parse().unwrap())
        .collect();
    let ids = metadata.tmdb_ids(603, "movie").await.unwrap();
    assert_eq!(ids, expected);
    assert_eq!(ids.last(), Some(&1858));
    assert!(metadata.tmdb_ids(603, "episode").await.is_err());

    relay.fail("/tmdb/movies/604", 503);
    assert!(metadata.tmdb_ids(604, "movie").await.is_err());
}

#[tokio::test]
async fn recommendations_hook_stops_asking_a_relay_that_does_not_answer() {
    use mydia_library::hooks::Recommendations as _;

    let (_db, relay, metadata) = setup(&[]).await;
    metadata.tmdb_ids(603, "movie").await.unwrap();
    for id in 701..=705 {
        relay.hang(&format!("/tmdb/movies/{id}"));
    }
    for id in 701..=704 {
        let metadata = metadata.clone();
        tokio::spawn(async move { metadata.tmdb_ids(id, "movie").await });
        while relay.hits(&format!("/tmdb/movies/{id}")).is_empty() {
            tokio::task::yield_now().await;
        }
    }
    let extra = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        metadata.tmdb_ids(705, "movie"),
    );
    assert!(extra.await.expect("refused at once").is_err());
    assert!(relay.hits("/tmdb/movies/705").is_empty());
    // A cached answer needs no lookup.
    assert!(metadata.tmdb_ids(603, "movie").await.is_ok());
}

#[tokio::test]
async fn people_search_popular_and_person_credits_parse_and_cache() {
    let (_db, relay, metadata) = setup(&[]).await;

    let page = metadata.popular_people(None, 1).await.unwrap();
    assert_eq!(page.page, 1);
    assert_eq!(page.total_pages, 2);
    assert!(page.more());
    assert_eq!(page.results.len(), 2);
    assert_eq!(page.results[0].name, "Keanu Reeves");
    assert_eq!(
        page.results[0].known_for,
        vec!["The Matrix".to_owned(), "Breaking Bad".to_owned()]
    );
    assert!(page.results[1].known_for.is_empty());
    assert_eq!(relay.seen().last().unwrap().path, "/tmdb/person/popular");

    let page = metadata.search_people("Keanu", None, 1).await.unwrap();
    assert_eq!(page.results.len(), 1);
    let hit = relay.seen().last().unwrap().clone();
    assert_eq!(hit.path, "/tmdb/person/search");
    assert_eq!(hit.param("query"), Some("Keanu"));
    assert_eq!(hit.param("include_adult"), Some("false"));
    assert_eq!(hit.param("page"), Some("1"));
    let before = relay.hits("/tmdb/person/search").len();
    metadata.search_people("Keanu", None, 1).await.unwrap();
    assert_eq!(relay.hits("/tmdb/person/search").len(), before);

    let page = metadata.search_people("Keanu", None, 2).await.unwrap();
    assert_eq!(page.page, 2);
    assert_eq!(page.results[0].name, "Page Two");

    let person = metadata.fetch_person(6384, None).await.unwrap();
    assert_eq!(person.tmdb_id, 6384);
    assert_eq!(person.name, "Keanu Reeves");
    assert_eq!(person.biography, None);
    assert_eq!(person.birthday.as_deref(), Some("1964-09-02"));
    assert_eq!(person.place_of_birth.as_deref(), Some("Beirut, Lebanon"));
    assert_eq!(person.known_for_department.as_deref(), Some("Acting"));
    assert_eq!(person.movie_credits.len(), 1);
    let matrix = &person.movie_credits[0];
    assert_eq!(matrix.title.as_deref(), Some("The Matrix"));
    assert_eq!(matrix.year, Some(1999));
    assert_eq!(matrix.character.as_deref(), Some("Neo / Anderson"));
    assert_eq!(matrix.poster_path.as_deref(), Some("/m.jpg"));
    let search = matrix.to_search_result();
    assert_eq!(search.provider_id, "603");
    assert_eq!(search.release_date.as_deref(), Some("1999-03-30"));
    assert_eq!(search.first_air_date, None);
    assert_eq!(person.tv_credits.len(), 2);
    assert_eq!(person.tv_credits[0].title.as_deref(), Some("Breaking Bad"));
    assert_eq!(person.tv_credits[1].title.as_deref(), Some("Unaired Show"));
    let before = relay.hits("/tmdb/person/6384").len();
    metadata.fetch_person(6384, None).await.unwrap();
    assert_eq!(relay.hits("/tmdb/person/6384").len(), before);
}

#[tokio::test]
async fn regional_sources_build_discover_queries_and_merge_services() {
    use chrono::NaiveDate;
    use mydia_metadata::regional_sources::{
        RegionalSource, available_services, fetch, fetch_mixed,
    };

    let (_db, relay, metadata) = setup(&[]).await;
    let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
    let sources = [
        RegionalSource::InCinemas,
        RegionalSource::ComingSoon,
        RegionalSource::Service {
            id: 8,
            name: "Netflix".to_owned(),
        },
    ];
    let params: Vec<String> = sources.iter().map(RegionalSource::to_param).collect();
    assert_eq!(params, vec!["in_cinemas", "coming_soon", "service-8"]);
    assert_eq!(sources[0].label(), "In cinemas".to_owned());
    assert_eq!(sources[2].label(), "Latest on Netflix".to_owned());
    assert!(sources[0].movies_only());
    assert!(!sources[2].movies_only());
    let found = RegionalSource::find(&sources, "service-8").unwrap();
    assert_eq!(found.to_param(), "service-8");
    assert!(RegionalSource::find(&sources, "service-999").is_none());

    let cinema = sources[0].opts(MediaKind::Movie, "CA", today);
    assert_eq!(cinema.region.as_deref(), Some("CA"));
    assert_eq!(cinema.with_release_type.as_deref(), Some("2|3"));
    assert_eq!(cinema.release_date_gte.as_deref(), Some("2026-11-04"));
    assert_eq!(cinema.release_date_lte.as_deref(), Some("2026-12-16"));
    assert_eq!(cinema.sort_by.as_deref(), Some("popularity.desc"));

    let coming = sources[1].opts(MediaKind::Movie, "CA", today);
    assert_eq!(coming.release_date_gte.as_deref(), Some("2026-12-17"));
    assert_eq!(coming.release_date_lte.as_deref(), Some("2027-03-16"));
    assert_eq!(coming.sort_by.as_deref(), Some("primary_release_date.asc"));

    let service = sources[2].opts(MediaKind::TvShow, "CA", today);
    assert_eq!(service.watch_region.as_deref(), Some("CA"));
    assert_eq!(service.with_watch_providers.as_deref(), Some("8"));
    assert_eq!(
        service.with_watch_monetization_types.as_deref(),
        Some("flatrate")
    );
    assert_eq!(service.release_date_lte.as_deref(), Some("2026-12-16"));
    assert_eq!(service.min_votes.as_deref(), Some("10"));
    assert_eq!(service.sort_by.as_deref(), Some("first_air_date.desc"));

    let results = fetch(&metadata, &sources[0], MediaKind::Movie, "CA", None, today)
        .await
        .unwrap();
    assert!(!results.is_empty());
    let last = relay.seen().last().unwrap().clone();
    assert_eq!(last.path, "/tmdb/movies/discover");
    assert_eq!(last.param("region"), Some("CA"));
    assert_eq!(last.param("with_release_type"), Some("2|3"));
    assert_eq!(last.param("sort_by"), Some("popularity.desc"));

    let mixed = fetch_mixed(&metadata, &sources[2], "CA", None, today)
        .await
        .unwrap();
    assert!(!mixed.is_empty());

    let providers = available_services(&metadata, "CA").await.unwrap();
    let names: Vec<&str> = providers.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Netflix", "Disney Plus", "Prime"]);
}

#[test]
fn regional_source_params_round_trip() {
    use mydia_metadata::regional_sources::RegionalSource;

    assert_eq!(
        RegionalSource::from_param("in_cinemas"),
        Some(RegionalSource::InCinemas)
    );
    assert_eq!(
        RegionalSource::from_param("coming_soon"),
        Some(RegionalSource::ComingSoon)
    );
    let service = RegionalSource::from_param("service-8").unwrap();
    assert_eq!(service.to_param(), "service-8");
    for bad in [
        "service-",
        "service-0",
        "service--3",
        "service-x",
        "netflix",
        "",
    ] {
        assert_eq!(RegionalSource::from_param(bad), None, "{bad}");
    }
}
