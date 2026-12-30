//! Monitoring and category edits from the detail page and the listing's
//! batch actions: ports of `Mydia.Media.Monitoring`, `Categorization` and
//! `BulkWrites.update_media_items_monitored/4`.
//!
//! Every edit needs [`Principal::can_edit_media`] (else `Forbidden`) and an
//! item `p` may see (else `NotFound`, so a restricted user cannot learn that
//! a hidden item exists). Writes run in one transaction; events are
//! published after it commits. An item edit that changes one of Elixir's
//! `@audited_media_item_fields` publishes an [`ActivityRecord`] in the shape
//! of `Events.media_item_updated/5`.

use std::collections::HashSet;

use mydia_core::auth::{AuthMethod, Principal};
use mydia_db::DbError;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_events::{Audience, Event};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, DatabaseTransaction, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::add::aired_key;
use crate::detail::episode_files;
use crate::entities::{episodes, media_items};
use crate::item_settings::normalize_audio_choice;
use crate::new_episodes::Aired;
use crate::{Library, LibraryError, scope};

/// `MediaCategory.all/0`.
pub const CATEGORIES: &[&str] = &[
    "movie",
    "anime_movie",
    "cartoon_movie",
    "tv_show",
    "anime_series",
    "cartoon_series",
];

/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;

/// An item, or its episodes, changed. Everyone may see it; clients refetch
/// what they show of the item (and see only what they may).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemUpdated {
    pub id: Uuid,
}

impl Event for ItemUpdated {
    const TOPIC: &'static str = "library.item_updated";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// What happens to episodes listed later (`media_items.monitor_new_seasons`).
/// `Future` and `FirstEpisode` are not in Elixir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryNewSeasons)]
pub enum NewSeasons {
    /// New seasons are monitored; a new episode of a listed season follows it.
    All,
    /// New seasons are not monitored; a new episode of a listed season follows it.
    None,
    /// Every episode that airs from now on is monitored, whatever its season.
    Future,
    /// As `None`, and the first season takes no more episodes either.
    FirstEpisode,
}

impl NewSeasons {
    pub fn as_str(self) -> &'static str {
        match self {
            NewSeasons::All => "all",
            NewSeasons::None => "none",
            NewSeasons::Future => "future",
            NewSeasons::FirstEpisode => "first_episode",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<NewSeasons> {
        [
            NewSeasons::All,
            NewSeasons::None,
            NewSeasons::Future,
            NewSeasons::FirstEpisode,
        ]
        .into_iter()
        .find(|mode| mode.as_str() == value)
    }

    /// The mode of a stored column: `NULL` is `all`, and an unknown value
    /// monitors no new season, as in Elixir.
    pub(crate) fn stored(value: Option<&str>) -> NewSeasons {
        value.map_or(NewSeasons::All, |v| {
            NewSeasons::parse(v).unwrap_or(NewSeasons::None)
        })
    }
}

/// Elixir `Monitoring.@monitoring_presets`. Every preset but `none` leaves
/// season 0 (specials) unmonitored. `FirstEpisode` is not in Elixir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryMonitoringPreset)]
pub enum MonitoringPreset {
    /// Every episode.
    All,
    /// Episodes without files, or not aired yet.
    Missing,
    /// Episodes with files.
    Existing,
    /// Episodes not aired yet, and every episode announced later.
    Future,
    /// The first episode alone.
    FirstEpisode,
    /// Nothing.
    None,
}

impl MonitoringPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            MonitoringPreset::All => "all",
            MonitoringPreset::Missing => "missing",
            MonitoringPreset::Existing => "existing",
            MonitoringPreset::Future => "future",
            MonitoringPreset::FirstEpisode => "first_episode",
            MonitoringPreset::None => "none",
        }
    }

    /// What `current` becomes once this preset is applied. `Future` and
    /// `FirstEpisode` bring their own mode, and the other presets leave it for
    /// the plain one closest to what they ask; `all` and `none` are the user's
    /// own choice and stay, as in Elixir.
    fn new_seasons(self, current: NewSeasons) -> NewSeasons {
        match (self, current) {
            (MonitoringPreset::Future, _) => NewSeasons::Future,
            (MonitoringPreset::FirstEpisode, _) => NewSeasons::FirstEpisode,
            (MonitoringPreset::All | MonitoringPreset::Missing, NewSeasons::Future) => {
                NewSeasons::All
            }
            (_, NewSeasons::Future | NewSeasons::FirstEpisode) => NewSeasons::None,
            (_, current) => current,
        }
    }
}

