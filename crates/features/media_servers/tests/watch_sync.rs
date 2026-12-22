//! Reconciler rules and the watch-sync engine against a stub provider on
//! every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: setup failures must fail the test"
)]

use crate::common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use common::{Env, test_config};
use mydia_db::harness::backends;
use mydia_db::types::UtcSeconds;
use mydia_library::hooks::ItemKey;
use mydia_media_servers::watch_sync::reconciler::{Change, Decision, Side, merge_remotes, resolve};
use mydia_media_servers::{
    EngineOptions, ExternalIds, MappingKind, Provider, RefreshMode, RemoteMapping, RemoteState,
    SyncDirection, UserScope, WatchSyncEngine, WatchSyncError,
};
use mydia_streaming::playback::Attr;
use sea_orm::{ConnectionTrait, Statement};
use serde_json::json;
use uuid::Uuid;

fn at(micros: i64) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
        + chrono::Duration::microseconds(micros)
}

fn side(watched: bool, position: Option<i32>, time: Option<DateTime<Utc>>) -> Side {
    Side {
        watched,
        position_seconds: position,
        at: time,
    }
}

#[test]
fn reconciler_watched_flag_rules_match_elixir() {
    // No snapshot unions both sides.
    assert_eq!(
        resolve(&side(false, None, None), &side(true, None, None), None),
        Decision::Pull(Change {
            watched: true,
            position_seconds: None,
        })
    );
    assert_eq!(
        resolve(&side(true, None, None), &side(false, None, None), None),
        Decision::Push(Change {
            watched: true,
            position_seconds: None,
        })
    );
    // Remote changed alone pulls, local changed alone pushes.
    let snapshot = side(false, None, None);
    assert_eq!(
        resolve(
            &side(false, None, None),
            &side(true, None, None),
            Some(&snapshot)
        ),
        Decision::Pull(Change {
            watched: true,
            position_seconds: None,
        })
    );
    assert_eq!(
        resolve(
            &side(true, None, None),
            &side(false, None, None),
            Some(&snapshot)
        ),
        Decision::Push(Change {
            watched: true,
            position_seconds: None,
        })
    );
    // Local unwatch propagates only because the snapshot remembered a watch.
    let watched = side(true, None, None);
    assert_eq!(
        resolve(
            &side(false, None, None),
            &side(true, None, None),
            Some(&watched)
        ),
        Decision::Push(Change {
            watched: false,
            position_seconds: None,
        })
    );
    // Remote unwatch propagates.
    assert_eq!(
        resolve(
            &side(true, None, None),
            &side(false, None, None),
            Some(&watched)
        ),
        Decision::Pull(Change {
            watched: false,
            position_seconds: None,
        })
    );
    // Both sides converged independently record only; nothing changed is noop.
    match resolve(
        &side(true, None, None),
        &side(true, None, None),
        Some(&snapshot),
    ) {
        Decision::RecordOnly(_) => {}
        other => panic!("expected record_only, got {other:?}"),
    }
    assert_eq!(
        resolve(
            &side(true, None, None),
            &side(true, None, None),
            Some(&watched)
        ),
        Decision::Noop
    );
}

#[test]
fn reconciler_position_threshold_and_merge_remotes() {
    let snapshot = side(false, Some(100), Some(at(0)));
    assert_eq!(
        resolve(
            &side(false, Some(105), Some(at(10))),
            &side(false, Some(100), Some(at(0))),
            Some(&snapshot)
        ),
        Decision::Noop
    );
    assert_eq!(
        resolve(
            &side(false, Some(400), Some(at(10))),
            &side(false, Some(100), Some(at(0))),
            Some(&snapshot)
        ),
        Decision::Push(Change {
            watched: false,
            position_seconds: Some(400),
        })
    );
    let watched_snapshot = side(true, Some(100), Some(at(0)));
    match resolve(
        &side(true, Some(400), Some(at(10))),
        &side(true, Some(100), Some(at(0))),
        Some(&watched_snapshot),
    ) {
        Decision::Push(change) => assert!(change.watched),
        other => panic!("expected push, got {other:?}"),
    }

    assert_eq!(
        merge_remotes(&[side(true, Some(30), Some(at(5)))]),
        side(true, Some(30), Some(at(5)))
    );
    let merged = merge_remotes(&[
        side(false, None, Some(at(10))),
        side(true, None, Some(at(1))),
    ]);
    assert!(merged.watched);
    assert_eq!(
        merge_remotes(&[
            side(false, Some(900), Some(at(1))),
            side(false, Some(120), Some(at(10))),
        ]),
        side(false, Some(120), Some(at(10)))
    );
    assert_eq!(
        merge_remotes(&[
            side(false, Some(900), None),
            side(false, Some(120), Some(at(10))),
        ]),
        side(false, Some(120), Some(at(10)))
    );
    assert_eq!(
        merge_remotes(&[
            side(false, Some(120), None),
            side(true, Some(900), None),
            side(false, None, None),
        ]),
        side(true, Some(900), None)
    );
}

