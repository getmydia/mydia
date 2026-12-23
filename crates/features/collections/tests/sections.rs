//! Sidebar sections, ported from Elixir's `Mydia.Collections.SectionsTest`:
//! the section fields of the changeset, pinning, counts, what exclusive
//! sections claim and how the library's `/movies` and `/tv` listings drop
//! it through the `SectionExclusions` hook, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::{Env, manual, movie, show, smart, sorted};
use mydia_collections::manage::CollectionAttrs;
use mydia_collections::rules::validate_text;
use mydia_collections::{CollectionView, Collections, CollectionsError, presets};
use mydia_core::auth::Principal;
use mydia_db::harness::backends;
use mydia_library::listing::{ListingQuery, MediaKind};
use serde_json::{Value, json};
use uuid::Uuid;

fn category_rules(categories: &[&str]) -> Value {
    json!({"conditions": [{"field": "category", "operator": "in", "value": categories}]})
}

fn genre_rules(genre: &str) -> Value {
    json!({"conditions": [{"field": "metadata.genres", "operator": "contains", "value": genre}]})
}

/// `pinned/5`: a smart collection over `categories`, pinned at `position`.
async fn pinned(
    svc: &Collections,
    p: &Principal,
    name: &str,
    position: i32,
    categories: &[&str],
    exclusive: bool,
) -> CollectionView {
    svc.create(
        p,
        pinned_attrs(name, &category_rules(categories), position, exclusive),
    )
    .await
    .unwrap()
}

fn pinned_attrs(name: &str, rules: &Value, position: i32, exclusive: bool) -> CollectionAttrs {
    CollectionAttrs {
        pinned_position: Some(Some(position)),
        exclusive: Some(exclusive),
        ..smart(name, rules)
    }
}

fn validation(result: Result<CollectionView, CollectionsError>) -> Vec<(String, String)> {
    match result {
        Err(CollectionsError::Validation(errors)) => errors,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

fn pair(field: &str, msg: &str) -> (String, String) {
    (field.to_owned(), msg.to_owned())
}

async fn claimed_categories(svc: &Collections, p: &Principal) -> Vec<String> {
    let mut categories = svc.claims(p).await.unwrap().categories;
    categories.sort();
    categories
}

async fn listing_ids(env: &Env, p: &Principal, kind: MediaKind) -> Vec<Uuid> {
    let page = env
        .library()
        .listing(p, ListingQuery::new(kind))
        .await
        .unwrap();
    sorted(page.rows.into_iter().map(|r| r.id).collect())
}

// -- sidebar section fields -----------------------------------------------------

#[tokio::test]
async fn changeset_accepts_a_pinned_position_an_allowlisted_icon_and_exclusive() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let attrs = CollectionAttrs {
            sidebar_icon: Some(Some("hero-sparkles".to_owned())),
            ..pinned_attrs(
                "Anime",
                &category_rules(&["anime_movie", "anime_series"]),
                0,
                true,
            )
        };
        let c = env.service().create(&me, attrs).await.unwrap();
        assert_eq!(c.pinned_position, Some(0));
        assert_eq!(c.sidebar_icon.as_deref(), Some("hero-sparkles"));
        assert!(c.exclusive);
    }
}

#[tokio::test]
async fn defaults_leave_a_collection_unpinned_and_non_exclusive() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let c = env
            .service()
            .create(&me, manual("Plain List"))
            .await
            .unwrap();
        assert_eq!(c.pinned_position, None);
        assert_eq!(c.sidebar_icon, None);
        assert!(!c.exclusive);
    }
}

#[tokio::test]
async fn an_icon_outside_the_allowlist_is_rejected() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let attrs = CollectionAttrs {
            sidebar_icon: Some(Some("hero-not-a-real-icon".to_owned())),
            ..manual("Bad Icon")
        };
        assert_eq!(
            validation(env.service().create(&me, attrs).await),
            [pair("sidebar_icon", "is not a supported icon")]
        );
    }
}

