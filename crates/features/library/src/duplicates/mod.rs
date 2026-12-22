//! Duplicate files: Elixir's `Mydia.Library.Prune` (grouping, eligibility,
//! ranking, `plan/1`, `execute/3`, `undo/2`) and `Mydia.Library.Misfile`
//! (the misfiled classification and its scan), behind the admin
//! duplicates page.
//!
//! Most items holding more than one file are not holding duplicates:
//! [`eligibility`] refuses misidentified files, one file registered twice,
//! and a feature plus its bonus content, and only what survives that gate
//! is ranked and offered for the trash. [`Duplicates::execute`] does not
//! trust the ids it is handed: it rebuilds the plan with the same keeper
//! overrides and drops any id that is not a current loser of a currently
//! eligible group.
//!
//! `send_to_review` (`Prune.send_to_review/2` and
//! `Misfile.send_to_review/2`) detaches refused groups' files and misfiled
//! files to Review through [`Library::return_to_review`], recording
//! `media_file.returned_to_review`. The profile ranker scores through the
//! quality slice's `QualityDirectory` (`quality_hooks::QualityProfileScorer`)
//! when one is attached, falling back to resolution then bitrate when there is
//! no scorer, the item has no quality profile, or a file cannot be scored.

pub(crate) mod anchor;
pub(crate) mod api;
pub mod eligibility;
pub mod misfile;
pub mod names;
pub mod ranker;
pub(crate) mod text;

/// `PathParser.parse_season_folder/1`'s segment test, shared with the
/// metadata slice's `.nfo` writer (`NfoWriter.derive_show_root` /
/// `detect_season_folders`).
pub use anchor::season_from_segment;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mydia_db::types::DbUuid;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use sea_orm::sea_query::ExprTrait as _;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entities::{episodes, media_files, media_items};
use crate::trash::TrashReason;
use crate::{Library, LibraryError};
pub use eligibility::{Refusal, RefusalReason};
pub use misfile::{Finding, MisfileReason};
pub use ranker::{Decision, ProfileScorer, RankerKind, ScoredFile};

/// Whether a group's files belong to an episode or to a movie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectType {
    Episode,
    Movie,
}

impl SubjectType {
    pub fn as_str(self) -> &'static str {
        match self {
            SubjectType::Episode => "episode",
            SubjectType::Movie => "movie",
        }
    }
}

/// One active file of a group, with its library root (for the anchor
/// folder; `None` without a library path).
#[derive(Debug, Clone, PartialEq)]
pub struct GroupFile {
    pub model: media_files::Model,
    pub root: Option<String>,
}

impl GroupFile {
    pub fn id(&self) -> Uuid {
        self.model.id.0
    }

    pub fn relative_path(&self) -> Option<&str> {
        self.model.relative_path.as_deref()
    }

    /// `metadata.duration` when it is a positive number; a zero or negative
    /// duration is treated as absent.
    pub fn duration(&self) -> Option<f64> {
        let meta: Value = serde_json::from_str(self.model.metadata.as_deref()?).ok()?;
        meta.get("duration")?.as_f64().filter(|d| *d > 0.0)
    }
}

/// One episode or movie holding more than one active file
/// (`Prune.Group`). `media_item` is the owning movie or show.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub subject_type: SubjectType,
    pub subject_id: Uuid,
    pub episode: Option<episodes::Model>,
    /// Shared by the groups of one show, so its metadata is held once.
    pub media_item: Arc<media_items::Model>,
    pub files: Vec<GroupFile>,
}

impl Group {
    /// The operator-facing name: a movie's title, or "Show S01E02".
    pub fn label(&self) -> String {
        match &self.episode {
            None => self.media_item.title.clone(),
            Some(ep) => format!(
                "{} S{:02}E{:02}",
                self.media_item.title, ep.season_number, ep.episode_number
            ),
        }
    }
}

