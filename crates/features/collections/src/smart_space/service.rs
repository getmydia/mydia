//! The Smart Space service: the evaluator's inputs (Elixir
//! `SmartSpace.Loader`), `upcoming/1`, `run/1`, `last_run_at/0` and the
//! per-show keeps and overrides (`SmartSpace.Rules`).
//!
//! The inputs come from other slices' public APIs: shows, episodes and
//! files from `library`, playback rows from `streaming`, occupying
//! downloads from `downloads`, usernames from `accounts` and the last run
//! from `system`'s activity log.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use mydia_accounts::Accounts;
use mydia_config::ConfigHandle;
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_downloads::DownloadsActivity;
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use mydia_library::show_files::ShowFilter;
use mydia_library::trash::TrashReason;
use mydia_streaming::playback::Playback;
use mydia_system::System;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, Condition, ConnectionTrait,
    EntityTrait as _, IntoActiveModel as _, QueryFilter as _, QueryOrder as _,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::evaluator::{self, Rule};
use super::inputs::{
    Cleanup, Episode, FileRef, Global, Inputs, KeepLevel, KeepRef, OverrideRule, SelectedUsers,
    Show, Watch,
};
use crate::entities::{smart_space_keeps, smart_space_overrides};
use crate::settings;
use crate::{Collections, CollectionsError};

/// `@default_cap`.
pub const DEFAULT_CAP: usize = 200;
/// `@default_within_days`.
pub const DEFAULT_WITHIN_DAYS: i64 = 30;
/// `@run_types`.
const RUN_TYPES: &[&str] = &["smart_space.run", "smart_space.cleanup"];
/// `Override`'s `@modes` (`inherit` is never stored).
pub const OVERRIDE_MODES: &[&str] = &["off", "custom"];

/// The `smart_space` config section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartSpaceConfig {
    pub global: Global,
    pub selected_users: Vec<String>,
}

/// A keep target (`SmartSpace.Rules.target`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Show(Uuid),
    Season(Uuid, i32),
    Episode(Uuid, Uuid),
}

impl Target {
    fn media_item_id(self) -> Uuid {
        match self {
            Target::Show(id) | Target::Season(id, _) | Target::Episode(id, _) => id,
        }
    }
}

/// A stored keep with its show title and episode code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepView {
    pub id: Uuid,
    pub media_item_id: Uuid,
    pub title: Option<String>,
    pub season_number: Option<i32>,
    pub episode_id: Option<Uuid>,
    /// `(season, number)` of the kept episode.
    pub episode: Option<(i32, i32)>,
    pub created_by_id: Option<Uuid>,
    pub inserted_at: DateTime<Utc>,
}

/// A show's override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverrideView {
    pub media_item_id: Uuid,
    pub mode: String,
    pub unit: Option<String>,
    pub grace_days: Option<i32>,
}

/// Override form values (`Override.changeset/2`'s cast fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverrideAttrs {
    /// `inherit`, `off` or `custom`.
    pub mode: Option<String>,
    pub unit: Option<String>,
    pub grace_days: Option<i64>,
}

/// Summary of one `SmartSpace::run` execution (`Mydia.SmartSpace.summary`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunSummary {
    pub cleanups: usize,
    pub files: usize,
    pub failed: usize,
    pub bytes: u64,
    pub capped: bool,
}

/// Outcome of `SmartSpace::run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    Completed(RunSummary),
    Misconfigured,
}

/// The Smart Space service. Cheap to clone.
#[derive(Clone)]
pub struct SmartSpace {
    collections: Collections,
    config: ConfigHandle,
    playback: Playback,
    downloads: DownloadsActivity,
    accounts: Accounts,
    system: System,
    events: EventBus,
}

fn upstream(e: impl std::fmt::Display) -> CollectionsError {
    CollectionsError::Upstream(e.to_string())
}

impl SmartSpace {
    /// The service over the server's state.
    pub fn from_state(state: &AppState) -> Self {
        Self {
            collections: Collections::from_state(state),
            config: state.config.clone(),
            playback: Playback::from_state(state),
            downloads: DownloadsActivity::new(state.db.clone()),
            accounts: Accounts::new(state.db.clone(), state.clock.clone(), state.events.clone()),
            system: System::new(state.db.clone(), state.clock.clone()),
            events: state.events.clone(),
        }
    }

