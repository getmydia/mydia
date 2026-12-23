//! The player GraphQL `search`, `recentlyAdded`, `trendingInLibrary` and
//! `calendar` fields: sections, ranks and clamps, the rail against the home
//! widget, Elixir's error text, the calendar's shape and order, and
//! restricted users. Also `similar` on movies and shows.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{EmptyMutation, EmptySubscription, MergedObject, Schema};
use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::{Episode, File, Fixture, Item};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors, sdl};
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_library::Library;
use mydia_library::graphql::LibraryQuery;
use mydia_library::hooks::{
    CuratedListKind, CuratedLists, CuratedPage, Recommendations, SearchExtras,
};
use mydia_library::search::{Normalized, SearchKind, SearchResult, SearchSection};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(LibraryQuery);

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query::default(), EmptyMutation, EmptySubscription)
        .disable_suggestions()
        .finish()
}

fn principal(restrictions: Restrictions) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        Role::User,
        restrictions,
        None,
        AuthMethod::Session,
    )
}

fn user() -> Principal {
    principal(Restrictions::default())
}

/// 2026-06-15 02:00 UTC.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap()
}

async fn state(db: &TestDb, services: ServicesBuilder) -> AppState {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
    AppState {
        db: db.db().clone(),
        events: EventBus::new(4),
        config,
        clock: Arc::new(FixedClock::new(now())),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    }
}

async fn run(state: &AppState, who: Option<&Principal>, query: &str) -> Value {
    let ctx = GqlCtx::new(
        state.clone(),
        who.cloned(),
        Source::Http {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        },
        None,
    );
    let mut resp = schema()
        .execute(async_graphql::Request::new(query).data(ctx))
        .await;
    errors::absinthe_compat(&mut resp);
    errors::to_json(&resp)
}

fn ok(body: &Value) -> &Value {
    assert!(body.get("errors").is_none(), "{body}");
    &body["data"]
}

/// A day inside the recently added window, as a file timestamp.
fn recent(day: u32) -> String {
    format!("2026-06-{day:02}T10:00:00Z")
}

async fn movie_with_file(fx: &Fixture<'_>, item: Item, added: &str) -> Uuid {
    let id = fx.insert_movie(item).await;
    fx.insert_movie_file(id, File::new().inserted_at(added))
        .await;
    id
}

/// A collections hook with one fixed hit, for any query.
struct Collections;

#[async_trait]
impl SearchExtras for Collections {
    async fn collections(
        &self,
        _user: &Principal,
        _query: &Normalized,
        _limit: u64,
    ) -> Result<Option<SearchSection>, String> {
        Ok(Some(SearchSection {
            kind: SearchKind::Collection,
            total_count: 3,
            results: vec![SearchResult {
                id: Uuid::nil(),
                kind: SearchKind::Collection,
                title: "Alien Box".to_owned(),
                year: None,
                score: 50.0,
                subtitle: Some("3 items".to_owned()),
                season_number: None,
                episode_number: None,
                parent_id: None,
                poster_path: Some("/box.jpg".to_owned()),
                backdrop_path: None,
                still_path: None,
                tmdb_id: None,
                tvdb_id: None,
                imdb_id: None,
            }],
        }))
    }
}

fn section<'a>(data: &'a Value, kind: &str) -> &'a Value {
    data["search"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["type"] == kind)
        .unwrap_or_else(|| panic!("no {kind} section in {data}"))
}

fn titles(section: &Value) -> Vec<&str> {
    section["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["title"].as_str().unwrap())
        .collect()
}

const SEARCH: &str = "query($q: String!, $types: [SearchResultType], $first: Int) {
    search(query: $q, types: $types, first: $first) {
      totalCount
      sections { type totalCount results { id type title year score subtitle seasonNumber
        episodeNumber parentId tmdbId tvdbId imdbId
        artwork { posterUrl backdropUrl thumbnailUrl } } }
    }
  }";

