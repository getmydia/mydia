//! Catalog export (`GET /api/v1/library/export`, `Mydia.Library.Export`)
//! and poster candidate discovery/serving
//! (`GET /media/{id}/poster-candidates/{library_path_id}/{*path}`,
//! `Mydia.Media.Posters`) on both database backends.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use common::{Episode, File, Fixture, Item, TS};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_library::export::{ExportFormat, to_csv, to_files_csv, to_json};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::test_support::FakeS3;
use mydia_library::{Library, LibraryFeature};
use mydia_quality::comparator::UpgradeVerdict;
use mydia_quality::custom_formats::CompiledFormat;
use mydia_quality::standards::QualityScoreResult;
use mydia_quality::{
    MediaFileInput, MediaType, QualityDirectory, QualityError, QualityProfileView, QualityService,
    UpgradeOptions,
};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

struct Roots(HashMap<Uuid, String>);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self
            .0
            .iter()
            .map(|(id, path)| LibraryPathData {
                id: id.to_string(),
                path: path.clone(),
                r#type: "mixed".to_owned(),
                monitored: true,
                scan_interval: None,
                last_scan_at: None,
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: false,
                tv_metadata_source: None,
            })
            .collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .0
            .iter()
            .find(|(i, _)| i.to_string() == id)
            .map(|(i, path)| LibraryPathData {
                id: i.to_string(),
                path: path.clone(),
                r#type: "mixed".to_owned(),
                monitored: true,
                scan_interval: None,
                last_scan_at: None,
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: false,
                tv_metadata_source: None,
            }))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|p| (*id, p.clone())))
            .collect())
    }
}

struct FakeQuality(Vec<QualityProfileView>);

#[async_trait]
impl QualityDirectory for FakeQuality {
    async fn list_profiles(&self) -> Result<Vec<QualityProfileView>, QualityError> {
        Ok(self.0.clone())
    }

    async fn get_profile(&self, id: Uuid) -> Result<Option<QualityProfileView>, QualityError> {
        Ok(self.0.iter().find(|p| p.id == id).cloned())
    }

    async fn get_default_profile(&self) -> Result<Option<QualityProfileView>, QualityError> {
        Ok(self.0.first().cloned())
    }

    fn default_profile_id(&self) -> Option<Uuid> {
        self.0.first().map(|p| p.id)
    }

    async fn resolve_formats_for_profile(
        &self,
        _profile_id: Uuid,
    ) -> Result<Vec<CompiledFormat>, QualityError> {
        Ok(Vec::new())
    }

    async fn score_file(
        &self,
        _profile_id: Uuid,
        _file: &MediaFileInput,
        _media_type: MediaType,
    ) -> Result<Option<QualityScoreResult>, QualityError> {
        Ok(None)
    }

    async fn is_below_cutoff(
        &self,
        _profile_id: Uuid,
        _file: &MediaFileInput,
        _media_type: MediaType,
    ) -> Result<bool, QualityError> {
        Ok(false)
    }

    async fn check_upgrade(
        &self,
        _profile_id: Uuid,
        _file: &MediaFileInput,
        _release_title: &str,
        _size_bytes: Option<u64>,
        _media_type: MediaType,
        _options: &UpgradeOptions,
    ) -> Result<UpgradeVerdict, QualityError> {
        unreachable!()
    }
}

struct FakeAuth(HashMap<String, Principal>);

#[async_trait]
impl Authenticator for FakeAuth {
    async fn authenticate(&self, creds: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        Ok(creds
            .bearer
            .as_deref()
            .and_then(|tok| self.0.get(tok).cloned()))
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

fn principal(role: Role, allowed_categories: Option<Vec<&str>>) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        role,
        Restrictions::new(
            allowed_categories.map(|v| v.into_iter().map(str::to_owned).collect()),
            None,
        ),
        None,
        AuthMethod::Bearer,
    )
}

