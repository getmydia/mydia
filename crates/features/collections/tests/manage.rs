//! Collection management, ported from Elixir's `Mydia.CollectionsTest` and
//! `Mydia.Collections.RestrictedCollectionsTest`: create, update, delete
//! with the changeset's messages, visibility, presets, the items of manual
//! collections, smart collection items and counts, and content
//! restrictions, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::{ADDED, Env, manual, movie, show, smart};
use mydia_collections::manage::{CollectionAttrs, ListFilter};
use mydia_collections::{CollectionView, CollectionsError, presets};
use mydia_core::auth::Principal;
use mydia_db::harness::backends;
use serde_json::{Value, json};
use uuid::Uuid;

fn validation(result: Result<CollectionView, CollectionsError>) -> Vec<(String, String)> {
    match result {
        Err(CollectionsError::Validation(errors)) => errors,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

fn pair(field: &str, msg: &str) -> (String, String) {
    (field.to_owned(), msg.to_owned())
}

fn shared(attrs: CollectionAttrs) -> CollectionAttrs {
    CollectionAttrs {
        visibility: Some("shared".to_owned()),
        ..attrs
    }
}

fn movies_only() -> Value {
    json!({"match_type": "all", "conditions": [{"field": "type", "operator": "eq", "value": "movie"}]})
}

fn renamed(name: &str) -> CollectionAttrs {
    CollectionAttrs {
        name: Some(name.to_owned()),
        ..CollectionAttrs::default()
    }
}

fn ids(views: &[CollectionView]) -> Vec<Uuid> {
    views.iter().map(|v| v.id).collect()
}

/// The user's system `Favorites` collection, as `get_or_create_favorites/1`
/// makes it.
async fn favorites(env: &Env, p: &Principal) -> Uuid {
    let id = Uuid::new_v4();
    env.sql(&[format!(
        "INSERT INTO collections (id, name, type, visibility, is_system, position, sort_order, \
         exclusive, user_id, inserted_at, updated_at) \
         VALUES ('{id}', 'Favorites', 'manual', 'private', TRUE, 0, 'position', FALSE, '{}', \
         '{ADDED}', '{ADDED}')",
        p.user_id
    )])
    .await;
    id
}

// -- list / get -------------------------------------------------------------------

#[tokio::test]
async fn list_collections_returns_own_and_shared_collections() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, other, admin) = (env.user().await, env.user().await, env.admin().await);
        let svc = env.service();
        let own = svc.create(&me, manual("My Collection")).await.unwrap();
        svc.create(&other, manual("Other Private")).await.unwrap();
        let everyone = svc
            .create(&admin, shared(manual("Shared Collection")))
            .await
            .unwrap();
        let listed = svc
            .list_filtered(&me, &ListFilter::default())
            .await
            .unwrap();
        let mut got = ids(&listed);
        got.sort();
        let mut want = vec![own.id, everyone.id];
        want.sort();
        assert_eq!(got, want);
    }
}

#[tokio::test]
async fn list_collections_filters_by_type_visibility_and_name() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, admin) = (env.user().await, env.admin().await);
        let svc = env.service();
        let list = svc.create(&me, manual("Weekend Picks")).await.unwrap();
        let recent = svc
            .create(&me, smart("Recent", &movies_only()))
            .await
            .unwrap();
        let everyone = svc
            .create(&admin, shared(manual("Staff Picks")))
            .await
            .unwrap();
        let filter =
            |kind: Option<&str>, visibility: Option<&str>, search: Option<&str>| ListFilter {
                kind: kind.map(str::to_owned),
                visibility: visibility.map(str::to_owned),
                search: search.map(str::to_owned),
            };
        let run = |f: ListFilter| {
            let svc = svc.clone();
            let me = me.clone();
            async move { ids(&svc.list_filtered(&me, &f).await.unwrap()) }
        };
        assert_eq!(run(filter(Some("smart"), None, None)).await, [recent.id]);
        assert_eq!(run(filter(None, Some("shared"), None)).await, [everyone.id]);
        let mut picks = run(filter(None, None, Some("PICKS"))).await;
        picks.sort();
        let mut want = vec![list.id, everyone.id];
        want.sort();
        assert_eq!(picks, want);
        // Unknown filter values are ignored.
        assert_eq!(
            run(filter(Some("folder"), Some("public"), None))
                .await
                .len(),
            3
        );
    }
}