#[tokio::test]
async fn a_manual_collection_with_a_pinned_position_is_rejected() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let attrs = CollectionAttrs {
            pinned_position: Some(Some(0)),
            ..manual("Watchlist")
        };
        assert_eq!(
            validation(svc.create(&me, attrs).await),
            [pair(
                "pinned_position",
                "only smart collections can be pinned"
            )]
        );
        // Unpinned, it validates; a pinned smart one does too.
        assert!(svc.create(&me, manual("Watchlist")).await.is_ok());
        let smart = pinned_attrs("Anime", &category_rules(&["anime_movie"]), 0, false);
        assert!(svc.create(&me, smart).await.is_ok());
    }
}

// -- list_pinned_sections --------------------------------------------------------

#[tokio::test]
async fn list_pinned_sections_returns_only_the_users_pinned_collections_in_position_order() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let second = pinned(&svc, &me, "Cartoons", 1, &["cartoon_movie"], false).await;
        let first = pinned(&svc, &me, "Anime", 0, &["anime_movie"], false).await;
        svc.create(&me, manual("Not Pinned")).await.unwrap();
        let ids: Vec<Uuid> = svc
            .sections(&me)
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.view.id)
            .collect();
        assert_eq!(ids, [first.id, second.id]);
    }
}

#[tokio::test]
async fn another_users_pinned_collection_is_not_listed_even_when_shared() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let owner = env.admin().await;
        let other = env.user().await;
        let svc = env.service();
        let c = pinned(&svc, &owner, "Anime", 0, &["anime_movie"], false).await;
        let attrs = CollectionAttrs {
            visibility: Some("shared".to_owned()),
            ..CollectionAttrs::default()
        };
        svc.update(&owner, c.id, attrs).await.unwrap();
        assert!(svc.sections(&other).await.unwrap().is_empty());
        assert_eq!(svc.sections(&owner).await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn list_pinned_sections_counts_items_for_the_viewer() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        env.item(movie("Akira").category("anime_movie")).await;
        env.item(movie("Dune")).await;
        let svc = env.service();
        let anime = pinned(&svc, &me, "Anime", 0, &["anime_movie"], false).await;
        let sections = svc.sections(&me).await.unwrap();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].view.id, anime.id);
        assert_eq!(sections[0].count, 1);

        // A viewer restricted away from anime counts nothing.
        let kid = env.restricted(&["movie"]).await;
        pinned(&svc, &kid, "Anime", 0, &["anime_movie"], false).await;
        assert_eq!(svc.sections(&kid).await.unwrap()[0].count, 0);
    }
}

#[tokio::test]
async fn list_pinned_sections_ignores_the_rules_limit_so_the_badge_matches_the_section_page() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        for n in 1..=3 {
            env.item(movie(&format!("Anime {n}")).category("anime_movie"))
                .await;
        }
        let rules = json!({
            "conditions": [{"field": "category", "operator": "in", "value": ["anime_movie"]}],
            "limit": 1
        });
        let svc = env.service();
        svc.create(&me, pinned_attrs("Limited Anime", &rules, 0, false))
            .await
            .unwrap();
        let sections = svc.sections(&me).await.unwrap();
        assert_eq!(sections[0].count, 3);
        // The collection's own count keeps the cap.
        assert_eq!(sections[0].view.item_count, 1);
    }
}

// -- claimed_categories ----------------------------------------------------------

#[tokio::test]
async fn claimed_categories_are_those_of_an_exclusive_pure_category_section() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        pinned(
            &svc,
            &me,
            "Anime",
            0,
            &["anime_movie", "anime_series"],
            true,
        )
        .await;
        assert_eq!(
            claimed_categories(&svc, &me).await,
            ["anime_movie", "anime_series"]
        );
    }
}

#[tokio::test]
async fn a_non_exclusive_section_claims_nothing() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        pinned(&svc, &me, "Anime", 0, &["anime_movie"], false).await;
        svc.create(
            &me,
            pinned_attrs("Documentaries", &genre_rules("Documentary"), 1, false),
        )
        .await
        .unwrap();
        let claims = svc.claims(&me).await.unwrap();
        assert!(claims.categories.is_empty());
        assert!(claims.predicates.is_empty());
    }
}