async fn search(state: &AppState, who: &Principal, vars: Value) -> Value {
    let ctx = GqlCtx::new(
        state.clone(),
        Some(who.clone()),
        Source::Http {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        },
        None,
    );
    let req = async_graphql::Request::new(SEARCH)
        .variables(async_graphql::Variables::from_json(vars))
        .data(ctx);
    let mut resp = schema().execute(req).await;
    errors::absinthe_compat(&mut resp);
    errors::to_json(&resp)
}

#[tokio::test]
async fn search_sections_and_clamp() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        let alien = fx
            .insert_movie(
                Item::new("Alien")
                    .year(1979)
                    .metadata(json!({"poster_path": "/a.jpg", "backdrop_path": "/ab.jpg"})),
            )
            .await;
        fx.insert_movie(Item::new("Aliens")).await;
        fx.insert_movie(Item::new("The Alien Returns")).await;
        fx.insert_movie(Item::new("Malienx")).await;
        fx.insert_movie(Item::new("Heat")).await;
        fx.insert_movie(Item::new("Hidden").original_title("Alien Original"))
            .await;
        let show = fx.insert_show(Item::new("Alien Earth")).await;
        let ep = fx
            .insert_episode_with(
                show,
                &Episode::new(1, 3)
                    .title("The alien arrives")
                    .metadata(json!({"still_path": "/still.jpg"})),
            )
            .await;
        fx.insert_episode_with(show, &Episode::new(1, 4).title("Other"))
            .await;
        let mut services = ServicesBuilder::default();
        let _ = services.insert::<dyn SearchExtras>(Arc::new(Collections));
        let state = state(&db, services).await;
        let who = user();

        let body = search(&state, &who, json!({"q": "  ALIEN "})).await;
        let data = ok(&body);
        let kinds: Vec<&str> = data["search"]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["MOVIE", "TV_SHOW", "EPISODE", "COLLECTION"]);
        let movies = section(data, "MOVIE");
        // 100, 75, 50, 25 (a substring), 25 (original title only: its
        // title does not contain the query, so only the 25 tier is left).
        assert_eq!(
            titles(movies),
            ["Alien", "Aliens", "The Alien Returns", "Hidden", "Malienx"]
        );
        let scores: Vec<f64> = movies["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["score"].as_f64().unwrap())
            .collect();
        assert_eq!(scores, [100.0, 75.0, 50.0, 25.0, 25.0]);
        assert_eq!(movies["totalCount"], 5);
        assert_eq!(
            movies["results"][0],
            json!({
                "id": alien.to_string(), "type": "MOVIE", "title": "Alien", "year": 1979,
                "score": 100.0, "subtitle": null, "seasonNumber": null, "episodeNumber": null,
                "parentId": null, "tmdbId": null, "tvdbId": null, "imdbId": null,
                "artwork": {
                    "posterUrl": "https://image.tmdb.org/t/p/w500/a.jpg",
                    "backdropUrl": "https://image.tmdb.org/t/p/w1280/ab.jpg",
                    "thumbnailUrl": null
                }
            })
        );
        // No poster and no metadata: no artwork.
        assert_eq!(movies["results"][1]["artwork"], Value::Null);

        let episode = &section(data, "EPISODE")["results"][0];
        assert_eq!(
            *episode,
            json!({
                "id": ep.to_string(), "type": "EPISODE", "title": "The alien arrives",
                "year": null, "score": 50.0, "subtitle": "Alien Earth", "seasonNumber": 1,
                "episodeNumber": 3, "parentId": show.to_string(), "tmdbId": null,
                "tvdbId": null, "imdbId": null,
                "artwork": {
                    "posterUrl": null, "backdropUrl": null,
                    "thumbnailUrl": "https://image.tmdb.org/t/p/w300/still.jpg"
                }
            })
        );
        let collection = section(data, "COLLECTION");
        assert_eq!(collection["totalCount"], 3);
        assert_eq!(data["search"]["totalCount"], 5 + 1 + 1 + 3);

        // `first` clamps to 1..=100, and `totalCount` stays honest.
        for first in [0, -7] {
            let body = search(&state, &who, json!({"q": "alien", "first": first})).await;
            let movies = section(ok(&body), "MOVIE");
            assert_eq!(titles(movies), ["Alien"], "first: {first}");
            assert_eq!(movies["totalCount"], 5);
        }
        let body = search(&state, &who, json!({"q": "alien", "first": 2})).await;
        assert_eq!(titles(section(ok(&body), "MOVIE")), ["Alien", "Aliens"]);

        // `types` restricts the sections; an empty list asks for none.
        let body = search(&state, &who, json!({"q": "alien", "types": ["TV_SHOW"]})).await;
        assert_eq!(ok(&body)["search"]["sections"].as_array().unwrap().len(), 1);
        let body = search(&state, &who, json!({"q": "alien", "types": []})).await;
        assert_eq!(
            ok(&body)["search"],
            json!({"totalCount": 0, "sections": []})
        );

        // A query without a token, and LIKE wildcards matching literally.
        let body = search(&state, &who, json!({"q": " \t "})).await;
        assert_eq!(
            ok(&body)["search"],
            json!({"totalCount": 0, "sections": []})
        );
        fx.insert_movie(Item::new("100% Wolf")).await;
        fx.insert_movie(Item::new("A_B")).await;
        fx.insert_movie(Item::new("Wow! Cool")).await;
        let body = search(&state, &who, json!({"q": "%", "types": ["MOVIE"]})).await;
        assert_eq!(titles(section(ok(&body), "MOVIE")), ["100% Wolf"], "{body}");
        let body = search(&state, &who, json!({"q": "!", "types": ["MOVIE"]})).await;
        assert_eq!(titles(section(ok(&body), "MOVIE")), ["Wow! Cool"]);
        let body = search(&state, &who, json!({"q": "a_b", "types": ["MOVIE"]})).await;
        assert_eq!(titles(section(ok(&body), "MOVIE")), ["A_B"]);

        // Every token must match, in any order.
        let body = search(&state, &who, json!({"q": "returns alien"})).await;
        assert_eq!(titles(section(ok(&body), "MOVIE")), ["The Alien Returns"]);

        // A hundred and more rows cap at 100.
        for n in 0..105 {
            fx.insert_movie(Item::new(&format!("Clone {n:03}"))).await;
        }
        let body = search(&state, &who, json!({"q": "clone", "first": 1000})).await;
        let movies = section(ok(&body), "MOVIE");
        assert_eq!(movies["results"].as_array().unwrap().len(), 100);
        assert_eq!(movies["totalCount"], 105);

        // Anonymous callers are refused, not shown everything.
        let body = run(&state, None, "{ search(query: \"alien\") { totalCount } }").await;
        assert_eq!(body["errors"][0]["message"], "Authentication required");
    }
}