#[tokio::test]
async fn get_collection_returns_an_accessible_collection_only() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, other) = (env.user().await, env.user().await);
        let svc = env.service();
        let mine = svc.create(&me, manual("Mine")).await.unwrap();
        let theirs = svc.create(&other, manual("Theirs")).await.unwrap();
        assert_eq!(svc.get(&me, mine.id).await.unwrap().unwrap().id, mine.id);
        assert!(svc.get(&me, theirs.id).await.unwrap().is_none());
        assert!(svc.get(&me, Uuid::new_v4()).await.unwrap().is_none());
    }
}

// -- create --------------------------------------------------------------------------

#[tokio::test]
async fn create_collection_creates_a_manual_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let c = env
            .service()
            .create(&me, manual("My Movies"))
            .await
            .unwrap();
        assert_eq!(c.name, "My Movies");
        assert_eq!(c.kind, "manual");
        assert_eq!(c.visibility, "private");
        assert_eq!(c.owner, me.user_id);
        assert_eq!(c.sort_order, "position");
        assert!(!c.is_system);
        assert_eq!(c.item_count, 0);
        // Visibility defaults to private.
        let attrs = CollectionAttrs {
            name: Some("Shelf".to_owned()),
            kind: Some("manual".to_owned()),
            ..CollectionAttrs::default()
        };
        let c = env.service().create(&me, attrs).await.unwrap();
        assert_eq!(c.visibility, "private");
    }
}

#[tokio::test]
async fn create_collection_creates_a_smart_collection_with_rules() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let rules = json!({"match_type": "all", "conditions": [
            {"field": "year", "operator": "gte", "value": 2020}
        ]});
        let c = env
            .service()
            .create(&me, smart("Recent Movies", &rules))
            .await
            .unwrap();
        assert_eq!(c.kind, "smart");
        assert!(c.is_smart());
        let stored: Value = serde_json::from_str(c.smart_rules.as_deref().unwrap()).unwrap();
        assert_eq!(stored, rules);
    }
}

#[tokio::test]
async fn only_an_admin_creates_a_shared_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, admin) = (env.user().await, env.admin().await);
        let svc = env.service();
        assert!(matches!(
            svc.create(&me, shared(manual("Shared"))).await,
            Err(CollectionsError::Unauthorized)
        ));
        let c = svc.create(&admin, shared(manual("Shared"))).await.unwrap();
        assert_eq!(c.visibility, "shared");
    }
}