/// The current plan (`Prune.plan/1`): what can be pruned, what was refused
/// and why, and which files of each refused group look misfiled.
#[derive(Debug, Clone)]
pub struct Plan {
    pub decisions: Vec<Decision>,
    pub refusals: Vec<(Group, Refusal)>,
    /// Refused groups' suspect file ids by subject id, leaving out
    /// `duplicate_registration` groups.
    pub suspects: HashMap<Uuid, HashSet<Uuid>>,
}

/// Why `execute` skipped a requested id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aborted {
    /// The file's group was refused, for this reason.
    Refused(RefusalReason),
    /// The file is its group's keeper.
    WouldLeaveNoFile,
    /// The file is in no group.
    NotInAnyGroup,
    /// The file is no longer a suspect of a misfiled item
    /// (`Misfile.send_to_review/2`).
    NotASuspect,
}

impl Aborted {
    pub fn as_str(self) -> &'static str {
        match self {
            Aborted::Refused(r) => r.as_str(),
            Aborted::WouldLeaveNoFile => "would_leave_no_file",
            Aborted::NotInAnyGroup => "not_in_any_group",
            Aborted::NotASuspect => "not_a_suspect",
        }
    }
}

/// The outcome of `execute`: partial failure is reported, not rolled back.
#[derive(Debug, Clone, Default)]
pub struct ExecuteResult {
    pub trashed: Vec<media_files::Model>,
    pub failed: Vec<(Uuid, String)>,
    pub aborted: Vec<(Uuid, Aborted)>,
}

/// The outcome of `send_to_review`: each file is its own transaction, so a
/// failure is reported while earlier files stay returned.
#[derive(Debug, Clone, Default)]
pub struct SendToReviewResult {
    pub returned: Vec<media_files::Model>,
    pub failed: Vec<(Uuid, String)>,
    pub aborted: Vec<(Uuid, Aborted)>,
}

/// The outcome of `undo`.
#[derive(Debug, Clone, Default)]
pub struct UndoResult {
    pub restored: Vec<media_files::Model>,
    pub failed: Vec<(Uuid, String)>,
}

/// The duplicates service over a [`Library`].
#[derive(Clone)]
pub struct Duplicates {
    lib: Library,
    scorer: Option<Arc<dyn ProfileScorer>>,
}

impl Duplicates {
    /// Uses the library's `QualityDirectory` hook as the scorer when one is
    /// attached; `with_scorer` can replace it.
    pub fn new(lib: Library) -> Self {
        let scorer = lib.quality.clone().map(|directory| {
            Arc::new(crate::quality_hooks::QualityProfileScorer { directory })
                as Arc<dyn ProfileScorer>
        });
        Self { lib, scorer }
    }

    /// Over the server's library, with the scorer registered in `Services`.
    pub fn from_state(state: &AppState) -> Self {
        let lib = Library::from_state(state);
        let scorer = state.services.get::<dyn ProfileScorer>().or_else(|| {
            lib.quality.clone().map(|directory| {
                Arc::new(crate::quality_hooks::QualityProfileScorer { directory })
                    as Arc<dyn ProfileScorer>
            })
        });
        Self { lib, scorer }
    }

    #[must_use]
    pub fn with_scorer(mut self, scorer: Arc<dyn ProfileScorer>) -> Self {
        self.scorer = Some(scorer);
        self
    }

    /// Every group, episodes then movies (`Grouping.list_groups/0`), each
    /// ordered by title and episode, files by insertion. Two queries,
    /// because a TV file carries `episode_id` with `media_item_id` NULL.
    pub async fn groups(&self) -> Result<Vec<Group>, LibraryError> {
        let conn = self.lib.db.conn();
        let episode_ids = self.multi_file_ids(media_files::Column::EpisodeId).await?;
        let movie_ids = self
            .multi_file_ids(media_files::Column::MediaItemId)
            .await?;
        let episodes = by_chunks(&episode_ids, |chunk| {
            episodes::Entity::find()
                .filter(episodes::Column::Id.is_in(chunk))
                .all(conn)
        })
        .await?;
        let mut item_ids: HashSet<Uuid> = episodes.iter().map(|e| e.media_item_id.0).collect();
        item_ids.extend(movie_ids.iter().copied());
        let item_ids: Vec<Uuid> = item_ids.into_iter().collect();
        let items: HashMap<Uuid, Arc<media_items::Model>> = by_chunks(&item_ids, |chunk| {
            media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(chunk))
                .all(conn)
        })
        .await?
        .into_iter()
        .map(|i| (i.id.0, Arc::new(i)))
        .collect();
        let mut episode_files = self
            .files_by(media_files::Column::EpisodeId, &episode_ids)
            .await?;
        let mut movie_files = self
            .files_by(media_files::Column::MediaItemId, &movie_ids)
            .await?;

