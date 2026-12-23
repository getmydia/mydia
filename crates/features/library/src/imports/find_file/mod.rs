//! "Find file on disk" on the detail page: the import candidates that may be
//! the file of a movie or episode that has none
//! (`Mydia.Library.CandidateSuggestions`), attaching one of them
//! (`CandidatePromotion.attach/3`) and the review-mode scans that look for
//! more (`ImportRuns.start_review_scans/2`).

pub(crate) mod api;

use std::collections::{BTreeMap, HashSet};

use mydia_core::auth::Principal;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_jobs::Jobs;
use mydia_release_parser::ParsedFileInfo;
use mydia_release_parser::text::{match_tokens, title_similarity};
use sea_orm::sea_query::{Expr, ExprTrait as _};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, ConnectionTrait as _, DatabaseTransaction,
    EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::ingest::{PromotionError, db_promo, insert_error_text, new_file, parsed_map, promo_db};
use super::runs::{ImportCandidatesChanged, ImportMode, require_editor};
use crate::entities::{episodes, import_candidates, media_files, media_items};
use crate::episode_links::add_episode_links;
use crate::fix_match::provider_identity;
use crate::hooks::LibraryPathData;
use crate::search::contains_expr;
use crate::{Library, LibraryError};

const POOL_CAP: u64 = 500;
const LIMIT: usize = 25;
const TITLE_FLOOR: f64 = 0.8;
const MAX_TOKENS: usize = 5;
const MIN_TOKEN_LENGTH: usize = 3;

/// The item a found file would belong to.
#[derive(Debug, Clone)]
pub enum FileTarget {
    Movie(media_items::Model),
    Episode {
        show: media_items::Model,
        episode: episodes::Model,
    },
}

impl FileTarget {
    fn item(&self) -> &media_items::Model {
        match self {
            Self::Movie(item) => item,
            Self::Episode { show, .. } => show,
        }
    }

    fn episode(&self) -> Option<&episodes::Model> {
        match self {
            Self::Movie(_) => None,
            Self::Episode { episode, .. } => Some(episode),
        }
    }

    /// `import_candidates.media_type` of a matching candidate.
    fn media_type(&self) -> &'static str {
        match self {
            Self::Movie(_) => "movie",
            Self::Episode { .. } => "tv_show",
        }
    }

    /// `compatible_library_types/1`.
    fn fits_library(&self, library: &LibraryPathData) -> bool {
        match self {
            Self::Movie(_) => matches!(&*library.r#type, "movies" | "mixed"),
            Self::Episode { .. } => matches!(&*library.r#type, "series" | "mixed"),
        }
    }
}

/// A file no item owns that may be the target's.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryFileSuggestion)]
pub struct FileSuggestion {
    pub candidate_id: Uuid,
    pub name: String,
    /// The file's directory, from the library's root.
    pub folder: String,
    pub size: Option<i64>,
    pub reasons: SuggestionReasons,
    #[serde(skip)]
    pub score: f64,
}

/// Why a file is suggested.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryFileSuggestionReasons)]
pub struct SuggestionReasons {
    /// It was identified as this title before, for example when the title was
    /// removed from the library.
    pub same_title: bool,
    /// How alike the titles are, 0 to 1.
    pub title_similarity: Option<f64>,
    /// The movie's year, when the file has it too.
    pub year: Option<i32>,
    /// The file is named after this season and episode.
    pub episode: Option<SuggestedEpisode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibrarySuggestedEpisode)]
pub struct SuggestedEpisode {
    pub season_number: i32,
    pub episode_number: i32,
}

impl SuggestionReasons {
    /// Identity dominates; a year or episode hit separates look-alikes.
    fn score(&self) -> f64 {
        let mut score = self.title_similarity.unwrap_or(0.0);
        if self.same_title {
            score += 10.0;
        }
        if self.year.is_some() {
            score += 0.5;
        }
        if self.episode.is_some() {
            score += 2.0;
        }
        score
    }

    /// A year alone does not make a file likely.
    fn plausible(&self) -> bool {
        self.same_title
            || self.episode.is_some()
            || self.title_similarity.is_some_and(|s| s >= TITLE_FLOOR)
    }
}