#[tokio::test]
async fn changeset_reports_elixirs_messages() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let cases: Vec<(CollectionAttrs, Vec<(String, String)>)> = vec![
            (manual(""), vec![pair("name", "can't be blank")]),
            (manual("   "), vec![pair("name", "can't be blank")]),
            (
                CollectionAttrs {
                    kind: Some("folder".to_owned()),
                    ..manual("X")
                },
                vec![pair("type", "is invalid")],
            ),
            (
                CollectionAttrs {
                    visibility: Some("public".to_owned()),
                    ..manual("X")
                },
                vec![pair("visibility", "is invalid")],
            ),
            (
                CollectionAttrs {
                    sort_order: Some("random".to_owned()),
                    ..manual("X")
                },
                vec![pair("sort_order", "is invalid")],
            ),
            (
                CollectionAttrs {
                    smart_rules: None,
                    ..smart("X", &json!({}))
                },
                vec![pair(
                    "smart_rules",
                    "smart collections require at least one rule condition",
                )],
            ),
            (
                smart("X", &json!({"conditions": []})),
                vec![pair(
                    "smart_rules",
                    "smart collections require at least one rule condition",
                )],
            ),
            (
                CollectionAttrs {
                    smart_rules: Some(Some("{bad".to_owned())),
                    ..smart("X", &json!({}))
                },
                vec![pair("smart_rules", "must be valid JSON")],
            ),
            (
                CollectionAttrs {
                    smart_rules: Some(Some(movies_only().to_string())),
                    ..manual("X")
                },
                vec![pair(
                    "smart_rules",
                    "should not be set for manual collections",
                )],
            ),
            // Ecto prepends: the newest error comes first.
            (
                CollectionAttrs {
                    kind: Some("folder".to_owned()),
                    ..manual("")
                },
                vec![pair("type", "is invalid"), pair("name", "can't be blank")],
            ),
        ];
        for (attrs, want) in cases {
            let got = validation(svc.create(&me, attrs.clone()).await);
            assert_eq!(got, want, "{attrs:?}");
        }
        // The error's message is the first one's.
        let err = svc.create(&me, manual("")).await.unwrap_err();
        assert_eq!(err.to_string(), "can't be blank");
        // Nothing was stored.
        assert!(
            svc.list_filtered(&me, &ListFilter::default())
                .await
                .unwrap()
                .is_empty()
        );
    }
}

// -- update / delete -----------------------------------------------------------------

#[tokio::test]
async fn update_collection_updates_the_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Original")).await.unwrap();
        let updated = svc.update(&me, c.id, renamed("Updated")).await.unwrap();
        assert_eq!(updated.name, "Updated");
        assert_eq!(svc.get(&me, c.id).await.unwrap().unwrap().name, "Updated");

        // A smart collection keeps its rules when the update has none.
        let s = svc
            .create(&me, smart("Movies", &movies_only()))
            .await
            .unwrap();
        let updated = svc.update(&me, s.id, renamed("Films")).await.unwrap();
        assert_eq!(updated.smart_rules, s.smart_rules);
        // And refuses rules without conditions.
        let attrs = CollectionAttrs {
            smart_rules: Some(Some(r#"{"conditions":[]}"#.to_owned())),
            ..CollectionAttrs::default()
        };
        assert_eq!(
            validation(svc.update(&me, s.id, attrs).await),
            [pair(
                "smart_rules",
                "smart collections require at least one rule condition"
            )]
        );
    }
}

#[tokio::test]
async fn update_collection_refuses_another_users_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, other, admin) = (env.user().await, env.user().await, env.admin().await);
        let svc = env.service();
        let theirs = svc.create(&other, manual("Theirs")).await.unwrap();
        let everyone = svc
            .create(&admin, shared(manual("Everyone")))
            .await
            .unwrap();
        // A shared one is visible but not editable; a private one is not
        // even visible (the REST layer answers 404).
        assert!(matches!(
            svc.update(&me, everyone.id, renamed("Hacked")).await,
            Err(CollectionsError::Unauthorized)
        ));
        assert!(matches!(
            svc.update(&me, theirs.id, renamed("Hacked")).await,
            Err(CollectionsError::NotFound)
        ));
        assert_eq!(
            svc.get(&admin, everyone.id).await.unwrap().unwrap().name,
            "Everyone"
        );
        // Only an admin may make one shared.
        let mine = svc.create(&me, manual("Mine")).await.unwrap();
        assert!(matches!(
            svc.update(&me, mine.id, shared(CollectionAttrs::default()))
                .await,
            Err(CollectionsError::Unauthorized)
        ));
    }
}

