//! Favorites, collection reads, the player GraphQL fields and the library
//! hooks, on every backend. Rows in other slices' tables (users, media
//! items) are inserted with raw SQL in Elixir's encodings.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]
#![recursion_limit = "256"]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{EmptySubscription, Schema};
use mydia_collections::graphql::{CollectionsMutation, CollectionsQuery};
use mydia_collections::{Collections, CollectionsError, CollectionsFeature};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, cursor, errors, sdl};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::hooks::{FavoriteState, SearchExtras};
use mydia_library::search::normalize;
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

#[derive(async_graphql::MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(CollectionsQuery);

#[derive(async_graphql::MergedObject, Default)]
#[graphql(name = "RootMutationType")]
struct Mutation(CollectionsMutation);

fn schema() -> Schema<Query, Mutation, EmptySubscription> {
    Schema::build(Query::default(), Mutation::default(), EmptySubscription)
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

fn restricted(categories: &[&str]) -> Principal {
    let cats = categories.iter().map(|s| (*s).to_owned()).collect();
    principal(Restrictions::new(Some(cats), None))
}

struct Env {
    db: TestDb,
    state: AppState,
}

impl Env {
    /// Registers the slice's hooks in `Services`, as boot does.
    async fn new(backend: Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let events = EventBus::new(4);
        let clock: Arc<dyn mydia_core::clock::Clock> = Arc::new(SystemClock);
        let mut services = ServicesBuilder::default();
        CollectionsFeature
            .provide(
                &ProvideCtx {
                    db: db.db().clone(),
                    events: events.clone(),
                    clock: clock.clone(),
                    config: config.clone(),
                },
                &mut services,
            )
            .unwrap();
        let state = AppState {
            db: db.db().clone(),
            events,
            config,
            clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
        };
        Env { db, state }
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    async fn add_user(&self, p: &Principal) {
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{}', 'user', '{TS}', '{TS}')",
            p.user_id
        )])
        .await;
    }

    /// A movie with a poster, in `category`.
    async fn add_movie(&self, title: &str, year: i32, category: &str) -> Uuid {
        let id = Uuid::new_v4();
        let metadata = json!({"poster_path": format!("/{}.jpg", title.to_lowercase())});
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, category, metadata, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', '{title}', {year}, '{category}', '{metadata}', '{TS}', '{TS}')"
        )])
        .await;
        id
    }

    async fn add_show(&self, title: &str, category: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
             VALUES ('{id}', 'tv_show', '{title}', '{category}', '{TS}', '{TS}')"
        )])
        .await;
        id
    }

    async fn add_collection(
        &self,
        owner: &Principal,
        name: &str,
        kind: &str,
        visibility: &str,
        is_system: bool,
        position: i32,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let rules = if kind == "smart" {
            "'{\"conditions\":[{\"field\":\"year\"}]}'"
        } else {
            "NULL"
        };
        let system = if is_system { "TRUE" } else { "FALSE" };
        self.sql(&[format!(
            "INSERT INTO collections (id, name, type, visibility, is_system, position, sort_order, \
             smart_rules, exclusive, user_id, inserted_at, updated_at) \
             VALUES ('{id}', '{name}', '{kind}', '{visibility}', {system}, {position}, 'position', \
             {rules}, FALSE, '{}', '{TS}', '{TS}')",
            owner.user_id
        )])
        .await;
        id
    }

    async fn add_member(&self, collection: Uuid, item: Uuid, position: i32) {
        self.sql(&[format!(
            "INSERT INTO collection_items (id, collection_id, media_item_id, position, inserted_at) \
             VALUES ('{}', '{collection}', '{item}', {position}, '{TS}')",
            Uuid::new_v4()
        )])
        .await;
    }

    fn service(&self) -> Collections {
        Collections::from_state(&self.state)
    }

    async fn run(&self, who: &Principal, query: &str) -> Value {
        let ctx = GqlCtx::new(
            self.state.clone(),
            Some(who.clone()),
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

    /// `(name, type, visibility, is_system)` rows of the user's collections.
    async fn collections_of(&self, who: &Principal) -> Vec<Value> {
        use sea_orm::{ConnectionTrait as _, Statement};
        let db = self.db.db();
        let sql = format!(
            "SELECT name, type, visibility, is_system, position FROM collections WHERE user_id = '{}'",
            who.user_id
        );
        let rows = db
            .conn()
            .query_all_raw(Statement::from_string(
                db.conn().get_database_backend(),
                sql,
            ))
            .await
            .unwrap();
        rows.iter()
            .map(|r| {
                json!([
                    r.try_get::<String>("", "name").unwrap(),
                    r.try_get::<String>("", "type").unwrap(),
                    r.try_get::<String>("", "visibility").unwrap(),
                    r.try_get::<bool>("", "is_system").unwrap(),
                    r.try_get::<i32>("", "position").unwrap(),
                ])
            })
            .collect()
    }
}

fn ids(v: &Value) -> Vec<String> {
    assert!(v.is_array(), "{v}");
    v.as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn toggle_favorite_creates_collection_lazily_and_flips() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = user();
        env.add_user(&me).await;
        let a = env.add_movie("Arrival", 2016, "movie").await;
        let b = env.add_movie("Blade", 1982, "movie").await;
        let svc = env.service();

        // Nothing exists until the first toggle, and reading creates nothing.
        assert!(env.collections_of(&me).await.is_empty());
        assert!(svc.favorites(&me, 50, 0).await.unwrap().is_empty());
        assert!(env.collections_of(&me).await.is_empty());

        assert!(svc.toggle_favorite(&me, a).await.unwrap());
        assert_eq!(
            env.collections_of(&me).await,
            vec![json!(["Favorites", "manual", "private", true, 0])]
        );
        assert!(svc.toggle_favorite(&me, b).await.unwrap());
        assert_eq!(svc.favorites(&me, 50, 0).await.unwrap(), vec![a, b]);

        // Flips off, keeps the collection, and an item added later goes last.
        assert!(!svc.toggle_favorite(&me, a).await.unwrap());
        assert_eq!(svc.favorites(&me, 50, 0).await.unwrap(), vec![b]);
        assert!(svc.toggle_favorite(&me, a).await.unwrap());
        assert_eq!(svc.favorites(&me, 50, 0).await.unwrap(), vec![b, a]);
        assert_eq!(env.collections_of(&me).await.len(), 1);

        // Unknown items are refused, and create nothing.
        let other = user();
        env.add_user(&other).await;
        assert!(matches!(
            svc.toggle_favorite(&other, Uuid::new_v4()).await,
            Err(CollectionsError::ItemNotFound)
        ));
        assert!(env.collections_of(&other).await.is_empty());

        // Over GraphQL.
        let body = env
            .run(
                &me,
                &format!(
                    "mutation {{ toggleFavorite(mediaItemId: \"{a}\") {{ isFavorite mediaItemId }} }}"
                ),
            )
            .await;
        assert_eq!(
            body,
            json!({"data": {"toggleFavorite": {"isFavorite": false, "mediaItemId": a.to_string()}}})
        );
        let body = env
            .run(
                &me,
                "mutation { toggleFavorite(mediaItemId: \"nope\") { isFavorite } }",
            )
            .await;
        assert_eq!(body["errors"][0]["message"], "Media item not found");
    }
}

