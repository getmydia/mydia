//! What the detail page does to an item's files: one file's details, its
//! preferred mark, extra or version, "not this item", the rename dialog, the
//! move to another library and the skip segments row
//! (`MediaLive.Show.{FileEvents, RenameEvents, SegmentEvents}`,
//! `LibraryMove.Enqueue`).

pub(crate) mod api;

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_db::DbError;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_jobs::{HistoryFilter, JobsError, PENDING_STATES};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QuerySelect as _, QueryTrait as _, Set,
};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::edits::{ItemUpdated, actor_type};
use crate::entities::{episodes, media_files, media_items};
use crate::files::{hdr_display, versions};
use crate::hooks::LibraryPathData;
use crate::imports::return_to_review::ReturnToReviewError;
use crate::imports::{MEDIA_IMPORT, MEDIA_REMATCH};
use crate::item_settings::{Choice, allowed_types};
use crate::maintenance::move_item::{self, encode_sources};
use crate::maintenance::{LIBRARY_MOVE, dirs, renamer};
use crate::segments::{SEGMENT_DETECTION, SeasonSummary, SegmentDetector};
use crate::{Library, LibraryError};

/// The download a file was imported from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryFileOrigin)]
pub struct FileOrigin {
    pub title: String,
    /// The download was added in the client, not by Mydia.
    pub added_outside: bool,
    pub match_reason: Option<String>,
}

/// Everything known about one file.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryFileDetails)]
pub struct FileDetails {
    pub id: Uuid,
    /// The full path, or what is known of it.
    pub path: Option<String>,
    pub size: Option<i64>,
    pub resolution: Option<String>,
    pub codec: Option<String>,
    pub audio_codec: Option<String>,
    /// `Dolby Vision`, `HDR10+`, `HDR10` or `HLG`.
    pub hdr: Option<String>,
    pub dolby_vision_profile: Option<i32>,
    pub bitrate: Option<i32>,
    pub verified_at: Option<DateTime<Utc>>,
    pub origin: Option<FileOrigin>,
    /// The stored metadata; `null` when empty.
    #[schema(value_type = Option<Object>)]
    pub metadata: Option<Value>,
}

/// One file in the rename dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryRenameRow)]
pub struct RenameRow {
    pub file_id: Uuid,
    /// `null` on a movie.
    pub season_number: Option<i32>,
    pub current_filename: String,
    pub proposed_filename: String,
    pub changed: bool,
}

/// How a rename went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryRenameResult)]
pub struct RenameResult {
    pub renamed: usize,
    pub failed: usize,
}

/// What a move would do, over every chosen item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryMovePreview)]
pub struct MoveTotals {
    pub files: usize,
    pub bytes: u64,
    pub hardlinked: usize,
    pub copied: usize,
    /// Files left behind: another file of the item has their place.
    pub skipped: usize,
    /// Up to five examples, for a single item.
    pub examples: Vec<MoveExample>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryMoveExample)]
pub struct MoveExample {
    pub from: String,
    pub to: String,
}

/// Why an item was not moved (`LibraryMove.Enqueue.error/0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryMoveRefusalReason)]
pub enum MoveRefusal {
    IncompatibleLibrary,
    DisabledLibrary,
    AlreadyThere,
    /// An import or re-match of one of its downloads is pending.
    ImportInProgress,
    /// A move of this item is already queued.
    MoveInProgress,
    /// Hidden from the caller, or gone.
    Restricted,
    Failed,
}

/// The items refused for one reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryMoveRefusal)]
pub struct MoveRefusals {
    pub reason: MoveRefusal,
    pub count: usize,
}

/// Which items a move started for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryMoveResult)]
pub struct MoveResult {
    /// The target library's name.
    pub library: String,
    pub moving: usize,
    pub refusals: Vec<MoveRefusals>,
}