#[tokio::test]
async fn system_collections_cannot_be_updated_or_deleted() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let fav = favorites(&env, &me).await;
        let svc = env.service();
        assert!(matches!(
            svc.update(&me, fav, renamed("Renamed")).await,
            Err(CollectionsError::SystemCollection)
        ));
        assert!(matches!(
            svc.delete(&me, fav).await,
            Err(CollectionsError::SystemCollection)
        ));
        assert!(svc.get(&me, fav).await.unwrap().is_some());
    }
}

#[tokio::test]
async fn delete_collection_deletes_the_collection_and_its_items() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Doomed")).await.unwrap();
        let item = env.item(movie("Arrival")).await;
        svc.add_items(&me, c.id, &[item]).await.unwrap();
        svc.delete(&me, c.id).await.unwrap();
        assert!(svc.get(&me, c.id).await.unwrap().is_none());
        assert!(
            svc.collections_for_item(&me, item)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn delete_collection_refuses_another_users_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, admin) = (env.user().await, env.admin().await);
        let svc = env.service();
        let everyone = svc
            .create(&admin, shared(manual("Everyone")))
            .await
            .unwrap();
        assert!(matches!(
            svc.delete(&me, everyone.id).await,
            Err(CollectionsError::Unauthorized)
        ));
        assert!(svc.get(&me, everyone.id).await.unwrap().is_some());
    }
}

// -- favorites -------------------------------------------------------------------------

#[tokio::test]
async fn toggle_favorite_adds_and_removes() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let item = env.item(movie("Arrival")).await;
        let svc = env.service();
        assert!(svc.favorited(&me, &[item]).await.unwrap().is_empty());
        assert!(svc.toggle_favorite(&me, item).await.unwrap());
        assert!(svc.favorited(&me, &[item]).await.unwrap().contains(&item));
        assert!(!svc.toggle_favorite(&me, item).await.unwrap());
        assert!(svc.favorited(&me, &[item]).await.unwrap().is_empty());
    }
}

// -- collection items -----------------------------------------------------------------

#[tokio::test]
async fn add_items_adds_items_to_a_manual_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let one = env.item(movie("Arrival")).await;
        assert_eq!(svc.add_items(&me, c.id, &[one]).await.unwrap(), 1);
        assert_eq!(svc.items(&me, c.id, 50, 0).await.unwrap(), [one]);

        let more = [
            env.item(movie("Blade")).await,
            env.item(movie("Cube")).await,
            env.item(show("Dark")).await,
        ];
        assert_eq!(svc.add_items(&me, c.id, &more).await.unwrap(), 3);
        assert_eq!(
            svc.items(&me, c.id, 50, 0).await.unwrap(),
            [one, more[0], more[1], more[2]]
        );
    }
}

#[tokio::test]
async fn add_items_skips_items_already_in_the_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let a = env.item(movie("Arrival")).await;
        let b = env.item(movie("Blade")).await;
        let d = env.item(movie("Dune")).await;
        assert_eq!(svc.add_items(&me, c.id, &[a, b, a]).await.unwrap(), 2);
        assert_eq!(svc.add_items(&me, c.id, &[b, d]).await.unwrap(), 1);
        assert_eq!(svc.items(&me, c.id, 50, 0).await.unwrap(), [a, b, d]);
    }
}

#[tokio::test]
async fn add_items_refuses_a_smart_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc
            .create(&me, smart("Movies", &movies_only()))
            .await
            .unwrap();
        let item = env.item(movie("Arrival")).await;
        assert!(matches!(
            svc.add_items(&me, c.id, &[item]).await,
            Err(CollectionsError::SmartCollection)
        ));
        assert!(matches!(
            svc.remove_item(&me, c.id, item).await,
            Err(CollectionsError::SmartCollection)
        ));
        assert!(matches!(
            svc.reorder(&me, c.id, &[item]).await,
            Err(CollectionsError::SmartCollection)
        ));
    }
}