#[derive(Clone)]
struct StubProvider {
    mappings: Vec<RemoteMapping>,
    changes: Vec<RemoteState>,
    applied: Arc<Mutex<Vec<(String, Change)>>>,
    refreshes: Arc<AtomicUsize>,
    since: Arc<Mutex<Vec<Option<DateTime<Utc>>>>>,
    fail_ids: Vec<String>,
}

impl StubProvider {
    fn new(mappings: Vec<RemoteMapping>, changes: Vec<RemoteState>) -> Self {
        Self {
            mappings,
            changes,
            applied: Arc::default(),
            refreshes: Arc::default(),
            since: Arc::default(),
            fail_ids: Vec::new(),
        }
    }
}

#[mydia_jobs::async_trait]
impl Provider for StubProvider {
    async fn refresh_mappings(
        &self,
        _instance: &mydia_media_servers::ServerConfig,
    ) -> Result<Vec<RemoteMapping>, WatchSyncError> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        Ok(self.mappings.clone())
    }

    async fn list_changes(
        &self,
        _instance: &mydia_media_servers::ServerConfig,
        _scope: &UserScope,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<RemoteState>, WatchSyncError> {
        self.since.lock().unwrap().push(since);
        Ok(self.changes.clone())
    }

    async fn apply_change(
        &self,
        _instance: &mydia_media_servers::ServerConfig,
        _scope: &UserScope,
        remote_id: &str,
        change: &Change,
    ) -> Result<(), WatchSyncError> {
        self.applied
            .lock()
            .unwrap()
            .push((remote_id.to_owned(), *change));
        if self.fail_ids.iter().any(|id| id == remote_id) {
            return Err(WatchSyncError::Client(
                mydia_media_servers::ClientError::Unreachable("boom".into()),
            ));
        }
        Ok(())
    }
}

fn movie_mapping(remote_id: &str, tmdb: &str) -> RemoteMapping {
    RemoteMapping {
        remote_id: remote_id.to_owned(),
        external_ids: ExternalIds {
            tmdb: Some(tmdb.to_owned()),
            ..ExternalIds::default()
        },
        season_number: None,
        episode_number: None,
        kind: MappingKind::Movie,
    }
}

fn remote_state(
    remote_id: &str,
    watched: bool,
    position: Option<i32>,
    when: Option<DateTime<Utc>>,
) -> RemoteState {
    RemoteState {
        remote_id: remote_id.to_owned(),
        watched,
        position_seconds: position,
        at: when,
    }
}

fn scope(user: Uuid) -> UserScope {
    UserScope {
        user_id: user,
        remote_user_id: None,
        access_token: None,
    }
}

fn engine(env: &Env) -> WatchSyncEngine {
    WatchSyncEngine::new(env.servers.clone(), env.library(), env.playback())
}

async fn state_rows(env: &Env) -> i64 {
    let conn = env.db.conn();
    let row = conn
        .query_one_raw(Statement::from_string(
            conn.get_database_backend(),
            "SELECT count(*) FROM watch_sync_states",
        ))
        .await
        .unwrap()
        .unwrap();
    row.try_get_by_index::<i64>(0).unwrap()
}

async fn mapping_remote_ids(env: &Env, instance_id: &str) -> Vec<String> {
    let conn = env.db.conn();
    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            conn.get_database_backend(),
            "SELECT remote_id FROM remote_item_mappings WHERE provider_instance_id = $1 \
             ORDER BY remote_id",
            [instance_id.into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|r| r.try_get_by_index::<String>(0).unwrap())
        .collect()
}