#[tokio::test]
async fn favorites_ordered_like_elixir() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = user();
        env.add_user(&me).await;
        let c = env.add_movie("Cube", 1997, "movie").await;
        let a = env.add_movie("Arrival", 2016, "movie").await;
        let s = env.add_show("Severance", "tv_show").await;
        let b = env.add_movie("Blade", 1982, "movie").await;
        let fav = env
            .add_collection(&me, "Favorites", "manual", "private", true, 0)
            .await;
        // By position, not insertion.
        env.add_member(fav, b, 3).await;
        env.add_member(fav, c, 0).await;
        env.add_member(fav, s, 2).await;
        env.add_member(fav, a, 1).await;

        let svc = env.service();
        assert_eq!(svc.favorites(&me, 50, 0).await.unwrap(), vec![c, a, s, b]);
        assert_eq!(svc.favorites(&me, 2, 1).await.unwrap(), vec![a, s]);

        let query = "{ favorites { id type title } }";
        let body = env.run(&me, query).await;
        assert_eq!(
            ids(&body["data"]["favorites"]),
            [c, a, s, b].map(|i| i.to_string())
        );
        assert_eq!(body["data"]["favorites"][2]["type"], "TV_SHOW");

        // `after` is a position cursor: the page starts one past it.
        let after = cursor::encode(0);
        let body = env
            .run(
                &me,
                &format!("{{ favorites(first: 2, after: \"{after}\") {{ id }} }}"),
            )
            .await;
        assert_eq!(
            ids(&body["data"]["favorites"]),
            [a, s].map(|i| i.to_string())
        );

        // Type and category filters, then an explicit sort over the whole
        // list before the page is cut.
        let body = env.run(&me, "{ favorites(types: [TV_SHOW]) { id } }").await;
        assert_eq!(ids(&body["data"]["favorites"]), [s.to_string()]);
        let body = env.run(&me, "{ favorites(category: MOVIE) { id } }").await;
        assert!(body["errors"].is_null(), "{body}");
        assert_eq!(
            ids(&body["data"]["favorites"]),
            [c, a, b].map(|i| i.to_string())
        );
        let body = env
            .run(
                &me,
                "{ favorites(first: 2, sort: {field: TITLE, direction: DESC}) { title } }",
            )
            .await;
        assert_eq!(body["data"]["favorites"][0]["title"], "Severance");
        assert_eq!(body["data"]["favorites"][1]["title"], "Cube");

        // Someone else's favorites never show.
        let other = user();
        env.add_user(&other).await;
        let body = env.run(&other, "{ favorites { id } }").await;
        assert_eq!(body["data"]["favorites"], json!([]));
    }
}

