//! Playback progress, watched state, Continue Watching and the legacy REST
//! routes over a database, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::float_cmp,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::support;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use mydia_core::auth::{Principal, Restrictions};
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_events::activity::ActivityRecord;
use mydia_library::hooks::{ItemKey, WatchState};
use mydia_streaming::playback::{Attr, OnDeckItem, OnDeckState, Playback};
use serde_json::{Value, json};
use support::{Env, TS};
use uuid::Uuid;

async fn save(pb: &Playback, p: &Principal, key: ItemKey, pos: i64, dur: i64) {
    pb.update(p.user_id, key, Attr::Int(pos), Attr::Int(dur), "player")
        .await
        .unwrap();
}

/// `(id, state)` of each card on `p`'s rail.
async fn rail(env: &Env, p: &Principal) -> Vec<(Uuid, OnDeckState)> {
    env.playback()
        .continue_watching(p, 20)
        .await
        .unwrap()
        .iter()
        .map(|e| (e.id(), e.state))
        .collect()
}

fn ts() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(TS).unwrap().to_utc()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[tokio::test]
async fn ninety_percent_marks_watched_and_rewind_keeps_it() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, _) = env.movie("Film", "movie").await;
        let pb = env.playback();
        let key = ItemKey::Movie(movie);

        let row = pb
            .update(p.user_id, key, Attr::Int(890), Attr::Int(1000), "player")
            .await
            .unwrap();
        assert_eq!(row.watched, Some(false));
        assert_eq!(row.completion_percentage.0, 89.0);
        assert_eq!(rail(&env, &p).await, [(movie, OnDeckState::Continue)]);

        let row = pb
            .update(p.user_id, key, Attr::Int(900), Attr::Int(1000), "player")
            .await
            .unwrap();
        assert_eq!(row.watched, Some(true));
        assert_eq!(row.completion_percentage.0, 90.0);

        // Rewinding to the start keeps the title watched.
        let row = pb
            .update(p.user_id, key, Attr::Int(10), Attr::Int(1000), "player")
            .await
            .unwrap();
        assert_eq!(row.watched, Some(true));
        assert_eq!(row.position_seconds, 10);
        assert_eq!(row.completion_percentage.0, 1.0);
        // A watched movie is not a resume point.
        assert!(rail(&env, &p).await.is_empty());

        // Past the end is capped at 100 %.
        let row = pb
            .update(p.user_id, key, Attr::Int(1200), Attr::Int(1000), "player")
            .await
            .unwrap();
        assert_eq!(row.completion_percentage.0, 100.0);

        // The hook answers for the movie and for any other item id that
        // has an item-level row (a show's id included).
        let (show, _) = env.show("Show", "tv_show", &[(1, 1)]).await;
        save(&pb, &p, ItemKey::Movie(show), 5, 10).await;
        let hook = env.state.services.get::<dyn WatchState>().unwrap();
        let got = hook
            .progress(
                &p,
                &[
                    ItemKey::Movie(movie),
                    ItemKey::Movie(show),
                    ItemKey::Movie(Uuid::new_v4()),
                ],
            )
            .await
            .unwrap();
        assert_eq!(got.len(), 2);
        assert!(got[&ItemKey::Movie(movie)].watched);
        assert_eq!(got[&ItemKey::Movie(show)].position_seconds, 5);
    }
}