#[tokio::test]
async fn rules_that_are_not_a_single_category_condition_claim_no_categories() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let rules = json!({"conditions": [
            {"field": "category", "operator": "in", "value": ["anime_movie"]},
            {"field": "year", "operator": "gte", "value": 2020}
        ]});
        let svc = env.service();
        svc.create(&me, pinned_attrs("Recent Anime", &rules, 0, true))
            .await
            .unwrap();
        let claims = svc.claims(&me).await.unwrap();
        assert!(claims.categories.is_empty());
        // Every condition is supported: it still claims its matches.
        assert_eq!(claims.predicates.len(), 1);
    }
}

#[tokio::test]
async fn unparseable_rules_claim_nothing_and_do_not_fail() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = pinned(&svc, &me, "Anime", 0, &["anime_movie"], true).await;
        // Corrupted outside the app, bypassing the changeset.
        env.set_rules(c.id, "{not json").await;
        let claims = svc.claims(&me).await.unwrap();
        assert!(claims.categories.is_empty());
        assert!(claims.predicates.is_empty());
        // The listings still work.
        env.item(movie("Akira").category("anime_movie")).await;
        assert_eq!(listing_ids(&env, &me, MediaKind::Movie).await.len(), 1);
    }
}

#[tokio::test]
async fn category_values_that_are_not_real_categories_are_ignored() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        pinned(
            &svc,
            &me,
            "Bogus",
            0,
            &["anime_movie", "not_a_category"],
            true,
        )
        .await;
        assert_eq!(claimed_categories(&svc, &me).await, ["anime_movie"]);
    }
}

// -- pin_section / unpin_section -------------------------------------------------

#[tokio::test]
async fn pinning_appends_to_the_end_of_the_existing_sections() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        pinned(&svc, &me, "Anime", 0, &["anime_movie"], false).await;
        let c = svc
            .create(&me, smart("Cartoons", &category_rules(&["cartoon_movie"])))
            .await
            .unwrap();
        let p = svc
            .pin(&me, c.id, false, Some(Some("hero-face-smile".to_owned())))
            .await
            .unwrap();
        assert_eq!(p.pinned_position, Some(1));
        assert_eq!(p.sidebar_icon.as_deref(), Some("hero-face-smile"));
    }
}

#[tokio::test]
async fn unpinning_clears_the_position_and_exclusivity() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = pinned(&svc, &me, "Anime", 0, &["anime_movie"], true).await;
        let u = svc.unpin(&me, c.id).await.unwrap();
        assert_eq!(u.pinned_position, None);
        assert!(!u.exclusive);
        assert!(claimed_categories(&svc, &me).await.is_empty());
        // The collection stays.
        assert!(svc.get(&me, c.id).await.unwrap().is_some());
    }
}

#[tokio::test]
async fn pinning_a_manual_collection_is_refused() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Watchlist")).await.unwrap();
        assert!(matches!(
            svc.pin(&me, c.id, false, None).await,
            Err(CollectionsError::NotSmart)
        ));
        assert!(svc.sections(&me).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn pinning_is_only_for_the_owner() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let owner = env.admin().await;
        let other = env.user().await;
        let svc = env.service();
        let attrs = CollectionAttrs {
            visibility: Some("shared".to_owned()),
            ..smart("Anime", &category_rules(&["anime_movie"]))
        };
        let c = svc.create(&owner, attrs).await.unwrap();
        assert!(matches!(
            svc.pin(&other, c.id, false, None).await,
            Err(CollectionsError::Unauthorized)
        ));
        assert!(matches!(
            svc.pin(&other, Uuid::new_v4(), false, None).await,
            Err(CollectionsError::NotFound)
        ));
    }
}

#[tokio::test]
async fn repinning_without_an_icon_keeps_a_customized_icon() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc
            .create(&me, smart("Anime", &category_rules(&["anime_movie"])))
            .await
            .unwrap();
        svc.pin(&me, c.id, false, Some(Some("hero-face-smile".to_owned())))
            .await
            .unwrap();
        // Customized through the settings gear, which is an update.
        let attrs = CollectionAttrs {
            sidebar_icon: Some(Some("hero-star".to_owned())),
            ..CollectionAttrs::default()
        };
        svc.update(&me, c.id, attrs).await.unwrap();
        svc.unpin(&me, c.id).await.unwrap();
        let repinned = svc.pin(&me, c.id, false, None).await.unwrap();
        assert_eq!(repinned.sidebar_icon.as_deref(), Some("hero-star"));
    }
}