#[tokio::test]
async fn remote_watch_imports_local_unwatch_exports_and_unmatched_counts() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let movie = env
            .insert_media_item("movie", Some(12345), None, None)
            .await;
        let instance = test_config("inst-1", "http://unused");
        let provider = StubProvider::new(
            vec![
                movie_mapping("rk1", "12345"),
                movie_mapping("rk9", "999999"),
            ],
            vec![
                remote_state("rk1", true, Some(0), Some(env.now())),
                remote_state("rk9", true, Some(0), Some(env.now())),
            ],
        );

        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.imported, 1, "{backend:?}");
        assert_eq!(counts.not_found, 1, "{backend:?}");
        let row = env
            .playback()
            .get(user, ItemKey::Movie(movie))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.watched, Some(true));

        // Unwatch locally: the snapshot proves it was watched, so it exports.
        env.playback()
            .mark_unwatched(user, ItemKey::Movie(movie), "test")
            .await
            .unwrap();
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.exported, 1, "{backend:?}");
        let applied = provider.applied.lock().unwrap().clone();
        assert!(
            applied
                .iter()
                .any(|(id, change)| id == "rk1" && !change.watched),
            "{applied:?}"
        );
    }
}

#[tokio::test]
async fn imported_progress_is_authoritative_with_remote_timestamp_and_duration() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let alice = env.insert_user("alice").await;
        let bob = env.insert_user("bob").await;
        let movie = env
            .insert_media_item("movie", Some(12345), None, None)
            .await;
        let instance = test_config("inst-1", "http://unused");
        let remote_at = at(0);
        // Another user's progress row supplies the duration Elixir reads with
        // `Playback.get_progress_duration/1` (there is no media file row).
        env.playback()
            .update(
                bob,
                ItemKey::Movie(movie),
                Attr::Int(100),
                Attr::Int(1000),
                "test",
            )
            .await
            .unwrap();

        // The first sync records a baseline snapshot without writing locally.
        let provider = StubProvider::new(
            vec![movie_mapping("rk1", "12345")],
            vec![remote_state("rk1", false, Some(100), Some(remote_at))],
        );
        let _ = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(alice),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            env.playback()
                .get(alice, ItemKey::Movie(movie))
                .await
                .unwrap(),
            None
        );

        // 900 of 1000 seconds would auto-mark watched at 90%; the remote's
        // explicit false wins, and the remote watch time is kept.
        let later = at(5_000_000);
        let provider = StubProvider::new(
            vec![movie_mapping("rk1", "12345")],
            vec![remote_state("rk1", false, Some(900), Some(later))],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(alice),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.imported, 1, "{backend:?}");
        let row = env
            .playback()
            .get(alice, ItemKey::Movie(movie))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.position_seconds, 900);
        assert_eq!(row.duration_seconds, 1000);
        assert_eq!(row.watched, Some(false), "{backend:?}");
        assert_eq!(
            row.last_watched_at.map(UtcSeconds::get),
            Some(later),
            "{backend:?}"
        );
        assert_eq!(row.last_write_origin.as_deref(), Some("sync:stub"));

        // A watched remote state with no position: ensure_watched keeps the
        // remote watch time on the synthetic 0/1 row.
        let other = env
            .insert_media_item("movie", Some(54321), None, None)
            .await;
        let watched_at = at(10_000_000);
        let provider = StubProvider::new(
            vec![movie_mapping("rk2", "54321")],
            vec![remote_state("rk2", true, None, Some(watched_at))],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(alice),
                &EngineOptions {
                    direction: SyncDirection::Bidirectional,
                    refresh_mappings: RefreshMode::Force,
                },
            )
            .await
            .unwrap();
        assert_eq!(counts.imported, 1, "{backend:?}");
        let row = env
            .playback()
            .get(alice, ItemKey::Movie(other))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.position_seconds, 0);
        assert_eq!(row.duration_seconds, 1);
        assert_eq!(row.watched, Some(true));
        assert_eq!(
            row.last_watched_at.map(UtcSeconds::get),
            Some(watched_at),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn direction_is_honoured_while_state_is_still_recorded() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let movie = env
            .insert_media_item("movie", Some(12345), None, None)
            .await;
        let instance = test_config("inst-1", "http://unused");
        let provider = StubProvider::new(
            vec![movie_mapping("rk1", "12345")],
            vec![remote_state("rk1", true, Some(0), Some(env.now()))],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions {
                    direction: SyncDirection::Export,
                    refresh_mappings: RefreshMode::Auto,
                },
            )
            .await
            .unwrap();
        assert_eq!(counts.imported, 0, "{backend:?}");
        assert_eq!(counts.skipped_by_direction, 1, "{backend:?}");
        assert_eq!(
            env.playback()
                .get(user, ItemKey::Movie(movie))
                .await
                .unwrap(),
            None
        );
        assert_eq!(state_rows(&env).await, 1);

        // Import-only skips a local push and records nothing remotely.
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let movie = env
            .insert_media_item("movie", Some(12345), None, None)
            .await;
        env.playback()
            .mark_watched(user, ItemKey::Movie(movie), "test")
            .await
            .unwrap();
        let provider = StubProvider::new(
            vec![movie_mapping("rk1", "12345")],
            vec![remote_state("rk1", false, None, Some(env.now()))],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions {
                    direction: SyncDirection::Import,
                    refresh_mappings: RefreshMode::Auto,
                },
            )
            .await
            .unwrap();
        assert_eq!(counts.exported, 0, "{backend:?}");
        assert_eq!(counts.skipped_by_direction, 1, "{backend:?}");
        assert!(provider.applied.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn multi_copy_items_fold_copies_and_push_to_every_copy() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let movie = env
            .insert_media_item("movie", Some(12345), None, None)
            .await;
        let instance = test_config("inst-1", "http://unused");
        let two = vec![
            movie_mapping("rk-4k", "12345"),
            movie_mapping("rk-1080", "12345"),
        ];

        // First sync with one watched and one blank copy imports the watch.
        let provider = StubProvider::new(
            two.clone(),
            vec![
                remote_state("rk-4k", true, Some(0), Some(env.now())),
                remote_state("rk-1080", false, None, None),
            ],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.imported, 1, "{backend:?}");
        assert_eq!(
            mapping_remote_ids(&env, "inst-1").await,
            vec!["rk-1080".to_owned(), "rk-4k".to_owned()]
        );

        // A full listing that reports the blank copy first does not unwatch it.
        let provider = StubProvider::new(
            two.clone(),
            vec![
                remote_state("rk-1080", false, None, None),
                remote_state("rk-4k", true, Some(0), Some(env.now())),
            ],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.imported, 0, "{backend:?}");
        assert_eq!(counts.unchanged, 1, "{backend:?}");
        assert_eq!(
            env.playback()
                .get(user, ItemKey::Movie(movie))
                .await
                .unwrap()
                .unwrap()
                .watched,
            Some(true)
        );

        // A partial listing does not unwatch a movie whose other copy is watched.
        let provider = StubProvider::new(
            two.clone(),
            vec![remote_state("rk-4k", false, Some(300), Some(env.now()))],
        );
        engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            env.playback()
                .get(user, ItemKey::Movie(movie))
                .await
                .unwrap()
                .unwrap()
                .watched,
            Some(true)
        );

        // A local watch pushes to every mapped copy, not just the listed one.
        env.playback()
            .update(
                user,
                ItemKey::Movie(movie),
                Attr::Int(100),
                Attr::Int(100),
                "test",
            )
            .await
            .unwrap();
        let provider = StubProvider::new(
            two.clone(),
            vec![remote_state("rk-4k", false, None, Some(env.now()))],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.exported, 1, "{backend:?}");
        let applied = provider.applied.lock().unwrap().clone();
        assert_eq!(applied.len(), 2);
        assert!(applied.iter().any(|(id, _)| id == "rk-1080"));
        assert!(applied.iter().any(|(id, _)| id == "rk-4k"));

        // A push failing on one copy records no snapshot.
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let movie = env
            .insert_media_item("movie", Some(12345), None, None)
            .await;
        env.playback()
            .update(
                user,
                ItemKey::Movie(movie),
                Attr::Int(100),
                Attr::Int(100),
                "test",
            )
            .await
            .unwrap();
        let mut provider = StubProvider::new(
            two,
            vec![remote_state("rk-4k", false, None, Some(env.now()))],
        );
        provider.fail_ids = vec!["rk-1080".into()];
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.exported, 0, "{backend:?}");
        assert_eq!(state_rows(&env).await, 0, "{backend:?}");
    }
}