#[tokio::test]
async fn continue_watching_one_card_per_show_next_episode() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let pb = env.playback();
        let (movie, _) = env.movie("Film", "movie").await;
        let (show_a, a) = env.show("A", "tv_show", &[(1, 1), (1, 2), (1, 3)]).await;
        let (show_b, b) = env.show("B", "tv_show", &[(1, 1), (1, 2)]).await;

        save(&pb, &p, ItemKey::Movie(movie), 300, 1000).await;
        env.clock.advance(TimeDelta::minutes(1));
        // Two finished episodes of A: one card, the third episode.
        save(&pb, &p, ItemKey::Episode(a[0]), 950, 1000).await;
        env.clock.advance(TimeDelta::minutes(1));
        save(&pb, &p, ItemKey::Episode(a[1]), 990, 1000).await;
        env.clock.advance(TimeDelta::minutes(1));
        // B's first episode in progress: a resume point.
        save(&pb, &p, ItemKey::Episode(b[0]), 200, 1000).await;
        // Under two minutes in, not finished: not engaged.
        let (show_c, c) = env.show("C", "tv_show", &[(1, 1)]).await;
        save(&pb, &p, ItemKey::Episode(c[0]), 60, 1000).await;

        let cards = env.playback().continue_watching(&p, 20).await.unwrap();
        let summary: Vec<_> = cards.iter().map(|e| (e.id(), e.state)).collect();
        assert_eq!(
            summary,
            [
                (b[0], OnDeckState::Continue),
                (a[2], OnDeckState::Next),
                (movie, OnDeckState::Continue),
            ]
        );
        match &cards[1].item {
            OnDeckItem::Episode { episode, show } => {
                assert_eq!(show.id.0, show_a);
                assert_eq!(episode.episode_number, 3);
            }
            OnDeckItem::Movie(_) => panic!("expected an episode"),
        }
        // A `next` card carries no progress of its own; it sorts by the
        // newest watch across the show.
        assert!(cards[1].progress.is_none());
        assert_eq!(
            cards[1].sort_at,
            DateTime::parse_from_rfc3339(TS).unwrap().to_utc() + TimeDelta::minutes(2)
        );
        assert_ne!(show_b, show_c);

        // The show's last episode finished: nothing left, no card.
        save(&pb, &p, ItemKey::Episode(a[2]), 1000, 1000).await;
        assert!(!rail(&env, &p).await.iter().any(|(id, _)| a.contains(id)));

        // The limit applies after ordering.
        let top: Vec<_> = env
            .playback()
            .continue_watching(&p, 1)
            .await
            .unwrap()
            .iter()
            .map(mydia_streaming::playback::OnDeckEntry::id)
            .collect();
        assert_eq!(top, [b[0]]);

        // Another viewer's rail is their own; a restricted one loses
        // what they may not see, before the limit.
        let kid = env
            .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
            .await;
        assert!(rail(&env, &kid).await.is_empty());
        save(&pb, &kid, ItemKey::Episode(b[0]), 300, 1000).await;
        save(&pb, &kid, ItemKey::Movie(movie), 300, 1000).await;
        assert_eq!(rail(&env, &kid).await, [(movie, OnDeckState::Continue)]);
    }
}

#[tokio::test]
async fn dismissal_hides_until_newer_progress() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let pb = env.playback();
        let (movie, _) = env.movie("Film", "movie").await;
        let (show, eps) = env.show("Show", "tv_show", &[(1, 1), (1, 2)]).await;
        save(&pb, &p, ItemKey::Movie(movie), 300, 1000).await;
        save(&pb, &p, ItemKey::Episode(eps[0]), 300, 1000).await;
        assert_eq!(rail(&env, &p).await.len(), 2);

        // Dismissed in the same second as the last watch: hidden.
        pb.dismiss(p.user_id, movie).await.unwrap();
        // A show is dismissed by its own id, hiding its episode card.
        pb.dismiss(p.user_id, show).await.unwrap();
        assert!(rail(&env, &p).await.is_empty());
        // Progress is left alone.
        assert!(
            pb.get(p.user_id, ItemKey::Movie(movie))
                .await
                .unwrap()
                .is_some()
        );

        // Playing again later brings the title back.
        env.clock.advance(TimeDelta::seconds(5));
        save(&pb, &p, ItemKey::Movie(movie), 310, 1000).await;
        assert_eq!(rail(&env, &p).await, [(movie, OnDeckState::Continue)]);
        // Re-dismissing re-stamps.
        pb.dismiss(p.user_id, movie).await.unwrap();
        assert!(rail(&env, &p).await.is_empty());
        // Any newer progress in the show brings it back.
        env.clock.advance(TimeDelta::seconds(5));
        save(&pb, &p, ItemKey::Episode(eps[1]), 400, 1000).await;
        let back = env.playback().continue_watching(&p, 20).await.unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].dismissal_key(), show);
        // Dismissal is per viewer.
        let other = env.user(Restrictions::default()).await;
        save(&pb, &other, ItemKey::Movie(movie), 300, 1000).await;
        assert_eq!(rail(&env, &other).await, [(movie, OnDeckState::Continue)]);
        // An id that names no item is not found.
        assert!(pb.dismiss(p.user_id, Uuid::new_v4()).await.is_err());
    }
}