#[tokio::test]
async fn repinning_with_an_explicit_icon_overwrites_it() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc
            .create(&me, smart("Anime", &category_rules(&["anime_movie"])))
            .await
            .unwrap();
        svc.pin(&me, c.id, false, Some(Some("hero-star".to_owned())))
            .await
            .unwrap();
        svc.unpin(&me, c.id).await.unwrap();
        let repinned = svc
            .pin(&me, c.id, false, Some(Some("hero-face-smile".to_owned())))
            .await
            .unwrap();
        assert_eq!(repinned.sidebar_icon.as_deref(), Some("hero-face-smile"));
    }
}

#[tokio::test]
async fn exclusive_only_sticks_on_an_eligible_section() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        // `category gt` validates but is no supported editor condition.
        let rules =
            json!({"conditions": [{"field": "category", "operator": "gt", "value": "movie"}]});
        let c = svc.create(&me, smart("Odd", &rules)).await.unwrap();
        let p = svc.pin(&me, c.id, true, None).await.unwrap();
        assert_eq!(p.pinned_position, Some(0));
        assert!(!p.exclusive);
        let c = svc
            .create(&me, smart("Anime", &category_rules(&["anime_movie"])))
            .await
            .unwrap();
        let p = svc.pin(&me, c.id, true, None).await.unwrap();
        assert_eq!(p.pinned_position, Some(1));
        assert!(p.exclusive);
        // The settings form follows the same rule.
        let s = svc
            .update_section(&me, c.id, "Japanese Animation".to_owned(), None, false)
            .await
            .unwrap();
        assert_eq!(s.name, "Japanese Animation");
        assert!(!s.exclusive);
    }
}

// -- excluded_queries and the listings ---------------------------------------------

#[tokio::test]
async fn an_exclusive_non_category_section_drops_its_matches_from_the_listing() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let doc = env
            .item(show("Planet Earth").meta(json!({"genres": ["Documentary"]})))
            .await;
        let drama = env
            .item(show("Breaking Bad").meta(json!({"genres": ["Drama"]})))
            .await;
        let svc = env.service();
        svc.create(
            &me,
            pinned_attrs("Documentaries", &genre_rules("Documentary"), 0, true),
        )
        .await
        .unwrap();

        let claims = svc.claims(&me).await.unwrap();
        assert_eq!(claims.predicates.len(), 1);
        let remaining = listing_ids(&env, &me, MediaKind::TvShow).await;
        assert!(remaining.contains(&drama));
        assert!(!remaining.contains(&doc));
        assert_eq!(env.library().counts(&me).await.unwrap().tv_shows, 1);

        // Someone else's view is untouched.
        let other = env.user().await;
        assert_eq!(listing_ids(&env, &other, MediaKind::TvShow).await.len(), 2);
    }
}

#[tokio::test]
async fn an_exclusive_category_section_drops_its_categories_from_movies_and_tv() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let akira = env.item(movie("Akira").category("anime_movie")).await;
        let dune = env.item(movie("Dune")).await;
        let mut loose = movie("Loose");
        loose.category = None;
        let loose = env.item(loose).await;
        let bebop = env
            .item(show("Cowboy Bebop").category("anime_series"))
            .await;
        let severance = env.item(show("Severance")).await;
        let svc = env.service();
        let anime = pinned(
            &svc,
            &me,
            "Anime",
            0,
            &["anime_movie", "anime_series"],
            true,
        )
        .await;

        // An unclassified item stays.
        assert_eq!(
            listing_ids(&env, &me, MediaKind::Movie).await,
            sorted(vec![dune, loose])
        );
        assert_eq!(listing_ids(&env, &me, MediaKind::TvShow).await, [severance]);
        let counts = env.library().counts(&me).await.unwrap();
        assert_eq!((counts.movies, counts.tv_shows), (2, 1));

        // The section page lists both kinds and claims nothing from itself.
        let page = svc
            .section_listing(&me, anime.id, ListingQuery::new(MediaKind::Movie))
            .await
            .unwrap();
        let ids = sorted(page.rows.into_iter().map(|r| r.id).collect());
        assert_eq!(ids, sorted(vec![akira, bebop]));
    }
}

// -- exclusive_eligible? ------------------------------------------------------------