/// A library being searched for new files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryFileScan)]
pub struct FileScan {
    pub run_id: Uuid,
    pub library: String,
}

/// Why a file was not attached.
#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    #[error("another item owns the file")]
    Taken,
    #[error("the file is of another media type")]
    WrongKind,
    #[error("the file is not on disk")]
    FileMissing,
    #[error("the file is being imported or deleted")]
    Queued,
    #[error("the file's library is gone")]
    LibraryMissing,
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Library(#[from] LibraryError),
}

impl Classify for AttachError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Taken | Self::Queued => ErrorKind::Conflict,
            Self::WrongKind => ErrorKind::Invalid,
            Self::FileMissing | Self::LibraryMissing => ErrorKind::NotFound,
            Self::Failed(_) => ErrorKind::Unavailable,
            Self::Library(error) => error.kind(),
        }
    }
}

impl From<PromotionError> for AttachError {
    fn from(error: PromotionError) -> Self {
        match error {
            PromotionError::DuplicatePath { .. } | PromotionError::CandidateMissing(_) => {
                Self::Taken
            }
            PromotionError::IncompatibleMediaType { .. } => Self::WrongKind,
            PromotionError::FileMissing => Self::FileMissing,
            PromotionError::Queued => Self::Queued,
            PromotionError::LibraryPathMissing(_) => Self::LibraryMissing,
            other => Self::Failed(other.format_error()),
        }
    }
}

impl Library {
    /// The movie `item_id`, or its episode `episode_id`, as `p` may see them.
    pub async fn file_target(
        &self,
        p: &Principal,
        item_id: Uuid,
        episode_id: Option<Uuid>,
    ) -> Result<FileTarget, LibraryError> {
        require_editor(p)?;
        let item = self.item_for(p, item_id).await?;
        match episode_id {
            Some(id) => {
                let episode = self.episode_for(p, id).await?;
                if episode.media_item_id != item.id {
                    return Err(LibraryError::NotFound);
                }
                Ok(FileTarget::Episode {
                    show: item,
                    episode,
                })
            }
            None if item.r#type == "movie" => Ok(FileTarget::Movie(item)),
            None => Err(LibraryError::Invalid(
                "A show's file belongs to one of its episodes".to_owned(),
            )),
        }
    }