#[tokio::test]
async fn mark_up_to_marks_same_season_only() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let pb = env.playback();
        let (_show, eps) = env
            .show("Show", "tv_show", &[(1, 1), (1, 2), (1, 3), (2, 1), (2, 2)])
            .await;
        // An episode already watched keeps its row untouched.
        save(&pb, &p, ItemKey::Episode(eps[0]), 950, 1000).await;
        let before = pb.get(p.user_id, ItemKey::Episode(eps[0])).await.unwrap();
        env.clock.advance(TimeDelta::minutes(1));

        pb.mark_up_to(&p, eps[3]).await.unwrap();
        let watched = |rows: &std::collections::HashMap<ItemKey, _>| -> Vec<Uuid> {
            eps.iter()
                .copied()
                .filter(|e| {
                    rows.get(&ItemKey::Episode(*e))
                        .is_some_and(|d: &mydia_library::hooks::ProgressData| d.watched)
                })
                .collect()
        };
        let keys: Vec<_> = eps.iter().map(|e| ItemKey::Episode(*e)).collect();
        // Season 2 episode 1: nothing of season 1 beyond what was watched.
        assert_eq!(
            watched(&pb.progress_for(p.user_id, &keys).await.unwrap()),
            [eps[0], eps[3]]
        );

        pb.mark_up_to(&p, eps[1]).await.unwrap();
        let rows = pb.progress_for(p.user_id, &keys).await.unwrap();
        assert_eq!(watched(&rows), [eps[0], eps[1], eps[3]]);
        // A synthetic watched row for an episode without progress.
        let row = pb
            .get(p.user_id, ItemKey::Episode(eps[1]))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.position_seconds, row.duration_seconds), (0, 1));
        assert_eq!(
            pb.get(p.user_id, ItemKey::Episode(eps[0])).await.unwrap(),
            before
        );
        // A missing episode is a no-op.
        pb.mark_up_to(&p, Uuid::new_v4()).await.unwrap();
    }
}

fn kinds(rx: &mut tokio::sync::broadcast::Receiver<ActivityRecord>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(r) = rx.try_recv() {
        out.push(r.kind);
    }
    out
}

#[tokio::test]
async fn progressed_activity_throttled_to_5_percent_buckets() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, _) = env.movie("Film", "movie").await;
        let pb = env.playback();
        let key = ItemKey::Movie(movie);
        let mut rx = env.events.subscribe::<ActivityRecord>();

        save(&pb, &p, key, 1, 100).await;
        let first = rx.try_recv().unwrap();
        assert_eq!(first.category, "playback");
        assert_eq!(first.kind, "playback.progressed");
        assert_eq!(first.actor_type.as_deref(), Some("user"));
        assert_eq!(first.actor_id, Some(p.user_id.to_string()));
        assert_eq!(first.resource_type.as_deref(), Some("media_item"));
        assert_eq!(first.resource_id, Some(movie));
        assert_eq!(
            first.metadata,
            json!({
                "media_item_id": movie.to_string(), "position_seconds": 1,
                "duration_seconds": 100, "completion_percentage": 1.0,
                "watched": false, "origin": "player",
            })
        );

        for pos in [3, 4, 5, 9, 10, 14, 50] {
            save(&pb, &p, key, pos, 100).await;
        }
        assert_eq!(kinds(&mut rx), ["playback.progressed"; 3]);
        // Crossing 90 % is `finished`, never both.
        save(&pb, &p, key, 92, 100).await;
        assert_eq!(kinds(&mut rx), ["playback.finished"]);
        save(&pb, &p, key, 94, 100).await;
        assert!(kinds(&mut rx).is_empty());
        save(&pb, &p, key, 96, 100).await;
        assert_eq!(kinds(&mut rx), ["playback.progressed"]);
        // Marking an already watched title publishes nothing.
        pb.mark_watched(p.user_id, key, "player").await.unwrap();
        assert!(kinds(&mut rx).is_empty());
        // Unwatching deletes the row and says so.
        pb.mark_unwatched(p.user_id, key, "player").await.unwrap();
        assert_eq!(kinds(&mut rx), ["playback.unwatched"]);
        pb.mark_watched(p.user_id, key, "player").await.unwrap();
        assert_eq!(kinds(&mut rx), ["playback.finished"]);
        // An episode's records name the episode.
        let (_, eps) = env.show("Show", "tv_show", &[(1, 1)]).await;
        save(&pb, &p, ItemKey::Episode(eps[0]), 10, 100).await;
        let r = rx.try_recv().unwrap();
        assert_eq!(r.resource_type.as_deref(), Some("episode"));
        assert_eq!(r.metadata["episode_id"], json!(eps[0].to_string()));
    }
}