/// One detected segment type over a season's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibrarySegmentSpan)]
pub struct SegmentSpan {
    pub start_ms: i64,
    pub end_ms: i64,
    /// Files that carry it.
    pub files: usize,
}

/// A season's skip segments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibrarySeasonSegments)]
pub struct SeasonSegments {
    pub season_number: i32,
    /// `pending`, `failed`, `detected`, `partial` or `not_found`.
    pub state: String,
    pub files: usize,
    pub intro: Option<SegmentSpan>,
    pub credits: Option<SegmentSpan>,
    pub sources: Vec<String>,
}

/// Skip segment detection for a show.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryItemSegments)]
pub struct ItemSegments {
    /// The player is on; without it nothing is detected or shown.
    pub enabled: bool,
    /// The server can fingerprint audio.
    pub available: bool,
    pub seasons: Vec<SeasonSegments>,
}

impl SeasonSegments {
    fn new(season_number: i32, s: &SeasonSummary) -> Self {
        let span = |kind: &str| {
            s.segments.get(kind).map(|s| SegmentSpan {
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                files: s.files,
            })
        };
        Self {
            season_number,
            state: s.state.to_owned(),
            files: s.files,
            intro: span("intro"),
            credits: span("credits"),
            sources: s.sources.clone(),
        }
    }
}

fn require_editor(p: &Principal) -> Result<(), LibraryError> {
    if p.can_edit_media() {
        Ok(())
    } else {
        Err(LibraryError::Forbidden)
    }
}

fn internal(e: &impl ToString) -> LibraryError {
    LibraryError::Internal(e.to_string())
}

