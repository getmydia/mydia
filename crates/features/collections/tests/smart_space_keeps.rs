//! `SmartSpace.Rules.carry_episode_keeps_to_seasons/1`: episode keeps of a
//! show become season keeps before a provider switch deletes its episodes.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::{Env, show};
use mydia_collections::smart_space::{SmartSpace, Target};
use mydia_db::{Backend, harness::backends};
use sea_orm::{ConnectionTrait as _, Statement};
use uuid::Uuid;

const TS: &str = "2026-11-01T12:00:00Z";

async fn add_episode(env: &Env, show: Uuid, season: i32, number: i32) -> Uuid {
    let id = Uuid::new_v4();
    env.sql(&[format!(
        "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, \
         inserted_at, updated_at) \
         VALUES ('{id}', '{show}', {season}, {number}, TRUE, '{TS}', '{TS}')"
    )])
    .await;
    id
}

/// `(id, season_number, episode_id)` of a show's keeps.
async fn keeps(env: &Env, show: Uuid) -> Vec<(Uuid, Option<i32>, Option<Uuid>)> {
    let conn = env.db.db().conn();
    let rows = conn
        .query_all_raw(Statement::from_string(
            conn.get_database_backend(),
            format!(
                "SELECT CAST(id AS TEXT) AS id, season_number, CAST(episode_id AS TEXT) AS episode_id \
                 FROM smart_space_keeps WHERE media_item_id = '{show}'"
            ),
        ))
        .await
        .unwrap();
    rows.into_iter()
        .map(|row| {
            let id = Uuid::parse_str(&row.try_get::<String>("", "id").unwrap()).unwrap();
            let season: Option<i32> = row.try_get("", "season_number").unwrap();
            let episode: Option<String> = row.try_get("", "episode_id").unwrap();
            (id, season, episode.map(|e| Uuid::parse_str(&e).unwrap()))
        })
        .collect()
}

async fn season_keeps(env: &Env, show: Uuid) -> Vec<(i32, Option<Uuid>)> {
    let conn = env.db.db().conn();
    let rows = conn
        .query_all_raw(Statement::from_string(
            conn.get_database_backend(),
            format!(
                "SELECT season_number, CAST(created_by_id AS TEXT) AS created_by_id \
                 FROM smart_space_keeps WHERE media_item_id = '{show}' \
                 AND episode_id IS NULL ORDER BY season_number"
            ),
        ))
        .await
        .unwrap();
    rows.into_iter()
        .map(|r| {
            let creator = r
                .try_get::<Option<String>>("", "created_by_id")
                .unwrap()
                .map(|id| Uuid::parse_str(&id).unwrap());
            (r.try_get("", "season_number").unwrap(), creator)
        })
        .collect()
}

async fn run(backend: Backend) {
    let env = Env::new(backend).await;
    let admin = env.admin().await;
    let viewer = env.user().await;
    let dark = env.item(show("Dark")).await;
    let s2e1 = add_episode(&env, dark, 2, 1).await;
    let s2e2 = add_episode(&env, dark, 2, 2).await;
    let _s3e1 = add_episode(&env, dark, 3, 1).await;
    let s1e1 = add_episode(&env, dark, 1, 1).await;

    // Another show's episode keep must not be carried into this show.
    let other_show = env.item(show("Other")).await;
    let other_ep = add_episode(&env, other_show, 7, 1).await;
    env.sql(&[format!(
        "INSERT INTO smart_space_keeps (id, media_item_id, episode_id, created_by_id, inserted_at) \
         VALUES ('{}', '{other_show}', '{other_ep}', '{}', '{TS}')",
        Uuid::new_v4(),
        viewer.user_id
    )])
    .await;

    // Two episode keeps of season 2, the earliest created by the viewer.
    env.sql(&[
        format!(
            "INSERT INTO smart_space_keeps (id, media_item_id, episode_id, created_by_id, inserted_at) \
             VALUES ('{}', '{dark}', '{s2e1}', '{}', '{TS}')",
            Uuid::new_v4(),
            viewer.user_id
        ),
        format!(
            "INSERT INTO smart_space_keeps (id, media_item_id, episode_id, created_by_id, inserted_at) \
             VALUES ('{}', '{dark}', '{s2e2}', '{}', '2026-11-02T12:00:00Z')",
            Uuid::new_v4(),
            admin.user_id
        ),
    ])
    .await;
    // Season 3 is already kept; season 1 has only an episode keep.
    let svc = SmartSpace::from_state(&env.state);
    svc.keep(Target::Season(dark, 3), Some(admin.user_id))
        .await
        .unwrap();
    svc.keep(Target::Episode(dark, s1e1), Some(admin.user_id))
        .await
        .unwrap();

    let added = svc.carry_episode_keeps_to_seasons(dark).await.unwrap();
    assert_eq!(added, 2, "{backend:?}");
    assert_eq!(
        season_keeps(&env, dark).await,
        vec![
            (1, Some(admin.user_id)),
            (2, Some(viewer.user_id)),
            (3, Some(admin.user_id)),
        ],
        "{backend:?}"
    );
    // Episode keeps stay; the switch's episode delete cascades them away.
    assert_eq!(
        keeps(&env, dark)
            .await
            .into_iter()
            .filter(|(_, _, episode)| episode.is_some())
            .count(),
        3
    );

    // Idempotent once every episode season has a season keep.
    assert_eq!(svc.carry_episode_keeps_to_seasons(dark).await.unwrap(), 0);
    assert_eq!(season_keeps(&env, dark).await.len(), 3);
    // The other show is untouched.
    assert_eq!(keeps(&env, other_show).await.len(), 1);
}

#[tokio::test]
async fn carry_episode_keeps_to_seasons_adds_one_per_unkept_season() {
    for backend in backends() {
        run(backend).await;
    }
}
