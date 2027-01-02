//! `QualityService` and `QualityDirectory` integration tests on both SQLite
//! and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature as _, ProvideCtx};
use mydia_quality::{
    AudioLanguagePolicy, CustomFormatInput, CustomFormatPatch, CustomFormatsChanged,
    LanguagePolicySource, MediaFileInput, MediaType, ProfileFormatScore, QualityDirectory,
    QualityError, QualityFeature, QualityProfileInput, QualityProfilePatch, QualityProfileUsage,
    QualityProfilesChanged, QualityService, QualityStandards, ScoreReleaseRequest, UpgradeOptions,
    UpgradeReason, UpgradeVerdict,
};
use sea_orm::{ConnectionTrait as _, DatabaseTransaction, Statement};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_owned()).collect()
}

struct Fixture {
    service: QualityService,
    events: EventBus,
    config: ConfigHandle,
    db: Db,
    _test_db: TestDb,
}

async fn setup(backend: mydia_db::Backend) -> Fixture {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, &db).await.unwrap(), opts);
    let events = EventBus::new(16);
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap(),
    ));
    let service = QualityService::new(db.clone(), config.clone(), events.clone(), clock);
    Fixture {
        service,
        events,
        config,
        db,
        _test_db: test_db,
    }
}

struct MockUsage {
    count: AtomicU64,
    cleared: AtomicU64,
}

#[async_trait]
impl QualityProfileUsage for MockUsage {
    async fn count_media_items(
        &self,
        _txn: &DatabaseTransaction,
        _profile_id: Uuid,
    ) -> Result<u64, String> {
        Ok(self.count.load(Ordering::SeqCst))
    }