/// Item fields to set; `None` leaves a field unchanged. Setting `category`
/// also sets `category_override` to `category_override` (default `true`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemChanges {
    pub monitored: Option<bool>,
    pub monitor_new_seasons: Option<NewSeasons>,
    pub category: Option<String>,
    /// With `category`: whether to lock it against reclassification; `None` locks.
    pub category_override: Option<bool>,
    pub settings: DownloadSettings,
}

/// What the item's next downloads follow; the outer `None` leaves a field
/// unchanged and `Some(None)` returns it to the server default. Not among
/// Elixir's audited fields, so a change records no history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadSettings {
    pub quality_profile_id: Option<Option<Uuid>>,
    pub library_path_id: Option<Option<Uuid>>,
    /// One of `MINIMUM_AVAILABILITY_LEVELS`.
    pub minimum_availability: Option<Option<String>>,
    /// `original` or a language code.
    pub download_audio_language: Option<Option<String>>,
}

impl DownloadSettings {
    fn apply(&self, row: &mut media_items::Model) {
        if let Some(id) = self.quality_profile_id {
            row.quality_profile_id = id.map(DbUuid);
        }
        if let Some(id) = self.library_path_id {
            row.library_path_id = id.map(DbUuid);
        }
        if let Some(level) = &self.minimum_availability {
            row.minimum_availability.clone_from(level);
        }
        if let Some(language) = &self.download_audio_language {
            row.download_audio_language.clone_from(language);
        }
    }
}

/// The audited fields this module writes, in Elixir's order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Audited {
    monitored: Option<bool>,
    monitor_new_seasons: Option<String>,
    category: Option<String>,
    category_override: bool,
}

impl Audited {
    fn of(m: &media_items::Model) -> Audited {
        Audited {
            monitored: m.monitored,
            monitor_new_seasons: m.monitor_new_seasons.clone(),
            category: m.category.clone(),
            category_override: m.category_override,
        }
    }

    /// `ItemWrites.extract_meaningful_changes/2` over `fields`, serialised
    /// as `Events.serialize_change_value/1` writes a `%{old: _, new: _}`
    /// change: `{"old": _, "new": _}`.
    fn changes_in(&self, new: &Audited, fields: &[&str]) -> Map<String, Value> {
        let mut all = self.changes(new);
        all.retain(|k, _| fields.contains(&k.as_str()));
        all
    }

    /// Every changed field (see [`Audited::changes_in`]).
    fn changes(&self, new: &Audited) -> Map<String, Value> {
        let mut out = Map::new();
        let mut put = |field: &str, old: Value, new: Value| {
            if old != new {
                out.insert(field.to_owned(), json!({"old": old, "new": new}));
            }
        };
        put("monitored", json!(self.monitored), json!(new.monitored));
        put(
            "monitor_new_seasons",
            json!(self.monitor_new_seasons),
            json!(new.monitor_new_seasons),
        );
        put("category", json!(self.category), json!(new.category));
        put(
            "category_override",
            json!(self.category_override),
            json!(new.category_override),
        );
        out
    }
}

/// What an item edit does to the audited fields.
#[derive(Clone)]
enum ItemEdit {
    Changes(ItemChanges),
    ResetCategory,
}

impl ItemEdit {
    fn apply(&self, a: &mut Audited, item: &media_items::Model) {
        match self {
            ItemEdit::Changes(c) => {
                if let Some(m) = c.monitored {
                    a.monitored = Some(m);
                }
                if let Some(n) = c.monitor_new_seasons {
                    a.monitor_new_seasons = Some(n.as_str().to_owned());
                }
                if let Some(cat) = &c.category {
                    a.category = Some(cat.clone());
                    a.category_override = c.category_override.unwrap_or(true);
                }
            }
            // `CategoryEvents.reset_category_to_auto/2`: classify from the
            // current metadata and clear the override, as Elixir's
            // `update_category(scope, item, CategoryClassifier.classify(item), override: false)`.
            ItemEdit::ResetCategory => {
                a.category = Some(
                    crate::maintenance::reclassify::classify(
                        &item.r#type,
                        item.metadata.as_deref(),
                    )
                    .to_owned(),
                );
                a.category_override = false;
            }
        }
    }
}