    /// `Mydia.Config.get().smart_space`.
    pub fn config(&self) -> SmartSpaceConfig {
        let cfg = self.config.current();
        let text = |def| {
            cfg.typed(def)
                .and_then(|v: Value| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        };
        SmartSpaceConfig {
            global: Global {
                enabled: cfg
                    .typed(&settings::ENABLED)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                unit: text(&settings::UNIT),
                grace_days: cfg
                    .typed(&settings::GRACE_DAYS)
                    .and_then(|v| v.as_i64())
                    .unwrap_or(7),
                watched_by: text(&settings::WATCHED_BY_SETTING),
            },
            selected_users: cfg
                .typed(&settings::SELECTED_USERS)
                .and_then(|v| {
                    v.as_array().map(|a| {
                        a.iter()
                            .filter_map(|s| s.as_str().map(str::to_owned))
                            .collect()
                    })
                })
                .unwrap_or_default(),
        }
    }

    /// Every username, for the settings card's choices.
    pub async fn usernames(&self) -> Result<Vec<String>, CollectionsError> {
        let users = self
            .accounts
            .list_users(None, None)
            .await
            .map_err(upstream)?;
        Ok(users.into_iter().filter_map(|u| u.username).collect())
    }

    async fn selected_user_ids(
        &self,
        config: &SmartSpaceConfig,
    ) -> Result<SelectedUsers, CollectionsError> {
        if config.global.watched_by != "selected" {
            return Ok(SelectedUsers::default());
        }
        let users = self
            .accounts
            .list_users(None, None)
            .await
            .map_err(upstream)?;
        let by_name: HashMap<String, Uuid> = users
            .into_iter()
            .filter_map(|u| u.username.map(|n| (n, u.id)))
            .collect();
        let ids: Option<Vec<Uuid>> = config
            .selected_users
            .iter()
            .map(|n| by_name.get(n).copied())
            .collect();
        Ok(ids.map_or(SelectedUsers::Misconfigured, SelectedUsers::Ids))
    }

    /// `Loader.load/1`: `media_item_id` narrows to one show (loaded even
    /// when the global rule is off).
    pub async fn load(
        &self,
        media_item_id: Option<Uuid>,
        config: &SmartSpaceConfig,
    ) -> Result<Inputs, CollectionsError> {
        let library = &self.collections.library;
        let overrides: HashMap<Uuid, smart_space_overrides::Model> = {
            let mut q = smart_space_overrides::Entity::find();
            if let Some(id) = media_item_id {
                q = q.filter(smart_space_overrides::Column::MediaItemId.eq(DbUuid(id)));
            }
            q.all(self.collections.db.conn())
                .await?
                .into_iter()
                .map(|o| (o.media_item_id.0, o))
                .collect()
        };
        let mode_ids = |mode: &str| -> Vec<Uuid> {
            overrides
                .values()
                .filter(|o| o.mode == mode)
                .map(|o| o.media_item_id.0)
                .collect()
        };
        let filter = match media_item_id {
            Some(id) => ShowFilter::Only(vec![id]),
            None if config.global.enabled => ShowFilter::Except(mode_ids("off")),
            None => ShowFilter::Only(mode_ids("custom")),
        };
        let items = library.tv_shows(&filter).await?;
        let ids: Vec<Uuid> = items.iter().map(|(id, _)| *id).collect();

        let mut episodes = library.show_episodes(&ids).await?;
        let episode_ids: Vec<Uuid> = episodes.values().flatten().map(|e| e.id.0).collect();
        let files = library.covering_files(&episode_ids).await?;
        let occupied = self
            .downloads
            .occupied(&ids, &episode_ids)
            .await
            .map_err(upstream)?;
        let keeps = self.keeps_by_show(&ids).await?;
        let mut watches: HashMap<Uuid, Vec<Watch>> = HashMap::new();
        let show_of: HashMap<Uuid, Uuid> = episodes
            .values()
            .flatten()
            .map(|e| (e.id.0, e.media_item_id.0))
            .collect();
        for w in self
            .playback
            .episode_watches(&episode_ids)
            .await
            .map_err(upstream)?
        {
            if let Some(show) = show_of.get(&w.episode_id) {
                watches.entry(*show).or_default().push(Watch {
                    user_id: w.user_id,
                    episode_id: w.episode_id,
                    watched: w.watched,
                    last_watched_at: w.last_watched_at,
                });
            }
        }

        let shows = items
            .into_iter()
            .map(|(id, title)| Show {
                media_item_id: id,
                title: Some(title),
                override_rule: overrides.get(&id).map(|o| OverrideRule {
                    mode: o.mode.clone(),
                    unit: o.unit.clone(),
                    grace_days: o.grace_days.map(i64::from),
                }),
                episodes: episodes
                    .remove(&id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|e| to_episode(&e, &files, &occupied.episodes))
                    .collect(),
                keeps: keeps.get(&id).cloned().unwrap_or_default(),
                watches: watches.remove(&id).unwrap_or_default(),
                in_flight_show: occupied.items.contains(&id),
            })
            .collect();

        Ok(Inputs {
            global: config.global.clone(),
            selected_user_ids: self.selected_user_ids(config).await?,
            shows,
        })
    }

    async fn keeps_by_show(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<KeepRef>>, CollectionsError> {
        let mut out: HashMap<Uuid, Vec<KeepRef>> = HashMap::new();
        for chunk in ids.chunks(500) {
            let rows = smart_space_keeps::Entity::find()
                .filter(
                    smart_space_keeps::Column::MediaItemId.is_in(chunk.iter().copied().map(DbUuid)),
                )
                .order_by_asc(smart_space_keeps::Column::InsertedAt)
                .order_by_asc(smart_space_keeps::Column::Id)
                .all(self.collections.db.conn())
                .await?;
            for k in rows {
                let keep = match (k.episode_id, k.season_number) {
                    (Some(e), _) => KeepRef {
                        level: KeepLevel::Episode,
                        season_number: None,
                        episode_id: Some(e.0),
                    },
                    (None, Some(s)) => KeepRef {
                        level: KeepLevel::Season,
                        season_number: Some(s),
                        episode_id: None,
                    },
                    (None, None) => KeepRef {
                        level: KeepLevel::Show,
                        season_number: None,
                        episode_id: None,
                    },
                };
                out.entry(k.media_item_id.0).or_default().push(keep);
            }
        }
        Ok(out)
    }

    /// `SmartSpace.upcoming/1`: cleanups eligible within `within_days`,
    /// airing judged against today.
    pub async fn upcoming(
        &self,
        within_days: i64,
        media_item_id: Option<Uuid>,
    ) -> Result<Vec<Cleanup>, CollectionsError> {
        let now = self.collections.clock.now();
        let inputs = self.load(media_item_id, &self.config()).await?;
        Ok(evaluator::eligible(
            &inputs,
            now + Duration::days(within_days),
            now.date_naive(),
        ))
    }

    /// `SmartSpace.run/1`: trashes everything eligible now, up to `cap` files
    /// (default [`DEFAULT_CAP`]).
    ///
    /// Returns [`RunOutcome::Misconfigured`] (and records a warning event) when
    /// the `"selected"` policy names users that do not resolve.
    pub async fn run(&self, cap: Option<usize>) -> Result<RunOutcome, CollectionsError> {
        let now = self.collections.clock.now();
        let cap = cap.unwrap_or(DEFAULT_CAP);
        let inputs = self.load(None, &self.config()).await?;

        if inputs.shows.is_empty() {
            return Ok(RunOutcome::Completed(RunSummary::default()));
        }
        if inputs.selected_user_ids == SelectedUsers::Misconfigured {
            self.record_event(
                "smart_space.misconfigured",
                None,
                Severity::Warning,
                json!({}),
            );
            return Ok(RunOutcome::Misconfigured);
        }

        let eligible = evaluator::eligible(&inputs, now, now.date_naive());
        let (chosen, skipped, oversized) = apply_cap(eligible, cap);
        let capped = !skipped.is_empty();
        if capped {
            let skipped_files: usize = skipped.iter().map(|c| c.file_ids.len()).sum();
            tracing::warn!(
                cap,
                skipped_cleanups = skipped.len(),
                skipped_files,
                oversized_groups = oversized,
                "Smart Space hit its per-run cap; skipped cleanups wait for a later run, \
                 oversized ones are never taken automatically"
            );
        }

        let mut summary = RunSummary {
            capped,
            ..RunSummary::default()
        };
        let mut run = RunState::default();
        for cleanup in chosen {
            self.apply_cleanup(&cleanup, &mut summary, &mut run).await?;
        }

        self.record_event(
            "smart_space.run",
            None,
            Severity::Info,
            json!({
                "cleanups": summary.cleanups,
                "files": summary.files,
                "failed": summary.failed,
                "bytes": summary.bytes,
                "capped": summary.capped,
            }),
        );
        Ok(RunOutcome::Completed(summary))
    }

    async fn apply_cleanup(
        &self,
        cleanup: &Cleanup,
        summary: &mut RunSummary,
        run: &mut RunState,
    ) -> Result<(), CollectionsError> {
        let admin = system_admin();
        let library = &self.collections.library;

        let candidate_eps: Vec<Uuid> = cleanup
            .episode_ids
            .iter()
            .copied()
            .filter(|id| !run.held.contains(id))
            .collect();

        let existing = library.episodes_by_id(&candidate_eps).await?;
        let mut unmonitored = run.unmonitored.clone();
        for (ep_id, ep) in &existing {
            if ep.monitored != Some(false) {
                unmonitored.insert(*ep_id);
                library.set_episode_monitored(&admin, *ep_id, false).await?;
            }
        }

        let batch = library
            .trash_media_files(&cleanup.file_ids, Some(TrashReason::SmartSpace))
            .await?;

        let held = failed_coverage(cleanup, &batch.failed);
        for ep_id in held.intersection(&unmonitored) {
            library.set_episode_monitored(&admin, *ep_id, true).await?;
        }

        run.unmonitored = unmonitored.difference(&held).copied().collect();
        run.held.extend(held);

        if !batch.trashed.is_empty() {
            self.record_event(
                "smart_space.cleanup",
                Some(cleanup.media_item_id),
                Severity::Info,
                json!({
                    "season_number": cleanup.season_number,
                    "episode_count": cleanup.episode_ids.len(),
                    "file_count": batch.trashed.len(),
                    "bytes": batch.bytes,
                }),
            );
            summary.cleanups += 1;
        }
        summary.files += batch.trashed.len();
        summary.failed += batch.failed.len();
        summary.bytes += batch.bytes;
        Ok(())
    }

    fn record_event(
        &self,
        kind: &str,
        resource_id: Option<Uuid>,
        severity: Severity,
        metadata: Value,
    ) {
        self.events.publish(ActivityRecord {
            category: "media".to_owned(),
            kind: kind.to_owned(),
            actor_type: Some("job".to_owned()),
            actor_id: Some("smart_space".to_owned()),
            resource_type: resource_id.map(|_| "media_item".to_owned()),
            resource_id,
            severity,
            metadata,
        });
    }

    /// A show's effective rule (the show page's Smart Space card).
    pub async fn effective_rule(
        &self,
        media_item_id: Uuid,
    ) -> Result<Option<Rule>, CollectionsError> {
        let inputs = self.load(Some(media_item_id), &self.config()).await?;
        Ok(inputs
            .shows
            .first()
            .and_then(|show| evaluator::effective_rule(&inputs, show)))
    }

    /// `SmartSpace.last_run_at/0`.
    pub async fn last_run_at(&self) -> Result<Option<DateTime<Utc>>, CollectionsError> {
        self.system.last_event_at(RUN_TYPES).await.map_err(upstream)
    }

    /// The admin page's `rule_enabled?/0`: the global rule is on, or a
    /// show has a custom override.
    pub async fn rule_enabled(&self) -> Result<bool, CollectionsError> {
        if self.config().global.enabled {
            return Ok(true);
        }
        let custom = smart_space_overrides::Entity::find()
            .filter(smart_space_overrides::Column::Mode.eq("custom"))
            .one(self.collections.db.conn())
            .await?;
        Ok(custom.is_some())
    }

    /// `(season, number)` of each of `ids`.
    pub async fn episode_codes(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (i32, i32)>, CollectionsError> {
        Ok(self
            .collections
            .library
            .episodes_by_id(ids)
            .await?
            .into_iter()
            .map(|(id, e)| (id, (e.season_number, e.episode_number)))
            .collect())
    }

    // ---- Rules: overrides ----

    /// `Rules.get_override/1`.
    pub async fn get_override(
        &self,
        media_item_id: Uuid,
    ) -> Result<Option<OverrideView>, CollectionsError> {
        Ok(smart_space_overrides::Entity::find()
            .filter(smart_space_overrides::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .one(self.collections.db.conn())
            .await?
            .map(override_view))
    }

    /// `Rules.list_overrides/0`.
    pub async fn list_overrides(&self) -> Result<Vec<OverrideView>, CollectionsError> {
        Ok(smart_space_overrides::Entity::find()
            .all(self.collections.db.conn())
            .await?
            .into_iter()
            .map(override_view)
            .collect())
    }

    /// `Rules.put_override/2`: `inherit` deletes the row (`Ok(None)`);
    /// otherwise upserts it after `Override.changeset/2`'s checks on the
    /// resulting row (a field absent from the attrs keeps what the row holds,
    /// and a blank unit casts to nil as Ecto's `cast/4` does).
    pub async fn put_override(
        &self,
        media_item_id: Uuid,
        attrs: OverrideAttrs,
    ) -> Result<Option<OverrideView>, CollectionsError> {
        let db = self.collections.db.conn();
        if attrs.mode.as_deref() == Some("inherit") {
            smart_space_overrides::Entity::delete_many()
                .filter(smart_space_overrides::Column::MediaItemId.eq(DbUuid(media_item_id)))
                .exec(db)
                .await?;
            return Ok(None);
        }
        let existing = smart_space_overrides::Entity::find()
            .filter(smart_space_overrides::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .one(db)
            .await?;
        let mode = attrs
            .mode
            .clone()
            .or_else(|| existing.as_ref().map(|o| o.mode.clone()));
        // `Override.changeset/2` casts the attrs onto the existing row, so a
        // field absent from them keeps the row's value and a blank string
        // casts to nil; the checks then run on the resulting row. A custom
        // rule needs both unit and grace, whether sent or already stored.
        let unit = match attrs.unit.as_deref() {
            Some("") => None,
            Some(u) => Some(u.to_owned()),
            None => existing.as_ref().and_then(|o| o.unit.clone()),
        };
        let grace = attrs
            .grace_days
            .or_else(|| existing.as_ref().and_then(|o| o.grace_days.map(i64::from)));
        let mut errors = override_errors(mode.as_deref(), unit.as_deref(), grace);
        if errors.is_empty() && !self.is_tv_show(media_item_id).await? {
            errors.push(("media_item_id".to_owned(), "must be a TV show".to_owned()));
        }
        if !errors.is_empty() {
            return Err(CollectionsError::Validation(errors));
        }
        let now = UtcSeconds::from(self.collections.clock.now());
        let grace = grace.map(|g| i32::try_from(g).unwrap_or(i32::MAX));
        let row = match existing {
            Some(row) => {
                let mut am = row.into_active_model();
                am.mode = Set(mode.unwrap_or_default());
                am.unit = Set(unit);
                am.grace_days = Set(grace);
                am.updated_at = Set(now);
                am.update(db).await?
            }
            None => {
                smart_space_overrides::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    media_item_id: Set(DbUuid(media_item_id)),
                    mode: Set(mode.unwrap_or_default()),
                    unit: Set(unit),
                    grace_days: Set(grace),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(db)
                .await?
            }
        };
        Ok(Some(override_view(row)))
    }

    async fn is_tv_show(&self, id: Uuid) -> Result<bool, CollectionsError> {
        self.collections.is_tv_show(id).await
    }

    // ---- Rules: keeps ----

    /// `Rules.keep/2`: idempotent; an invalid target is
    /// [`CollectionsError::InvalidTarget`].
    pub async fn keep(
        &self,
        target: Target,
        user: Option<Uuid>,
    ) -> Result<KeepView, CollectionsError> {
        self.collections.keep(target, user).await
    }

    /// `Rules.carry_episode_keeps_to_seasons/1`: turns each episode keep of
    /// a show into a season keep for that episode's season, unless the
    /// season is already kept. Returns how many season keeps were inserted;
    /// the first failed insert aborts the rest (a caller inside a provider
    /// switch transaction rolls the switch back).
    pub async fn carry_episode_keeps_to_seasons(
        &self,
        media_item_id: Uuid,
    ) -> Result<usize, CollectionsError> {
        self.collections
            .carry_episode_keeps_to_seasons_on(self.collections.db.conn(), media_item_id)
            .await
    }

    /// `Rules.unkeep/1`: a missing keep is fine.
    pub async fn unkeep(&self, target: Target) -> Result<(), CollectionsError> {
        smart_space_keeps::Entity::delete_many()
            .filter(keep_condition(target))
            .exec(self.collections.db.conn())
            .await?;
        Ok(())
    }

    /// Removes the keep with `id`, if any (the admin page's unkeep).
    pub async fn unkeep_id(&self, id: Uuid) -> Result<(), CollectionsError> {
        smart_space_keeps::Entity::delete_by_id(DbUuid(id))
            .exec(self.collections.db.conn())
            .await?;
        Ok(())
    }

    /// `Rules.list_keeps/1`, oldest first, with titles and episode codes.
    pub async fn list_keeps(
        &self,
        media_item_id: Option<Uuid>,
    ) -> Result<Vec<KeepView>, CollectionsError> {
        let mut q = smart_space_keeps::Entity::find()
            .order_by_asc(smart_space_keeps::Column::InsertedAt)
            .order_by_asc(smart_space_keeps::Column::Id);
        if let Some(id) = media_item_id {
            q = q.filter(smart_space_keeps::Column::MediaItemId.eq(DbUuid(id)));
        }
        let rows = q.all(self.collections.db.conn()).await?;
        let shows: Vec<Uuid> = rows
            .iter()
            .map(|k| k.media_item_id.0)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let titles: HashMap<Uuid, String> = self
            .collections
            .library
            .tv_shows(&ShowFilter::Only(shows))
            .await?
            .into_iter()
            .collect();
        let episode_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|k| k.episode_id.map(|e| e.0))
            .collect();
        let codes = self.episode_codes(&episode_ids).await?;
        Ok(rows
            .into_iter()
            .map(|k| to_keep_view(&k, &titles, &codes))
            .collect())
    }
}

impl Collections {
    async fn is_tv_show(&self, id: Uuid) -> Result<bool, CollectionsError> {
        Ok(!self
            .library
            .tv_shows(&ShowFilter::Only(vec![id]))
            .await?
            .is_empty())
    }

    /// `Rules.keep/2`: idempotent; an invalid target is
    /// [`CollectionsError::InvalidTarget`].
    pub(crate) async fn keep(
        &self,
        target: Target,
        user: Option<Uuid>,
    ) -> Result<KeepView, CollectionsError> {
        if !self.valid_keep_target(target).await? {
            return Err(CollectionsError::InvalidTarget);
        }
        if let Some(found) = self.find_keep(target).await? {
            return self.keep_view(found).await;
        }
        let (season_number, episode_id) = match target {
            Target::Show(_) => (None, None),
            Target::Season(_, s) => (Some(s), None),
            Target::Episode(_, e) => (None, Some(DbUuid(e))),
        };
        let inserted = smart_space_keeps::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            media_item_id: Set(DbUuid(target.media_item_id())),
            season_number: Set(season_number),
            episode_id: Set(episode_id),
            created_by_id: Set(user.map(DbUuid)),
            inserted_at: Set(UtcSeconds::from(self.clock.now())),
        }
        .insert(self.db.conn())
        .await;
        match inserted {
            Ok(row) => self.keep_view(row).await,
            // A concurrent keep won the unique index: return its row.
            Err(err) => match self.find_keep(target).await? {
                Some(row) => self.keep_view(row).await,
                None => Err(err.into()),
            },
        }
    }

    async fn valid_keep_target(&self, target: Target) -> Result<bool, CollectionsError> {
        let show = target.media_item_id();
        if !self.is_tv_show(show).await? {
            return Ok(false);
        }
        Ok(match target {
            Target::Show(_) => true,
            Target::Season(_, season) => self
                .library
                .show_episodes(&[show])
                .await?
                .get(&show)
                .is_some_and(|eps| eps.iter().any(|e| e.season_number == season)),
            Target::Episode(_, episode) => self
                .library
                .episodes_by_id(&[episode])
                .await?
                .get(&episode)
                .is_some_and(|e| e.media_item_id.0 == show),
        })
    }

    async fn find_keep(
        &self,
        target: Target,
    ) -> Result<Option<smart_space_keeps::Model>, CollectionsError> {
        Ok(smart_space_keeps::Entity::find()
            .filter(keep_condition(target))
            .one(self.db.conn())
            .await?)
    }

    async fn keep_view(&self, k: smart_space_keeps::Model) -> Result<KeepView, CollectionsError> {
        let titles: HashMap<Uuid, String> = self
            .library
            .tv_shows(&ShowFilter::Only(vec![k.media_item_id.0]))
            .await?
            .into_iter()
            .collect();
        let codes = match k.episode_id {
            Some(e) => self
                .library
                .episodes_by_id(&[e.0])
                .await?
                .into_iter()
                .map(|(id, e)| (id, (e.season_number, e.episode_number)))
                .collect(),
            None => HashMap::new(),
        };
        Ok(to_keep_view(&k, &titles, &codes))
    }
}

fn keep_condition(target: Target) -> Condition {
    let by_show = smart_space_keeps::Column::MediaItemId.eq(DbUuid(target.media_item_id()));
    match target {
        Target::Show(_) => Condition::all()
            .add(by_show)
            .add(smart_space_keeps::Column::SeasonNumber.is_null())
            .add(smart_space_keeps::Column::EpisodeId.is_null()),
        Target::Season(_, s) => Condition::all()
            .add(by_show)
            .add(smart_space_keeps::Column::SeasonNumber.eq(s)),
        Target::Episode(_, e) => Condition::all()
            .add(by_show)
            .add(smart_space_keeps::Column::EpisodeId.eq(DbUuid(e))),
    }
}

fn to_keep_view(
    k: &smart_space_keeps::Model,
    titles: &HashMap<Uuid, String>,
    codes: &HashMap<Uuid, (i32, i32)>,
) -> KeepView {
    KeepView {
        id: k.id.0,
        media_item_id: k.media_item_id.0,
        title: titles.get(&k.media_item_id.0).cloned(),
        season_number: k.season_number,
        episode_id: k.episode_id.map(|e| e.0),
        episode: k.episode_id.and_then(|e| codes.get(&e.0).copied()),
        created_by_id: k.created_by_id.map(|u| u.0),
        inserted_at: k.inserted_at.get(),
    }
}

fn to_episode(
    e: &mydia_library::entities::episodes::Model,
    files: &HashMap<Uuid, Vec<mydia_library::show_files::CoveringFile>>,
    occupied: &HashSet<Uuid>,
) -> Episode {
    Episode {
        id: e.id.0,
        season_number: e.season_number,
        episode_number: Some(e.episode_number),
        air_date: e.air_date.map(|d| d.0),
        files: files
            .get(&e.id.0)
            .map(|fs| {
                fs.iter()
                    .map(|f| FileRef {
                        id: f.id,
                        size: f.size,
                        episode_ids: f.episode_ids.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        monitored: e.monitored != Some(false),
        in_flight: occupied.contains(&e.id.0),
    }
}

fn override_view(o: smart_space_overrides::Model) -> OverrideView {
    OverrideView {
        media_item_id: o.media_item_id.0,
        mode: o.mode,
        unit: o.unit,
        grace_days: o.grace_days,
    }
}

/// `Override.changeset/2`'s validations, in Ecto's order.
fn override_errors(
    mode: Option<&str>,
    unit: Option<&str>,
    grace: Option<i64>,
) -> Vec<(String, String)> {
    let mut errors = Vec::new();
    let err = |f: &str, m: &str| (f.to_owned(), m.to_owned());
    match mode {
        None | Some("") => errors.push(err("mode", "can't be blank")),
        Some(m) if !OVERRIDE_MODES.contains(&m) => errors.push(err("mode", "is invalid")),
        Some(_) => {}
    }
    if let Some(u) = unit
        && !settings::UNITS.contains(&u)
    {
        errors.push(err("unit", "is invalid"));
    }
    if grace.is_some_and(|g| g < 0) {
        errors.push(err("grace_days", "must be greater than or equal to 0"));
    }
    if mode == Some("custom") {
        if unit.is_none_or(str::is_empty) {
            errors.push(err("unit", "can't be blank"));
        }
        if grace.is_none() {
            errors.push(err("grace_days", "can't be blank"));
        }
    }
    errors
}

#[derive(Default)]
struct RunState {
    unmonitored: HashSet<Uuid>,
    held: HashSet<Uuid>,
}

fn system_admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

fn failed_coverage(cleanup: &Cleanup, failed: &[(Uuid, String)]) -> HashSet<Uuid> {
    let by_id: HashMap<Uuid, &[Uuid]> = cleanup
        .files
        .iter()
        .map(|f| (f.id, f.episode_ids.as_slice()))
        .collect();
    let mut out = HashSet::new();
    for (file_id, _) in failed {
        if let Some(eps) = by_id.get(file_id) {
            out.extend(eps.iter().copied());
        }
    }
    out
}

/// Connected groups of cleanups sharing an episode, ordered by earliest
/// member. Cleanups exceeding `cap` are skipped whole (never split); a later
/// smaller group can still fit.
fn apply_cap(cleanups: Vec<Cleanup>, cap: usize) -> (Vec<Cleanup>, Vec<Cleanup>, usize) {
    struct Group {
        members: Vec<(usize, Cleanup)>,
        episodes: HashSet<Uuid>,
    }

    let mut groups: Vec<Group> = Vec::new();
    for (idx, cleanup) in cleanups.into_iter().enumerate() {
        let eps: HashSet<Uuid> = cleanup.episode_ids.iter().copied().collect();
        let (touching, rest): (Vec<_>, Vec<_>) = groups
            .into_iter()
            .partition(|g| !g.episodes.is_disjoint(&eps));
        let mut merged = Group {
            members: vec![(idx, cleanup)],
            episodes: eps,
        };
        for g in touching {
            merged.members.extend(g.members);
            merged.episodes.extend(g.episodes);
        }
        merged.members.sort_by_key(|(i, _)| *i);
        groups = rest;
        groups.push(merged);
    }
    groups.sort_by_key(|g| g.members.first().map_or(usize::MAX, |(i, _)| *i));

    let group_files =
        |g: &Group| -> usize { g.members.iter().map(|(_, c)| c.file_ids.len()).sum() };
    let oversized = groups.iter().filter(|g| group_files(g) > cap).count();

    let mut total = 0usize;
    let mut chosen = Vec::new();
    let mut skipped = Vec::new();
    for group in groups {
        let count = group_files(&group);
        if total + count <= cap {
            total += count;
            chosen.extend(group.members);
        } else {
            skipped.extend(group.members);
        }
    }
    chosen.sort_by_key(|(i, _)| *i);
    skipped.sort_by_key(|(i, _)| *i);
    (
        chosen.into_iter().map(|(_, c)| c).collect(),
        skipped.into_iter().map(|(_, c)| c).collect(),
        oversized,
    )
}

impl Collections {
    /// [`SmartSpace::carry_episode_keeps_to_seasons`] over `conn`, so the
    /// library's provider switch can run it inside its own transaction.
    pub(crate) async fn carry_episode_keeps_to_seasons_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        media_item_id: Uuid,
    ) -> Result<usize, CollectionsError> {
        let rows = smart_space_keeps::Entity::find()
            .filter(smart_space_keeps::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .order_by_asc(smart_space_keeps::Column::InsertedAt)
            .order_by_asc(smart_space_keeps::Column::Id)
            .all(conn)
            .await?;
        let mut seen_seasons: HashSet<i32> = rows.iter().filter_map(|k| k.season_number).collect();
        let episode_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|k| k.episode_id.map(|e| e.0))
            .collect();
        if episode_ids.is_empty() {
            return Ok(0);
        }
        let episodes = self.library.episodes_by_id_on(conn, &episode_ids).await?;
        let mut added = 0usize;
        for row in rows {
            let Some(episode_id) = row.episode_id else {
                continue;
            };
            let Some(season) = episodes.get(&episode_id.0).map(|e| e.season_number) else {
                continue;
            };
            if !seen_seasons.insert(season) {
                continue;
            }
            let now = UtcSeconds::from(self.clock.now());
            smart_space_keeps::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                media_item_id: Set(DbUuid(media_item_id)),
                season_number: Set(Some(season)),
                episode_id: Set(None),
                created_by_id: Set(row.created_by_id),
                inserted_at: Set(now),
            }
            .insert(conn)
            .await?;
            added += 1;
        }
        Ok(added)
    }
}