async fn make_state(
    db: &TestDb,
    roots: HashMap<Uuid, String>,
    users: HashMap<String, Principal>,
    now: DateTime<Utc>,
) -> AppState {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(now));
    let events = EventBus::new(16);
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(roots)))
        .unwrap();
    services
        .insert::<dyn Authenticator>(Arc::new(FakeAuth(users)))
        .unwrap();
    let quality = Arc::new(QualityService::new(
        db.db().clone(),
        config.clone(),
        events.clone(),
        clock.clone(),
    ));
    let qd: Arc<dyn QualityDirectory> = quality;
    services.insert::<dyn QualityDirectory>(qd).unwrap();
    AppState {
        db: db.db().clone(),
        events,
        config,
        clock,
        services: services.build(),
        settings: Arc::new(mydia_config::SettingsRegistry::default()),
    }
}

#[tokio::test]
async fn export_builds_json_csv_and_files_csv_across_backends() {
    let now = DateTime::parse_from_rfc3339("2026-10-01T15:30:00Z")
        .unwrap()
        .to_utc();
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fx = Fixture::new(db.db());
        let lp_id = fx.insert_library_path("/media/tv").await;
        let qp_id = Uuid::new_v4();
        execute_all(
            db.db(),
            &[&format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{qp_id}', 'HD-1080p', '{TS}', '{TS}')"
            )],
        )
        .await;

        let movie_id = fx
            .insert_movie(
                Item::new("Alpha, \"The\" Movie")
                    .year(2020)
                    .category("movie")
                    .library(lp_id),
            )
            .await;
        execute_all(
            db.db(),
            &[&format!(
                "UPDATE media_items SET tmdb_id = 101, quality_profile_id = '{qp_id}' WHERE id = '{movie_id}'"
            )],
        )
        .await;

        let movie_file_id = fx
            .insert_movie_file(
                movie_id,
                File::new()
                    .library(lp_id)
                    .size(2_048)
                    .resolution("1080p")
                    .codecs("hevc", "eac3")
                    .metadata(json!({
                        "streams": [
                            {"type": "video", "profile": "Main 10", "bit_depth": 10},
                            {"type": "audio", "channel_layout": "5.1(side)", "channels": 6}
                        ]
                    })),
            )
            .await;
        execute_all(
            db.db(),
            &[&format!(
                "UPDATE media_files SET relative_path = 'Alpha/Alpha.mkv', hdr_format = 'hdr10' \
                 WHERE id = '{movie_file_id}'"
            )],
        )
        .await;

        // Trashed and extra files must be excluded from export counts and files list.
        fx.insert_movie_file(
            movie_id,
            File::new().library(lp_id).size(500).extra("trailer"),
        )
        .await;

        let show_id = fx
            .insert_show(
                Item::new("Beta Show")
                    .year(2021)
                    .category("tv_show")
                    .library(lp_id),
            )
            .await;
        execute_all(
            db.db(),
            &[&format!(
                "UPDATE media_items SET tvdb_id = 202 WHERE id = '{show_id}'"
            )],
        )
        .await;
        let ep1 = fx.insert_episode_with(show_id, &Episode::new(1, 1)).await;
        let ep2 = fx.insert_episode_with(show_id, &Episode::new(1, 2)).await;
        let _ep3 = fx.insert_episode_with(show_id, &Episode::new(1, 3)).await;
        let ep_file = fx
            .insert_episode_file(
                &[ep1, ep2],
                File::new()
                    .library(lp_id)
                    .size(4_096)
                    .resolution("720p")
                    .codecs("h264", "aac"),
            )
            .await;
        execute_all(
            db.db(),
            &[&format!(
                "UPDATE media_files SET relative_path = 'Beta/Season 01/Beta S01E01-E02.mkv' \
                 WHERE id = '{ep_file}'"
            )],
        )
        .await;

        let roots = HashMap::from([(lp_id, "/media/tv".to_owned())]);
        let users = HashMap::from([
            ("admin-tok".to_owned(), principal(Role::Admin, None)),
            ("user-tok".to_owned(), principal(Role::User, None)),
        ]);
        let state = make_state(&db, roots.clone(), users, now).await;

        let profile_view = QualityProfileView {
            id: qp_id,
            name: "HD-1080p".to_owned(),
            description: None,
            upgrades_allowed: true,
            upgrade_until_score: Some(0),
            min_upgrade_margin: 0,
            grab_delay_hours: 0,
            is_system: false,
            version: 1,
            source_url: None,
            last_synced_at: None,
            quality_standards: None,
            custom_format_scores: Vec::new(),
            is_default: false,
            inserted_at: now,
            updated_at: now,
        };
        let lib = Library::new(db.db().clone(), state.clock.clone(), state.events.clone())
            .with_library_paths(Arc::new(Roots(roots)))
            .with_quality_directory(Arc::new(FakeQuality(vec![profile_view])));

        let rows = lib.export_rows(true).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].r#type, "movie");
        assert_eq!(rows[0].quality_profile.as_deref(), Some("HD-1080p"));
        assert_eq!(rows[0].file_count, 1);
        assert_eq!(rows[0].size_bytes, 2_048);
        assert_eq!(rows[0].files[0].video_profile.as_deref(), Some("Main 10"));
        assert_eq!(rows[0].files[0].bit_depth, Some(10));
        assert_eq!(
            rows[0].files[0].audio_channels.as_deref(),
            Some("5.1(side)")
        );
        assert_eq!(rows[0].files[0].container.as_deref(), Some("mkv"));

        assert_eq!(rows[1].r#type, "tv_show");
        assert_eq!(rows[1].episode_count, Some(3));
        assert_eq!(rows[1].episodes_with_files, Some(2));
        assert_eq!(rows[1].files[0].season, Some(1));
        assert_eq!(rows[1].files[0].episode.as_deref(), Some("1-2"));

        // JSON envelope and RFC 4180 CSV escaping.
        let json_bytes = to_json(&rows, now, "0.16.0").unwrap();
        let parsed: Value = serde_json::from_slice(&json_bytes).unwrap();
        assert_eq!(parsed["format"], "mydia-library");
        assert_eq!(parsed["version"], 2);
        assert_eq!(parsed["mydia_version"], "0.16.0");
        assert_eq!(parsed["items"].as_array().unwrap().len(), 2);

        let csv_body = to_csv(&rows);
        assert!(csv_body.contains("\r\n"));
        assert!(csv_body.contains("\"Alpha, \"\"The\"\" Movie\""));
        assert_eq!(
            ExportFormat::FilesCsv.filename(now),
            "mydia-library-files-2026-10-01.csv"
        );
        let files_csv = to_files_csv(&rows);
        assert!(files_csv.contains("1-2"));

        // HTTP route auth + formats.
        let app = LibraryFeature.legacy_routes().with_state(state);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/library/export")
                    .header(header::AUTHORIZATION, "Bearer user-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/library/export?format=bogus")
                    .header(header::AUTHORIZATION, "Bearer admin-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let body: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1024 * 1024).await.unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"error": "Bad Request", "message": "format must be json, csv or files_csv"})
        );

        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/library/export?format=csv")
                    .header(header::AUTHORIZATION, "Bearer admin-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/csv; charset=utf-8"
        );
        assert_eq!(
            res.headers().get(header::CONTENT_DISPOSITION).unwrap(),
            "attachment; filename=\"mydia-library-2026-10-01.csv\""
        );
    }
}