#[tokio::test]
async fn recently_added_matches_home_widget() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        let old = movie_with_file(&fx, Item::new("Old"), "2026-01-01T00:00:00Z").await;
        let b = movie_with_file(&fx, Item::new("Beta").year(2020), &recent(10)).await;
        let c = movie_with_file(&fx, Item::new("Gamma"), &recent(12)).await;
        let show = fx.insert_show(Item::new("Show")).await;
        let e1 = fx.insert_episode_with(show, &Episode::new(2, 5)).await;
        let e2 = fx.insert_episode_with(show, &Episode::new(2, 6)).await;
        fx.insert_episode_file(&[e1], File::new().inserted_at(&recent(11)))
            .await;
        fx.insert_episode_file(&[e2], File::new().inserted_at(&recent(14)))
            .await;
        fx.insert_movie(Item::new("No file")).await;
        let state = state(&db, ServicesBuilder::default()).await;
        let who = user();

        let home = Library::from_state(&state).home(&who).await.unwrap();
        let want: Vec<String> = home
            .recently_added
            .iter()
            .map(|r| r.id.to_string())
            .collect();
        assert_eq!(want, [show, c, b].map(|i| i.to_string()));
        assert!(!want.contains(&old.to_string()));

        let body = run(
            &state,
            Some(&who),
            "{ recentlyAdded { id type title year addedAt newEpisodeCount latestSeasonNumber
               latestEpisodeNumber tmdbId trendingRank artwork { posterUrl } } }",
        )
        .await;
        let items = ok(&body)["recentlyAdded"].as_array().unwrap();
        let got: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(got, want);
        assert_eq!(
            items[0],
            json!({
                "id": show.to_string(), "type": "TV_SHOW", "title": "Show", "year": null,
                "addedAt": "2026-06-14T10:00:00Z", "newEpisodeCount": 2,
                "latestSeasonNumber": 2, "latestEpisodeNumber": 6, "tmdbId": null,
                "trendingRank": null, "artwork": null
            })
        );
        assert_eq!(items[2]["addedAt"], "2026-06-10T10:00:00Z");
        assert_eq!(items[2]["newEpisodeCount"], Value::Null);
        assert_eq!(items[2]["year"], 2020);

        // Types: both kinds, or an empty list, mean no filter.
        let body = run(
            &state,
            Some(&who),
            "{ a: recentlyAdded(types: [MOVIE]) { title } b: recentlyAdded(types: [TV_SHOW]) { title }
               c: recentlyAdded(types: [MOVIE, TV_SHOW]) { title } d: recentlyAdded(types: []) { title }
               e: recentlyAdded(types: [EPISODE]) { title } }",
        )
        .await;
        let data = ok(&body);
        assert_eq!(data["a"], json!([{"title": "Gamma"}, {"title": "Beta"}]));
        assert_eq!(data["b"], json!([{"title": "Show"}]));
        assert_eq!(data["c"].as_array().unwrap().len(), 3);
        assert_eq!(data["d"].as_array().unwrap().len(), 3);
        assert_eq!(data["e"], json!([]));

        // Pages are offset cursors: after `cursor:0` the page starts at 1.
        let body = run(
            &state,
            Some(&who),
            "{ recentlyAdded(first: 1) { title } p: recentlyAdded(first: 1, after: \"Y3Vyc29yOjA=\") { title } }",
        )
        .await;
        assert_eq!(ok(&body)["recentlyAdded"], json!([{"title": "Show"}]));
        assert_eq!(ok(&body)["p"], json!([{"title": "Gamma"}]));
    }
}