/// The activity actor for `p` (`Mydia.LibraryApi.Principal.actor_opts/1`):
/// the user, or `system`/`library_api_key` for the Library API's environment
/// key, which has no user.
pub(crate) fn actor_type(p: &Principal) -> &'static str {
    if p.method == AuthMethod::LibraryEnvKey {
        "system"
    } else {
        "user"
    }
}

fn actor_id(p: &Principal) -> String {
    if p.method == AuthMethod::LibraryEnvKey {
        "library_api_key".to_owned()
    } else {
        p.user_id.to_string()
    }
}

fn require_editor(p: &Principal) -> Result<(), LibraryError> {
    if p.can_edit_media() {
        Ok(())
    } else {
        Err(LibraryError::Forbidden)
    }
}

async fn write_new_seasons(
    txn: &DatabaseTransaction,
    id: Uuid,
    mode: NewSeasons,
    now: UtcSeconds,
) -> Result<(), DbError> {
    media_items::Entity::update_many()
        .col_expr(
            media_items::Column::MonitorNewSeasons,
            Expr::value(Some(mode.as_str().to_owned())),
        )
        .col_expr(media_items::Column::UpdatedAt, Expr::value(now))
        .filter(media_items::Column::Id.eq(DbUuid(id)))
        .exec(txn)
        .await?;
    Ok(())
}

/// Lets a season set by hand decide over the `future` and `first_episode`
/// modes, which otherwise overrule it for episodes listed later: turning the
/// newest season off means its next episodes too, and turning the first one on
/// means the rest of it.
async fn follow_season_choice(
    txn: &DatabaseTransaction,
    id: Uuid,
    season: i32,
    monitored: bool,
    now: UtcSeconds,
) -> Result<(), DbError> {
    let Some(show) = media_items::Entity::find_by_id(DbUuid(id)).one(txn).await? else {
        return Ok(());
    };
    let current = NewSeasons::stored(show.monitor_new_seasons.as_deref());
    let (edge, mode) = match (current, monitored) {
        (NewSeasons::Future, false) => (episodes::Column::SeasonNumber.max(), NewSeasons::All),
        (NewSeasons::FirstEpisode, true) => {
            (episodes::Column::SeasonNumber.min(), NewSeasons::None)
        }
        _ => return Ok(()),
    };
    let edge: Option<i32> = episodes::Entity::find()
        .select_only()
        .column_as(edge, "edge")
        .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
        .filter(episodes::Column::SeasonNumber.gt(0))
        .into_tuple::<Option<i32>>()
        .one(txn)
        .await?
        .flatten();
    if edge == Some(season) {
        write_new_seasons(txn, id, mode, now).await?;
    }
    Ok(())
}

/// Writes `new` over `row`'s audited fields (and `updated_at`) when they
/// differ; returns the saved row.
async fn save(
    txn: &DatabaseTransaction,
    row: media_items::Model,
    new: &Audited,
    settings: &DownloadSettings,
    now: UtcSeconds,
) -> Result<media_items::Model, DbError> {
    let mut wanted = row.clone();
    settings.apply(&mut wanted);
    let mut am = row.into_active_model();
    am.quality_profile_id = Set(wanted.quality_profile_id);
    am.library_path_id = Set(wanted.library_path_id);
    am.minimum_availability = Set(wanted.minimum_availability);
    am.download_audio_language = Set(wanted.download_audio_language);
    am.monitored = Set(new.monitored);
    am.monitor_new_seasons = Set(new.monitor_new_seasons.clone());
    am.category = Set(new.category.clone());
    am.category_override = Set(new.category_override);
    am.updated_at = Set(now);
    Ok(am.update(txn).await?)
}

impl Library {
    fn publish<E: Event>(&self, event: E) {
        self.events.publish(event);
    }

    /// `Events.media_item_updated/5` with actor `user`/`p`.
    pub(crate) fn audit(
        &self,
        p: &Principal,
        item: &media_items::Model,
        reason: &str,
        changes: Map<String, Value>,
    ) {
        self.audit_as(actor_type(p), &actor_id(p), item, reason, changes);
    }