#[tokio::test]
async fn poster_candidates_lists_sorts_and_serves_local_and_s3() {
    let now = DateTime::parse_from_rfc3339("2026-10-01T15:30:00Z")
        .unwrap()
        .to_utc();
    let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
    let jpg_bytes: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F'];

    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let root = tempfile::tempdir().unwrap();
        let fx = Fixture::new(db.db());
        let lp_id = fx
            .insert_library_path(&root.path().display().to_string())
            .await;

        let show_id = fx
            .insert_show(Item::new("Signal").category("tv_show").library(lp_id))
            .await;
        let ep_id = fx.insert_episode_with(show_id, &Episode::new(1, 1)).await;
        let ep_file = fx
            .insert_episode_file(&[ep_id], File::new().library(lp_id))
            .await;
        execute_all(
            db.db(),
            &[&format!(
                "UPDATE media_files SET relative_path = 'Signal (2024)/Season 01/Signal S01E01.mkv' \
                 WHERE id = '{ep_file}'"
            )],
        )
        .await;

        let show_dir = root.path().join("Signal (2024)");
        std::fs::create_dir_all(show_dir.join("Season 01")).unwrap();
        std::fs::write(show_dir.join("poster.png"), png_bytes).unwrap();
        std::fs::write(show_dir.join("cover.jpg"), jpg_bytes).unwrap();
        std::fs::write(show_dir.join("fanart.jpg"), jpg_bytes).unwrap();
        std::fs::write(show_dir.join("empty.jpg"), b"").unwrap();
        std::fs::write(show_dir.join("notes.txt"), b"not an image").unwrap();
        std::fs::write(show_dir.join("Season 01/season.jpg"), jpg_bytes).unwrap();
        std::fs::write(root.path().join("secret.jpg"), jpg_bytes).unwrap();
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(
                root.path().join("secret.jpg"),
                show_dir.join("symlink.jpg"),
            );
        }

        let roots = HashMap::from([(lp_id, root.path().display().to_string())]);
        let users = HashMap::from([
            ("editor".to_owned(), principal(Role::User, None)),
            ("guest".to_owned(), principal(Role::Guest, None)),
            (
                "restricted".to_owned(),
                principal(Role::User, Some(vec!["anime_series"])),
            ),
        ]);
        let state = make_state(&db, roots.clone(), users, now).await;
        let lib = Library::new(db.db().clone(), state.clock.clone(), state.events.clone())
            .with_library_paths(Arc::new(Roots(roots)));

        let candidates = lib
            .list_library_poster_candidates(&principal(Role::Admin, None), show_id)
            .await
            .unwrap();
        let names: Vec<&str> = candidates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["poster.png", "cover.jpg", "fanart.jpg"]);

        let app = LibraryFeature.browser_routes().with_state(state);

        // Guest cannot read poster candidates -> 403.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/media/{show_id}/poster-candidates/{lp_id}/Signal%20(2024)/poster.png"
                    ))
                    .header(header::AUTHORIZATION, "Bearer guest")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        // Restricted user who cannot see the show -> 404.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/media/{show_id}/poster-candidates/{lp_id}/Signal%20(2024)/poster.png"
                    ))
                    .header(header::AUTHORIZATION, "Bearer restricted")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        // Non-candidate file -> 404.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/media/{show_id}/poster-candidates/{lp_id}/secret.jpg"
                    ))
                    .header(header::AUTHORIZATION, "Bearer editor")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        // Valid candidate -> 200 with detected content-type and cache-control.
        let res = app
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/media/{show_id}/poster-candidates/{lp_id}/Signal%20(2024)/poster.png"
                    ))
                    .header(header::AUTHORIZATION, "Bearer editor")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        assert_eq!(
            res.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=60"
        );
        let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(bytes.as_ref(), png_bytes);

        // S3 library poster candidate also works.
        let fake = FakeS3::start("media").await;
        let s3_lp = fx.insert_library_path("s3://media/movies").await;
        let movie_id = fx
            .insert_movie(Item::new("S3 Movie").category("movie").library(s3_lp))
            .await;
        let s3_file = fx
            .insert_movie_file(movie_id, File::new().library(s3_lp))
            .await;
        execute_all(
            db.db(),
            &[&format!(
                "UPDATE media_files SET relative_path = 'S3 Movie (2025)/movie.mkv' \
                 WHERE id = '{s3_file}'"
            )],
        )
        .await;
        fake.put("movies/S3 Movie (2025)/folder.jpg", jpg_bytes.to_vec());
        let s3_lib = Library::new(
            db.db().clone(),
            Arc::new(FixedClock::new(now)),
            EventBus::new(16),
        )
        .with_library_paths(Arc::new(Roots(HashMap::from([(
            s3_lp,
            "s3://media/movies".to_owned(),
        )]))))
        .with_storage_backends(vec![fake.backend("media")]);
        let (bytes, ct) = s3_lib
            .read_poster_candidate(
                &principal(Role::Admin, None),
                movie_id,
                s3_lp,
                "S3 Movie (2025)/folder.jpg",
            )
            .await
            .unwrap();
        assert_eq!(ct, "image/jpeg");
        assert_eq!(bytes.as_slice(), jpg_bytes);
    }
}