#[tokio::test]
async fn elixir_written_row_with_null_watched_on_sqlite_reads_as_unwatched() {
    // Elixir's SQLite schema has no NOT NULL on `watched`; Postgres does.
    let env = Env::new(Backend::Sqlite).await;
    let p = env.user(Restrictions::default()).await;
    let (movie, _) = env.movie("Film", "movie").await;
    env.sql(&[format!(
        "INSERT INTO playback_progress (id, user_id, media_item_id, position_seconds, \
         duration_seconds, completion_percentage, watched, last_watched_at, inserted_at, \
         updated_at) VALUES ('{}', '{}', '{movie}', 500, 1000, 50.0, NULL, '{TS}', '{TS}', \
         '{TS}')",
        Uuid::new_v4(),
        p.user_id
    )])
    .await;
    let hook = env.state.services.get::<dyn WatchState>().unwrap();
    let got = hook.progress(&p, &[ItemKey::Movie(movie)]).await.unwrap();
    assert!(!got[&ItemKey::Movie(movie)].watched);
    assert_eq!(got[&ItemKey::Movie(movie)].position_seconds, 500);
    // Elixir's rail asks for `watched == false`, which NULL is not.
    assert!(rail(&env, &p).await.is_empty());
    // The next write stores false, and the title is a resume point.
    let pb = env.playback();
    let row = pb
        .update(
            p.user_id,
            ItemKey::Movie(movie),
            Attr::Int(510),
            Attr::Absent,
            "player",
        )
        .await
        .unwrap();
    assert_eq!(row.watched, Some(false));
    assert_eq!(row.duration_seconds, 1000);
    assert_eq!(rail(&env, &p).await, [(movie, OnDeckState::Continue)]);
}