    /// `CandidateSuggestions.suggest_for/2`: the likely files, best first.
    /// With a `query`, every file whose path contains it.
    pub async fn suggest_files(
        &self,
        target: &FileTarget,
        query: Option<&str>,
    ) -> Result<Vec<FileSuggestion>, LibraryError> {
        let query = query.map(str::trim).filter(|q| !q.is_empty());
        let libraries = self.libraries_for(target).await?;
        if libraries.is_empty() {
            return Ok(Vec::new());
        }
        let identity = provider_identity(target.item());
        let identity = identity.0.zip(identity.1);
        let pool = self
            .suggestion_pool(target, &libraries, identity.as_ref(), query)
            .await?;
        let mut suggestions: Vec<FileSuggestion> = pool
            .into_iter()
            .map(|c| suggestion(&c, target, identity.as_ref(), &libraries))
            .filter(|s| query.is_some() || s.reasons.plausible())
            .collect();
        suggestions.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then(a.candidate_id.cmp(&b.candidate_id))
        });
        suggestions.truncate(LIMIT);
        Ok(suggestions)
    }

    /// The enabled stored libraries that can hold the target's file.
    async fn libraries_for(
        &self,
        target: &FileTarget,
    ) -> Result<BTreeMap<Uuid, LibraryPathData>, LibraryError> {
        let Some(paths) = &self.paths else {
            return Ok(BTreeMap::new());
        };
        Ok(paths
            .list()
            .await
            .map_err(LibraryError::LibraryPaths)?
            .into_iter()
            .filter(|library| target.fits_library(library))
            .filter_map(|library| Some((Uuid::parse_str(&library.id).ok()?, library)))
            .collect())
    }

    /// Every candidate worth ranking. Without a query, only those identified
    /// as the item or named with a word of its title, so the whole table is
    /// never loaded and parsed.
    async fn suggestion_pool(
        &self,
        target: &FileTarget,
        libraries: &BTreeMap<Uuid, LibraryPathData>,
        identity: Option<&(String, String)>,
        query: Option<&str>,
    ) -> Result<Vec<import_candidates::Model>, LibraryError> {
        use import_candidates::Column;

        let path_contains = |word: &str| {
            contains_expr(
                self.db.backend(),
                "\"import_candidates\".\"relative_path\"",
                &word.to_lowercase(),
            )
        };
        let same_title = identity.map(|(provider, id)| {
            Column::ProviderType
                .eq(provider)
                .and(Column::ProviderId.eq(id))
        });
        let narrowed = match query {
            Some(query) => Condition::any().add(path_contains(query)),
            None => title_words(&target.item().title)
                .iter()
                .map(|word| path_contains(word))
                .chain(same_title.clone())
                .fold(Condition::any(), Condition::add),
        };
        if narrowed.is_empty() {
            return Ok(Vec::new());
        }
        let mut select = import_candidates::Entity::find()
            .filter(Column::LibraryPathId.is_in(libraries.keys().map(|id| DbUuid(*id))))
            .filter(Column::QueuedOp.is_null())
            .filter(
                Column::MediaType
                    .is_null()
                    .or(Column::MediaType.eq(target.media_type())),
            )
            // A path a media file owns, a trashed one included, can never be
            // attached, whatever stale candidate remains.
            .filter(Expr::cust(
                "NOT EXISTS (SELECT 1 FROM media_files AS owned \
                 WHERE owned.library_path_id = import_candidates.library_path_id \
                 AND owned.relative_path = import_candidates.relative_path)",
            ))
            .filter(narrowed);
        if let Some(same_title) = same_title {
            select =
                select.order_by_desc(Expr::Case(Box::new(Expr::case(same_title, 1).finally(0))));
        }
        Ok(select
            .order_by_desc(Column::DiscoveredAt)
            .limit(POOL_CAP)
            .all(self.db.conn())
            .await?)
    }

    /// `CandidatePromotion.attach/3`: makes the candidate's file the
    /// target's. A dismissed candidate is fine, a queued one is not: that
    /// operation already decided its fate. A file of several episodes is
    /// linked to each one that exists.
    pub async fn attach_file(
        &self,
        p: &Principal,
        target: &FileTarget,
        candidate_id: Uuid,
    ) -> Result<media_files::Model, AttachError> {
        require_editor(p)?;
        let candidate = import_candidates::Entity::find_by_id(DbUuid(candidate_id))
            .one(self.db.conn())
            .await
            .map_err(LibraryError::from)?
            .ok_or(AttachError::Taken)?;
        let attached = match self.candidate_on_disk(&candidate).await {
            Ok(()) => self.commit_attach(&candidate, target).await,
            Err(error) => Err(error),
        };
        match attached {
            Ok(file) => {
                let item_id = target.item().id.0;
                self.write_media_nfos(item_id).await;
                self.reconcile_sidecars_for_files(&[file.id.0]).await;
                self.events.publish(crate::ItemUpdated { id: item_id });
                self.candidates_changed(&candidate);
                Ok(file)
            }
            Err(error) => {
                if matches!(
                    error,
                    PromotionError::FileMissing | PromotionError::DuplicatePath { .. }
                ) {
                    import_candidates::Entity::delete_many()
                        .filter(import_candidates::Column::Id.eq(candidate.id))
                        .filter(import_candidates::Column::QueuedOp.is_null())
                        .exec(self.db.conn())
                        .await
                        .map_err(LibraryError::from)?;
                    self.candidates_changed(&candidate);
                }
                Err(error.into())
            }
        }
    }

    fn candidates_changed(&self, candidate: &import_candidates::Model) {
        self.events.publish(ImportCandidatesChanged {
            library_path_id: candidate.library_path_id.0,
        });
    }

    /// Only a definite "not found" is a missing file: a backend that does not
    /// answer says nothing about the object, so the candidate must stay.
    async fn candidate_on_disk(
        &self,
        candidate: &import_candidates::Model,
    ) -> Result<(), PromotionError> {
        let library_path_id = candidate.library_path_id.0;
        let library = self
            .resolve_stored_library_path(library_path_id)
            .await
            .map_err(|error| match error {
                LibraryError::NotFound => PromotionError::LibraryPathMissing(library_path_id),
                other => PromotionError::Db(other.to_string()),
            })?;
        let storage = |error: crate::storage::StorageError| {
            if error.is_not_found() {
                PromotionError::FileMissing
            } else {
                PromotionError::Storage(error.to_string())
            }
        };
        self.storage()
            .source(&library.path, &candidate.relative_path)
            .await
            .map_err(storage)?
            .stat()
            .await
            .map_err(storage)?;
        Ok(())
    }

    async fn commit_attach(
        &self,
        candidate: &import_candidates::Model,
        target: &FileTarget,
    ) -> Result<media_files::Model, PromotionError> {
        let now = UtcSeconds::new(self.clock.now());
        let (id, library) = (candidate.id, candidate.library_path_id);
        let target = target.clone();
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    // Serialize with promotions of the same library.
                    if txn.get_database_backend() == sea_orm::DbBackend::Postgres {
                        txn.execute_unprepared(&format!(
                            "SELECT id FROM library_paths WHERE id = '{}' FOR UPDATE",
                            library.0
                        ))
                        .await?;
                    }
                    attach_in(txn, id, &target, now).await.map_err(promo_db)
                })
            })
            .await
            .map_err(db_promo)
    }

    /// `ImportRuns.start_review_scans/2`: records the new files of every
    /// library that could hold the target. A review run never imports
    /// anything by itself. A library that is already being scanned keeps that
    /// scan.
    pub async fn scan_for_files(
        &self,
        p: &Principal,
        target: &FileTarget,
        jobs: &Jobs,
    ) -> Result<Vec<FileScan>, LibraryError> {
        require_editor(p)?;
        let mut scans = Vec::new();
        for (id, library) in self.libraries_for(target).await? {
            let run = match self.active_import_run(id).await? {
                Some(run) => Some(run),
                None => match self
                    .start_import_run(p, id, ImportMode::Review, Some(jobs))
                    .await
                {
                    Ok(run) => Some(run),
                    // Another scan of the library started first.
                    Err(LibraryError::Conflict(_)) => self.active_import_run(id).await?,
                    Err(error) => {
                        tracing::warn!(library_path_id = %id, %error, "Failed to start a scan for files");
                        None
                    }
                },
            };
            if let Some(run) = run {
                scans.push(FileScan {
                    run_id: run.id,
                    library: self.library_name(&library).await?,
                });
            }
        }
        Ok(scans)
    }
}