#[tokio::test]
async fn private_collection_hidden_from_other_user() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (owner, other) = (user(), user());
        env.add_user(&owner).await;
        env.add_user(&other).await;
        let a = env.add_movie("Arrival", 2016, "movie").await;
        let b = env.add_movie("Blade", 1982, "movie").await;
        let private = env
            .add_collection(&owner, "Mine", "manual", "private", false, 1)
            .await;
        let shared = env
            .add_collection(&owner, "Everyone", "manual", "shared", false, 2)
            .await;
        let fav = env
            .add_collection(&owner, "Favorites", "manual", "private", true, 0)
            .await;
        env.add_member(private, a, 0).await;
        env.add_member(shared, b, 0).await;
        env.add_member(shared, a, 1).await;
        env.add_member(fav, a, 0).await;
        let svc = env.service();

        // The owner sees all three, the list leaves the system one out.
        assert!(svc.get(&owner, fav).await.unwrap().is_some());
        let names: Vec<_> = svc
            .list(&owner)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["Mine", "Everyone"]);

        // Another user sees the shared one only.
        assert!(svc.get(&other, private).await.unwrap().is_none());
        assert!(svc.get(&other, fav).await.unwrap().is_none());
        assert!(svc.get(&other, shared).await.unwrap().is_some());
        let names: Vec<_> = svc
            .list(&other)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["Everyone"]);
        assert!(matches!(
            svc.items(&other, private, 50, 0).await,
            Err(CollectionsError::NotFound)
        ));
        assert_eq!(svc.items(&other, shared, 50, 0).await.unwrap(), vec![b, a]);

        // Over GraphQL, with counts and poster URLs.
        let body = env
            .run(
                &other,
                "{ collections { id name description type visibility itemCount posterPaths } }",
            )
            .await;
        assert_eq!(
            body["data"]["collections"],
            json!([{
                "id": shared.to_string(),
                "name": "Everyone",
                "description": null,
                "type": "manual",
                "visibility": "shared",
                "itemCount": 2,
                "posterPaths": [
                    "https://image.tmdb.org/t/p/w500/blade.jpg",
                    "https://image.tmdb.org/t/p/w500/arrival.jpg"
                ]
            }])
        );
        let body = env
            .run(
                &other,
                &format!("{{ collection(id: \"{private}\") {{ id }} }}"),
            )
            .await;
        assert_eq!(body["errors"][0]["message"], "Collection not found");
        let body = env
            .run(
                &other,
                &format!("{{ collectionItems(collectionId: \"{private}\") {{ id }} }}"),
            )
            .await;
        assert_eq!(body["errors"][0]["message"], "Collection not found");
        let body = env
            .run(
                &other,
                &format!(
                    "{{ collectionItems(collectionId: \"{shared}\", first: 1) {{ id title }} }}"
                ),
            )
            .await;
        assert_eq!(
            body["data"]["collectionItems"],
            json!([{"id": b.to_string(), "title": "Blade"}])
        );
        let body = env
            .run(
                &owner,
                &format!("{{ collection(id: \"{fav}\") {{ name itemCount }} }}"),
            )
            .await;
        assert_eq!(
            body["data"]["collection"],
            json!({"name": "Favorites", "itemCount": 1})
        );
    }
}