    pub(crate) fn audit_as(
        &self,
        actor_type: &str,
        actor_id: &str,
        item: &media_items::Model,
        reason: &str,
        changes: Map<String, Value>,
    ) {
        let mut metadata = Map::new();
        metadata.insert("title".into(), json!(item.title));
        metadata.insert("media_type".into(), json!(item.r#type));
        metadata.insert("reason".into(), json!(reason));
        if !changes.is_empty() {
            metadata.insert("changes".into(), Value::Object(changes));
        }
        self.record_as(actor_type, actor_id, item, "media_item.updated", metadata);
    }

    /// An `ActivityRecord` of category `media` about `item`, actor
    /// `user`/`p`.
    fn record_as(
        &self,
        actor_type: &str,
        actor_id: &str,
        item: &media_items::Model,
        kind: &str,
        metadata: Map<String, Value>,
    ) {
        self.publish(ActivityRecord {
            category: "media".into(),
            kind: kind.into(),
            actor_type: Some(actor_type.into()),
            actor_id: Some(actor_id.to_owned()),
            resource_type: Some("media_item".into()),
            resource_id: Some(item.id.0),
            severity: Severity::Info,
            metadata: Value::Object(metadata),
        });
    }

    async fn edit_item(
        &self,
        p: &Principal,
        id: Uuid,
        mut edit: ItemEdit,
        monitored_actor: Option<(&'static str, &'static str)>,
    ) -> Result<(), LibraryError> {
        require_editor(p)?;
        if let ItemEdit::Changes(changes) = &mut edit {
            let settings = &mut changes.settings;
            if let Some(Some(choice)) = &settings.download_audio_language {
                settings.download_audio_language = Some(normalize_audio_choice(choice)?);
            }
            self.check_download_settings(
                settings.quality_profile_id.flatten(),
                settings.library_path_id.flatten(),
                settings
                    .minimum_availability
                    .as_ref()
                    .and_then(Option::as_deref),
            )
            .await?;
        }
        if let ItemEdit::Changes(ItemChanges {
            category: Some(cat),
            ..
        }) = &edit
            && !CATEGORIES.contains(&cat.as_str())
        {
            return Err(LibraryError::Invalid(
                "category is not a valid category".into(),
            ));
        }
        let now = UtcSeconds::new(self.clock.now());
        let p2 = p.clone();
        // `set_monitor_new_seasons/2` writes the row (an `update_all`) and
        // its event even when the value is unchanged.
        let always = matches!(
            &edit,
            ItemEdit::Changes(ItemChanges {
                monitor_new_seasons: Some(_),
                ..
            })
        );
        let applied = edit.clone();
        let outcome = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) =
                        scope::restrict(media_items::Entity::find_by_id(DbUuid(id)), &p2)
                            .one(txn)
                            .await?
                    else {
                        return Ok(None);
                    };
                    let old = Audited::of(&row);
                    let mut new = old.clone();
                    applied.apply(&mut new, &row);
                    let settings = match &applied {
                        ItemEdit::Changes(c) => c.settings.clone(),
                        ItemEdit::ResetCategory => DownloadSettings::default(),
                    };
                    let mut wanted = row.clone();
                    settings.apply(&mut wanted);
                    if old == new && wanted == row && !always {
                        return Ok(Some((row, old, new, false, false)));
                    }
                    let audio = wanted.download_audio_language != row.download_audio_language;
                    let saved = save(txn, row, &new, &settings, now).await?;
                    Ok(Some((saved, old, new, true, audio)))
                })
            })
            .await?;
        let (item, old, new, wrote, audio_changed) = outcome.ok_or(LibraryError::NotFound)?;
        if audio_changed {
            self.audio_preference_changed(id).await?;
        }
        self.audit_item_edit(p, &item, &edit, &old, &new, monitored_actor);
        if wrote {
            self.publish(ItemUpdated { id });
        }
        Ok(())
    }

    /// The records Elixir's show page actions write for this edit, one per
    /// action, each with its own reason (Elixir has no edit that changes
    /// several of these at once; `Jobs.MonitoringRepair` reads the
    /// monitoring reasons back):
    /// - `monitored`: `Monitoring enabled` / `Monitoring disabled`
    ///   (`EpisodeEvents.toggle_monitored/2`), with its change;
    /// - `monitor_new_seasons`: `New season monitoring set to <mode>`, no
    ///   changes, written even when unchanged (`Monitoring.set_monitor_new_seasons/2`);
    /// - category: `Category updated` / `Category reset to auto-detected`
    ///   (`CategoryEvents`), with the `category` and `category_override`
    ///   changes.
    fn audit_item_edit(
        &self,
        p: &Principal,
        item: &media_items::Model,
        edit: &ItemEdit,
        old: &Audited,
        new: &Audited,
        monitored_actor: Option<(&str, &str)>,
    ) {
        const CATEGORY: &[&str] = &["category", "category_override"];
        match edit {
            ItemEdit::Changes(c) => {
                if old.monitored != new.monitored {
                    let reason = if new.monitored == Some(true) {
                        "Monitoring enabled"
                    } else {
                        "Monitoring disabled"
                    };
                    let changes = old.changes_in(new, &["monitored"]);
                    match monitored_actor {
                        Some((kind, id)) => {
                            self.audit_as(kind, id, item, reason, changes);
                        }
                        None => self.audit(p, item, reason, changes),
                    }
                }
                if let Some(mode) = c.monitor_new_seasons {
                    let reason = format!("New season monitoring set to {}", mode.as_str());
                    // `Monitoring.set_monitor_new_seasons/2` hard-codes
                    // user/media_context, not the acting principal.
                    self.audit_as("user", "media_context", item, &reason, Map::new());
                }
                let category = old.changes_in(new, CATEGORY);
                if c.category.is_some() && !category.is_empty() {
                    self.audit(p, item, "Category updated", category);
                }
            }
            ItemEdit::ResetCategory => {
                let category = old.changes_in(new, CATEGORY);
                if !category.is_empty() {
                    self.audit(p, item, "Category reset to auto-detected", category);
                }
            }
        }
    }

    /// Sets any of `monitored`, `monitor_new_seasons` and `category` in one
    /// write, with one audit record per action (see `audit_item_edit`).
    pub async fn update_item(
        &self,
        p: &Principal,
        id: Uuid,
        changes: ItemChanges,
    ) -> Result<(), LibraryError> {
        self.edit_item(p, id, ItemEdit::Changes(changes), None)
            .await
    }

    /// The detail page's `update_media_item` calls: its monitoring toggle
    /// passes no actor options, so Elixir records the monitoring change as
    /// `system/media_context` while category and new-season changes keep their
    /// own hard-coded actors.
    pub async fn update_item_live(
        &self,
        p: &Principal,
        id: Uuid,
        changes: ItemChanges,
    ) -> Result<(), LibraryError> {
        self.edit_item(
            p,
            id,
            ItemEdit::Changes(changes),
            Some(("system", "media_context")),
        )
        .await
    }

    pub async fn set_monitored(
        &self,
        p: &Principal,
        id: Uuid,
        monitored: bool,
    ) -> Result<(), LibraryError> {
        self.update_item(
            p,
            id,
            ItemChanges {
                monitored: Some(monitored),
                ..ItemChanges::default()
            },
        )
        .await
    }

    /// Elixir `Monitoring.set_monitor_new_seasons/2`.
    pub async fn set_monitor_new_seasons(
        &self,
        p: &Principal,
        id: Uuid,
        mode: NewSeasons,
    ) -> Result<(), LibraryError> {
        self.update_item(
            p,
            id,
            ItemChanges {
                monitor_new_seasons: Some(mode),
                ..ItemChanges::default()
            },
        )
        .await
    }

    /// Sets the category by hand (`category_override = true`). One of
    /// [`CATEGORIES`], else `Invalid`.
    pub async fn set_category(
        &self,
        p: &Principal,
        id: Uuid,
        category: &str,
    ) -> Result<(), LibraryError> {
        self.update_item(
            p,
            id,
            ItemChanges {
                category: Some(category.to_owned()),
                ..ItemChanges::default()
            },
        )
        .await
    }

    /// Clears `category_override` and reclassifies the item from its current
    /// metadata (`CategoryEvents.reset_category_to_auto/2`). One of
    /// [`CATEGORIES`] is always produced.
    pub async fn reset_category(&self, p: &Principal, id: Uuid) -> Result<(), LibraryError> {
        self.edit_item(p, id, ItemEdit::ResetCategory, None).await
    }

    /// Sets one episode's `monitored` flag (Elixir `update_episode/2` from
    /// the show page; not audited there either).
    pub async fn set_episode_monitored(
        &self,
        p: &Principal,
        episode_id: Uuid,
        monitored: bool,
    ) -> Result<(), LibraryError> {
        require_editor(p)?;
        let now = UtcSeconds::new(self.clock.now());
        let p2 = p.clone();
        let show = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let select = episodes::Entity::find_by_id(DbUuid(episode_id));
                    let Some(ep) = scope::restrict_episodes(select, &p2).one(txn).await? else {
                        return Ok(None);
                    };
                    episodes::Entity::update_many()
                        .col_expr(episodes::Column::Monitored, Expr::value(monitored))
                        .col_expr(episodes::Column::UpdatedAt, Expr::value(now))
                        .filter(episodes::Column::Id.eq(DbUuid(episode_id)))
                        .exec(txn)
                        .await?;
                    Ok(Some(ep.media_item_id.0))
                })
            })
            .await?
            .ok_or(LibraryError::NotFound)?;
        self.publish(ItemUpdated { id: show });
        Ok(())
    }

    /// Sets `monitored` on every episode of one season (Elixir
    /// `update_season_monitoring/3`); returns how many were written.
    pub async fn set_season_monitored(
        &self,
        p: &Principal,
        id: Uuid,
        season: i32,
        monitored: bool,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        self.visible_item(p, id).await?;
        let now = UtcSeconds::new(self.clock.now());
        let written = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    follow_season_choice(txn, id, season, monitored, now).await?;
                    Ok(episodes::Entity::update_many()
                        .col_expr(episodes::Column::Monitored, Expr::value(monitored))
                        .col_expr(episodes::Column::UpdatedAt, Expr::value(now))
                        .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
                        .filter(episodes::Column::SeasonNumber.eq(season))
                        .exec(txn)
                        .await?
                        .rows_affected)
                })
            })
            .await?;
        self.publish(ItemUpdated { id });
        Ok(written)
    }

    /// Elixir `Monitoring.apply_episode_monitoring/2`: rewrites every
    /// episode's `monitored` flag from `preset`, returning how many were
    /// written (all of them). An episode "has files" when a file not in the
    /// trash is linked to it, extras included; "future" is after `p`'s today,
    /// or undated and after everything that aired (Elixir leaves undated
    /// episodes out). Also sets what later episodes do
    /// (`MonitoringPreset::new_seasons`). TV shows only (`Invalid` otherwise).
    pub async fn apply_episode_monitoring(
        &self,
        p: &Principal,
        id: Uuid,
        preset: MonitoringPreset,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let item = self.visible_item(p, id).await?;
        if item.r#type != "tv_show" {
            return Err(LibraryError::Invalid(format!(
                "apply_episode_monitoring only works for TV shows, got {}",
                item.r#type
            )));
        }
        let today = p.today(self.clock.now());
        let now = UtcSeconds::new(self.clock.now());
        // Read and written in one transaction, as Elixir does.
        let written = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let eps = episodes::Entity::find()
                        .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
                        .all(txn)
                        .await?;
                    let files = episode_files(txn, id).await?;
                    if let Some(show) = media_items::Entity::find_by_id(DbUuid(id)).one(txn).await?
                    {
                        let current = NewSeasons::stored(show.monitor_new_seasons.as_deref());
                        let mode = preset.new_seasons(current);
                        if mode != current {
                            write_new_seasons(txn, id, mode, now).await?;
                        }
                    }
                    let aired = Aired::of(eps.iter().map(aired_key), today);
                    let first = eps
                        .iter()
                        .filter(|e| e.season_number > 0)
                        .min_by_key(|e| (e.season_number, e.episode_number))
                        .map(|e| e.id);
                    let (on, off): (Vec<_>, Vec<_>) = eps.iter().partition(|e| {
                        let real = e.season_number > 0;
                        let has_files = files.contains_key(&e.id.0);
                        let (season, episode, date) = aired_key(e);
                        let future = aired.is_future(season, episode, date, today);
                        match preset {
                            MonitoringPreset::All => real,
                            MonitoringPreset::None => false,
                            MonitoringPreset::Future => real && future,
                            MonitoringPreset::FirstEpisode => Some(e.id) == first,
                            MonitoringPreset::Missing => real && (!has_files || future),
                            MonitoringPreset::Existing => real && has_files,
                        }
                    });
                    let mut written = 0;
                    for (group, monitored) in [(on, true), (off, false)] {
                        let ids: Vec<DbUuid> = group.into_iter().map(|e| e.id).collect();
                        for chunk in ids.chunks(ID_CHUNK) {
                            written += episodes::Entity::update_many()
                                .col_expr(episodes::Column::Monitored, Expr::value(monitored))
                                .col_expr(episodes::Column::UpdatedAt, Expr::value(now))
                                .filter(episodes::Column::Id.is_in(chunk.to_vec()))
                                .exec(txn)
                                .await?
                                .rows_affected;
                        }
                    }
                    Ok(written)
                })
            })
            .await?;
        // `Monitoring.apply_episode_monitoring/2` hard-codes
        // user/media_context rather than the acting principal.
        self.audit_as(
            "user",
            "media_context",
            &item,
            &format!("Applied '{}' monitoring to episodes", preset.as_str()),
            Map::new(),
        );
        self.publish(ItemUpdated { id });
        Ok(written)
    }

    /// [`Library::apply_episode_monitoring`] on every show of `ids` that `p`
    /// may see, skipping the rest and movies; returns how many shows it was
    /// applied to.
    pub async fn apply_episode_monitoring_batch(
        &self,
        p: &Principal,
        ids: &[Uuid],
        preset: MonitoringPreset,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let mut seen = HashSet::new();
        let ids: Vec<DbUuid> = ids
            .iter()
            .filter(|id| seen.insert(**id))
            .map(|id| DbUuid(*id))
            .collect();
        let mut shows: Vec<DbUuid> = Vec::new();
        for chunk in ids.chunks(ID_CHUNK) {
            let found: Vec<DbUuid> = scope::restrict(
                media_items::Entity::find()
                    .select_only()
                    .column(media_items::Column::Id)
                    .filter(media_items::Column::Id.is_in(chunk.to_vec()))
                    .filter(media_items::Column::Type.eq("tv_show")),
                p,
            )
            .into_tuple()
            .all(self.db.conn())
            .await?;
            shows.extend(found);
        }
        let mut applied = 0;
        for id in shows {
            match self.apply_episode_monitoring(p, id.0, preset).await {
                Ok(_) => applied += 1,
                // Deleted since the selection was read.
                Err(LibraryError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(applied)
    }

    /// Sets `monitored` on the items of `ids` that `p` may see, skipping the
    /// rest (Elixir `update_media_items_monitored/4`); returns how many were
    /// written. Like Elixir, every written item gets a
    /// `media_item.monitoring_changed` record (`Events.media_item_monitoring_changed/4`:
    /// `{title, media_type, monitored}`), changed or not.
    pub async fn set_items_monitored(
        &self,
        p: &Principal,
        ids: &[Uuid],
        monitored: bool,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let mut seen = HashSet::new();
        let ids: Vec<DbUuid> = ids
            .iter()
            .filter(|id| seen.insert(**id))
            .map(|id| DbUuid(*id))
            .collect();
        let now = UtcSeconds::new(self.clock.now());
        let p2 = p.clone();
        let (written, items) = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut written = 0;
                    let mut items = Vec::new();
                    for chunk in ids.chunks(ID_CHUNK) {
                        let rows = scope::restrict(
                            media_items::Entity::find()
                                .filter(media_items::Column::Id.is_in(chunk.to_vec())),
                            &p2,
                        )
                        .all(txn)
                        .await?;
                        written += scope::restrict(
                            media_items::Entity::update_many()
                                .col_expr(media_items::Column::Monitored, Expr::value(monitored))
                                .col_expr(media_items::Column::UpdatedAt, Expr::value(now))
                                .filter(media_items::Column::Id.is_in(chunk.to_vec())),
                            &p2,
                        )
                        .exec(txn)
                        .await?
                        .rows_affected;
                        items.extend(rows);
                    }
                    Ok((written, items))
                })
            })
            .await?;
        for row in items {
            let mut metadata = Map::new();
            metadata.insert("title".into(), json!(row.title));
            metadata.insert("media_type".into(), json!(row.r#type));
            metadata.insert("monitored".into(), json!(monitored));
            // `BulkWrites.update_media_items_monitored/4` defaults to
            // system/media_context when the LiveView passes no actor options.
            self.record_as(
                "system",
                "media_context",
                &row,
                "media_item.monitoring_changed",
                metadata,
            );
            self.publish(ItemUpdated { id: row.id.0 });
        }
        Ok(written)
    }

    /// Reclassifies the selected items that `p` may see, skipping hidden
    /// ones (`ReclassifyFlash`'s action: Elixir filters the selection
    /// through `Media.list_media_items(ids:)` first). Items with a category
    /// override are left alone, as [`reclassify_media_items`] does.
    pub async fn reclassify_items(
        &self,
        p: &Principal,
        ids: &[Uuid],
    ) -> Result<crate::maintenance::ReclassifySummary, LibraryError> {
        require_editor(p)?;
        let mut seen = HashSet::new();
        let ids: Vec<DbUuid> = ids
            .iter()
            .filter(|id| seen.insert(**id))
            .map(|id| DbUuid(*id))
            .collect();
        let mut visible = Vec::new();
        for chunk in ids.chunks(ID_CHUNK) {
            let rows = scope::restrict(
                media_items::Entity::find()
                    .select_only()
                    .column(media_items::Column::Id)
                    .filter(media_items::Column::Id.is_in(chunk.to_vec())),
                p,
            )
            .into_tuple::<DbUuid>()
            .all(self.db.conn())
            .await?;
            visible.extend(rows.into_iter().map(|id| id.0));
        }
        crate::maintenance::reclassify::reclassify_media_items(self, &visible, false).await
    }

    /// `BulkWrites.update_media_items_batch/4`: sets `monitored` and/or
    /// `quality_profile_id` on the visible items of `ids` in one
    /// transaction. Only non-`None` attributes are written. A
    /// `quality_profile_id` that does not exist is `Invalid`; a batch that
    /// touches `monitored` records a `media_item.monitoring_changed` for
    /// every visible item, changed or not (`getmydia/mydia#653`).
    pub async fn update_items_batch(
        &self,
        p: &Principal,
        ids: &[Uuid],
        monitored: Option<bool>,
        quality_profile_id: Option<Uuid>,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        if monitored.is_none() && quality_profile_id.is_none() {
            return Ok(0);
        }
        if let Some(profile_id) = quality_profile_id {
            let exists = mydia_quality::profiles::profile_names(&self.db)
                .await
                .map_err(|error| LibraryError::Invalid(format!("quality profiles: {error}")))?
                .iter()
                .any(|probe| probe.id == profile_id);
            if !exists {
                return Err(LibraryError::Invalid(
                    "quality_profile_id does not exist".into(),
                ));
            }
        }
        let mut seen = HashSet::new();
        let ids: Vec<DbUuid> = ids
            .iter()
            .filter(|id| seen.insert(**id))
            .map(|id| DbUuid(*id))
            .collect();
        let now = UtcSeconds::new(self.clock.now());
        let p2 = p.clone();
        let (written, items) = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut written = 0;
                    let mut items = Vec::new();
                    for chunk in ids.chunks(ID_CHUNK) {
                        let rows = scope::restrict(
                            media_items::Entity::find()
                                .filter(media_items::Column::Id.is_in(chunk.to_vec())),
                            &p2,
                        )
                        .all(txn)
                        .await?;
                        let mut update = media_items::Entity::update_many()
                            .col_expr(media_items::Column::UpdatedAt, Expr::value(now))
                            .filter(media_items::Column::Id.is_in(chunk.to_vec()));
                        if let Some(monitored) = monitored {
                            update = update
                                .col_expr(media_items::Column::Monitored, Expr::value(monitored));
                        }
                        if let Some(profile_id) = quality_profile_id {
                            update = update.col_expr(
                                media_items::Column::QualityProfileId,
                                Expr::value(Some(DbUuid(profile_id))),
                            );
                        }
                        written += scope::restrict(update, &p2).exec(txn).await?.rows_affected;
                        items.extend(rows);
                    }
                    Ok((written, items))
                })
            })
            .await?;
        for row in items {
            if let Some(monitored) = monitored {
                let mut metadata = Map::new();
                metadata.insert("title".into(), json!(row.title));
                metadata.insert("media_type".into(), json!(row.r#type));
                metadata.insert("monitored".into(), json!(monitored));
                // `BulkWrites.update_media_items_batch/4` defaults to
                // system/media_context without actor options.
                self.record_as(
                    "system",
                    "media_context",
                    &row,
                    "media_item.monitoring_changed",
                    metadata,
                );
            }
            self.publish(ItemUpdated { id: row.id.0 });
        }
        Ok(written)
    }
}