async fn attach_in(
    txn: &DatabaseTransaction,
    candidate_id: DbUuid,
    target: &FileTarget,
    now: UtcSeconds,
) -> Result<media_files::Model, PromotionError> {
    let candidate = import_candidates::Entity::find_by_id(candidate_id)
        .one(txn)
        .await?
        .ok_or(PromotionError::CandidateMissing(candidate_id.0))?;
    if candidate.queued_op.is_some() {
        return Err(PromotionError::Queued);
    }
    if let Some(media_type) = &candidate.media_type
        && media_type != target.media_type()
    {
        return Err(PromotionError::IncompatibleMediaType {
            candidate: media_type.clone(),
            media: target.media_type().to_owned(),
        });
    }
    let owned = media_files::Entity::find()
        .filter(media_files::Column::LibraryPathId.eq(candidate.library_path_id))
        .filter(media_files::Column::RelativePath.eq(&candidate.relative_path))
        .one(txn)
        .await?;
    if owned.is_some() {
        return Err(PromotionError::DuplicatePath {
            library_path_id: candidate.library_path_id.0,
            relative_path: candidate.relative_path,
        });
    }
    let (movie_id, episode_id) = match target {
        FileTarget::Movie(movie) => (Some(movie.id), None),
        FileTarget::Episode { episode, .. } => (None, Some(episode.id)),
    };
    let file = new_file(
        movie_id,
        episode_id,
        candidate.library_path_id,
        &candidate.relative_path,
        candidate.size,
        now,
    )
    .insert(txn)
    .await
    .map_err(|e| PromotionError::WriteFailed(insert_error_text(&e)))?;
    if let Some(episode) = target.episode() {
        let mut linked = vec![episode.id.0];
        linked.extend(sibling_episodes(txn, &candidate, episode).await?);
        add_episode_links(txn, file.id, &linked, now).await?;
    }
    import_candidates::Entity::delete_by_id(candidate.id)
        .exec(txn)
        .await?;
    Ok(file)
}