    async fn clear_profile_usage(
        &self,
        _txn: &DatabaseTransaction,
        _profile_id: Uuid,
    ) -> Result<(), String> {
        self.cleared.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct DbUsage;

#[async_trait]
impl QualityProfileUsage for DbUsage {
    async fn count_media_items(
        &self,
        txn: &DatabaseTransaction,
        profile_id: Uuid,
    ) -> Result<u64, String> {
        let row = txn
            .query_one_raw(Statement::from_string(
                txn.get_database_backend(),
                format!(
                    "SELECT COUNT(*) FROM media_items WHERE quality_profile_id = '{profile_id}'"
                ),
            ))
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing count row".to_owned())?;
        let count: i64 = row.try_get_by_index(0).map_err(|e| e.to_string())?;
        Ok(count.unsigned_abs())
    }

    async fn clear_profile_usage(
        &self,
        txn: &DatabaseTransaction,
        profile_id: Uuid,
    ) -> Result<(), String> {
        txn.execute_unprepared(&format!(
            "UPDATE media_items SET quality_profile_id = NULL \
             WHERE quality_profile_id = '{profile_id}'"
        ))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}

async fn media_items_using_profile(db: &Db, profile_id: Uuid) -> u64 {
    let conn = db.conn();
    let row = conn
        .query_one_raw(Statement::from_string(
            conn.get_database_backend(),
            format!("SELECT COUNT(*) FROM media_items WHERE quality_profile_id = '{profile_id}'"),
        ))
        .await
        .unwrap()
        .unwrap();
    row.try_get_by_index::<i64>(0).unwrap().unsigned_abs()
}

#[tokio::test]
async fn quality_profiles_crud_validation_and_seeding_on_all_backends() {
    for backend in backends() {
        let fx = setup(backend).await;
        let mut rx = fx.events.subscribe::<QualityProfilesChanged>();

        // Default profile seeding is idempotent.
        let seeded = fx.service.ensure_default_profiles().await.unwrap();
        assert_eq!(seeded, 8, "{backend:?}");
        assert_eq!(fx.service.ensure_default_profiles().await.unwrap(), 0);

        let profiles = fx.service.list_profiles().await.unwrap();
        assert_eq!(profiles.len(), 8);
        assert!(profiles.iter().any(|p| p.name == "Any"));
        assert!(profiles.iter().any(|p| p.name == "4K/UHD"));

        // With no stored setting the default is unset; boot seeds the row
        // with the Any profile (`maybe_seed_default_quality_profile/0`).
        let any = profiles.iter().find(|p| p.name == "Any").unwrap();
        assert!(!any.is_default, "{backend:?}");
        assert_eq!(
            fx.service.seeded_default_profile_id().await.unwrap(),
            Some(any.id)
        );
        assert_eq!(fx.service.default_profile_id(), None);
        assert_eq!(fx.service.effective_default_profile_id(), None);

        // Create profile
        let created = fx
            .service
            .create_profile(QualityProfileInput {
                name: "  Custom 1080p  ".to_owned(),
                description: Some("  Test desc  ".to_owned()),
                upgrades_allowed: Some(true),
                upgrade_until_score: Some(90),
                min_upgrade_margin: Some(10),
                grab_delay_hours: Some(2),
                quality_standards: QualityStandards {
                    preferred_resolutions: Some(s(&["1080p"])),
                    preferred_sources: Some(s(&["BDRip", "WEB-DL"])),
                    excluded_sources: Some(s(&["BDRip", "CAM"])),
                    ..QualityStandards::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(created.name, "Custom 1080p");
        assert_eq!(created.description.as_deref(), Some("Test desc"));
        assert_eq!(created.upgrade_until_score, Some(90));
        // Legacy sources folded on create
        assert_eq!(
            created
                .quality_standards
                .as_ref()
                .unwrap()
                .preferred_sources,
            Some(s(&["BluRay", "WEB-DL"]))
        );
        assert_eq!(
            created.quality_standards.as_ref().unwrap().excluded_sources,
            Some(s(&["CAM"]))
        );
        assert!(rx.try_recv().is_ok());

        // Duplicate name rejected with validation error
        let dup = fx
            .service
            .create_profile(QualityProfileInput {
                name: "Custom 1080p".to_owned(),
                description: None,
                upgrades_allowed: None,
                upgrade_until_score: None,
                min_upgrade_margin: None,
                grab_delay_hours: None,
                quality_standards: QualityStandards {
                    preferred_resolutions: Some(s(&["1080p"])),
                    ..QualityStandards::default()
                },
            })
            .await;
        assert!(matches!(dup, Err(QualityError::Invalid { ref field, .. }) if field == "name"));

        // Get by name & id
        assert_eq!(
            fx.service
                .get_profile_by_name("Custom 1080p")
                .await
                .unwrap()
                .unwrap()
                .id,
            created.id
        );

        // Update profile
        let updated = fx
            .service
            .update_profile(
                created.id,
                QualityProfilePatch {
                    name: Some("Custom 1080p v2".to_owned()),
                    upgrades_allowed: Some(false),
                    grab_delay_hours: Some(12),
                    ..QualityProfilePatch::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.name, "Custom 1080p v2");
        assert!(!updated.upgrades_allowed);
        assert_eq!(updated.grab_delay_hours, 12);

        // upgrade_until_score: omitted keeps, explicit None clears, a value sets.
        let with_score = fx
            .service
            .update_profile(
                created.id,
                QualityProfilePatch {
                    upgrade_until_score: Some(Some(70)),
                    ..QualityProfilePatch::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(with_score.upgrade_until_score, Some(70));
        let kept = fx
            .service
            .update_profile(created.id, QualityProfilePatch::default())
            .await
            .unwrap();
        assert_eq!(kept.upgrade_until_score, Some(70));
        let cleared = fx
            .service
            .update_profile(
                created.id,
                QualityProfilePatch {
                    upgrade_until_score: Some(None),
                    ..QualityProfilePatch::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(cleared.upgrade_until_score, None);

        // Invalid grab_delay_hours rejected
        let bad_delay = fx
            .service
            .update_profile(
                created.id,
                QualityProfilePatch {
                    grab_delay_hours: Some(200),
                    ..QualityProfilePatch::default()
                },
            )
            .await;
        assert!(matches!(
            bad_delay,
            Err(QualityError::Invalid { ref field, .. }) if field == "grab_delay_hours"
        ));

        // Usage hook blocks delete unless forced
        let usage = Arc::new(MockUsage {
            count: AtomicU64::new(3),
            cleared: AtomicU64::new(0),
        });
        let svc_with_usage = fx.service.clone().with_usage(usage.clone());
        let in_use = svc_with_usage.delete_profile(created.id, false).await;
        assert!(matches!(
            in_use,
            Err(QualityError::ProfileInUse { count: 3 })
        ));
        svc_with_usage
            .delete_profile(created.id, true)
            .await
            .unwrap();
        assert_eq!(usage.cleared.load(Ordering::SeqCst), 1);

        assert!(matches!(
            fx.service.get_profile(created.id).await,
            Err(QualityError::ProfileNotFound)
        ));
    }
}

#[tokio::test]
async fn force_delete_rolls_back_the_clear_when_the_profile_delete_fails() {
    for backend in backends() {
        let fx = setup(backend).await;
        let profile = fx
            .service
            .create_profile(QualityProfileInput {
                name: "Rollback Profile".to_owned(),
                description: None,
                upgrades_allowed: Some(true),
                upgrade_until_score: Some(85),
                min_upgrade_margin: Some(5),
                grab_delay_hours: Some(0),
                quality_standards: QualityStandards {
                    preferred_resolutions: Some(s(&["1080p"])),
                    ..QualityStandards::default()
                },
            })
            .await
            .unwrap();

        let item_id = Uuid::new_v4();
        let file_id = Uuid::new_v4();
        execute_all(
            &fx.db,
            &[
                &format!(
                    "INSERT INTO media_items (id, type, title, quality_profile_id, inserted_at, updated_at) \
                     VALUES ('{item_id}', 'movie', 'Dune', '{}', '{TS}', '{TS}')",
                    profile.id
                ),
                &format!(
                    "INSERT INTO media_files (id, media_item_id, quality_profile_id, inserted_at, updated_at) \
                     VALUES ('{file_id}', '{item_id}', '{}', '{TS}', '{TS}')",
                    profile.id
                ),
            ],
        )
        .await;

        let service = fx.service.clone().with_usage(Arc::new(DbUsage));
        let failed = service.delete_profile(profile.id, true).await;
        assert!(
            matches!(failed, Err(QualityError::ProfileInUse { count: 1 })),
            "{backend:?}: {failed:?}"
        );

        // The clear ran before the failing delete and rolled back with it.
        assert_eq!(
            media_items_using_profile(&fx.db, profile.id).await,
            1,
            "{backend:?}"
        );
        assert!(
            fx.service.get_profile(profile.id).await.is_ok(),
            "{backend:?}"
        );

        // Without the blocking file reference, the forced delete clears and deletes.
        execute_all(
            &fx.db,
            &[&format!("DELETE FROM media_files WHERE id = '{file_id}'")],
        )
        .await;
        service.delete_profile(profile.id, true).await.unwrap();
        assert_eq!(media_items_using_profile(&fx.db, profile.id).await, 0);
        assert!(matches!(
            fx.service.get_profile(profile.id).await,
            Err(QualityError::ProfileNotFound)
        ));
    }
}

#[tokio::test]
async fn null_upgrade_until_score_preserves_null_on_read_and_update() {
    for backend in backends() {
        let fx = setup(backend).await;
        let profile = fx
            .service
            .create_profile(QualityProfileInput {
                name: "Null Cutoff".to_owned(),
                description: None,
                upgrades_allowed: Some(true),
                upgrade_until_score: Some(85),
                min_upgrade_margin: Some(5),
                grab_delay_hours: Some(0),
                quality_standards: QualityStandards {
                    preferred_resolutions: Some(s(&["1080p"])),
                    ..QualityStandards::default()
                },
            })
            .await
            .unwrap();
        execute_all(
            &fx.db,
            &[&format!(
                "UPDATE quality_profiles SET upgrade_until_score = NULL WHERE id = '{}'",
                profile.id
            )],
        )
        .await;

        let fetched = fx.service.get_profile(profile.id).await.unwrap();
        assert_eq!(fetched.upgrade_until_score, None, "{backend:?}");

        let updated = fx
            .service
            .update_profile(
                profile.id,
                QualityProfilePatch {
                    description: Some("still null".to_owned()),
                    ..QualityProfilePatch::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.upgrade_until_score, None, "{backend:?}");

        let listed = fx
            .service
            .list_profiles()
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.id == profile.id)
            .unwrap();
        assert_eq!(listed.upgrade_until_score, None, "{backend:?}");
    }
}

#[tokio::test]
async fn custom_formats_builtins_overrides_scores_and_release_scoring() {
    for backend in backends() {
        let fx = setup(backend).await;
        let mut cf_rx = fx.events.subscribe::<CustomFormatsChanged>();

        // Built-ins listed by default in manifest order.
        let initial = fx.service.list_custom_formats().await.unwrap();
        assert_eq!(
            initial.len(),
            mydia_quality::BUILTIN_FORMATS.len(),
            "{backend:?}"
        );
        assert_eq!(initial[0].slug, "lang-vff");
        assert!(initial[0].builtin);
        assert!(!initial[0].overridden);
        assert_eq!(initial[0].id, None);

        // Cannot delete un-overridden built-in.
        assert!(matches!(
            fx.service.delete_custom_format("lang-vff").await,
            Err(QualityError::BuiltinCannotDelete)
        ));

        // Cannot create operator format with a built-in slug.
        let reserved = fx
            .service
            .create_custom_format(CustomFormatInput {
                name: "VFF Custom".to_owned(),
                slug: Some("lang-vff".to_owned()),
                description: None,
                patterns: s(&[r"\bVFF\b"]),
            })
            .await;
        assert!(matches!(
            reserved,
            Err(QualityError::Invalid { ref field, .. }) if field == "slug"
        ));

        // Override built-in keeps built-in name, sets overridden = true and persists row.
        let overridden = fx
            .service
            .update_custom_format(
                "lang-vff",
                CustomFormatPatch {
                    name: Some("Ignored Name".to_owned()),
                    description: Some("Updated French dub".to_owned()),
                    patterns: Some(s(&[r"\bVFF\b", r"\bFRENCH\b"])),
                },
            )
            .await
            .unwrap();
        assert!(overridden.builtin);
        assert!(overridden.overridden);
        assert!(overridden.id.is_some());
        assert_eq!(overridden.name, "VFF");
        assert_eq!(overridden.patterns, s(&[r"\bVFF\b", r"\bFRENCH\b"]));
        assert!(cf_rx.try_recv().is_ok());

        // Reset built-in via delete_custom_format restores shipped definition.
        fx.service.delete_custom_format("lang-vff").await.unwrap();
        let restored = fx.service.get_custom_format("lang-vff").await.unwrap();
        assert!(!restored.overridden);
        assert_eq!(restored.id, None);
        assert_eq!(restored.patterns, s(&[r"\bVFF\b", r"\bTRUEFRENCH\b"]));

        // Create operator custom format with auto-generated unique slug.
        let op1 = fx
            .service
            .create_custom_format(CustomFormatInput {
                name: "x265 Group".to_owned(),
                slug: None,
                description: Some("Prefer x265 releases".to_owned()),
                patterns: s(&[r"\bx265\b"]),
            })
            .await
            .unwrap();
        assert_eq!(op1.slug, "x265-group");
        assert!(!op1.builtin);

        let op2 = fx
            .service
            .create_custom_format(CustomFormatInput {
                name: "x265 Group".to_owned(),
                slug: None,
                description: None,
                patterns: s(&[r"\bHEVC\b"]),
            })
            .await
            .unwrap();
        assert_eq!(op2.slug, "x265-group-2");

        // Create a profile and assign scores (score 0 && !reject is omitted).
        let profile = fx
            .service
            .create_profile(QualityProfileInput {
                name: "Scoring Profile".to_owned(),
                description: None,
                upgrades_allowed: Some(true),
                upgrade_until_score: Some(85),
                min_upgrade_margin: Some(5),
                grab_delay_hours: Some(0),
                quality_standards: QualityStandards {
                    preferred_resolutions: Some(s(&["1080p"])),
                    preferred_video_codecs: Some(s(&["h265"])),
                    excluded_sources: Some(s(&["CAM"])),
                    ..QualityStandards::default()
                },
            })
            .await
            .unwrap();

        let scored_profile = fx
            .service
            .set_profile_scores(
                profile.id,
                vec![
                    ProfileFormatScore {
                        format_slug: "lang-vff".to_owned(),
                        score: 200,
                        reject: false,
                    },
                    ProfileFormatScore {
                        format_slug: op1.slug.clone(),
                        score: 50,
                        reject: false,
                    },
                    ProfileFormatScore {
                        format_slug: "lang-vostfr".to_owned(),
                        score: 0,
                        reject: true,
                    },
                    ProfileFormatScore {
                        format_slug: "lang-multi".to_owned(),
                        score: 0,
                        reject: false,
                    },
                ],
            )
            .await
            .unwrap();
        assert_eq!(scored_profile.custom_format_scores.len(), 3);

        // Score a release against the profile.
        let score_res = fx
            .service
            .score_release(ScoreReleaseRequest {
                release_name: "Film.2026.VFF.1080p.BluRay.x265-GRP".to_owned(),
                profile_id: Some(profile.id),
                media_type: Some(MediaType::Movie),
                size_bytes: None,
                episode_count: None,
                is_season_pack: None,
                patterns: Some(s(&[r"\bVFF\b", r"\bVOSTFR\b"])),
            })
            .await
            .unwrap();
        assert_eq!(score_res.custom_formats.score, 250);
        assert!(!score_res.rejected);
        assert!((score_res.quality_score.unwrap().score - 79.0).abs() < 1e-6);
        assert_eq!(score_res.pattern_results.unwrap().len(), 2);

        // Deleting operator format removes its profile assignments.
        let op1_id = op1.id.unwrap().to_string();
        fx.service.delete_custom_format(&op1_id).await.unwrap();
        let assignments = fx.service.list_assignments(profile.id).await.unwrap();
        assert!(!assignments.iter().any(|a| a.format_slug == op1.slug));
    }
}

#[tokio::test]
async fn custom_format_pcre_lookaround_rejects_a_release() {
    for backend in backends() {
        let fx = setup(backend).await;
        let profile = fx
            .service
            .create_profile(QualityProfileInput {
                name: "PCRE Profile".to_owned(),
                description: None,
                upgrades_allowed: Some(true),
                upgrade_until_score: Some(85),
                min_upgrade_margin: Some(5),
                grab_delay_hours: Some(0),
                quality_standards: QualityStandards {
                    preferred_resolutions: Some(s(&["1080p"])),
                    ..QualityStandards::default()
                },
            })
            .await
            .unwrap();
        let format = fx
            .service
            .create_custom_format(CustomFormatInput {
                name: "Not CAM".to_owned(),
                slug: Some("not-cam".to_owned()),
                description: None,
                patterns: s(&[r"^(?!.*\bCAM\b).*$"]),
            })
            .await
            .unwrap();
        fx.service
            .set_profile_scores(
                profile.id,
                vec![ProfileFormatScore {
                    format_slug: format.slug.clone(),
                    score: 0,
                    reject: true,
                }],
            )
            .await
            .unwrap();

        let release = fx
            .service
            .score_release(ScoreReleaseRequest {
                release_name: "Film.2026.1080p.WEB-DL.x264-GRP".to_owned(),
                profile_id: Some(profile.id),
                media_type: Some(MediaType::Movie),
                size_bytes: None,
                episode_count: None,
                is_season_pack: None,
                patterns: Some(s(&[r"^(?!.*\bCAM\b).*$"])),
            })
            .await
            .unwrap();
        assert!(release.rejected, "{backend:?}");
        assert!(release.custom_formats.reject);

        let cam = fx
            .service
            .score_release(ScoreReleaseRequest {
                release_name: "Film.2026.CAM.1080p.x264-GRP".to_owned(),
                profile_id: Some(profile.id),
                media_type: Some(MediaType::Movie),
                size_bytes: None,
                episode_count: None,
                is_season_pack: None,
                patterns: None,
            })
            .await
            .unwrap();
        assert!(!cam.rejected, "{backend:?}");
        assert!(!cam.custom_formats.reject);
    }
}

#[tokio::test]
async fn quality_directory_and_default_profile_from_config() {
    for backend in backends() {
        let fx = setup(backend).await;
        let profile = fx
            .service
            .create_profile(QualityProfileInput {
                name: "Default One".to_owned(),
                description: None,
                upgrades_allowed: Some(true),
                upgrade_until_score: Some(90),
                min_upgrade_margin: Some(5),
                grab_delay_hours: Some(0),
                quality_standards: QualityStandards {
                    preferred_resolutions: Some(s(&["1080p"])),
                    preferred_video_codecs: Some(s(&["h265"])),
                    ..QualityStandards::default()
                },
            })
            .await
            .unwrap();

        // Store default profile id in config_settings and reload ConfigHandle.
        let row_id = Uuid::new_v4();
        let insert_sql = match backend {
            mydia_db::Backend::Sqlite => format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{row_id}', 'media.default_quality_profile_id', '{}', 'media', '2026-12-16T12:00:00Z', '2026-12-16T12:00:00Z')",
                profile.id
            ),
            mydia_db::Backend::Postgres => format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{row_id}', 'media.default_quality_profile_id', '{}', 'media', '2026-12-16 12:00:00', '2026-12-16 12:00:00')",
                profile.id
            ),
        };
        execute_all(&fx.db, &[&insert_sql]).await;
        fx.config.reload(&fx.db).await.unwrap();

        // Register via QualityFeature::provide and query via QualityDirectory.
        let ctx = ProvideCtx {
            db: fx.db.clone(),
            events: fx.events.clone(),
            clock: Arc::new(FixedClock::new(
                Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap(),
            )),
            config: fx.config.clone(),
        };
        let mut builder = ServicesBuilder::default();
        QualityFeature.provide(&ctx, &mut builder).unwrap();
        let services = builder.build();

        let dir = services.get::<dyn QualityDirectory>().unwrap();
        assert_eq!(dir.default_profile_id(), Some(profile.id));
        let default_p = dir.get_default_profile().await.unwrap().unwrap();
        assert!(default_p.is_default);
        assert_eq!(default_p.id, profile.id);

        let file = MediaFileInput {
            resolution: Some("720p".to_owned()),
            codec: Some("h264".to_owned()),
            analyzed: true,
            ..MediaFileInput::default()
        };
        assert!(
            dir.is_below_cutoff(profile.id, &file, MediaType::Movie)
                .await
                .unwrap()
        );
        let verdict = dir
            .check_upgrade(
                profile.id,
                &file,
                "Movie.2026.1080p.BluRay.x265-GRP",
                None,
                MediaType::Movie,
                &UpgradeOptions::default(),
            )
            .await
            .unwrap();
        assert!(matches!(verdict, UpgradeVerdict::Upgrade { .. }));

        // Language-aware upgrade through the directory: the release's title
        // is detected against the policy's original language.
        let jpn_file = MediaFileInput {
            resolution: Some("720p".to_owned()),
            codec: Some("h264".to_owned()),
            audio_languages: vec!["jpn".to_owned()],
            analyzed: true,
            ..MediaFileInput::default()
        };
        let policy = AudioLanguagePolicy::new(["en"], LanguagePolicySource::Show, Some("ja"));
        let language_verdict = dir
            .check_upgrade(
                profile.id,
                &jpn_file,
                "Show.S01E01.1080p.WEB-DL.English.Dub-GRP",
                None,
                MediaType::Episode,
                &UpgradeOptions {
                    audio_policy: Some(policy.clone()),
                    candidate_languages: None,
                    reasons: vec![UpgradeReason::Language],
                },
            )
            .await
            .unwrap();
        assert_eq!(language_verdict, UpgradeVerdict::LanguageUpgrade);

        let raw_verdict = dir
            .check_upgrade(
                profile.id,
                &jpn_file,
                "Show.S01E01.1080p.WEB-DL.JPN-GRP",
                None,
                MediaType::Episode,
                &UpgradeOptions {
                    audio_policy: Some(policy),
                    candidate_languages: None,
                    reasons: vec![UpgradeReason::Language],
                },
            )
            .await
            .unwrap();
        assert_eq!(raw_verdict, UpgradeVerdict::SameLanguage);
    }
}
