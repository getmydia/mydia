//! The preset catalogs, ported from Elixir's `Mydia.Collections.PresetsTest`,
//! the `SectionPresets` cases of `SectionsTest`, and the sidebar icon
//! allowlist checks.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashSet;

use common::{Env, movie, now, show};
use mydia_collections::manage::SIDEBAR_ICONS;
use mydia_collections::presets::{self, GROUPS};
use mydia_collections::rules::{compile, validate};
use mydia_db::harness::backends;
use serde_json::json;

#[test]
fn the_catalog_holds_every_preset() {
    assert_eq!(presets::list().len(), 16);
}

#[test]
fn every_preset_validates() {
    for preset in presets::list() {
        assert_eq!(
            validate(&preset.rules),
            Ok(()),
            "preset {} has rules that do not validate",
            preset.key
        );
    }
}

#[tokio::test]
async fn every_preset_executes() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.item(movie("Arrival").year(2016).meta(
            json!({"genres": ["Science Fiction"], "vote_average": 8.1, "original_language": "fr"}),
        ))
        .await;
        env.item(show("Severance").meta(json!({"status": "Returning Series"})))
            .await;
        let svc = env.service();
        for preset in presets::list() {
            let compiled = compile(&preset.rules, now())
                .unwrap_or_else(|e| panic!("preset {}: {e}", preset.key));
            let text = preset.rules.to_string();
            let count = svc.smart_count(None, Some(&text)).await.unwrap();
            let ids = svc.smart_ids(None, Some(&text), None, None).await.unwrap();
            assert_eq!(count, ids.len() as u64, "preset {}", preset.key);
            assert!(compiled.sort.is_some(), "preset {}", preset.key);
        }
        // A few that must match the seeded items.
        let count = |key: &str| {
            let text = presets::get(key).unwrap().rules.to_string();
            let svc = svc.clone();
            async move { svc.smart_count(None, Some(&text)).await.unwrap() }
        };
        assert_eq!(count("decade_2010s").await, 1);
        assert_eq!(count("genre_science_fiction").await, 1);
        assert_eq!(count("highly_rated").await, 1);
        assert_eq!(count("recently_added").await, 2);
        assert_eq!(count("ongoing_series").await, 1);
        assert_eq!(count("completed_series").await, 0);
        // The show has no language: it is not English either.
        assert_eq!(count("foreign_language").await, 2);
    }
}

#[test]
fn preset_keys_are_unique() {
    let keys: Vec<&str> = presets::list().iter().map(|p| p.key).collect();
    let unique: HashSet<&str> = keys.iter().copied().collect();
    assert_eq!(keys.len(), unique.len());
}

#[test]
fn every_preset_group_is_listed_in_groups() {
    for preset in presets::list() {
        assert!(
            GROUPS.contains(&preset.group),
            "preset {} has group {}",
            preset.key,
            preset.group
        );
    }
}

#[test]
fn every_group_has_at_least_one_preset() {
    let used: HashSet<&str> = presets::list().iter().map(|p| p.group).collect();
    for group in GROUPS {
        assert!(
            used.contains(group),
            "groups lists {group} but no preset uses it"
        );
    }
}

#[test]
fn every_preset_icon_is_a_valid_sidebar_icon() {
    for preset in presets::list() {
        assert!(
            SIDEBAR_ICONS.contains(&preset.icon),
            "preset {} uses icon {}",
            preset.key,
            preset.icon
        );
    }
}

#[test]
fn get_finds_a_preset_by_key_and_none_for_an_unknown_key() {
    let known = presets::list().into_iter().next().unwrap();
    assert_eq!(presets::get(known.key).unwrap().key, known.key);
    assert!(presets::get("no_such_preset").is_none());
}

#[test]
fn sidebar_icons_are_all_hero_prefixed() {
    assert!(SIDEBAR_ICONS.iter().all(|i| i.starts_with("hero-")));
    assert!(SIDEBAR_ICONS.contains(&"hero-sparkles"));
    assert_eq!(SIDEBAR_ICONS.len(), 12);
}

#[test]
fn every_section_preset_icon_is_allowlisted() {
    for preset in presets::sections() {
        assert!(
            SIDEBAR_ICONS.contains(&preset.icon),
            "{} uses {}, which is not allowlisted",
            preset.key,
            preset.icon
        );
    }
}

#[test]
fn every_section_preset_validates() {
    for preset in presets::sections() {
        assert_eq!(validate(&preset.rules), Ok(()), "{}", preset.key);
    }
}

#[test]
fn the_anime_section_preset_claims_both_anime_categories_and_is_exclusive() {
    let preset = presets::section("anime").unwrap();
    assert!(preset.exclusive);
    assert_eq!(preset.icon, "hero-bolt");
    let conditions = preset.rules["conditions"].as_array().unwrap();
    assert_eq!(conditions.len(), 1);
    assert_eq!(conditions[0]["field"], "category");
    let mut values: Vec<&str> = conditions[0]["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    values.sort_unstable();
    assert_eq!(values, ["anime_movie", "anime_series"]);
}

#[test]
fn section_preset_get_returns_none_for_an_unknown_key() {
    assert!(presets::section("nope").is_none());
    let keys: Vec<&str> = presets::sections().iter().map(|p| p.key).collect();
    assert_eq!(keys, ["anime", "cartoons", "documentaries"]);
}