/// The other existing episodes a file of several episodes covers.
async fn sibling_episodes(
    txn: &DatabaseTransaction,
    candidate: &import_candidates::Model,
    episode: &episodes::Model,
) -> Result<Vec<Uuid>, PromotionError> {
    let (season, numbers) = stored_episodes(candidate);
    let numbers = numbers.unwrap_or_default();
    if season != Some(episode.season_number)
        || !numbers.contains(&episode.episode_number)
        || numbers.len() < 2
    {
        return Ok(Vec::new());
    }
    Ok(episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(episode.media_item_id))
        .filter(episodes::Column::SeasonNumber.eq(episode.season_number))
        .filter(episodes::Column::EpisodeNumber.is_in(numbers))
        .filter(episodes::Column::Id.ne(episode.id))
        .all(txn)
        .await?
        .into_iter()
        .map(|e| e.id.0)
        .collect())
}

/// The season and episodes import read from the file's name.
fn stored_episodes(candidate: &import_candidates::Model) -> (Option<i32>, Option<Vec<i32>>) {
    let info = parsed_map(candidate.parsed_info.as_deref());
    let number = |v: &serde_json::Value| v.as_i64().and_then(|n| i32::try_from(n).ok());
    let season = info.get("season").and_then(number);
    let episodes = info
        .get("episodes")
        .and_then(serde_json::Value::as_array)
        .map(|numbers| numbers.iter().filter_map(number).collect());
    (season, episodes)
}

/// The title's significant words.
fn title_words(title: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    match_tokens(title)
        .into_iter()
        .filter(|word| word.chars().count() >= MIN_TOKEN_LENGTH)
        .filter(|word| seen.insert(word.clone()))
        .take(MAX_TOKENS)
        .collect()
}

fn suggestion(
    candidate: &import_candidates::Model,
    target: &FileTarget,
    identity: Option<&(String, String)>,
    libraries: &BTreeMap<Uuid, LibraryPathData>,
) -> FileSuggestion {
    let (folder, name) = candidate
        .relative_path
        .rsplit_once('/')
        .unwrap_or(("", &candidate.relative_path));
    let reasons = reasons(
        candidate,
        &mydia_release_parser::parse(name),
        target,
        identity,
    );
    let root = libraries
        .get(&candidate.library_path_id.0)
        .map_or("", |library| &library.path);
    FileSuggestion {
        candidate_id: candidate.id.0,
        name: name.to_owned(),
        folder: if folder.is_empty() {
            root.to_owned()
        } else {
            crate::storage::join(root, folder)
        },
        size: candidate.size,
        score: reasons.score(),
        reasons,
    }
}

fn reasons(
    candidate: &import_candidates::Model,
    parsed: &ParsedFileInfo,
    target: &FileTarget,
    identity: Option<&(String, String)>,
) -> SuggestionReasons {
    let episode = target.episode().and_then(|episode| {
        let (season, numbers) = stored_episodes(candidate);
        let season = season.or(parsed.season);
        let numbers = numbers.or_else(|| parsed.episodes.clone());
        (season == Some(episode.season_number)
            && numbers.is_some_and(|n| n.contains(&episode.episode_number)))
        .then_some(SuggestedEpisode {
            season_number: episode.season_number,
            episode_number: episode.episode_number,
        })
    });
    // That a file is of this show says nothing about which episode it is, so
    // it only counts together with the episode.
    let same_title = identity.is_some_and(|(provider, id)| {
        candidate.provider_type.as_ref() == Some(provider)
            && candidate.provider_id.as_ref() == Some(id)
    }) && (target.episode().is_none() || episode.is_some());
    let title = candidate.title.as_ref().or(parsed.title.as_ref());
    let similarity = title.map_or(0.0, |title| title_similarity(&target.item().title, title));
    let year = match target {
        FileTarget::Movie(movie) => movie
            .year
            .filter(|year| candidate.year.or(parsed.year) == Some(*year)),
        FileTarget::Episode { .. } => None,
    };
    SuggestionReasons {
        same_title,
        title_similarity: (similarity > 0.0).then_some(similarity),
        year,
        episode,
    }
}
