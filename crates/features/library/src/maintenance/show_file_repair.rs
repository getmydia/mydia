//! `Mydia.Jobs.ShowFileRepair`: one-shot boot worker clearing TV files
//! attached straight to a `tv_show` (`episode_id IS NULL`).

use std::collections::HashSet;
use std::path::Path;

use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::AppState;
use mydia_jobs::{Job, Jobs, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef};
use mydia_media_names::parser::{self, LibraryKind, ParsedKind};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::dirs;
use crate::Library;
use crate::duplicates::text::title_similarity;
use crate::entities::{episodes, import_candidates, media_file_episodes, media_files, media_items};
use crate::scan::anchor::anchor_for;

const DEFAULT_BATCH_SIZE: usize = 100;
const TITLE_MATCH_THRESHOLD: f64 = 0.5;

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3, unique: [period: 300,
/// fields: [:worker], states: [:suspended, :available, :scheduled, :executing, :retryable]]`.
pub const SHOW_FILE_REPAIR: WorkerDef = WorkerDef::new("Mydia.Jobs.ShowFileRepair")
    .queue("maintenance")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(300)
            .fields(&[UniqueField::Worker])
            .states(UniqueStates::Incomplete),
    );

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShowFileRepairResult {
    pub relinked: usize,
    pub demoted: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Deserialize, Default)]
struct ShowFileRepairArgs {
    batch_size: Option<usize>,
}

/// Enqueues `Mydia.Jobs.ShowFileRepair` once on boot (`enqueue_once/0`).
pub async fn enqueue_show_file_repair(state: &AppState) {
    let Some(jobs) = state.services.get::<Jobs>() else {
        return;
    };
    if let Err(error) = jobs.insert(SHOW_FILE_REPAIR.new_job(json!({}))).await {
        tracing::warn!(%error, "Show file repair: failed to enqueue on boot");
    }
}

/// Matches loose show-level files to episodes of `show_id`
/// (`Mydia.Library.EpisodeLinks.match_files_to_episodes/1`).
pub async fn match_files_to_episodes(lib: &Library, show_id: Uuid) -> Result<usize, String> {
    let unmatched = show_level_files(lib, Some(show_id)).await?;
    if unmatched.is_empty() {
        return Ok(0);
    }
    let show = media_items::Entity::find_by_id(DbUuid(show_id))
        .one(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?;
    let show_title = show.as_ref().map_or("", |s| s.title.as_str());

    let mut matched = 0usize;
    for mf in unmatched {
        let Some(rel) = mf.relative_path.as_deref() else {
            continue;
        };
        let filename = Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(rel);
        // SIMPLIFIED(job:Mydia.Jobs.ShowFileRepair): Elixir parses episode
        // filenames with the V3 `Mydia.Library.ReleaseParser.parse/1`; this
        // uses the shared `mydia_media_names` parser with the series prior
        // (a show's file is read for episodes only).
        let fake = Path::new("/").join(filename);
        let Some(parsed) = parser::parse(&fake, Path::new("/"), LibraryKind::Series) else {
            continue;
        };
        let ParsedKind::Episode {
            season,
            episode,
            episode_end,
        } = parsed.kind
        else {
            continue;
        };
        if !parsed.title.is_empty()
            && !show_title.is_empty()
            && title_similarity(&parsed.title, show_title) < TITLE_MATCH_THRESHOLD
        {
            continue;
        }
        let ep_nums: Vec<i32> = (episode..=episode_end.unwrap_or(episode).max(episode)).collect();
        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(show_id)))
            .filter(episodes::Column::SeasonNumber.eq(season))
            .filter(episodes::Column::EpisodeNumber.is_in(ep_nums))
            .order_by_asc(episodes::Column::EpisodeNumber)
            .all(lib.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        if eps.is_empty() {
            continue;
        }
        if attach_file_to_episodes(lib, &mf, &eps).await.is_ok() {
            matched += 1;
        }
    }
    Ok(matched)
}