#[tokio::test]
async fn add_items_with_an_unknown_media_item_inserts_nothing() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let item = env.item(movie("Arrival")).await;
        assert!(matches!(
            svc.add_items(&me, c.id, &[item, Uuid::new_v4()]).await,
            Err(CollectionsError::MissingItems)
        ));
        assert!(svc.items(&me, c.id, 50, 0).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn item_edits_are_only_for_the_owner() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, admin) = (env.user().await, env.admin().await);
        let svc = env.service();
        let everyone = svc
            .create(&admin, shared(manual("Everyone")))
            .await
            .unwrap();
        let item = env.item(movie("Arrival")).await;
        assert!(matches!(
            svc.add_items(&me, everyone.id, &[item]).await,
            Err(CollectionsError::Unauthorized)
        ));
        assert!(matches!(
            svc.add_items(&me, Uuid::new_v4(), &[item]).await,
            Err(CollectionsError::NotFound)
        ));
    }
}

#[tokio::test]
async fn remove_item_removes_an_item_from_the_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let item = env.item(movie("Arrival")).await;
        svc.add_items(&me, c.id, &[item]).await.unwrap();
        svc.remove_item(&me, c.id, item).await.unwrap();
        assert!(svc.items(&me, c.id, 50, 0).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn remove_items_removes_the_ones_in_the_owners_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, other) = (env.user().await, env.user().await);
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let mut ids = Vec::new();
        for title in ["Arrival", "Blade", "Cube"] {
            ids.push(env.item(movie(title)).await);
        }
        svc.add_items(&me, c.id, &ids).await.unwrap();
        assert!(svc.remove_items(&other, c.id, &ids).await.is_err());
        let removed = svc
            .remove_items(&me, c.id, &[ids[0], ids[2], Uuid::new_v4()])
            .await
            .unwrap();
        assert_eq!(removed, 2);
        assert_eq!(svc.items(&me, c.id, 50, 0).await.unwrap(), [ids[1]]);
        let smart = svc
            .create(&me, smart("Movies", &movies_only()))
            .await
            .unwrap();
        assert!(matches!(
            svc.remove_items(&me, smart.id, &ids).await,
            Err(CollectionsError::SmartCollection)
        ));
    }
}

#[tokio::test]
async fn remove_item_reports_an_item_not_in_the_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let item = env.item(movie("Arrival")).await;
        assert!(matches!(
            svc.remove_item(&me, c.id, item).await,
            Err(CollectionsError::ItemNotFound)
        ));
    }
}

#[tokio::test]
async fn reorder_items_reorders_the_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let mut item_ids = Vec::new();
        for title in ["Arrival", "Blade", "Cube"] {
            item_ids.push(env.item(movie(title)).await);
        }
        svc.add_items(&me, c.id, &item_ids).await.unwrap();
        item_ids.reverse();
        svc.reorder(&me, c.id, &item_ids).await.unwrap();
        assert_eq!(svc.items(&me, c.id, 50, 0).await.unwrap(), item_ids);
        assert_eq!(svc.items(&me, c.id, 1, 1).await.unwrap(), [item_ids[1]]);
    }
}

#[tokio::test]
async fn item_count_counts_a_manual_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let mut item_ids = Vec::new();
        for n in 0..5 {
            item_ids.push(env.item(movie(&format!("Movie {n}"))).await);
        }
        svc.add_items(&me, c.id, &item_ids).await.unwrap();
        assert_eq!(svc.get(&me, c.id).await.unwrap().unwrap().item_count, 5);
    }
}

#[tokio::test]
async fn poster_paths_prefer_a_poster_override_over_the_metadata_poster() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.create(&me, manual("Shelf")).await.unwrap();
        let item = env
            .item(
                movie("Arrival")
                    .meta(json!({"poster_path": "/meta.jpg"}))
                    .poster_override("/alt.jpg"),
            )
            .await;
        let plain = env
            .item(movie("Blade").meta(json!({"poster_path": "/blade.jpg"})))
            .await;
        let bare = env.item(movie("Cube")).await;
        svc.add_items(&me, c.id, &[item, bare, plain])
            .await
            .unwrap();
        assert_eq!(
            svc.get(&me, c.id).await.unwrap().unwrap().poster_paths,
            ["/alt.jpg", "/blade.jpg"]
        );
    }
}