impl Library {
    /// File `id` and the item it belongs to, for an editor who may see that
    /// item (`FileEvents.owns_media_file?/2`).
    async fn owned_file(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<(media_files::Model, media_items::Model), LibraryError> {
        require_editor(p)?;
        let file = media_files::Entity::find_by_id(DbUuid(id))
            .filter(media_files::Column::TrashedAt.is_null())
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        let owner = self
            .owning_item(&file)
            .await?
            .ok_or(LibraryError::NotFound)?;
        let item = self.visible_item(p, owner.id.0).await?;
        Ok((file, item))
    }

    /// `FileEvents.show_file_details/2`.
    pub async fn file_details(&self, p: &Principal, id: Uuid) -> Result<FileDetails, LibraryError> {
        let (file, _) = self.owned_file(p, id).await?;
        let root = match file.library_path_id {
            Some(lp) => self.library_roots(&[lp.0]).await?.remove(&lp.0),
            None => None,
        };
        let path = match (&root, &file.relative_path) {
            (Some(root), Some(rel)) => Some(dirs::join_storage(root, rel)),
            (None, Some(rel)) => Some(rel.clone()),
            _ => file.path.clone(),
        };
        let metadata = file
            .metadata
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .filter(|m| m.as_object().is_some_and(|o| !o.is_empty()));
        Ok(FileDetails {
            id,
            path,
            size: file.size,
            resolution: file.resolution,
            codec: file.codec,
            audio_codec: file.audio_codec,
            hdr: hdr_display(file.hdr_format.as_deref(), file.dolby_vision_profile)
                .map(str::to_owned),
            dolby_vision_profile: file.dolby_vision_profile,
            bitrate: file.bitrate,
            verified_at: file.verified_at.map(UtcSeconds::get),
            origin: self.file_origin(metadata.as_ref()).await?,
            metadata,
        })
    }

    /// `DownloadImports.origin_download/1`.
    async fn file_origin(
        &self,
        metadata: Option<&Value>,
    ) -> Result<Option<FileOrigin>, LibraryError> {
        let id = metadata
            .and_then(|m| m.get("imported_from_download_id"))
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        let (Some(id), Some(hook)) = (id, &self.download_importer) else {
            return Ok(None);
        };
        let download = hook
            .get_download(id)
            .await
            .map_err(LibraryError::DownloadActivity)?;
        Ok(download.map(|d| {
            let meta = |key: &str| d.metadata.as_ref().and_then(|m| m.get(key));
            FileOrigin {
                added_outside: meta("matched_from_client")
                    .is_some_and(|v| !v.is_null() && v != &Value::Bool(false)),
                match_reason: meta("match_reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                title: d.title,
            }
        }))
    }

    /// `FileEvents.mark_file_preferred/2`: the file takes the item's quality
    /// profile.
    pub async fn mark_file_preferred(&self, p: &Principal, id: Uuid) -> Result<(), LibraryError> {
        let (file, item) = self.owned_file(p, id).await?;
        let mut active = file.into_active_model();
        active.quality_profile_id = Set(item.quality_profile_id);
        active.updated_at = Set(UtcSeconds::new(self.clock.now()));
        active.update(self.db.conn()).await?;
        self.events.publish(ItemUpdated { id: item.id.0 });
        Ok(())
    }

    /// `FileEvents.promote_to_version/2` and `demote_to_extra/2`. The
    /// `operator` source is sticky: extra classification leaves the row alone.
    pub async fn set_file_extra(
        &self,
        p: &Principal,
        id: Uuid,
        extra: bool,
    ) -> Result<(), LibraryError> {
        let (file, item) = self.owned_file(p, id).await?;
        let now = UtcSeconds::new(self.clock.now());
        let mut active = file.into_active_model();
        active.extra_kind = Set(extra.then(|| "other".to_owned()));
        active.extra_source = Set(Some("operator".to_owned()));
        active.extra_checked_at = Set(Some(now));
        active.updated_at = Set(now);
        active.update(self.db.conn()).await?;
        self.events.publish(ItemUpdated { id: item.id.0 });
        Ok(())
    }

    /// `FileEvents.not_this_item/2`: the row goes, the bytes stay, and the
    /// file waits in the review inbox.
    pub async fn detach_file(&self, p: &Principal, id: Uuid) -> Result<(), ReturnToReviewError> {
        let (_, item) = self.owned_file(p, id).await?;
        self.return_to_review(id, &p.user_id.to_string()).await?;
        self.events.publish(ItemUpdated { id: item.id.0 });
        Ok(())
    }

    /// The item's versions with their rename previews and roots, by season,
    /// episode and name (`FileRenamer.generate_rename_previews_for_media_item/1`).
    async fn rename_plan(
        &self,
        item: &media_items::Model,
    ) -> Result<Vec<(RenameRow, media_files::Model, String, String)>, LibraryError> {
        let eps: HashMap<Uuid, episodes::Model> = if item.r#type == "tv_show" {
            episodes::Entity::find()
                .filter(episodes::Column::MediaItemId.eq(item.id))
                .all(self.db.conn())
                .await?
                .into_iter()
                .map(|e| (e.id.0, e))
                .collect()
        } else {
            HashMap::new()
        };
        let owned = if item.r#type == "tv_show" {
            Condition::all().add(
                media_files::Column::EpisodeId.in_subquery(
                    episodes::Entity::find()
                        .select_only()
                        .column(episodes::Column::Id)
                        .filter(episodes::Column::MediaItemId.eq(item.id))
                        .into_query(),
                ),
            )
        } else {
            Condition::all().add(media_files::Column::MediaItemId.eq(item.id))
        };
        let files = versions().filter(owned).all(self.db.conn()).await?;
        let lp_ids: HashSet<Uuid> = files
            .iter()
            .filter_map(|f| f.library_path_id.map(|id| id.0))
            .collect();
        let roots = self
            .library_roots(&lp_ids.into_iter().collect::<Vec<_>>())
            .await?;
        let mut plan = Vec::with_capacity(files.len());
        for file in files {
            let Some(root) = file.library_path_id.and_then(|id| roots.get(&id.0)) else {
                continue;
            };
            if file.relative_path.is_none() {
                continue;
            }
            let preview = renamer::generate_rename_preview(self, &file, root)
                .await
                .map_err(|e| internal(&e))?;
            let ep = file.episode_id.and_then(|id| eps.get(&id.0));
            let row = RenameRow {
                file_id: preview.file_id,
                season_number: ep.map(|e| e.season_number),
                current_filename: preview.current_filename,
                proposed_filename: preview.proposed_filename,
                changed: preview.changed,
            };
            let number = ep.map(|e| e.episode_number);
            plan.push((number, (row, file, root.clone(), preview.proposed_path)));
        }
        plan.sort_by(|(an, (a, ..)), (bn, (b, ..))| {
            let key = |n: Option<i32>| (n.is_none(), n);
            key(a.season_number)
                .cmp(&key(b.season_number))
                .then_with(|| key(*an).cmp(&key(*bn)))
                .then_with(|| a.current_filename.cmp(&b.current_filename))
        });
        Ok(plan.into_iter().map(|(_, entry)| entry).collect())
    }