#[tokio::test]
async fn rest_playback_shapes_match_elixir() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, _) = env.movie("Film", "movie").await;
        let (show, eps) = env.show("Show", "tv_show", &[(1, 1)]).await;
        let movie_uri = format!("/api/v1/playback/movie/{movie}");
        let episode_uri = format!("/api/v1/playback/episode/{}", eps[0]);

        // Nothing yet: zeros, no `last_watched_at`.
        for uri in [&movie_uri, &episode_uri] {
            let (status, body) = env.request(Method::GET, uri, Some(&p), None).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                body,
                json!({"position_seconds": 0, "duration_seconds": null,
                       "completion_percentage": 0, "watched": false})
            );
        }

        let (status, body) = env
            .request(
                Method::POST,
                &movie_uri,
                Some(&p),
                Some(r#"{"position_seconds": 30, "duration_seconds": 120}"#),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let saved = json!({"position_seconds": 30, "duration_seconds": 120,
            "completion_percentage": 25.0, "watched": false, "last_watched_at": TS});
        assert_eq!(body, saved);
        let (_, body) = env.request(Method::GET, &movie_uri, Some(&p), None).await;
        assert_eq!(body, saved);

        // Query-string params, cast from strings as Ecto does.
        let (status, body) = env
            .request(
                Method::POST,
                &format!("{episode_uri}?position_seconds=110&duration_seconds=120"),
                Some(&p),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["watched"], json!(true));
        assert_eq!(body["position_seconds"], json!(110));

        // Changeset errors.
        let invalid = |details: Value| json!({"error": "Invalid data", "details": details});
        for (uri, payload, details) in [
            (
                &movie_uri,
                r#"{"position_seconds": -1, "duration_seconds": 120}"#,
                json!({"position_seconds": ["must be greater than or equal to 0"]}),
            ),
            (
                &movie_uri,
                r#"{"position_seconds": 5, "duration_seconds": 0}"#,
                json!({"duration_seconds": ["must be greater than 0"]}),
            ),
            (
                &movie_uri,
                r#"{"position_seconds": "abc", "duration_seconds": 1.5}"#,
                json!({"position_seconds": ["is invalid"], "duration_seconds": ["is invalid"]}),
            ),
            // The controller always passes both keys, so a missing one is
            // a nil change.
            (
                &movie_uri,
                r#"{"position_seconds": 5}"#,
                json!({"duration_seconds": ["can't be blank"]}),
            ),
        ] {
            let (status, body) = env
                .request(Method::POST, uri, Some(&p), Some(payload))
                .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{payload}");
            assert_eq!(body, invalid(details), "{payload}");
        }
        // Nothing was written by the failures.
        let (_, body) = env.request(Method::GET, &movie_uri, Some(&p), None).await;
        assert_eq!(body, saved);

        // Not found.
        for (uri, error) in [
            (
                format!("/api/v1/playback/movie/{show}"),
                "Media item is not a movie",
            ),
            (
                format!("/api/v1/playback/movie/{}", Uuid::new_v4()),
                "Media item not found",
            ),
            (
                format!("/api/v1/playback/episode/{}", Uuid::new_v4()),
                "Episode not found",
            ),
            (
                "/api/v1/playback/movie/not-a-uuid".to_owned(),
                "Media item not found",
            ),
        ] {
            for method in [Method::GET, Method::POST] {
                let (status, body) = env
                    .request(method.clone(), &uri, Some(&p), Some("{}"))
                    .await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
                assert_eq!(body, json!({"error": error}), "{method} {uri}");
            }
        }
        // Anonymous.
        let (status, _) = env.request(Method::GET, &movie_uri, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

/// `GET /api/v1/playback/show/{id}/next`: the detail page's next episode in
/// one request (`get_next_episode/2`), however long the show.
#[tokio::test]
async fn rest_show_next_up_follows_progress() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let (show, eps) = env.show("Show", "tv_show", &[(1, 1), (1, 2), (1, 3)]).await;
        let uri = format!("/api/v1/playback/show/{show}/next");
        let next = |state: &str, id: Uuid| json!({"next_up": {"state": state, "episode_id": id.to_string()}});
        let get = || env.request(Method::GET, &uri, Some(&p), None);

        assert_eq!(get().await, (StatusCode::OK, next("start", eps[0])));
        let pb = env.playback();
        save(&pb, &p, ItemKey::Episode(eps[0]), 110, 120).await;
        assert_eq!(get().await, (StatusCode::OK, next("next", eps[1])));
        save(&pb, &p, ItemKey::Episode(eps[1]), 30, 120).await;
        assert_eq!(get().await, (StatusCode::OK, next("continue", eps[1])));
        for ep in &eps[1..] {
            save(&pb, &p, ItemKey::Episode(*ep), 120, 120).await;
        }
        assert_eq!(get().await, (StatusCode::OK, json!({"next_up": null})));

        // Past the 200 episodes the page used to read one by one.
        let numbers: Vec<(i32, i32)> = (1..=205).map(|n| (1, n)).collect();
        let (long, long_eps) = env.show("Long", "tv_show", &numbers).await;
        pb.mark_up_to(&p, long_eps[200]).await.unwrap();
        let (status, body) = env
            .request(
                Method::GET,
                &format!("/api/v1/playback/show/{long}/next"),
                Some(&p),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, next("next", long_eps[201]));

        // Hidden, not a show, malformed: the same 404; anonymous: 401.
        let (movie, _) = env.movie("Film", "movie").await;
        let restricted = env
            .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
            .await;
        let not_found = json!({"error": "Media item not found"});
        for (who, id) in [
            (&restricted, show.to_string()),
            (&p, movie.to_string()),
            (&p, "nope".to_owned()),
            (&p, Uuid::new_v4().to_string()),
        ] {
            let res = env
                .request(
                    Method::GET,
                    &format!("/api/v1/playback/show/{id}/next"),
                    Some(who),
                    None,
                )
                .await;
            assert_eq!(res, (StatusCode::NOT_FOUND, not_found.clone()), "{id}");
        }
        let (status, _) = env.request(Method::GET, &uri, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

/// `GET /api/v1/playback/episode/{id}/context`: the episode's show and its
/// skip marks from the episode's metadata.
#[tokio::test]
async fn rest_episode_context_names_the_show_and_skip_marks() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let (show, eps) = env.show("Show", "tv_show", &[(1, 1), (1, 2)]).await;
        env.sql(&[format!(
            "UPDATE episodes SET metadata = '{{\"intro_start\": 5, \"intro_end\": 65.5, \"credits_start\": 1300}}' \
             WHERE id = '{}'",
            eps[0]
        )])
        .await;
        let uri = |id: &str| format!("/api/v1/playback/episode/{id}/context");

        let (status, body) = env
            .request(Method::GET, &uri(&eps[0].to_string()), Some(&p), None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({
                "media_item_id": show.to_string(),
                "intro_start": 5.0,
                "intro_end": 65.5,
                "credits_start": 1300.0,
            })
        );
        // No marks: the fields are null.
        let (status, body) = env
            .request(Method::GET, &uri(&eps[1].to_string()), Some(&p), None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"media_item_id": show.to_string(), "intro_start": null, "intro_end": null, "credits_start": null})
        );

        // Hidden, malformed and unknown ids are the same 404; anonymous is 401.
        let restricted = env
            .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
            .await;
        for (who, id) in [
            (&restricted, eps[0].to_string()),
            (&p, "nope".to_owned()),
            (&p, Uuid::new_v4().to_string()),
        ] {
            let res = env.request(Method::GET, &uri(&id), Some(who), None).await;
            assert_eq!(
                res,
                (StatusCode::NOT_FOUND, json!({"error": "Episode not found"})),
                "{id}"
            );
        }
        let (status, _) = env
            .request(Method::GET, &uri(&eps[0].to_string()), None, None)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