async fn attach_file_to_episodes(
    lib: &Library,
    mf: &media_files::Model,
    eps: &[episodes::Model],
) -> Result<(), String> {
    let primary = eps[0].id;
    let now = UtcSeconds::new(lib.clock.now());
    let mf_clone = mf.clone();
    let ep_ids: Vec<DbUuid> = eps.iter().map(|e| e.id).collect();
    lib.db
        .write_txn(move |txn| {
            Box::pin(async move {
                let mut active = mf_clone.into_active_model();
                active.media_item_id = Set(None);
                active.episode_id = Set(Some(primary));
                active.updated_at = Set(now);
                let updated = active.update(txn).await?;

                let existing: HashSet<Uuid> = media_file_episodes::Entity::find()
                    .filter(media_file_episodes::Column::MediaFileId.eq(updated.id))
                    .all(txn)
                    .await?
                    .into_iter()
                    .map(|l| l.episode_id.0)
                    .collect();

                for ep_id in &ep_ids {
                    if !existing.contains(&ep_id.0) {
                        media_file_episodes::ActiveModel {
                            id: Set(DbUuid(Uuid::new_v4())),
                            media_file_id: Set(updated.id),
                            episode_id: Set(*ep_id),
                            inserted_at: Set(now),
                            updated_at: Set(now),
                        }
                        .insert(txn)
                        .await?;
                    }
                }
                Ok(())
            })
        })
        .await
        .map_err(|e| e.to_string())
}

async fn show_level_files(
    lib: &Library,
    show_id: Option<Uuid>,
) -> Result<Vec<media_files::Model>, String> {
    let mut q = media_files::Entity::find()
        .filter(media_files::Column::EpisodeId.is_null())
        .filter(media_files::Column::MediaItemId.is_not_null())
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(media_files::Column::ExtraKind.is_null());
    if let Some(id) = show_id {
        q = q.filter(media_files::Column::MediaItemId.eq(DbUuid(id)));
    }
    q.all(lib.db.conn()).await.map_err(|e| e.to_string())
}