#[tokio::test]
async fn smart_collection_items_follow_rules() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = restricted(&["movie"]);
        env.add_user(&me).await;
        let arrival = env.add_movie("Arrival", 2016, "movie").await;
        let blade = env.add_movie("Blade", 1998, "movie").await;
        let dune = env.add_movie("Dune", 2021, "movie").await;
        env.add_movie("Akira", 2020, "anime").await;
        let smart = env
            .add_collection(&me, "Recent", "smart", "private", false, 1)
            .await;
        let rules = r#"{"conditions":[{"field":"year","operator":"gte","value":2000}],"sort":{"field":"title","direction":"desc"}}"#;
        env.sql(&[format!(
            "UPDATE collections SET smart_rules = '{rules}' WHERE id = '{smart}'"
        )])
        .await;
        let svc = env.service();
        // Restricted to movies: the anime match is hidden.
        assert_eq!(
            svc.items(&me, smart, 50, 0).await.unwrap(),
            vec![dune, arrival]
        );
        assert_eq!(svc.items(&me, smart, 1, 1).await.unwrap(), vec![arrival]);
        let _ = blade;

        let body = env
            .run(
                &me,
                &format!("{{ collectionItems(collectionId: \"{smart}\") {{ title }} }}"),
            )
            .await;
        assert_eq!(
            body["data"]["collectionItems"],
            json!([{"title": "Dune"}, {"title": "Arrival"}])
        );
        let body = env
            .run(&me, "{ collections { name type itemCount posterPaths } }")
            .await;
        assert_eq!(
            body["data"]["collections"][0]["itemCount"],
            json!(2),
            "{body}"
        );

        // Unusable rules list nothing and count 0, as Elixir's rescue does.
        env.sql(&[format!(
            "UPDATE collections SET smart_rules = 'not json' WHERE id = '{smart}'"
        )])
        .await;
        assert!(svc.items(&me, smart, 50, 0).await.unwrap().is_empty());
        let body = env.run(&me, "{ collections { itemCount } }").await;
        assert_eq!(body["data"]["collections"], json!([{"itemCount": 0}]));
    }
}

