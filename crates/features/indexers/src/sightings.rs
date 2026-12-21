//! Tracker term overrides, sightings and daily query caps
//! (`Mydia.Indexers.TrackerRules`, `TrackerSightings`, `TrackerLimits`).
//!
//! Stale detection treats a tracker with a sighting or a grab inside the
//! 30-day window as fresh, as `TrackerSightings` does.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use mydia_db::Db;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::configs::{ConfigStore, TrackerRuleRecord};
use crate::entities::tracker_sightings;
use crate::error::IndexerError;
use crate::model::{SearchResult, TrackerTerms};

pub const WINDOW_DAYS: i64 = 30;
const WINDOW_SECONDS: i64 = WINDOW_DAYS * 86_400;

/// The staleness window's cutoff (`now - window_seconds`).
#[must_use]
pub fn window_cutoff(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::seconds(WINDOW_SECONDS)
}

/// Reported and effective tracker terms with the matching override.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerTrackerRow)]
pub struct TrackerRow {
    pub key: String,
    pub tracker: String,
    pub reported: Option<TrackerTerms>,
    pub effective: Option<TrackerTerms>,
    pub rule: Option<crate::configs::TrackerRuleView>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub stale: bool,
}

/// `TrackerRules.effective/3`: apply a rule's overrides field by field.
pub fn effective_terms(
    terms: Option<TrackerTerms>,
    tracker: Option<&str>,
    rules: &[TrackerRuleRecord],
) -> Option<TrackerTerms> {
    let Some(tracker) = tracker else {
        return terms;
    };
    let key = crate::configs::tracker_key(tracker);
    let Some(rule) = rules.iter().find(|r| r.tracker_key == key) else {
        return terms;
    };
    let mut out = terms.unwrap_or_default();
    if let Some(seed_ratio) = rule.seed_ratio {
        out.minimum_ratio = Some(seed_ratio);
    }
    if let Some(seed_time) = rule.seed_time {
        out.minimum_seed_time = Some(i64::from(seed_time) * 60);
    }
    if let Some(private) = rule.private {
        out.private = Some(private);
    }
    out.nil_if_empty()
}

fn reported_from_row(row: &tracker_sightings::Model) -> Option<TrackerTerms> {
    TrackerTerms {
        private: row.private,
        minimum_ratio: row.minimum_ratio.map(|f| f.0),
        minimum_seed_time: row.minimum_seed_time.map(i64::from),
        download_volume_factor: None,
        upload_volume_factor: None,
    }
    .nil_if_empty()
}

/// Record tracker sightings from search results (synchronously merged).
pub async fn record_sightings(
    db: &Db,
    config: &ConfigStore,
    results: &[SearchResult],
    now: DateTime<Utc>,
) -> Result<(), IndexerError> {
    let seen_at = UtcSeconds::new(now);
    let mut batched: HashMap<String, (String, Option<bool>, Option<f64>, Option<i32>)> =
        HashMap::new();
    for result in results {
        let key = crate::configs::tracker_key(&result.indexer);
        if key.is_empty() {
            continue;
        }
        let terms = result.terms.clone().unwrap_or_default();
        let entry = batched
            .entry(key)
            .or_insert_with(|| (result.indexer.trim().to_owned(), None, None, None));
        if entry.1.is_none() {
            entry.1 = terms.private;
        }
        if entry.2.is_none() {
            entry.2 = terms.minimum_ratio;
        }
        if entry.3.is_none() {
            entry.3 = terms.minimum_seed_time.map(|v| v as i32);
        }
    }
    if batched.is_empty() {
        return Ok(());
    }
    let result: Result<(), sea_orm::DbErr> = async {
        for (key, (tracker, private, ratio, seed_time)) in batched {
            let existing = tracker_sightings::Entity::find()
                .filter(tracker_sightings::Column::TrackerKey.eq(&key))
                .one(db.conn())
                .await?;
            match existing {
                Some(existing) => {
                    let mut active: tracker_sightings::ActiveModel = existing.into();
                    active.tracker = Set(tracker);
                    active.last_seen_at = Set(seen_at);
                    if let Some(private) = private {
                        active.private = Set(Some(private));
                    }
                    if let Some(ratio) = ratio {
                        active.minimum_ratio = Set(Some(DbFloat(ratio)));
                    }
                    if let Some(seed_time) = seed_time {
                        active.minimum_seed_time = Set(Some(seed_time));
                    }
                    active.update(db.conn()).await?;
                }
                None => {
                    tracker_sightings::ActiveModel {
                        id: Set(DbUuid(Uuid::new_v4())),
                        tracker: Set(tracker),
                        tracker_key: Set(key),
                        private: Set(private),
                        minimum_ratio: Set(ratio.map(DbFloat)),
                        minimum_seed_time: Set(seed_time),
                        last_seen_at: Set(seen_at),
                    }
                    .insert(db.conn())
                    .await?;
                }
            }
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, "TrackerSightings dropped a sighting batch");
    }
    let _ = config;
    Ok(())
}