        let mut episode_groups: Vec<Group> = episodes
            .into_iter()
            .filter_map(|ep| {
                let item = items.get(&ep.media_item_id.0)?.clone();
                let group_files = episode_files.remove(&ep.id.0)?;
                Some(Group {
                    subject_type: SubjectType::Episode,
                    subject_id: ep.id.0,
                    episode: Some(ep),
                    media_item: item,
                    files: group_files,
                })
            })
            .collect();
        episode_groups.sort_by_cached_key(|g| {
            let ep = g.episode.as_ref();
            (
                g.media_item.title.to_lowercase(),
                g.media_item.id.0,
                ep.map(|e| e.season_number),
                ep.map(|e| e.episode_number),
                g.subject_id,
            )
        });
        let mut movie_groups: Vec<Group> = movie_ids
            .iter()
            .filter_map(|id| {
                let item = items.get(id)?.clone();
                let group_files = movie_files.remove(id)?;
                Some(Group {
                    subject_type: SubjectType::Movie,
                    subject_id: *id,
                    episode: None,
                    media_item: item,
                    files: group_files,
                })
            })
            .collect();
        movie_groups.sort_by_cached_key(|g| (g.media_item.title.to_lowercase(), g.subject_id));
        episode_groups.extend(movie_groups);
        Ok(episode_groups)
    }

    /// Subjects holding more than one active file. `count(id)`, not a count
    /// over a nullable column (boolean aggregates fail on PostgreSQL).
    async fn multi_file_ids(&self, column: media_files::Column) -> Result<Vec<Uuid>, LibraryError> {
        let ids: Vec<Option<DbUuid>> = media_files::Entity::find()
            .select_only()
            .column(column)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(column.is_not_null())
            .group_by(column)
            .having(media_files::Column::Id.count().gt(1))
            .into_tuple()
            .all(self.lib.db.conn())
            .await?;
        Ok(ids.into_iter().flatten().map(|i| i.0).collect())
    }

    /// `Grouping.files_for/2`: the active files of each subject, by insertion.
    async fn files_by(
        &self,
        column: media_files::Column,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<GroupFile>>, LibraryError> {
        let conn = self.lib.db.conn();
        let mut files = by_chunks(ids, |chunk| {
            media_files::Entity::find()
                .filter(media_files::Column::TrashedAt.is_null())
                .filter(column.is_in(chunk))
                .all(conn)
        })
        .await?;
        files.sort_by_key(|f| (f.inserted_at, f.id.0));
        let roots = self.roots(&files).await?;
        let mut by_subject: HashMap<Uuid, Vec<GroupFile>> = HashMap::new();
        for model in files {
            let subject = match column {
                media_files::Column::EpisodeId => model.episode_id,
                _ => model.media_item_id,
            };
            let Some(subject) = subject else { continue };
            let root = model.library_path_id.and_then(|l| roots.get(&l.0).cloned());
            by_subject
                .entry(subject.0)
                .or_default()
                .push(GroupFile { model, root });
        }
        Ok(by_subject)
    }

    async fn roots(
        &self,
        files: &[media_files::Model],
    ) -> Result<HashMap<Uuid, String>, LibraryError> {
        let ids: Vec<Uuid> = files
            .iter()
            .filter_map(|f| f.library_path_id.map(|l| l.0))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        match (&self.lib.paths, ids.is_empty()) {
            (Some(paths), false) => paths.roots(&ids).await.map_err(LibraryError::LibraryPaths),
            _ => Ok(HashMap::new()),
        }
    }

    /// How many groups [`Self::plan`] would offer for pruning (the home
    /// page's tile), without ranking them or looking for suspects.
    pub async fn count(&self) -> Result<usize, LibraryError> {
        let groups = self.groups().await?;
        // Parsing every name is CPU work: keep it off the async workers.
        tokio::task::spawn_blocking(move || {
            groups
                .iter()
                .filter(|g| eligibility::check(g).is_ok())
                .count()
        })
        .await
        .map_err(|e| LibraryError::Invalid(e.to_string()))
    }

    /// `Prune.plan/1`. `keepers` maps a group's subject id to the file the
    /// operator chose instead of the ranked keeper.
    pub async fn plan(&self, keepers: &HashMap<Uuid, Uuid>) -> Result<Plan, LibraryError> {
        let mut decisions = Vec::new();
        let mut refusals = Vec::new();
        for group in self.groups().await? {
            match eligibility::check(&group) {
                Ok(()) => {
                    let keeper = keepers.get(&group.subject_id).copied();
                    decisions.push(ranker::decide(group, keeper, self.scorer.as_deref()).await?);
                }
                Err(refusal) => refusals.push((group, refusal)),
            }
        }
        let suspects = refusals
            .iter()
            .filter(|(_, r)| r.reason() != RefusalReason::DuplicateRegistration)
            .map(|(g, _)| {
                let ids = eligibility::suspect_files(g)
                    .iter()
                    .map(|f| f.id())
                    .collect();
                (g.subject_id, ids)
            })
            .collect();
        Ok(Plan {
            decisions,
            refusals,
            suspects,
        })
    }

    /// `Prune.execute/3`: trashes the requested files (reason `pruned`)
    /// that are current losers of currently eligible groups, re-ranked with
    /// the same `keepers` the operator's plan was built from. One
    /// `media_file.pruned` activity entry per group that lost a file.
    pub async fn execute(
        &self,
        file_ids: &[Uuid],
        actor_id: &str,
        keepers: &HashMap<Uuid, Uuid>,
    ) -> Result<ExecuteResult, LibraryError> {
        let requested: HashSet<Uuid> = file_ids.iter().copied().collect();
        let plan = self.plan(keepers).await?;

        let refused: Vec<(Uuid, Aborted)> = plan
            .refusals
            .iter()
            .flat_map(|(g, r)| {
                g.files
                    .iter()
                    .filter(|f| requested.contains(&f.id()))
                    .map(|f| (f.id(), Aborted::Refused(r.reason())))
            })
            .collect();
        // Prepended in Elixir, so last decision first.
        let aborted_keepers: Vec<(Uuid, Aborted)> = plan
            .decisions
            .iter()
            .rev()
            .filter(|d| requested.contains(&d.keeper.id()))
            .map(|d| (d.keeper.id(), Aborted::WouldLeaveNoFile))
            .collect();
        let known: HashSet<Uuid> = plan
            .decisions
            .iter()
            .flat_map(|d| std::iter::once(d.keeper.id()).chain(d.losers.iter().map(GroupFile::id)))
            .collect();
        let refused_ids: HashSet<Uuid> = refused.iter().map(|(id, _)| *id).collect();
        let unknown = file_ids
            .iter()
            .filter(|id| !known.contains(id) && !refused_ids.contains(id))
            .map(|id| (*id, Aborted::NotInAnyGroup));

        let mut result = ExecuteResult::default();
        for decision in &plan.decisions {
            let losers: Vec<&GroupFile> = decision
                .losers
                .iter()
                .filter(|f| requested.contains(&f.id()))
                .collect();
            if losers.is_empty() {
                continue;
            }
            let mut group_ok = Vec::new();
            for file in losers {
                match self
                    .lib
                    .trash_media_file(file.id(), Some(TrashReason::Pruned), true)
                    .await
                {
                    Ok(trashed) => group_ok.push(trashed),
                    Err(e) => {
                        tracing::error!(media_file_id = %file.id(), reason = %e, "Prune could not trash media file");
                        result.failed.push((file.id(), e.to_string()));
                    }
                }
            }
            if !group_ok.is_empty() {
                self.files_pruned(decision, &group_ok, actor_id);
            }
            result.trashed.extend(group_ok);
        }
        result.aborted = refused
            .into_iter()
            .chain(aborted_keepers)
            .chain(unknown)
            .collect();
        Ok(result)
    }

    /// `Events.files_pruned/4`.
    fn files_pruned(&self, decision: &Decision, losers: &[media_files::Model], actor_id: &str) {
        let item = &decision.group.media_item;
        let bytes: i64 = losers.iter().map(|f| f.size.unwrap_or(0)).sum();
        let (resource_type, resource_id) = resource(decision.keeper.model.episode_id, item);
        self.lib.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_file.pruned".into(),
            actor_type: Some("user".into()),
            actor_id: Some(actor_id.to_owned()),
            resource_type: Some(resource_type.into()),
            resource_id: Some(resource_id),
            severity: Severity::Info,
            metadata: json!({
                "title": item.title,
                "media_type": item.r#type,
                "kept": decision.keeper.model.relative_path,
                "kept_id": decision.keeper.id().to_string(),
                "trashed": losers.iter().map(|f| f.relative_path.clone()).collect::<Vec<_>>(),
                "trashed_ids": losers.iter().map(|f| f.id.0.to_string()).collect::<Vec<_>>(),
                "bytes_reclaimed": bytes,
            }),
        });
    }

    /// `Prune.undo/2`: restores the listed files that are still trashed; an
    /// id matching no trashed row is ignored. One `media_file.prune_undone`
    /// entry per episode or movie.
    pub async fn undo(
        &self,
        file_ids: &[Uuid],
        actor_id: &str,
    ) -> Result<UndoResult, LibraryError> {
        let conn = self.lib.db.conn();
        let rows = by_chunks(file_ids, |chunk| {
            media_files::Entity::find()
                .filter(media_files::Column::Id.is_in(chunk))
                .filter(media_files::Column::TrashedAt.is_not_null())
                .all(conn)
        })
        .await?;
        let mut result = UndoResult::default();
        let mut restored_rows = Vec::new();
        for row in rows {
            match self.lib.restore_media_file(row.id.0).await {
                Ok(_) => {
                    let fresh = media_files::Entity::find_by_id(row.id)
                        .one(conn)
                        .await?
                        .unwrap_or_else(|| row.clone());
                    result.restored.push(fresh);
                    restored_rows.push(row);
                }
                Err(e) => {
                    tracing::error!(media_file_id = %row.id.0, reason = %e, "Prune could not restore a trashed media file");
                    result.failed.push((row.id.0, e.to_string()));
                }
            }
        }
        self.announce_restored(&restored_rows, actor_id).await?;
        Ok(result)
    }

    /// One `prune_undone` entry per subject (the episode, or the movie), so
    /// two episodes of one show restored together are two entries.
    async fn announce_restored(
        &self,
        rows: &[media_files::Model],
        actor_id: &str,
    ) -> Result<(), LibraryError> {
        let conn = self.lib.db.conn();
        let mut by_subject: Vec<((bool, Uuid), Vec<&media_files::Model>)> = Vec::new();
        for row in rows {
            let key = match (row.episode_id, row.media_item_id) {
                (Some(e), _) => (true, e.0),
                (None, Some(m)) => (false, m.0),
                (None, None) => continue,
            };
            match by_subject.iter_mut().find(|(k, _)| *k == key) {
                Some((_, files)) => files.push(row),
                None => by_subject.push((key, vec![row])),
            }
        }
        for ((is_episode, id), files) in by_subject {
            let item_id = if is_episode {
                match episodes::Entity::find_by_id(DbUuid(id)).one(conn).await? {
                    Some(ep) => ep.media_item_id,
                    None => continue,
                }
            } else {
                DbUuid(id)
            };
            let Some(item) = media_items::Entity::find_by_id(item_id).one(conn).await? else {
                continue;
            };
            let bytes: i64 = files.iter().map(|f| f.size.unwrap_or(0)).sum();
            let (resource_type, resource_id) = resource(files[0].episode_id, &item);
            self.lib.events.publish(ActivityRecord {
                category: "media".into(),
                kind: "media_file.prune_undone".into(),
                actor_type: Some("user".into()),
                actor_id: Some(actor_id.to_owned()),
                resource_type: Some(resource_type.into()),
                resource_id: Some(resource_id),
                severity: Severity::Info,
                metadata: json!({
                    "title": item.title,
                    "media_type": item.r#type,
                    "restored": files.iter().map(|f| f.relative_path.clone()).collect::<Vec<_>>(),
                    "restored_ids": files.iter().map(|f| f.id.0.to_string()).collect::<Vec<_>>(),
                    "bytes_restored": bytes,
                }),
            });
        }
        Ok(())
    }

    /// `Prune.send_to_review/2`: sends files of currently refused groups
    /// (never `duplicate_registration`) to Review, re-verifying each id
    /// against a fresh plan. Sending every file of a group is refused
    /// (`would_leave_no_file`: an item keeps at least one file), and an id in
    /// no refused group is `not_in_any_group`. Each file is its own
    /// transaction through [`Library::return_to_review`]; a failure is
    /// reported, not rolled back.
    pub async fn send_to_review(
        &self,
        file_ids: &[Uuid],
        actor_id: &str,
    ) -> Result<SendToReviewResult, LibraryError> {
        let requested: HashSet<Uuid> = file_ids.iter().copied().collect();
        let plan = self.plan(&HashMap::new()).await?;
        let groups: Vec<&Group> = plan
            .refusals
            .iter()
            .filter(|(_, r)| r.reason() != RefusalReason::DuplicateRegistration)
            .map(|(g, _)| g)
            .collect();

        let mut sendable: Vec<Uuid> = Vec::new();
        let mut whole_group: Vec<(Uuid, Aborted)> = Vec::new();
        for group in &groups {
            let picked: Vec<Uuid> = group
                .files
                .iter()
                .map(GroupFile::id)
                .filter(|id| requested.contains(id))
                .collect();
            if picked.is_empty() {
                continue;
            }
            if picked.len() == group.files.len() {
                whole_group.extend(picked.into_iter().map(|id| (id, Aborted::WouldLeaveNoFile)));
            } else {
                sendable.extend(picked);
            }
        }
        let known: HashSet<Uuid> = groups
            .iter()
            .flat_map(|g| g.files.iter().map(GroupFile::id))
            .collect();
        let unknown = unique(file_ids)
            .into_iter()
            .filter(|id| !known.contains(id))
            .map(|id| (id, Aborted::NotInAnyGroup));

        let mut result = self.return_files(&sendable, actor_id, "Prune").await;
        result.aborted = whole_group.into_iter().chain(unknown).collect();
        Ok(result)
    }

    /// `Misfile.send_to_review/2`: sends suspect files to Review after
    /// re-verifying each against a fresh classification of its owning item.
    /// An id that is no longer a suspect is `not_a_suspect`; sending every
    /// file of an item is `would_leave_no_file`. The bytes stay.
    pub async fn send_misfiled_to_review(
        &self,
        file_ids: &[Uuid],
        actor_id: &str,
    ) -> Result<SendToReviewResult, LibraryError> {
        let requested: HashSet<Uuid> = file_ids.iter().copied().collect();
        let item_ids = self.owning_item_ids(file_ids).await?;
        let current = if item_ids.is_empty() {
            Vec::new()
        } else {
            misfile::findings(self, Some(&item_ids)).await?
        };

        let mut sendable: Vec<Uuid> = Vec::new();
        let mut whole_item: Vec<(Uuid, Aborted)> = Vec::new();
        for finding in &current {
            let picked: Vec<Uuid> = finding
                .suspects
                .iter()
                .map(|(f, _)| f.id())
                .filter(|id| requested.contains(id))
                .collect();
            if picked.is_empty() {
                continue;
            }
            if picked.len() >= finding.file_count {
                whole_item.extend(picked.into_iter().map(|id| (id, Aborted::WouldLeaveNoFile)));
            } else {
                sendable.extend(picked);
            }
        }
        let known: HashSet<Uuid> = current
            .iter()
            .flat_map(|f| f.suspects.iter().map(|(file, _)| file.id()))
            .collect();
        let not_suspect = unique(file_ids)
            .into_iter()
            .filter(|id| !known.contains(id))
            .map(|id| (id, Aborted::NotASuspect));

        let mut result = self.return_files(&sendable, actor_id, "Misfile").await;
        result.aborted = whole_item.into_iter().chain(not_suspect).collect();
        Ok(result)
    }

    async fn return_files(
        &self,
        file_ids: &[Uuid],
        actor_id: &str,
        source: &str,
    ) -> SendToReviewResult {
        let mut result = SendToReviewResult::default();
        for id in file_ids {
            match self.lib.return_to_review(*id, actor_id).await {
                Ok(deleted) => result.returned.push(deleted),
                Err(e) => {
                    tracing::error!(media_file_id = %id, reason = %e, "{source} could not send a media file to Review");
                    result.failed.push((*id, e.to_string()));
                }
            }
        }
        result
    }

    /// `Misfile.owning_item_ids/1`: the movies and shows owning the files,
    /// a TV file through its episode.
    async fn owning_item_ids(&self, file_ids: &[Uuid]) -> Result<Vec<Uuid>, LibraryError> {
        let conn = self.lib.db.conn();
        let files = by_chunks(file_ids, |chunk| {
            media_files::Entity::find()
                .filter(media_files::Column::Id.is_in(chunk))
                .all(conn)
        })
        .await?;
        let episode_ids: Vec<Uuid> = files
            .iter()
            .filter_map(|f| f.episode_id.map(|e| e.0))
            .collect();
        let episode_items: HashMap<Uuid, Uuid> = by_chunks(&episode_ids, |chunk| {
            episodes::Entity::find()
                .filter(episodes::Column::Id.is_in(chunk))
                .all(conn)
        })
        .await?
        .into_iter()
        .map(|e| (e.id.0, e.media_item_id.0))
        .collect();
        let owners: HashSet<Uuid> = files
            .iter()
            .filter_map(|f| match (f.media_item_id, f.episode_id) {
                (Some(item), _) => Some(item.0),
                (None, Some(ep)) => episode_items.get(&ep.0).copied(),
                (None, None) => None,
            })
            .collect();
        Ok(owners.into_iter().collect())
    }

    /// `Misfile.scan/0`: every movie and show with at least one suspect
    /// file, by title. Parses every active file: for an operator-triggered
    /// scan, not a render path.
    pub async fn scan_misfiled(&self) -> Result<Vec<Finding>, LibraryError> {
        misfile::scan(self).await
    }

    pub(crate) fn library(&self) -> &Library {
        &self.lib
    }
}

/// `Enum.uniq/1`: first occurrences, in order.
fn unique(ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.iter().copied().filter(|id| seen.insert(*id)).collect()
}

/// `Events.upgrade_resource/2`: the episode when the file has one, else the
/// media item.
fn resource(episode_id: Option<DbUuid>, item: &media_items::Model) -> (&'static str, Uuid) {
    match episode_id {
        Some(e) => ("episode", e.0),
        None => ("media_item", item.id.0),
    }
}

/// Runs `query` over `ids` in chunks (bound-parameter limits) and joins the
/// rows.
pub(crate) async fn by_chunks<'a, T, F, Fut>(
    ids: &[Uuid],
    mut query: F,
) -> Result<Vec<T>, LibraryError>
where
    F: FnMut(Vec<DbUuid>) -> Fut,
    Fut: Future<Output = Result<Vec<T>, sea_orm::DbErr>> + 'a,
{
    let mut out = Vec::new();
    for chunk in ids.chunks(500) {
        out.extend(query(chunk.iter().copied().map(DbUuid).collect()).await?);
    }
    Ok(out)
}