/// `Playback.list_user_progress_page/2`: `(updated_at, id)` keyset pages
/// over the given users' rows, with the movie's or the episode's show's
/// external ids and the episode's coordinates.
#[tokio::test]
async fn progress_page_orders_filters_and_paginates_with_enriched_rows() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let q = env.user(Restrictions::default()).await;
        let (movie_a, _) = env.movie("A", "movie").await;
        let (movie_b, _) = env.movie("B", "movie").await;
        let (movie_c, _) = env.movie("C", "movie").await;
        let (show, eps) = env.show("Show", "tv_show", &[(2, 4)]).await;
        env.sql(&[
            format!(
                "UPDATE media_items SET tmdb_id = 10, tvdb_id = 20, imdb_id = 'tt10' \
                 WHERE id = '{movie_a}'"
            ),
            format!(
                "UPDATE media_items SET tmdb_id = 30, tvdb_id = 40, imdb_id = 'tt30' \
                 WHERE id = '{show}'"
            ),
        ])
        .await;

        let pb = env.playback();
        let t0 = ts();
        let row_a = pb
            .update(
                p.user_id,
                ItemKey::Movie(movie_a),
                Attr::Int(60),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();
        env.clock.advance(TimeDelta::seconds(1));
        let row_e = pb
            .update(
                p.user_id,
                ItemKey::Episode(eps[0]),
                Attr::Int(120),
                Attr::Int(600),
                "plugin:sync",
            )
            .await
            .unwrap();
        env.clock.advance(TimeDelta::seconds(1));
        let row_b = pb
            .update(
                p.user_id,
                ItemKey::Movie(movie_b),
                Attr::Int(180),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();
        // Same second as B: the row id breaks the tie.
        let row_c = pb
            .update(
                p.user_id,
                ItemKey::Movie(movie_c),
                Attr::Int(240),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();
        env.clock.advance(TimeDelta::seconds(1));
        let q_row = pb
            .update(
                q.user_id,
                ItemKey::Movie(movie_a),
                Attr::Int(30),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();

        let rows = pb
            .list_user_progress_page(&[p.user_id], None, None, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 4);
        let a = &rows[0];
        assert_eq!(a.id, row_a.id.0);
        assert_eq!(a.user_id, p.user_id);
        assert_eq!(a.item_type, "movie");
        assert_eq!(a.media_item_id, Some(movie_a));
        assert_eq!(a.episode_id, None);
        assert_eq!(a.tmdb_id, Some(10));
        assert_eq!(a.tvdb_id, Some(20));
        assert_eq!(a.imdb_id.as_deref(), Some("tt10"));
        assert_eq!(a.season_number, None);
        assert_eq!(a.episode_number, None);
        assert!(!a.watched);
        assert_eq!(a.position_seconds, Some(60));
        assert_eq!(a.duration_seconds, Some(600));
        assert_eq!(a.last_watched_at, Some(t0));
        assert_eq!(a.updated_at, t0);
        assert_eq!(a.last_write_origin.as_deref(), Some("player"));

        let e = &rows[1];
        assert_eq!(e.id, row_e.id.0);
        assert_eq!(e.item_type, "episode");
        assert_eq!(e.media_item_id, None);
        assert_eq!(e.episode_id, Some(eps[0]));
        assert_eq!(e.tmdb_id, Some(30));
        assert_eq!(e.tvdb_id, Some(40));
        assert_eq!(e.imdb_id.as_deref(), Some("tt30"));
        assert_eq!(e.season_number, Some(2));
        assert_eq!(e.episode_number, Some(4));
        assert_eq!(e.position_seconds, Some(120));
        assert_eq!(e.duration_seconds, Some(600));
        assert_eq!(e.last_watched_at, Some(t0 + TimeDelta::seconds(1)));
        assert_eq!(e.updated_at, t0 + TimeDelta::seconds(1));
        assert_eq!(e.last_write_origin.as_deref(), Some("plugin:sync"));

        assert_eq!(rows[2].updated_at, t0 + TimeDelta::seconds(2));
        assert_eq!(rows[3].updated_at, t0 + TimeDelta::seconds(2));
        assert!(rows[2].id < rows[3].id, "tie breaks on ascending id");
        let tail: Vec<Uuid> = rows[2..].iter().map(|row| row.id).collect();
        assert!(tail.contains(&row_b.id.0));
        assert!(tail.contains(&row_c.id.0));

        // Limit and updated-since (inclusive).
        let limited = pb
            .list_user_progress_page(&[p.user_id], None, None, 2)
            .await
            .unwrap();
        assert_eq!(
            limited.iter().map(|row| row.id).collect::<Vec<_>>(),
            [row_a.id.0, row_e.id.0]
        );
        let since = pb
            .list_user_progress_page(&[p.user_id], None, Some(t0 + TimeDelta::seconds(1)), 10)
            .await
            .unwrap();
        assert_eq!(since.len(), 3);
        assert_eq!(since[0].id, row_e.id.0);
        assert!(
            pb.list_user_progress_page(&[p.user_id], None, Some(t0 + TimeDelta::seconds(3)), 10)
                .await
                .unwrap()
                .is_empty()
        );

        // Cursor pagination, including across the same-timestamp pair.
        let expected: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let first_page = pb
            .list_user_progress_page(&[p.user_id], None, None, 2)
            .await
            .unwrap();
        let after = first_page[1].id;
        let rest = pb
            .list_user_progress_page(
                &[p.user_id],
                Some((first_page[1].updated_at, after)),
                None,
                2,
            )
            .await
            .unwrap();
        assert_eq!(
            rest.iter().map(|row| row.id).collect::<Vec<_>>(),
            expected[2..]
        );
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let page = pb
                .list_user_progress_page(&[p.user_id], cursor, None, 1)
                .await
                .unwrap();
            let Some(row) = page.into_iter().next() else {
                break;
            };
            seen.push(row.id);
            cursor = Some((row.updated_at, row.id));
        }
        assert_eq!(seen, expected);

        // Only the requested users' rows; an empty user list is empty.
        let q_rows = pb
            .list_user_progress_page(&[q.user_id], None, None, 10)
            .await
            .unwrap();
        assert_eq!(q_rows.len(), 1);
        assert_eq!(q_rows[0].id, q_row.id.0);
        assert_eq!(q_rows[0].user_id, q.user_id);
        let both = pb
            .list_user_progress_page(&[p.user_id, q.user_id], None, None, 10)
            .await
            .unwrap();
        assert_eq!(both.len(), 5);
        assert_eq!(both.last().unwrap().id, q_row.id.0);
        assert!(
            pb.list_user_progress_page(&[], None, None, 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

/// `Playback.list_user_history/2`: newest first by `last_watched_at`
/// (never-watched rows excluded), bounded by `last_watched_at >= since`, and
/// an episode row's `media_item_id` is its show's id.
#[tokio::test]
async fn watch_history_newest_by_last_watched_at_carries_show_id() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let q = env.user(Restrictions::default()).await;
        let (movie_a, _) = env.movie("A", "movie").await;
        let (movie_b, _) = env.movie("B", "movie").await;
        let (show, eps) = env.show("Show", "tv_show", &[(2, 4)]).await;
        env.sql(&[
            format!(
                "UPDATE media_items SET tmdb_id = 10, tvdb_id = 20, imdb_id = 'tt10' \
                 WHERE id = '{movie_a}'"
            ),
            format!(
                "UPDATE media_items SET tmdb_id = 11, tvdb_id = 21, imdb_id = 'tt11' \
                 WHERE id = '{movie_b}'"
            ),
            format!(
                "UPDATE media_items SET tmdb_id = 30, tvdb_id = 40, imdb_id = 'tt30' \
                 WHERE id = '{show}'"
            ),
        ])
        .await;

        let pb = env.playback();
        let t0 = ts();
        let row_a = pb
            .update(
                p.user_id,
                ItemKey::Movie(movie_a),
                Attr::Int(60),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();
        env.clock.advance(TimeDelta::seconds(1));
        let row_e = pb
            .update(
                p.user_id,
                ItemKey::Episode(eps[0]),
                Attr::Int(120),
                Attr::Int(600),
                "plugin:plex",
            )
            .await
            .unwrap();
        env.clock.advance(TimeDelta::seconds(1));
        let row_b = pb
            .update(
                p.user_id,
                ItemKey::Movie(movie_b),
                Attr::Int(180),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();
        let q_row = pb
            .update(
                q.user_id,
                ItemKey::Movie(movie_a),
                Attr::Int(30),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();

        // Separate last_watched_at from updated_at: history orders and
        // filters on the watch time, not the write time.
        env.sql(&[
            format!(
                "UPDATE playback_progress SET last_watched_at = '{}' WHERE id = '{}'",
                iso(t0 + TimeDelta::seconds(1)),
                row_a.id.0
            ),
            format!(
                "UPDATE playback_progress SET last_watched_at = '{}' WHERE id = '{}'",
                iso(t0 + TimeDelta::seconds(3)),
                row_e.id.0
            ),
            format!(
                "UPDATE playback_progress SET last_watched_at = '{}' WHERE id = '{}'",
                iso(t0 + TimeDelta::seconds(2)),
                row_b.id.0
            ),
        ])
        .await;

        let rows = pb.list_user_history(p.user_id, None, 10).await.unwrap();
        assert_eq!(rows.len(), 3);
        let e = &rows[0];
        assert_eq!(e.id, row_e.id.0);
        assert_eq!(e.user_id, p.user_id);
        assert_eq!(e.item_type, "episode");
        assert_eq!(e.media_item_id, Some(show), "episode row names its show");
        assert_eq!(e.episode_id, Some(eps[0]));
        assert_eq!(e.tmdb_id, Some(30));
        assert_eq!(e.tvdb_id, Some(40));
        assert_eq!(e.imdb_id.as_deref(), Some("tt30"));
        assert_eq!(e.season_number, Some(2));
        assert_eq!(e.episode_number, Some(4));
        assert!(!e.watched);
        assert_eq!(e.position_seconds, Some(120));
        assert_eq!(e.duration_seconds, Some(600));
        assert_eq!(e.last_watched_at, Some(t0 + TimeDelta::seconds(3)));
        assert_eq!(e.updated_at, t0 + TimeDelta::seconds(1));
        assert_eq!(e.last_write_origin.as_deref(), Some("plugin:plex"));

        assert_eq!(rows[1].id, row_b.id.0);
        assert_eq!(rows[1].media_item_id, Some(movie_b));
        assert_eq!(rows[1].episode_id, None);
        assert_eq!(rows[1].item_type, "movie");
        assert_eq!(rows[1].tmdb_id, Some(11));
        assert_eq!(rows[1].tvdb_id, Some(21));
        assert_eq!(rows[1].imdb_id.as_deref(), Some("tt11"));
        assert_eq!(rows[1].last_watched_at, Some(t0 + TimeDelta::seconds(2)));
        assert_eq!(rows[2].id, row_a.id.0);
        assert_eq!(rows[2].media_item_id, Some(movie_a));
        assert_eq!(rows[2].last_watched_at, Some(t0 + TimeDelta::seconds(1)));

        // `since` bounds `last_watched_at`, inclusive.
        let since = pb
            .list_user_history(p.user_id, Some(t0 + TimeDelta::seconds(2)), 10)
            .await
            .unwrap();
        assert_eq!(
            since.iter().map(|row| row.id).collect::<Vec<_>>(),
            [row_e.id.0, row_b.id.0]
        );
        let recent = pb
            .list_user_history(p.user_id, Some(t0 + TimeDelta::seconds(3)), 10)
            .await
            .unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].id, row_e.id.0);

        // Limit applies after ordering; only the given user's rows.
        let limited = pb.list_user_history(p.user_id, None, 2).await.unwrap();
        assert_eq!(
            limited.iter().map(|row| row.id).collect::<Vec<_>>(),
            [row_e.id.0, row_b.id.0]
        );
        let q_rows = pb.list_user_history(q.user_id, None, 10).await.unwrap();
        assert_eq!(q_rows.len(), 1);
        assert_eq!(q_rows[0].id, q_row.id.0);
        assert_eq!(q_rows[0].user_id, q.user_id);
        assert!(
            pb.list_user_history(p.user_id, None, 0)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