#[tokio::test]
async fn trending_returns_elixir_error_text() {
    let db = TestDb::migrated(backends()[0]).await;
    let state = state(&db, ServicesBuilder::default()).await;
    let who = user();

    let body = run(
        &state,
        Some(&who),
        "{ trendingInLibrary(type: EPISODE) { id } }",
    )
    .await;
    assert_eq!(ok(&body)["trendingInLibrary"], json!([]));

    for kind in ["MOVIE", "TV_SHOW"] {
        let body = run(
            &state,
            Some(&who),
            &format!("{{ trendingInLibrary(type: {kind}, first: 5) {{ id }} }}"),
        )
        .await;
        assert_eq!(
            body["errors"][0]["message"], "Trending is unavailable right now",
            "{body}"
        );
        assert_eq!(body["errors"][0]["path"], json!(["trendingInLibrary"]));
    }

    // Like every non-public root field, it needs a signed-in user.
    let body = run(&state, None, "{ trendingInLibrary(type: EPISODE) { id } }").await;
    assert_eq!(body["errors"][0]["message"], "Authentication required");
}

#[tokio::test]
async fn calendar_entry_shape_matches_elixir() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        let show = fx
            .insert_show(Item::new("Zeta Show").metadata(json!({
                "poster_path": "/p.jpg", "backdrop_path": "/b.jpg"
            })))
            .await;
        let with_file = fx
            .insert_episode_with(
                show,
                &Episode::new(1, 2)
                    .title("Second")
                    .aired("2026-06-20")
                    .monitored(false)
                    .metadata(json!({"still_path": "/s.jpg"})),
            )
            .await;
        let file = fx
            .insert_episode_file(&[with_file], File::new().resolution("1080p"))
            .await;
        let missing = fx
            .insert_episode_with(show, &Episode::new(1, 3).title("Third").aired("2026-06-20"))
            .await;
        // Out of the window on both sides.
        fx.insert_episode_with(show, &Episode::new(1, 1).title("First").aired("2026-06-19"))
            .await;
        fx.insert_episode_with(
            show,
            &Episode::new(1, 4).title("Fourth").aired("2026-06-22"),
        )
        .await;
        let movie = fx
            .insert_movie(
                Item::new("Alpha Movie")
                    .metadata(json!({"release_date": "2026-06-20", "poster_path": "/m.jpg"})),
            )
            .await;
        let movie_file = fx.insert_movie_file(movie, File::new()).await;
        let late_movie = fx
            .insert_movie(Item::new("Aardvark").metadata(json!({"release_date": "2026-06-21"})))
            .await;
        let state = state(&db, ServicesBuilder::default()).await;

        let body = run(
            &state,
            Some(&user()),
            "{ calendar(start: \"2026-06-20\", end: \"2026-06-21\") {
                 id kind airDate title seasonNumber episodeNumber mediaItemId mediaItemTitle
                 artwork { posterUrl backdropUrl thumbnailUrl } files { id } } }",
        )
        .await;
        let entries = ok(&body)["calendar"].as_array().unwrap();
        // Air date, then entries with a file first, then the parent title:
        // the movie (file) before the episode (file) by title, then the
        // missing episode, then the next day.
        let order: Vec<&str> = entries
            .iter()
            .map(|e| e["title"].as_str().unwrap())
            .collect();
        assert_eq!(order, ["Alpha Movie", "Second", "Third", "Aardvark"]);
        assert_eq!(
            entries[0],
            json!({
                "id": movie.to_string(), "kind": "MOVIE", "airDate": "2026-06-20",
                "title": "Alpha Movie", "seasonNumber": null, "episodeNumber": null,
                "mediaItemId": movie.to_string(), "mediaItemTitle": "Alpha Movie",
                "artwork": {
                    "posterUrl": "https://image.tmdb.org/t/p/w500/m.jpg",
                    "backdropUrl": null, "thumbnailUrl": null
                },
                "files": [{"id": movie_file.to_string()}]
            })
        );
        assert_eq!(
            entries[1],
            json!({
                "id": with_file.to_string(), "kind": "EPISODE", "airDate": "2026-06-20",
                "title": "Second", "seasonNumber": 1, "episodeNumber": 2,
                "mediaItemId": show.to_string(), "mediaItemTitle": "Zeta Show",
                "artwork": {
                    "posterUrl": "https://image.tmdb.org/t/p/w500/p.jpg",
                    "backdropUrl": "https://image.tmdb.org/t/p/w1280/b.jpg",
                    "thumbnailUrl": "https://image.tmdb.org/t/p/w780/s.jpg"
                },
                "files": [{"id": file.to_string()}]
            })
        );
        // Unmonitored entries are listed; no file means an empty list.
        assert_eq!(entries[2]["id"], missing.to_string());
        assert_eq!(entries[2]["files"], json!([]));
        assert_eq!(entries[3]["id"], late_movie.to_string());
        assert_eq!(
            entries[3]["artwork"],
            json!({"posterUrl": null, "backdropUrl": null, "thumbnailUrl": null})
        );

        // An empty window is an empty list, not null.
        let body = run(
            &state,
            Some(&user()),
            "{ calendar(start: \"2026-07-01\", end: \"2026-06-01\") { id } }",
        )
        .await;
        assert_eq!(ok(&body)["calendar"], json!([]));
    }
}