fn view(kind: &str, rules: Option<&str>) -> CollectionView {
    CollectionView {
        id: Uuid::new_v4(),
        name: "Probe".to_owned(),
        description: None,
        kind: kind.to_owned(),
        visibility: "private".to_owned(),
        is_system: false,
        owner: Uuid::new_v4(),
        sort_order: "position".to_owned(),
        smart_rules: rules.map(str::to_owned),
        pinned_position: None,
        sidebar_icon: None,
        exclusive: false,
        item_count: 0,
        poster_paths: Vec::new(),
        updated_at: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
    }
}

#[tokio::test]
async fn exclusive_eligible_for_a_category_rule_or_any_valid_smart_rule() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let anime = pinned(&svc, &me, "Anime", 0, &["anime_movie"], false).await;
        assert!(svc.exclusive_eligible(&anime));
        let docs = svc
            .create(&me, smart("Documentaries", &genre_rules("Documentary")))
            .await
            .unwrap();
        assert!(svc.exclusive_eligible(&docs));
        let list = svc.create(&me, manual("Manual")).await.unwrap();
        assert!(!svc.exclusive_eligible(&list));
    }
}

#[tokio::test]
async fn exclusive_eligible_is_false_for_empty_invalid_or_unsupported_rules() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let svc = env.service();
        let not_eligible = [
            r#"{"conditions":[]}"#,
            r#"{"conditions":[123]}"#,
            "{bad json",
            r#"{"conditions":[{"field":"category","operator":"gt","value":"movie"}]}"#,
            r#"{"conditions":[{"field":"inserted_at","operator":"gte","value":42}]}"#,
            "{}",
        ];
        for rules in not_eligible {
            assert!(
                !svc.exclusive_eligible(&view("smart", Some(rules))),
                "{rules}"
            );
        }
        assert!(!svc.exclusive_eligible(&view("smart", None)));
        let dated = r#"{"conditions":[{"field":"inserted_at","operator":"gte","value":"2026-01-01T00:00:00Z"}]}"#;
        assert!(svc.exclusive_eligible(&view("smart", Some(dated))));
        assert!(!svc.exclusive_eligible(&view("manual", Some(dated))));
    }
}

// -- SectionPresets and pinned_categories ---------------------------------------------

#[tokio::test]
async fn every_section_preset_produces_a_collection_that_validates() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        for preset in presets::sections() {
            let attrs = CollectionAttrs {
                sidebar_icon: Some(Some(preset.icon.to_owned())),
                ..smart(preset.name, &preset.rules)
            };
            let c = svc
                .create(&me, attrs)
                .await
                .unwrap_or_else(|e| panic!("preset {} did not create: {e}", preset.key));
            assert!(validate_text(c.smart_rules.as_deref().unwrap()).is_ok());
        }
    }
}

#[tokio::test]
async fn adding_a_section_preset_pins_it_once() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let anime = svc.add_section_preset(&me, "anime").await.unwrap();
        assert_eq!(anime.name, "Anime");
        assert_eq!(anime.pinned_position, Some(0));
        assert_eq!(anime.sidebar_icon.as_deref(), Some("hero-bolt"));
        assert!(anime.exclusive);
        let docs = svc.add_section_preset(&me, "documentaries").await.unwrap();
        assert_eq!(docs.pinned_position, Some(1));
        assert!(!docs.exclusive);
        // The same preset again is the existing section.
        let again = svc.add_section_preset(&me, "anime").await.unwrap();
        assert_eq!(again.id, anime.id);
        assert_eq!(svc.sections(&me).await.unwrap().len(), 2);
        assert!(matches!(
            svc.add_section_preset(&me, "nope").await,
            Err(CollectionsError::UnknownPreset)
        ));
    }
}

#[tokio::test]
async fn pinned_categories_come_from_every_pinned_section_exclusive_or_not() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        pinned(&svc, &me, "Anime", 0, &["anime_series"], true).await;
        pinned(&svc, &me, "Toons", 1, &["cartoon_series"], false).await;
        let mut categories = svc.pinned_categories(&me).await.unwrap();
        categories.sort();
        assert_eq!(categories, ["anime_series", "cartoon_series"]);
        assert_eq!(claimed_categories(&svc, &me).await, ["anime_series"]);
    }
}