    /// `RenameEvents.show_rename_modal/2`.
    pub async fn rename_previews(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<Vec<RenameRow>, LibraryError> {
        require_editor(p)?;
        let item = self.visible_item(p, id).await?;
        let plan = self.rename_plan(&item).await?;
        Ok(plan.into_iter().map(|(row, ..)| row).collect())
    }

    /// `RenameEvents.confirm_rename_files/2`: renames those of `file_ids`
    /// that belong to the item and would change. The names are worked out
    /// again here, never taken from the client.
    pub async fn rename_item_files(
        &self,
        p: &Principal,
        id: Uuid,
        file_ids: &[Uuid],
    ) -> Result<RenameResult, LibraryError> {
        require_editor(p)?;
        let item = self.visible_item(p, id).await?;
        let mut result = RenameResult {
            renamed: 0,
            failed: 0,
        };
        for (row, file, root, new_path) in self.rename_plan(&item).await? {
            if !row.changed || !file_ids.contains(&row.file_id) {
                continue;
            }
            match renamer::rename_file(self, &file, &root, &new_path).await {
                Ok(_) => result.renamed += 1,
                Err(error) => {
                    result.failed += 1;
                    tracing::warn!(file_id = %row.file_id, %error, "File rename failed");
                }
            }
        }
        if result.renamed > 0 {
            self.events.publish(ItemUpdated { id });
        }
        Ok(result)
    }

    /// The enabled, stored libraries that can hold every one of `ids`, less
    /// the one that already has all their files
    /// (`LibraryMoveComponent.targets_for/1`).
    pub async fn move_targets(
        &self,
        p: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<Choice>, LibraryError> {
        require_editor(p)?;
        let items = self.visible_items(p, ids).await?;
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let mut current: HashSet<Option<Uuid>> = HashSet::new();
        for item in &items {
            let (files, _) = move_item::item_files(self, item.id.0)
                .await
                .map_err(|e| internal(&e))?;
            current.extend(files.iter().map(|f| f.library_path_id.map(|id| id.0)));
        }
        let only = match current.iter().collect::<Vec<_>>()[..] {
            [only] => *only,
            _ => None,
        };
        let mut targets = Vec::new();
        for path in self.path_list().await? {
            let Ok(id) = Uuid::parse_str(&path.id) else {
                continue;
            };
            if Some(id) != only && items.iter().all(|item| compatible(item, &path)) {
                targets.push((id, path));
            }
        }
        self.label_libraries(targets).await
    }

    async fn move_target(&self, id: Uuid) -> Result<LibraryPathData, LibraryError> {
        self.path_get(&id.to_string())
            .await?
            .ok_or_else(|| LibraryError::Invalid("library_path_id does not exist".into()))
    }

    /// `LibraryMove.preview/2`, summed over `ids`.
    pub async fn move_preview(
        &self,
        p: &Principal,
        ids: &[Uuid],
        library_path_id: Uuid,
    ) -> Result<MoveTotals, LibraryError> {
        require_editor(p)?;
        let target = self.move_target(library_path_id).await?;
        let items = self.visible_items(p, ids).await?;
        let mut totals = MoveTotals::default();
        for item in &items {
            let one = move_item::preview(self, item, &target)
                .await
                .map_err(|e| internal(&e))?;
            totals.files += one.files;
            totals.bytes += one.bytes;
            totals.hardlinked += one.hardlink;
            totals.copied += one.copy;
            totals.skipped += one.skipped;
            if items.len() == 1 {
                totals.examples = one
                    .examples
                    .into_iter()
                    .map(|(from, to)| MoveExample { from, to })
                    .collect();
            }
        }
        Ok(totals)
    }

    /// `LibraryMove.enqueue_many/3`.
    pub async fn move_items(
        &self,
        p: &Principal,
        ids: &[Uuid],
        library_path_id: Uuid,
    ) -> Result<MoveResult, LibraryError> {
        require_editor(p)?;
        let target = self.move_target(library_path_id).await?;
        let items = self.visible_items(p, ids).await?;
        let hidden = ids.iter().collect::<HashSet<_>>().len() - items.len();
        let mut moving = 0;
        let mut refusals: BTreeMap<MoveRefusal, usize> = BTreeMap::new();
        if hidden > 0 {
            refusals.insert(MoveRefusal::Restricted, hidden);
        }
        for item in &items {
            match self.start_move(p, item, &target).await {
                Ok(None) => moving += 1,
                Ok(Some(reason)) => *refusals.entry(reason).or_default() += 1,
                Err(error) => {
                    tracing::error!(media_item_id = %item.id.0, %error, "Library move not started");
                    *refusals.entry(MoveRefusal::Failed).or_default() += 1;
                }
            }
        }
        Ok(MoveResult {
            library: self.library_name(&target).await?,
            moving,
            refusals: refusals
                .into_iter()
                .map(|(reason, count)| MoveRefusals { reason, count })
                .collect(),
        })
    }

    /// `LibraryMove.Enqueue.enqueue/3`: points the item at `target` and
    /// queues the job that moves its files, in one transaction. `Some` is a
    /// refusal that changed nothing.
    async fn start_move(
        &self,
        p: &Principal,
        item: &media_items::Model,
        target: &LibraryPathData,
    ) -> Result<Option<MoveRefusal>, LibraryError> {
        let disabled = match &self.paths {
            Some(paths) => paths
                .disabled(&target.id)
                .await
                .map_err(LibraryError::LibraryPaths)?,
            None => false,
        };
        if disabled {
            return Ok(Some(MoveRefusal::DisabledLibrary));
        }
        let target_id = match Uuid::parse_str(&target.id) {
            Ok(id) if compatible(item, target) => id,
            _ => return Ok(Some(MoveRefusal::IncompatibleLibrary)),
        };
        let planned = move_item::plan(self, item, target)
            .await
            .map_err(|e| internal(&e))?;
        if planned.is_empty() {
            return Ok(Some(MoveRefusal::AlreadyThere));
        }
        if self.import_pending(item.id.0).await? {
            return Ok(Some(MoveRefusal::ImportInProgress));
        }
        let jobs = self
            .jobs
            .clone()
            .ok_or_else(|| LibraryError::Unavailable("Job engine unavailable".into()))?;
        // `from_library_path_id` lets a cancelled job undo the retarget;
        // `sources` lets a retry finish files whose rows already moved.
        let job = LIBRARY_MOVE.new_job(json!({
            "media_item_id": item.id.0.to_string(),
            "target_library_path_id": target.id,
            "actor_id": p.user_id.to_string(),
            "from_library_path_id": item.library_path_id.map(|id| id.0.to_string()),
            "sources": encode_sources(&planned),
        }));
        let now = UtcSeconds::new(self.clock.now());
        let row = item.clone();
        let queued = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    // First, so that a conflict leaves nothing to undo.
                    let inserted = jobs.insert_in(txn, job).await.map_err(|e| match e {
                        JobsError::Db(db) => db,
                        other => DbError::Query(sea_orm::DbErr::Custom(other.to_string())),
                    })?;
                    if inserted.conflict {
                        return Ok(false);
                    }
                    let mut active = row.into_active_model();
                    active.library_path_id = Set(Some(DbUuid(target_id)));
                    active.updated_at = Set(now);
                    active.update(txn).await?;
                    Ok(true)
                })
            })
            .await?;
        if !queued {
            return Ok(Some(MoveRefusal::MoveInProgress));
        }
        self.audit_as(
            actor_type(p),
            &p.user_id.to_string(),
            item,
            "Moved to another library",
            serde_json::Map::new(),
        );
        self.events.publish(ItemUpdated { id: item.id.0 });
        Ok(None)
    }

    /// Whether an import or re-match of one of the item's downloads is still
    /// to run (`Enqueue.import_pending?/1`).
    async fn import_pending(&self, id: Uuid) -> Result<bool, LibraryError> {
        let (Some(hook), Some(jobs)) = (&self.activity, &self.jobs) else {
            return Ok(false);
        };
        let downloads = hook
            .item_downloads(id)
            .await
            .map_err(LibraryError::DownloadActivity)?;
        if downloads.is_empty() {
            return Ok(false);
        }
        for worker in [MEDIA_IMPORT.name, MEDIA_REMATCH.name] {
            for state in PENDING_STATES {
                let pending = jobs
                    .history(&HistoryFilter {
                        worker: Some(worker.to_owned()),
                        state: Some(state),
                        limit: 10_000,
                        offset: 0,
                    })
                    .await
                    .map_err(|e| internal(&e))?;
                let hit = pending.iter().any(|job| {
                    job.args
                        .get("download_id")
                        .and_then(Value::as_str)
                        .and_then(|id| Uuid::parse_str(id).ok())
                        .is_some_and(|id| downloads.contains(&id))
                });
                if hit {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The skip segments of a show's seasons.
    pub async fn item_segments(
        &self,
        p: &Principal,
        id: Uuid,
        detector: &SegmentDetector,
    ) -> Result<ItemSegments, LibraryError> {
        let item = self.visible_item(p, id).await?;
        if !crate::player_switch::enabled() || item.r#type != "tv_show" {
            return Ok(ItemSegments::default());
        }
        let seasons = detector.season_statuses(id).await?;
        Ok(ItemSegments {
            enabled: true,
            available: detector.available(),
            seasons: seasons
                .iter()
                .map(|(n, s)| SeasonSegments::new(*n, s))
                .collect(),
        })
    }

    /// `SegmentEvents.re_analyze/2`: forgets what was detected in the season
    /// and queues it again. A failed enqueue is only logged: the files are
    /// pending again, so the scheduler picks them up.
    pub async fn reanalyze_segments(
        &self,
        p: &Principal,
        id: Uuid,
        season: i32,
        detector: &SegmentDetector,
    ) -> Result<(), LibraryError> {
        require_editor(p)?;
        self.visible_item(p, id).await?;
        if !crate::player_switch::enabled() {
            return Err(LibraryError::Unavailable("The player is off".into()));
        }
        detector.reset_season(id, season).await?;
        if let Some(jobs) = &self.jobs {
            let job = SEGMENT_DETECTION.new_job(json!({
                "media_item_id": id.to_string(),
                "season_number": season,
            }));
            if let Err(error) = jobs.insert(job).await {
                tracing::warn!(media_item_id = %id, season_number = season, %error,
                    "Failed to enqueue segment re-analysis");
            }
        }
        Ok(())
    }
}

/// `Enqueue.compatible?/2`.
fn compatible(item: &media_items::Model, target: &LibraryPathData) -> bool {
    allowed_types(item).contains(&target.r#type.as_str())
}