#[tokio::test]
async fn restricted_user_search_and_recent_hide_items() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        movie_with_file(
            &fx,
            Item::new("Akira Alien").category("anime_movie"),
            &recent(10),
        )
        .await;
        movie_with_file(&fx, Item::new("Heat Alien").category("movie"), &recent(11)).await;
        let anime = fx
            .insert_show(Item::new("Bebop Alien").category("anime_series"))
            .await;
        let e = fx
            .insert_episode_with(
                anime,
                &Episode::new(1, 1).title("Alien Bounty").aired("2026-06-20"),
            )
            .await;
        fx.insert_episode_file(&[e], File::new().inserted_at(&recent(12)))
            .await;
        let state = state(&db, ServicesBuilder::default()).await;
        let kid = principal(Restrictions::new(Some(vec!["movie".to_owned()]), None));
        let admin = Principal::new(
            Uuid::new_v4(),
            Role::Admin,
            Restrictions::new(Some(vec!["movie".to_owned()]), None),
            None,
            AuthMethod::Session,
        );

        let body = search(&state, &kid, json!({"q": "alien"})).await;
        let data = ok(&body);
        assert_eq!(data["search"]["totalCount"], 1);
        assert_eq!(titles(section(data, "MOVIE")), ["Heat Alien"]);

        let body = run(&state, Some(&kid), "{ recentlyAdded { title } }").await;
        assert_eq!(ok(&body)["recentlyAdded"], json!([{"title": "Heat Alien"}]));

        let body = run(
            &state,
            Some(&kid),
            "{ calendar(start: \"2026-06-20\", end: \"2026-06-20\") { id } }",
        )
        .await;
        assert_eq!(ok(&body)["calendar"], json!([]));

        // Admins are never restricted.
        let body = search(&state, &admin, json!({"q": "alien"})).await;
        assert_eq!(ok(&body)["search"]["totalCount"], 4);
    }
}

