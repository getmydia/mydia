//! Every table the `quality` slice owns round-trips through its entity on
//! every backend, against the baseline schema. Rows in other slices' tables
//! that foreign keys need are inserted with raw SQL.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test; one row per table"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_db::assert_entity_round_trip;
use mydia_db::harness::{TestDb, assert_unique_keys_are_indexes, backends};
use mydia_db::types::{DbUuid, TextArray, UtcSeconds};
use mydia_quality::entities::{custom_formats, quality_profile_custom_formats, quality_profiles};

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        assert_entity_round_trip!(
            db,
            custom_formats,
            id("116f7e46-b1ba-55b0-9829-9dbb7ae42d09"),
            custom_formats::Model {
                id: id("116f7e46-b1ba-55b0-9829-9dbb7ae42d09"),
                slug: "slug".to_owned(),
                name: "name".to_owned(),
                description: Some("description".to_owned()),
                patterns: TextArray::new(strings(&["a", "b c"])),
                overrides_builtin: true,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, custom_formats::Entity).await;
        assert_entity_round_trip!(
            db,
            quality_profiles,
            id("05d3b4f9-6013-5ab3-bc63-47703e6bd433"),
            quality_profiles::Model {
                id: id("05d3b4f9-6013-5ab3-bc63-47703e6bd433"),
                name: "name".to_owned(),
                upgrades_allowed: Some(true),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                description: Some("description".to_owned()),
                is_system: Some(true),
                version: Some(1),
                source_url: Some("source_url".to_owned()),
                last_synced_at: Some(UtcSeconds::new(at(0))),
                quality_standards: Some("quality_standards".to_owned()),
                upgrade_until_score: Some(1),
                min_upgrade_margin: Some(1),
                grab_delay_hours: 1,
            }
        );
        assert_unique_keys_are_indexes(db, quality_profiles::Entity).await;
        assert_entity_round_trip!(
            db,
            quality_profile_custom_formats,
            id("58536a8a-1b55-5f1f-85f1-743817ecfc31"),
            quality_profile_custom_formats::Model {
                id: id("58536a8a-1b55-5f1f-85f1-743817ecfc31"),
                quality_profile_id: id("05d3b4f9-6013-5ab3-bc63-47703e6bd433"),
                format_slug: "format_slug".to_owned(),
                score: 1,
                reject: true,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, quality_profile_custom_formats::Entity).await;
    }
}