/// `TrackerSightings.list_trackers/1`.
///
/// `grabbed` holds the latest grab time per tracker key inside the window,
/// resolved through the `TrackerGrabRecency` hook; a tracker grabbed recently
/// keeps its override fresh without a sighting.
pub async fn list_trackers<S: std::hash::BuildHasher>(
    db: &Db,
    config: &ConfigStore,
    now: DateTime<Utc>,
    grabbed: &HashMap<String, DateTime<Utc>, S>,
) -> Result<Vec<TrackerRow>, IndexerError> {
    let cutoff = window_cutoff(now);
    let rules = config.list_tracker_rules().await?;
    let rule_keys: HashSet<String> = rules
        .iter()
        .map(|r| crate::configs::tracker_key(&r.tracker))
        .collect();
    let rows = tracker_sightings::Entity::find().all(db.conn()).await?;
    let mut sightings: HashMap<String, tracker_sightings::Model> = HashMap::new();
    for row in rows {
        if row.last_seen_at.get() >= cutoff || rule_keys.contains(&row.tracker_key) {
            sightings.insert(row.tracker_key.clone(), row);
        }
    }
    let rules_by_key: HashMap<String, TrackerRuleRecord> = rules
        .iter()
        .cloned()
        .map(|r| (r.tracker_key.clone(), r))
        .collect();
    let mut keys: Vec<String> = sightings
        .keys()
        .filter(|key| {
            sightings
                .get(*key)
                .is_some_and(|row| row.last_seen_at.get() >= cutoff)
                || rules_by_key.contains_key(*key)
        })
        .cloned()
        .collect();
    for key in rules_by_key.keys() {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    keys.sort();
    keys.dedup();
    let mut out = Vec::new();
    for key in keys {
        let sighting = sightings.get(&key);
        let rule = rules_by_key.get(&key);
        let tracker = sighting
            .map(|s| s.tracker.clone())
            .or_else(|| rule.map(|r| r.tracker.clone()))
            .unwrap_or_else(|| key.clone());
        let reported = sighting.and_then(reported_from_row);
        let effective = effective_terms(reported.clone(), Some(&tracker), &rules);
        let stale = match rule {
            None => false,
            Some(rule) => {
                let seen_recently = sighting.is_some_and(|s| s.last_seen_at.get() >= cutoff);
                let grabbed_recently = grabbed.get(&key).is_some_and(|at| *at >= cutoff);
                let new_rule = !rule.runtime && rule.inserted_at.is_some_and(|at| at >= cutoff);
                !seen_recently && !grabbed_recently && !new_rule
            }
        };
        out.push(TrackerRow {
            key: key.clone(),
            tracker,
            reported,
            effective,
            rule: rule.cloned().map(crate::configs::TrackerRuleView::from),
            last_seen_at: sighting.map(|s| s.last_seen_at.get()),
            stale,
        });
    }
    out.sort_by(|a, b| a.tracker.to_lowercase().cmp(&b.tracker.to_lowercase()));
    Ok(out)
}