#[tokio::test]
async fn collections_for_item_lists_the_collections_holding_it() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (me, other) = (env.user().await, env.user().await);
        let svc = env.service();
        let c2 = svc.create(&me, manual("Collection 2")).await.unwrap();
        let c1 = svc.create(&me, manual("Collection 1")).await.unwrap();
        svc.create(&me, manual("Collection 3")).await.unwrap();
        let theirs = svc.create(&other, manual("Private")).await.unwrap();
        let item = env.item(movie("Arrival")).await;
        svc.add_items(&me, c1.id, &[item]).await.unwrap();
        svc.add_items(&me, c2.id, &[item]).await.unwrap();
        svc.add_items(&other, theirs.id, &[item]).await.unwrap();
        // By name, someone else's private one left out.
        assert_eq!(
            ids(&svc.collections_for_item(&me, item).await.unwrap()),
            [c1.id, c2.id]
        );
    }
}

// -- smart collections -------------------------------------------------------------------

#[tokio::test]
async fn smart_collection_items_follow_its_rules() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let m = env.item(movie("Test Movie")).await;
        env.item(show("Test Show")).await;
        let svc = env.service();
        let c = svc
            .create(&me, smart("Movies", &movies_only()))
            .await
            .unwrap();
        assert_eq!(svc.items(&me, c.id, 50, 0).await.unwrap(), [m]);

        let recent = env.item(movie("Recent").year(2023)).await;
        env.item(movie("Old").year(2010)).await;
        let rules = json!({"match_type": "all", "conditions": [
            {"field": "year", "operator": "gte", "value": 2020}
        ]});
        let c = svc.create(&me, smart("Recent", &rules)).await.unwrap();
        assert_eq!(svc.items(&me, c.id, 50, 0).await.unwrap(), [recent]);
    }
}

#[tokio::test]
async fn item_count_counts_a_smart_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        for n in 0..3 {
            env.item(movie(&format!("Movie {n}"))).await;
        }
        for n in 0..2 {
            env.item(show(&format!("Show {n}"))).await;
        }
        let svc = env.service();
        let c = svc
            .create(&me, smart("Movies", &movies_only()))
            .await
            .unwrap();
        assert_eq!(c.item_count, 3);
        assert_eq!(svc.get(&me, c.id).await.unwrap().unwrap().item_count, 3);
    }
}

// -- add_preset ---------------------------------------------------------------------------

#[tokio::test]
async fn add_preset_creates_a_private_smart_collection_with_the_presets_rules() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let preset = presets::get("decade_2000s").unwrap();
        let c = env.service().add_preset(&me, "decade_2000s").await.unwrap();
        assert_eq!(c.kind, "smart");
        assert_eq!(c.visibility, "private");
        assert_eq!(c.name, preset.name);
        assert_eq!(c.description.as_deref(), Some(preset.description));
        assert_eq!(c.sidebar_icon.as_deref(), Some(preset.icon));
        assert_eq!(c.owner, me.user_id);
        assert!(!c.is_system);
        let stored: Value = serde_json::from_str(c.smart_rules.as_deref().unwrap()).unwrap();
        assert_eq!(stored, preset.rules);
    }
}

#[tokio::test]
async fn a_preset_collection_is_a_normal_editable_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let c = svc.add_preset(&me, "decade_2000s").await.unwrap();
        let r = svc.update(&me, c.id, renamed("My Own Name")).await.unwrap();
        assert_eq!(r.name, "My Own Name");
        svc.delete(&me, c.id).await.unwrap();
        assert!(svc.get(&me, c.id).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn add_preset_refuses_an_unknown_key() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        for key in ["no_such_preset", ""] {
            assert!(matches!(
                svc.add_preset(&me, key).await,
                Err(CollectionsError::UnknownPreset)
            ));
        }
    }
}