#[tokio::test]
async fn mapping_refresh_crawl_rules_and_cursor() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let movie = env
            .insert_media_item("movie", Some(12345), None, None)
            .await;
        let instance = test_config("inst-1", "http://unused");

        // An old mapping is pruned only on a non-empty forced crawl.
        let conn = env.db.conn();
        conn.execute_unprepared(&format!(
            "INSERT INTO remote_item_mappings (id, provider, provider_instance_id, media_item_id, \
             remote_id, last_seen_at, inserted_at, updated_at) VALUES \
             ('{}', 'stub', 'inst-1', '{}', 'rk-gone', '2026-08-18T20:00:00Z', \
              '2026-08-18T20:00:00Z', '2026-08-18T20:00:00Z')",
            Uuid::new_v4(),
            movie
        ))
        .await
        .unwrap();
        let provider = StubProvider::new(vec![movie_mapping("rk1", "12345")], Vec::new());
        engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions {
                    direction: SyncDirection::Bidirectional,
                    refresh_mappings: RefreshMode::Force,
                },
            )
            .await
            .unwrap();
        assert_eq!(mapping_remote_ids(&env, "inst-1").await, vec!["rk1"]);
        assert_eq!(provider.refreshes.load(Ordering::SeqCst), 1);

        // Auto skips the crawl while mappings exist; force re-crawls.
        let provider = StubProvider::new(vec![movie_mapping("rk1", "12345")], Vec::new());
        engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(provider.refreshes.load(Ordering::SeqCst), 0);
        engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions {
                    direction: SyncDirection::Bidirectional,
                    refresh_mappings: RefreshMode::Force,
                },
            )
            .await
            .unwrap();
        assert_eq!(provider.refreshes.load(Ordering::SeqCst), 1);

        // First run asks for everything; a settled run uses the cursor with
        // its 15-minute overlap; a mapping added since the run forces a full
        // listing again.
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        env.insert_media_item("movie", Some(12345), None, None)
            .await;
        let instance = test_config("inst-cursor", "http://unused");
        let provider = StubProvider::new(
            vec![movie_mapping("rk1", "12345")],
            vec![remote_state("rk1", false, None, None)],
        );
        engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(provider.since.lock().unwrap()[0], None);

        let conn = env.db.conn();
        conn.execute_unprepared(
            "UPDATE remote_item_mappings SET inserted_at = '2026-08-18T20:00:00Z'",
        )
        .await
        .unwrap();
        env.servers
            .record_run(mydia_media_servers::RecordRunInput {
                provider: "stub".into(),
                provider_instance_id: "inst-cursor".into(),
                user_id: Some(user),
                status: "ok".into(),
                started_at: Some(
                    DateTime::parse_from_rfc3339("2026-08-18T20:30:00Z")
                        .unwrap()
                        .with_timezone(&Utc),
                ),
                finished_at: Some(
                    DateTime::parse_from_rfc3339("2026-08-18T20:30:01Z")
                        .unwrap()
                        .with_timezone(&Utc),
                ),
                ..Default::default()
            })
            .await
            .unwrap();
        let provider = StubProvider::new(
            vec![movie_mapping("rk1", "12345")],
            vec![remote_state("rk1", false, None, None)],
        );
        engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        let since = provider.since.lock().unwrap()[0];
        let since = since.expect("a settled run uses the cursor");
        assert_eq!(
            since.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "2026-08-18T20:46:36Z"
        );

        conn.execute_unprepared(
            "UPDATE remote_item_mappings SET inserted_at = '2026-08-18T20:45:00Z'",
        )
        .await
        .unwrap();
        let provider = StubProvider::new(
            vec![movie_mapping("rk1", "12345")],
            vec![remote_state("rk1", false, None, None)],
        );
        engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            provider.since.lock().unwrap()[0],
            None,
            "a mapping added since the last successful run forces a full listing"
        );
    }
}