#[test]
fn sdl_matches_elixir_for_library_discovery_types() {
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let names = [
        "search",
        "recentlyAdded",
        "trendingInLibrary",
        "calendar",
        "SearchResult",
        "SearchResults",
        "SearchSection",
        "SearchResultType",
        "CalendarEntry",
        "CalendarEntryKind",
        "RecentlyAddedItem",
    ];
    for name in names {
        assert!(
            !sdl::definitions(&ours, &[name]).is_empty(),
            "{name} is not defined"
        );
    }
    assert_eq!(
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names)
    );
}

/// A curated lists hook answering from fixed pages, recording each fetch.
struct Lists {
    pages: HashMap<(CuratedListKind, u32), Result<CuratedPage, String>>,
    seen: std::sync::Mutex<Vec<(CuratedListKind, String, u32)>>,
}

#[async_trait]
impl CuratedLists for Lists {
    async fn page(
        &self,
        list: CuratedListKind,
        kind: &str,
        page: u32,
    ) -> Result<CuratedPage, String> {
        self.seen
            .lock()
            .unwrap()
            .push((list, kind.to_owned(), page));
        self.pages
            .get(&(list, page))
            .cloned()
            .unwrap_or_else(|| Err("unexpected page".into()))
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "a page answer, as the hook returns it"
)]
fn curated(ids: &[i64], total_pages: u32) -> Result<CuratedPage, String> {
    Ok(CuratedPage {
        tmdb_ids: ids.to_vec(),
        total_pages: Some(total_pages),
    })
}

async fn set_tmdb(db: &TestDb, id: Uuid, tmdb: i64) {
    mydia_db::harness::execute_all(
        db.db(),
        &[&format!(
            "UPDATE media_items SET tmdb_id = {tmdb} WHERE id = '{id}'"
        )],
    )
    .await;
}