#[tokio::test]
async fn adding_the_same_preset_twice_makes_two_collections() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let first = svc.add_preset(&me, "decade_2000s").await.unwrap();
        let second = svc.add_preset(&me, "decade_2000s").await.unwrap();
        assert_ne!(first.id, second.id);
        assert!(svc.names(&me).await.unwrap().contains("2000s"));
    }
}

#[tokio::test]
async fn every_preset_in_the_catalog_can_be_added() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        for preset in presets::list() {
            svc.add_preset(&me, preset.key)
                .await
                .unwrap_or_else(|e| panic!("preset {} could not be added: {e}", preset.key));
        }
        assert_eq!(
            svc.list_filtered(&me, &ListFilter::default())
                .await
                .unwrap()
                .len(),
            presets::list().len()
        );
    }
}

// -- restricted viewers ---------------------------------------------------------------------

/// An admin's shared manual collection holding a cartoon and a thriller.
async fn mixed(env: &Env) -> (Uuid, Uuid, Uuid) {
    let owner = env.admin().await;
    let cartoon = env.item(movie("Toon").category("cartoon_movie")).await;
    let thriller = env.item(movie("Thriller")).await;
    let svc = env.service();
    let c = svc.create(&owner, shared(manual("Mixed"))).await.unwrap();
    svc.add_items(&owner, c.id, &[cartoon, thriller])
        .await
        .unwrap();
    (c.id, cartoon, thriller)
}

#[tokio::test]
async fn a_manual_collection_hides_items_the_viewer_may_not_see() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (c, cartoon, thriller) = mixed(&env).await;
        let kid = env.restricted(&["cartoon_movie"]).await;
        let svc = env.service();
        assert_eq!(svc.items(&kid, c, 50, 0).await.unwrap(), [cartoon]);
        let view = svc.get(&kid, c).await.unwrap().unwrap();
        assert_eq!(view.item_count, 1);

        // An unrestricted viewer still sees both.
        let admin = env.admin().await;
        assert_eq!(
            svc.items(&admin, c, 50, 0).await.unwrap(),
            [cartoon, thriller]
        );
        assert_eq!(svc.get(&admin, c).await.unwrap().unwrap().item_count, 2);
    }
}

#[tokio::test]
async fn favorites_never_report_a_hidden_item() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let kid = env.restricted(&["cartoon_movie"]).await;
        let thriller = env.item(movie("Thriller")).await;
        let svc = env.service();
        // Elixir adds it and then never reports it; here the toggle is
        // refused outright, with the same observable result.
        assert!(matches!(
            svc.toggle_favorite(&kid, thriller).await,
            Err(CollectionsError::ItemNotFound)
        ));
        assert!(svc.favorited(&kid, &[thriller]).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_smart_collection_hides_items_the_viewer_may_not_see() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let owner = env.admin().await;
        let cartoon = env.item(movie("Toon").category("cartoon_movie")).await;
        let thriller = env.item(movie("Thriller")).await;
        let svc = env.service();
        let c = svc
            .create(&owner, shared(smart("Movies", &movies_only())))
            .await
            .unwrap();
        let kid = env.restricted(&["cartoon_movie"]).await;
        assert_eq!(svc.items(&kid, c.id, 50, 0).await.unwrap(), [cartoon]);
        assert_eq!(svc.get(&kid, c.id).await.unwrap().unwrap().item_count, 1);
        let mut all = svc.items(&owner, c.id, 50, 0).await.unwrap();
        all.sort();
        let mut want = vec![cartoon, thriller];
        want.sort();
        assert_eq!(all, want);
        assert_eq!(svc.get(&owner, c.id).await.unwrap().unwrap().item_count, 2);
    }
}