#[tokio::test]
async fn restricted_user_favorites_hide_items() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = restricted(&["movie"]);
        env.add_user(&me).await;
        let ok = env.add_movie("Arrival", 2016, "movie").await;
        let hidden = env.add_movie("Akira", 1988, "anime").await;
        let fav = env
            .add_collection(&me, "Favorites", "manual", "private", true, 0)
            .await;
        let list = env
            .add_collection(&me, "Mixed", "manual", "private", false, 1)
            .await;
        for (n, item) in [hidden, ok].into_iter().enumerate() {
            env.add_member(fav, item, i32::try_from(n).unwrap()).await;
            env.add_member(list, item, i32::try_from(n).unwrap()).await;
        }
        let svc = env.service();

        assert_eq!(svc.favorites(&me, 50, 0).await.unwrap(), vec![ok]);
        assert_eq!(svc.items(&me, list, 50, 0).await.unwrap(), vec![ok]);
        let view = svc.get(&me, list).await.unwrap().unwrap();
        assert_eq!(view.item_count, 1);
        assert_eq!(view.poster_paths, ["/arrival.jpg"]);

        // The hook reports only visible favorites.
        let hook = env.state.services.get::<dyn FavoriteState>().unwrap();
        let got = hook.is_favorite(&me, &[hidden, ok]).await.unwrap();
        assert_eq!(got, [ok].into_iter().collect());
        let admin = Principal::new(
            me.user_id,
            Role::Admin,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        let got = hook.is_favorite(&admin, &[hidden, ok]).await.unwrap();
        assert_eq!(got.len(), 2);

        // A hidden item cannot be toggled, on or off.
        assert!(matches!(
            svc.toggle_favorite(&me, hidden).await,
            Err(CollectionsError::ItemNotFound)
        ));
        let body = env.run(&me, "{ favorites { id } }").await;
        assert_eq!(ids(&body["data"]["favorites"]), [ok.to_string()]);
        let body = env
            .run(
                &me,
                &format!("{{ collectionItems(collectionId: \"{list}\") {{ id }} }}"),
            )
            .await;
        assert_eq!(ids(&body["data"]["collectionItems"]), [ok.to_string()]);
        let body = env
            .run(
                &me,
                &format!(
                    "mutation {{ toggleFavorite(mediaItemId: \"{hidden}\") {{ isFavorite }} }}"
                ),
            )
            .await;
        assert_eq!(body["errors"][0]["message"], "Media item not found");
    }
}

#[tokio::test]
async fn search_extras_lists_own_and_shared_collections() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, other) = (user(), user());
        env.add_user(&me).await;
        env.add_user(&other).await;
        let a = env.add_movie("Arrival", 2016, "movie").await;
        let b = env.add_movie("Blade", 1982, "movie").await;
        let mine = env
            .add_collection(&me, "Sci-Fi Night", "manual", "private", false, 1)
            .await;
        let theirs = env
            .add_collection(&other, "Sci-Fi Classics", "manual", "shared", false, 1)
            .await;
        let hidden = env
            .add_collection(&other, "Sci-Fi Secret", "manual", "private", false, 2)
            .await;
        env.add_member(mine, a, 0).await;
        env.add_member(theirs, b, 0).await;
        env.add_member(theirs, a, 1).await;
        env.add_member(hidden, a, 0).await;

        let hook = env.state.services.get::<dyn SearchExtras>().unwrap();
        let q = normalize("sci-fi").unwrap();
        let section = hook.collections(&me, &q, 20).await.unwrap().unwrap();
        assert_eq!(section.total_count, 2);
        let got: Vec<_> = section
            .results
            .iter()
            .map(|r| {
                (
                    r.title.as_str(),
                    r.score,
                    r.subtitle.as_deref(),
                    r.poster_path.as_deref(),
                )
            })
            .collect();
        // Both rank 75 (a prefix of the name), so by name.
        assert_eq!(
            got,
            [
                ("Sci-Fi Classics", 75.0, Some("2 items"), Some("/blade.jpg")),
                ("Sci-Fi Night", 75.0, Some("1 item"), Some("/arrival.jpg")),
            ]
        );
        let q = normalize("sci night").unwrap();
        let section = hook.collections(&me, &q, 20).await.unwrap().unwrap();
        assert_eq!(section.results.len(), 1);
        let q = normalize("zzz").unwrap();
        assert!(hook.collections(&me, &q, 20).await.unwrap().is_none());
        let q = normalize("sci-fi").unwrap();
        let section = hook.collections(&me, &q, 1).await.unwrap().unwrap();
        assert_eq!((section.results.len(), section.total_count), (1, 2));
    }
}

#[test]
fn sdl_matches_elixir_for_collections_types() {
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let names = [
        "favorites",
        "collections",
        "collection",
        "collectionItems",
        "toggleFavorite",
        "Collection",
        "ToggleFavoriteResult",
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