#[tokio::test]
async fn episode_mapping_resolves_show_and_episode() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let show = env
            .insert_media_item("tv_show", None, Some(900_001), None)
            .await;
        let episode = env.insert_episode(show, 1, 1).await;
        let instance = test_config("inst-ep", "http://unused");
        let provider = StubProvider::new(
            vec![RemoteMapping {
                remote_id: "e1".into(),
                external_ids: ExternalIds {
                    tvdb: Some("900001".into()),
                    ..ExternalIds::default()
                },
                season_number: Some(1),
                episode_number: Some(1),
                kind: MappingKind::Episode,
            }],
            vec![remote_state("e1", true, Some(0), Some(env.now()))],
        );
        let counts = engine(&env)
            .sync(
                &provider,
                "stub",
                &instance,
                &scope(user),
                &EngineOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(counts.imported, 1, "{backend:?}");
        let row = env
            .playback()
            .get(user, ItemKey::Episode(episode))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.watched, Some(true));
    }
}

#[test]
fn sync_counts_serialize_with_string_keys() {
    let counts = mydia_media_servers::SyncCounts {
        imported: 1,
        exported: 2,
        not_found: 3,
        unchanged: 4,
        skipped_by_direction: 5,
    };
    assert_eq!(
        counts.to_json(),
        json!({
            "imported": 1,
            "exported": 2,
            "not_found": 3,
            "unchanged": 4,
            "skipped_by_direction": 5
        })
    );
}