#[tokio::test]
async fn trending_ranks_owned_titles_from_the_curated_lists() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        // Owned movies at TMDB 30 (trending rank 3) and 50 (popular, rank 5).
        let a = movie_with_file(&fx, Item::new("Third"), &recent(1)).await;
        set_tmdb(&db, a, 30).await;
        let b = movie_with_file(&fx, Item::new("Fifth"), &recent(2)).await;
        set_tmdb(&db, b, 50).await;
        // Trending, but no file: skipped.
        let c = fx.insert_movie(Item::new("Wanted")).await;
        set_tmdb(&db, c, 10).await;
        // A show with the same TMDB id is another type: skipped.
        let s = fx.insert_show(Item::new("Show")).await;
        set_tmdb(&db, s, 20).await;
        let ep = fx.insert_episode(s, 1, None, true).await;
        fx.insert_episode_file(&[ep], File::new()).await;

        let lists = Arc::new(Lists {
            pages: HashMap::from([
                ((CuratedListKind::Trending, 1), curated(&[10, 20, 30], 1)),
                // 30 again keeps its trending rank; 40 and 50 rank 4 and 5.
                ((CuratedListKind::Popular, 1), curated(&[30, 40, 50], 2)),
                ((CuratedListKind::Popular, 2), Err("relay down".into())),
            ]),
            seen: std::sync::Mutex::new(Vec::new()),
        });
        let mut services = ServicesBuilder::default();
        services.insert::<dyn CuratedLists>(lists.clone()).unwrap();
        let state = state(&db, services).await;
        let who = user();

        let body = run(
            &state,
            Some(&who),
            "{ trendingInLibrary(type: MOVIE, first: 5) { id title trendingRank } }",
        )
        .await;
        assert_eq!(
            ok(&body)["trendingInLibrary"],
            json!([
                {"id": a.to_string(), "title": "Third", "trendingRank": 3},
                {"id": b.to_string(), "title": "Fifth", "trendingRank": 5},
            ]),
            "{body}"
        );
        // Trending stops at its total_pages; the failing popular page 2
        // ends the walk instead of failing the field.
        assert_eq!(
            *lists.seen.lock().unwrap(),
            vec![
                (CuratedListKind::Trending, "movie".to_owned(), 1),
                (CuratedListKind::Popular, "movie".to_owned(), 1),
                (CuratedListKind::Popular, "movie".to_owned(), 2),
            ]
        );

        // The walk halts once `first` titles are found.
        lists.seen.lock().unwrap().clear();
        let body = run(
            &state,
            Some(&who),
            "{ trendingInLibrary(type: MOVIE, first: 1) { title } }",
        )
        .await;
        assert_eq!(ok(&body)["trendingInLibrary"], json!([{"title": "Third"}]));
        assert_eq!(lists.seen.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn trending_fails_when_the_first_page_fails() {
    let db = TestDb::migrated(backends()[0]).await;
    let lists = Arc::new(Lists {
        pages: HashMap::from([((CuratedListKind::Trending, 1), Err("timeout".into()))]),
        seen: std::sync::Mutex::new(Vec::new()),
    });
    let mut services = ServicesBuilder::default();
    services.insert::<dyn CuratedLists>(lists).unwrap();
    let state = state(&db, services).await;
    let body = run(
        &state,
        Some(&user()),
        "{ trendingInLibrary(type: TV_SHOW) { id } }",
    )
    .await;
    assert_eq!(
        body["errors"][0]["message"], "Trending is unavailable right now",
        "{body}"
    );
}

/// A recommendations hook: fixed ids, a failure, or no answer at all.
enum Recommends {
    Ids(Vec<i64>),
    Fails,
    Hangs,
}

#[async_trait]
impl Recommendations for Recommends {
    async fn tmdb_ids(&self, tmdb_id: i64, _kind: &str) -> Result<Vec<i64>, String> {
        assert_eq!(tmdb_id, 900, "asked for the opened title");
        match self {
            Recommends::Ids(ids) => Ok(ids.clone()),
            Recommends::Fails => Err("relay down".into()),
            Recommends::Hangs => std::future::pending().await,
        }
    }
}

async fn recommending(db: &TestDb, hook: Recommends) -> AppState {
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Recommendations>(Arc::new(hook))
        .unwrap();
    state(db, services).await
}

async fn show_with_file(fx: &Fixture<'_>, item: Item) -> Uuid {
    let show = fx.insert_show(item).await;
    let ep = fx.insert_episode(show, 1, None, true).await;
    fx.insert_episode_file(&[ep], File::new()).await;
    show
}

async fn similar_titles(state: &AppState, who: &Principal, field: &str, id: Uuid) -> Vec<String> {
    let query = format!("{{ {field}(id: \"{id}\") {{ similar {{ title }} }} }}");
    let body = run(state, Some(who), &query).await;
    ok(&body)[field]["similar"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn similar_is_the_live_recommendations_the_library_can_play() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        // No stored recommendations, as for a show fetched from TVDB.
        let show = show_with_file(&fx, Item::new("Lantern Street")).await;
        set_tmdb(&db, show, 900).await;
        let first = show_with_file(&fx, Item::new("Harbor Lights")).await;
        set_tmdb(&db, first, 30).await;
        let second = show_with_file(&fx, Item::new("Tin Meadow")).await;
        set_tmdb(&db, second, 20).await;
        let wanted = fx.insert_show(Item::new("No Files Yet")).await;
        set_tmdb(&db, wanted, 40).await;
        let movie = movie_with_file(&fx, Item::new("Quiet Orbit"), &recent(1)).await;
        set_tmdb(&db, movie, 50).await;

        let trashed = fx.insert_show(Item::new("In The Trash")).await;
        set_tmdb(&db, trashed, 60).await;
        let ep = fx.insert_episode(trashed, 1, None, true).await;
        fx.insert_episode_file(&[ep], File::new().trashed()).await;

        // 99 is not in the library, 900 is the show itself, 30 repeats.
        let ids = vec![99, 30, 900, 40, 50, 60, 20, 30];
        let state = recommending(&db, Recommends::Ids(ids)).await;
        assert_eq!(
            similar_titles(&state, &user(), "tvShow", show).await,
            ["Harbor Lights", "Tin Meadow"]
        );
    }
}

#[tokio::test]
async fn similar_hides_what_the_viewer_may_not_see() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        let opened =
            movie_with_file(&fx, Item::new("Paper Kites").category("movie"), &recent(1)).await;
        set_tmdb(&db, opened, 900).await;
        let allowed =
            movie_with_file(&fx, Item::new("Tin Meadow").category("movie"), &recent(1)).await;
        set_tmdb(&db, allowed, 20).await;
        let refused = movie_with_file(
            &fx,
            Item::new("Quiet Orbit").category("anime_movie"),
            &recent(1),
        )
        .await;
        set_tmdb(&db, refused, 30).await;
        let state = recommending(&db, Recommends::Ids(vec![30, 20])).await;
        assert_eq!(
            similar_titles(&state, &user(), "movie", opened).await,
            ["Quiet Orbit", "Tin Meadow"]
        );
        let kid = principal(Restrictions {
            allowed_categories: Some(vec!["movie".to_owned()]),
            ..Restrictions::default()
        });
        assert_eq!(
            similar_titles(&state, &kid, "movie", opened).await,
            ["Tin Meadow"]
        );
    }
}

#[tokio::test]
async fn similar_falls_back_to_the_stored_recommendations() {
    let db = TestDb::migrated(backends()[0]).await;
    let fx = Fixture::new(db.db());
    let opened = movie_with_file(
        &fx,
        Item::new("Paper Kites").metadata(json!({"recommended_tmdb_ids": [20]})),
        &recent(1),
    )
    .await;
    set_tmdb(&db, opened, 900).await;
    let stored = movie_with_file(&fx, Item::new("Tin Meadow"), &recent(1)).await;
    set_tmdb(&db, stored, 20).await;

    for hook in [Recommends::Fails, Recommends::Hangs] {
        let state = recommending(&db, hook).await;
        assert_eq!(
            similar_titles(&state, &user(), "movie", opened).await,
            ["Tin Meadow"]
        );
    }
}