async fn show_ids_page(
    lib: &Library,
    after_id: Option<Uuid>,
    batch_size: usize,
) -> Result<Vec<Uuid>, String> {
    let raw_item_ids: Vec<Option<DbUuid>> = media_files::Entity::find()
        .select_only()
        .column(media_files::Column::MediaItemId)
        .filter(media_files::Column::EpisodeId.is_null())
        .filter(media_files::Column::MediaItemId.is_not_null())
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(media_files::Column::ExtraKind.is_null())
        .distinct()
        .into_tuple()
        .all(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?;
    let candidate_ids: Vec<DbUuid> = raw_item_ids.into_iter().flatten().collect();
    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }

    let mut q = media_items::Entity::find()
        .filter(media_items::Column::Id.is_in(candidate_ids))
        .filter(media_items::Column::Type.eq("tv_show"))
        .order_by_asc(media_items::Column::Id);
    if let Some(after) = after_id {
        q = q.filter(media_items::Column::Id.gt(DbUuid(after)));
    }
    let shows = q
        .limit(Some(batch_size as u64))
        .all(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?;
    Ok(shows.into_iter().map(|s| s.id.0).collect())
}

fn provider_identity(item: &media_items::Model) -> (Option<String>, Option<String>) {
    match item.metadata_source.as_deref() {
        Some("tmdb") => (
            Some("tmdb".to_owned()),
            item.tmdb_id.map(|id| id.to_string()),
        ),
        Some("tvdb") => (
            Some("tvdb".to_owned()),
            item.tvdb_id.map(|id| id.to_string()),
        ),
        _ => {
            if let Some(tvdb) = item.tvdb_id {
                (Some("tvdb".to_owned()), Some(tvdb.to_string()))
            } else if let Some(tmdb) = item.tmdb_id {
                (Some("tmdb".to_owned()), Some(tmdb.to_string()))
            } else {
                (None, None)
            }
        }
    }
}

enum DemoteOutcome {
    Demoted,
    Skipped,
    Failed,
}

struct StageCandidate {
    file_id: DbUuid,
    lp_id: DbUuid,
    rel: String,
    anchor_key: String,
    size: Option<i64>,
    discovered_at: UtcSeconds,
    provider_type: Option<String>,
    provider_id: Option<String>,
    title: String,
    year: Option<i32>,
    media_type: String,
    parsed_info: String,
    now: UtcSeconds,
}

async fn upsert_candidate_and_delete_file(
    lib: &Library,
    c: StageCandidate,
) -> Result<(), mydia_db::DbError> {
    lib.db
        .write_txn(move |txn| {
            Box::pin(async move {
                let existing = import_candidates::Entity::find()
                    .filter(import_candidates::Column::LibraryPathId.eq(c.lp_id))
                    .filter(import_candidates::Column::RelativePath.eq(&c.rel))
                    .one(txn)
                    .await?;
                if let Some(row) = existing {
                    let mut active = row.into_active_model();
                    active.anchor_key = Set(c.anchor_key);
                    active.size = Set(c.size);
                    active.discovered_at = Set(c.discovered_at);
                    active.provider_type = Set(c.provider_type);
                    active.provider_id = Set(c.provider_id);
                    active.title = Set(Some(c.title));
                    active.year = Set(c.year);
                    active.media_type = Set(Some(c.media_type));
                    active.parsed_info = Set(Some(c.parsed_info));
                    active.updated_at = Set(c.now);
                    active.update(txn).await?;
                } else {
                    import_candidates::ActiveModel {
                        id: Set(DbUuid(Uuid::new_v4())),
                        library_path_id: Set(c.lp_id),
                        relative_path: Set(c.rel),
                        anchor_key: Set(c.anchor_key),
                        size: Set(c.size),
                        mtime: Set(None),
                        parsed_info: Set(Some(c.parsed_info)),
                        provider_type: Set(c.provider_type),
                        provider_id: Set(c.provider_id),
                        title: Set(Some(c.title)),
                        year: Set(c.year),
                        media_type: Set(Some(c.media_type)),
                        confidence: Set(None),
                        attempts: Set(0),
                        last_error: Set(None),
                        next_retry_at: Set(None),
                        dismissed_at: Set(None),
                        discovered_at: Set(c.discovered_at),
                        inserted_at: Set(c.now),
                        updated_at: Set(c.now),
                        queued_op: Set(None),
                        queued_at: Set(None),
                        queue_error: Set(None),
                        returned_at: Set(None),
                    }
                    .insert(txn)
                    .await?;
                }
                media_files::Entity::delete_by_id(c.file_id)
                    .exec(txn)
                    .await?;
                Ok(())
            })
        })
        .await
}

async fn demote_file(
    lib: &Library,
    show: &media_items::Model,
    file: &media_files::Model,
    lp_root: Option<&str>,
) -> DemoteOutcome {
    let (Some(lp_id), Some(rel), Some(root)) =
        (file.library_path_id, file.relative_path.as_deref(), lp_root)
    else {
        tracing::warn!(
            media_file_id = %file.id.0,
            "Show file repair: left a show-level file in place (missing library_path or relative_path)"
        );
        return DemoteOutcome::Skipped;
    };

    let full = dirs::join_storage(root, rel);
    let anchor = anchor_for(&full, root);
    let filename = Path::new(rel)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(rel);
    let fake = Path::new("/").join(filename);
    let (season, episodes_vec) = match parser::parse(&fake, Path::new("/"), LibraryKind::Series) {
        Some(p) => match p.kind {
            ParsedKind::Episode {
                season,
                episode,
                episode_end,
            } => (
                Some(season),
                (episode..=episode_end.unwrap_or(episode).max(episode)).collect::<Vec<_>>(),
            ),
            ParsedKind::Movie => (None, Vec::new()),
        },
        None => (None, Vec::new()),
    };
    let parsed_info = json!({
        "season": season,
        "episodes": episodes_vec,
        "type": show.r#type,
    })
    .to_string();
    let (provider_type, provider_id) = provider_identity(show);
    let file_id = file.id;
    let stage = StageCandidate {
        file_id,
        lp_id,
        rel: rel.to_owned(),
        anchor_key: anchor.cluster_key,
        size: file.size,
        discovered_at: file.inserted_at,
        provider_type,
        provider_id,
        title: show.title.clone(),
        year: show.year,
        media_type: show.r#type.clone(),
        parsed_info,
        now: UtcSeconds::new(lib.clock.now()),
    };

    match upsert_candidate_and_delete_file(lib, stage).await {
        Ok(()) => DemoteOutcome::Demoted,
        Err(error) => {
            tracing::warn!(
                media_file_id = %file_id.0,
                %error,
                "Show file repair: failed to demote a show-level file"
            );
            DemoteOutcome::Failed
        }
    }
}

/// Repairs every affected show, keyset-paginated by `batch_size`
/// (`ShowFileRepair.run/1`).
pub async fn run_with_batch_size(
    lib: &Library,
    batch_size: usize,
) -> Result<ShowFileRepairResult, String> {
    let batch = batch_size.max(1);
    let mut acc = ShowFileRepairResult::default();
    let mut after: Option<Uuid> = None;

    loop {
        let ids = show_ids_page(lib, after, batch).await?;
        if ids.is_empty() {
            break;
        }
        after = ids.last().copied();
        for show_id in ids {
            let relinked = match_files_to_episodes(lib, show_id).await?;
            acc.relinked += relinked;

            let Some(show) = media_items::Entity::find_by_id(DbUuid(show_id))
                .one(lib.db.conn())
                .await
                .map_err(|e| e.to_string())?
            else {
                continue;
            };
            let remaining = show_level_files(lib, Some(show_id)).await?;
            if remaining.is_empty() {
                continue;
            }
            let lp_ids: Vec<Uuid> = remaining
                .iter()
                .filter_map(|f| f.library_path_id.map(|u| u.0))
                .collect();
            let roots = lib.library_roots(&lp_ids).await.unwrap_or_default();

            for mf in &remaining {
                let root = mf
                    .library_path_id
                    .and_then(|id| roots.get(&id.0))
                    .map(String::as_str);
                match demote_file(lib, &show, mf, root).await {
                    DemoteOutcome::Demoted => acc.demoted += 1,
                    DemoteOutcome::Skipped => acc.skipped += 1,
                    DemoteOutcome::Failed => acc.failed += 1,
                }
            }
        }
    }

    if acc.relinked + acc.demoted + acc.skipped + acc.failed > 0 {
        tracing::info!(
            relinked = acc.relinked,
            demoted = acc.demoted,
            skipped = acc.skipped,
            failed = acc.failed,
            "Show file repair completed"
        );
    }

    Ok(acc)
}

/// `Mydia.Jobs.ShowFileRepair` worker.
pub struct ShowFileRepairWorker {
    lib: Library,
}

impl ShowFileRepairWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ShowFileRepairWorker {
    fn def(&self) -> &WorkerDef {
        &SHOW_FILE_REPAIR
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args: ShowFileRepairArgs = serde_json::from_value(job.args.clone()).unwrap_or_default();
        let batch_size = args.batch_size.unwrap_or(DEFAULT_BATCH_SIZE);
        match run_with_batch_size(&self.lib, batch_size).await {
            Ok(res) if res.failed > 0 => {
                Outcome::Error(format!("show_file_repair_failed:{}", res.failed))
            }
            Ok(_) => Outcome::Ok,
            Err(e) => Outcome::Error(e),
        }
    }
}
