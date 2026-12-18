//! Provider search and download (`Mydia.Subtitles.search_candidates/2`,
//! `search_subtitles/2`, `download_from_result/2`, `Downloader`, and the
//! season logic of `Mydia.Jobs.SubtitleSearch`).

use std::path::Path;
use std::sync::{Arc, LazyLock};

use mydia_config::{ConfigHandle, ServerConfig};
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_http::AppState;
use mydia_jobs::Jobs;
use mydia_library::Library;
use mydia_library::subtitle_subject::{SubtitleSubject, best_sibling};
use mydia_net::{Client, Egress};
use regex::Regex;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;

use crate::Subtitles;
use crate::candidate::Payload;
use crate::chain::{self, ProviderStatus, Tagged};
use crate::entities::{media_hashes, subtitles};
use crate::error::SubtitlesError;
use crate::format::{DetectError, detect};
use crate::health::Health;
use crate::provider_configs::{self, ProviderConfig};
use crate::providers::{self, Endpoints, ProviderCtx, ProviderError, SearchParams};
use crate::scoring::{self, Factor};

/// Auto-download fires at or above this score (`@high_confidence_threshold`).
pub const HIGH_CONFIDENCE_THRESHOLD: i64 = 100;

/// A result with its score.
#[derive(Debug, Clone, PartialEq)]
pub struct Scored {
    pub tagged: Tagged,
    pub score: i64,
    pub breakdown: Vec<Factor>,
}

impl Scored {
    /// `Subtitles.normalize_format/1`: the declared format, else the file
    /// name's extension, else `srt`.
    pub fn format(&self) -> String {
        let r = &self.tagged.result;
        if let Some(f) = r.format.as_deref().filter(|f| !f.is_empty()) {
            return f.to_owned();
        }
        r.file_name
            .as_deref()
            .and_then(|n| Path::new(n).extension())
            .map(|e| e.to_string_lossy().to_lowercase())
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "srt".to_owned())
    }

    /// The token payload for this candidate.
    pub fn payload(&self, media_file_id: Uuid) -> Payload {
        let r = &self.tagged.result;
        Payload {
            provider_id: Some(self.tagged.provider_id.clone()),
            provider_type: self.tagged.provider_type,
            provider_name: Some(self.tagged.provider_name.clone()),
            file_id: r.file_id.clone(),
            language: r.language.clone(),
            format: self.format(),
            subtitle_hash: r.subtitle_hash.clone(),
            rating: r.rating,
            download_count: r.download_count,
            hearing_impaired: r.hearing_impaired,
            media_file_id,
        }
    }
}

/// Scored candidates and every provider's outcome.
#[derive(Debug, Clone, Default)]
pub struct Candidates {
    pub results: Vec<Scored>,
    pub providers: Vec<ProviderStatus>,
}

/// What `search_subtitles` produced.
#[derive(Debug, Clone)]
pub enum SearchOutcome {
    Results(Vec<Scored>),
    Downloaded(Box<subtitles::Model>),
}

/// Why a search could not run.
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("Media file not found")]
    MediaFileNotFound,
    #[error("This file has no hash or metadata IDs to search with")]
    InsufficientSearchCriteria,
    /// Every provider failed: `(name, error)` pairs.
    #[error("All subtitle providers failed")]
    AllProvidersFailed(Vec<(String, String)>),
    #[error("{0}")]
    Internal(String),
}

impl Classify for SearchError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::MediaFileNotFound => ErrorKind::NotFound,
            Self::InsufficientSearchCriteria => ErrorKind::Invalid,
            Self::AllProvidersFailed(_) => ErrorKind::Unavailable,
            Self::Internal(_) => ErrorKind::Internal,
        }
    }
}

impl From<SubtitlesError> for SearchError {
    fn from(e: SubtitlesError) -> Self {
        SearchError::Internal(e.to_string())
    }
}

impl From<sea_orm::DbErr> for SearchError {
    fn from(e: sea_orm::DbErr) -> Self {
        SearchError::Internal(e.to_string())
    }
}

/// Why a download failed (`Downloader.download/3`'s reasons).
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error(":media_file_not_found")]
    MediaFileNotFound,
    #[error("{{:unsupported_format, {0:?}}}")]
    UnsupportedFormat(String),
    #[error("{{:download_failed, {0}}}")]
    DownloadFailed(ProviderError),
    #[error("{{:unsupported_subtitle_format, {0:?}}}")]
    UnsupportedContent(&'static str),
    #[error(":unrecognized_subtitle_content")]
    UnrecognizedContent,
    #[error(":media_file_path_not_resolved")]
    PathNotResolved,
    #[error(":invalid_language")]
    InvalidLanguage,
    #[error(":subtitle_already_exists")]
    AlreadyExists,
    #[error("{{:owned_by_other_media_file, {0:?}}}")]
    OwnedByOther(Uuid),
    #[error("{{:file_store_failed, {0}}}")]
    Store(String),
    #[error("{{:database_insert_failed, {0}}}")]
    Insert(String),
    #[error("{0}")]
    Internal(String),
}

impl From<sea_orm::DbErr> for DownloadError {
    fn from(e: sea_orm::DbErr) -> Self {
        DownloadError::Internal(e.to_string())
    }
}

impl Classify for DownloadError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::MediaFileNotFound => ErrorKind::NotFound,
            Self::AlreadyExists | Self::OwnedByOther(_) => ErrorKind::Conflict,
            Self::Internal(_) | Self::Store(_) | Self::Insert(_) => ErrorKind::Internal,
            _ => ErrorKind::Invalid,
        }
    }
}

/// The provider search and download service.
#[derive(Clone)]
pub struct SubtitleSearch {
    subtitles: Subtitles,
    library: Library,
    config: ConfigHandle,
    endpoints: Arc<Endpoints>,
    health: Arc<Health>,
    jobs: Option<Arc<Jobs>>,
}

impl std::fmt::Debug for SubtitleSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubtitleSearch").finish_non_exhaustive()
    }
}

#[allow(clippy::expect_used, reason = "static pattern, exercised by the tests")]
static LANGUAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z]{2,3}(-[A-Z]{2})?\z").expect("static pattern"));

impl SubtitleSearch {
    /// The service over the app's state. [`Endpoints`] and [`Health`] come
    /// from `Services` when registered (tests), else the defaults and the
    /// process-wide circuit state.
    pub fn from_state(state: &AppState) -> Self {
        Self {
            subtitles: Subtitles::from_state(state),
            library: Library::from_state(state),
            config: state.config.clone(),
            endpoints: state
                .services
                .get::<Endpoints>()
                .unwrap_or_else(|| Arc::new(Endpoints::default())),
            health: state
                .services
                .get::<Health>()
                .unwrap_or_else(Health::global),
            jobs: state.services.get::<Jobs>(),
        }
    }

    pub fn health(&self) -> &Health {
        &self.health
    }

    fn ctx(&self) -> ProviderCtx {
        let config = self.config.current();
        ProviderCtx {
            client: Client::for_category(Egress::Metadata, &config),
            endpoints: self.endpoints.clone(),
            config,
        }
    }

    /// The secret tokens are signed with; `None` when unset.
    pub fn secret_key_base(&self) -> Option<String> {
        self.config
            .current()
            .section::<ServerConfig>()
            .ok()?
            .secret_key_base
            .filter(|k| !k.is_empty())
    }

    pub(crate) fn db(&self) -> &mydia_db::Db {
        &self.subtitles.db
    }

    pub fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.subtitles.clock.now()
    }

    /// Every provider configuration (rows, YAML, built-ins), merged.
    pub async fn providers(
        &self,
        enabled_only: bool,
    ) -> Result<Vec<ProviderConfig>, SubtitlesError> {
        provider_configs::list(&self.subtitles.db, &self.config.current(), enabled_only).await
    }

    async fn subject(&self, file_id: Uuid) -> Result<Option<SubtitleSubject>, SearchError> {
        self.library
            .subtitle_subject(file_id)
            .await
            .map_err(|e| SearchError::Internal(e.to_string()))
    }

    /// `build_search_params/2`.
    async fn params(
        &self,
        subject: &SubtitleSubject,
        languages: &str,
    ) -> Result<SearchParams, SearchError> {
        let mut params = SearchParams {
            languages: languages.to_owned(),
            ..SearchParams::default()
        };
        let mut keys = 0;
        if let Some(hash) = media_hashes::Entity::find_by_id(DbUuid(subject.file.id))
            .one(self.subtitles.db.conn())
            .await?
        {
            params.file_hash = Some(hash.opensubtitles_hash);
            params.file_size = Some(hash.file_size);
            keys += 2;
        }
        if let Some(item) = &subject.item {
            if let Some(imdb) = &item.imdb_id {
                params.imdb_id = Some(imdb.clone());
                keys += 1;
            }
            params.tmdb_id = item.tmdb_id.map(i64::from);
            params.tvdb_id = item.tvdb_id.map(i64::from);
            params.media_type = Some(if item.tv_show { "episode" } else { "movie" }.to_owned());
            keys += 1;
            if let Some((season, episode)) = subject.episode {
                params.season_number = Some(season);
                params.episode_number = Some(episode);
            }
        }
        if keys == 0 {
            return Err(SearchError::InsufficientSearchCriteria);
        }
        Ok(params)
    }

    fn score(
        subject: &SubtitleSubject,
        params: &SearchParams,
        results: Vec<Tagged>,
    ) -> Vec<Scored> {
        let file = &subject.file;
        let name = file
            .local_path
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .or_else(|| {
                file.relative_path
                    .as_deref()
                    .and_then(|r| Path::new(r).file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Unknown file".to_owned());
        let reference = scoring::reference(
            &name,
            file.resolution.as_deref(),
            file.video_codec.as_deref(),
        );
        let mut scored: Vec<Scored> = results
            .into_iter()
            .map(|tagged| {
                let (score, breakdown) = scoring::score(&tagged.result, params, Some(&reference));
                Scored {
                    tagged,
                    score,
                    breakdown,
                }
            })
            .collect();
        scored.sort_by(|a, b| {
            (b.score, b.tagged.provider_priority).cmp(&(a.score, a.tagged.provider_priority))
        });
        scored
    }

    async fn run(
        &self,
        file_id: Uuid,
        languages: &str,
    ) -> Result<(SubtitleSubject, Candidates), SearchError> {
        let subject = self
            .subject(file_id)
            .await?
            .ok_or(SearchError::MediaFileNotFound)?;
        let params = self.params(&subject, languages).await?;
        let configs = self.providers(true).await?;
        let found = chain::search(&self.ctx(), &self.health, configs, &params).await;
        let results = Self::score(&subject, &params, found.results);
        Ok((
            subject,
            Candidates {
                results,
                providers: found.providers,
            },
        ))
    }

    /// `Subtitles.search_candidates/2`: scored candidates and every
    /// provider's status; never downloads.
    pub async fn search_candidates(
        &self,
        file_id: Uuid,
        languages: &str,
    ) -> Result<Candidates, SearchError> {
        Ok(self.run(file_id, languages).await?.1)
    }

    /// `Subtitles.search_subtitles/2`: a search where every provider failed
    /// is an error; with `auto_download`, a best result at or above
    /// [`HIGH_CONFIDENCE_THRESHOLD`] is downloaded (a failed download falls
    /// back to the results).
    pub async fn search_subtitles(
        &self,
        file_id: Uuid,
        languages: &str,
        auto_download: bool,
    ) -> Result<SearchOutcome, SearchError> {
        let (_, found) = self.run(file_id, languages).await?;
        if found.results.is_empty()
            && !found.providers.is_empty()
            && found.providers.iter().all(|p| p.error.is_some())
        {
            return Err(SearchError::AllProvidersFailed(
                found
                    .providers
                    .into_iter()
                    .map(|p| (p.name, p.error.unwrap_or_default()))
                    .collect(),
            ));
        }
        if auto_download
            && let Some(best) = found.results.first()
            && best.score >= HIGH_CONFIDENCE_THRESHOLD
        {
            match self.download(&best.payload(file_id), file_id).await {
                Ok(row) => {
                    tracing::info!(media_file_id = %file_id, language = row.language, score = best.score, "Auto-downloaded high-confidence subtitle");
                    return Ok(SearchOutcome::Downloaded(Box::new(row)));
                }
                Err(reason) => {
                    tracing::warn!(%reason, "Auto-download failed, returning search results");
                }
            }
        }
        Ok(SearchOutcome::Results(found.results))
    }

    /// `SubtitleSearch.perform/1` (season mode) without the queue: each
    /// file of the season is searched, with auto-download, for the wanted
    /// languages it lacks. One file failing never stops the season.
    pub async fn search_season(
        &self,
        media_item_id: Uuid,
        season_number: i32,
        wanted: &[String],
    ) -> Result<(), SearchError> {
        let ids = self
            .library
            .season_file_ids(media_item_id, season_number)
            .await
            .map_err(|e| SearchError::Internal(e.to_string()))?;
        for id in ids {
            let Some(subject) = self.subject(id).await? else {
                continue;
            };
            let tracks = self.subtitles.tracks(&subject.file).await;
            let present: Vec<String> = tracks.into_iter().map(|t| t.language).collect();
            let missing = missing_languages(&present, wanted);
            if missing.is_empty() {
                continue;
            }
            if let Err(reason) = self.search_subtitles(id, &missing.join(","), true).await {
                tracing::warn!(media_file_id = %id, %reason, "Season subtitle search failed for one file");
            }
        }
        Ok(())
    }

    /// The provider a candidate names (`provider_opts/1`): its config by id
    /// among the enabled ones, else a registry config of its type.
    async fn provider_for(&self, payload: &Payload) -> Result<ProviderConfig, DownloadError> {
        if let Some(id) = &payload.provider_id {
            let configs = self
                .providers(true)
                .await
                .map_err(|e| DownloadError::Internal(e.to_string()))?;
            if let Some(config) = configs.into_iter().find(|c| &c.id == id) {
                return Ok(config);
            }
        }
        Ok(ProviderConfig::registry(payload.provider_type))
    }

    /// `Subtitles.download_from_result/2` and `Downloader.download/3`:
    /// fetches the candidate through its provider and stores it beside the
    /// media file as `<basename>.<language>.<format>`, refusing an existing
    /// path or a sibling's sidecar name. An existing row with the same hash
    /// for this file is returned as is.
    pub async fn download(
        &self,
        payload: &Payload,
        file_id: Uuid,
    ) -> Result<subtitles::Model, DownloadError> {
        let result = self.download_inner(payload, file_id).await;
        if let Err(reason) = &result {
            tracing::warn!(media_file_id = %file_id, %reason, "Subtitle download failed");
        }
        result
    }

    async fn download_inner(
        &self,
        payload: &Payload,
        file_id: Uuid,
    ) -> Result<subtitles::Model, DownloadError> {
        let provider = self.provider_for(payload).await?;
        let subject = self
            .library
            .subtitle_subject(file_id)
            .await
            .map_err(|e| DownloadError::Internal(e.to_string()))?
            .ok_or(DownloadError::MediaFileNotFound)?;
        if !["srt", "ass", "vtt"].contains(&payload.format.as_str()) {
            return Err(DownloadError::UnsupportedFormat(payload.format.clone()));
        }
        if let Some(existing) = subtitles::Entity::find()
            .filter(subtitles::Column::MediaFileId.eq(DbUuid(file_id)))
            .filter(subtitles::Column::SubtitleHash.eq(payload.subtitle_hash.clone()))
            .one(self.subtitles.db.conn())
            .await?
        {
            tracing::debug!(subtitle_id = %existing.id.0, "Subtitle already exists");
            return Ok(existing);
        }
        let content = providers::download(&self.ctx(), &provider, &payload.file_id)
            .await
            .map_err(DownloadError::DownloadFailed)?;
        let format = detect(&content).map_err(|e| match e {
            DetectError::Unsupported(f) => DownloadError::UnsupportedContent(f),
            DetectError::Unrecognized => DownloadError::UnrecognizedContent,
        })?;
        let media_path = media_storage_path(&subject).ok_or(DownloadError::PathNotResolved)?;
        if !LANGUAGE.is_match(&payload.language) {
            return Err(DownloadError::InvalidLanguage);
        }
        let final_path = destination(&media_path, &payload.language, format);
        if self.subtitles.stored_path_exists(&final_path).await {
            return Err(DownloadError::AlreadyExists);
        }
        self.check_ownership(&subject, &final_path).await?;
        write_subtitle(self, &final_path, &content).await?;

        let now = UtcSeconds::new(self.now());
        let row = subtitles::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            media_file_id: Set(DbUuid(file_id)),
            language: Set(payload.language.clone()),
            provider: Set(provider.kind.as_str().to_owned()),
            subtitle_hash: Set(payload.subtitle_hash.clone()),
            file_path: Set(final_path.clone()),
            format: Set(format.to_owned()),
            rating: Set(payload.rating.map(DbFloat)),
            download_count: Set(payload.download_count.and_then(|n| i32::try_from(n).ok())),
            hearing_impaired: Set(payload.hearing_impaired),
            inserted_at: Set(now),
            updated_at: Set(now),
            origin: Set("provider".into()),
            forced: Set(false),
        };
        let invalid = payload.rating.is_some_and(|r| !(0.0..=10.0).contains(&r))
            || payload.download_count.is_some_and(|n| n < 0);
        let inserted = if invalid {
            Err(DownloadError::Insert(
                "rating or download_count out of range".into(),
            ))
        } else {
            row.insert(self.subtitles.db.conn())
                .await
                .map_err(|e| DownloadError::Insert(e.to_string()))
        };
        match inserted {
            Ok(row) => {
                tracing::info!(media_file_id = %file_id, language = row.language, provider = %provider.kind, path = row.file_path, "Subtitle downloaded successfully");
                if let Some(jobs) = &self.jobs {
                    let job = crate::jobs::SUBTITLE_RESYNC.new_job(serde_json::json!({
                        "media_file_id": file_id.to_string(),
                        "track_ref": row.id.0.to_string(),
                    }));
                    if let Err(error) = jobs.insert(job).await {
                        tracing::warn!(
                            media_file_id = %file_id,
                            track_ref = %row.id.0,
                            %error,
                            "Failed to enqueue subtitle re-sync"
                        );
                    }
                }
                Ok(row)
            }
            Err(e) => {
                if final_path.starts_with("s3://") {
                    if let Some(storage) = self.subtitles.storage()
                        && let Ok(source) = storage.at(&final_path).await
                    {
                        let _ = source.delete().await;
                    }
                } else {
                    let _ = tokio::fs::remove_file(&final_path).await;
                }
                tracing::error!(error = %e, "Failed to persist subtitle to database");
                Err(e)
            }
        }
    }

    /// `check_ownership/2` via `Sidecars.owning_media_file_for/2`: among the
    /// files in the directory (trashed included), the longest basename that
    /// prefixes the sidecar's name owns it; a tie goes to the best ranked.
    async fn check_ownership(
        &self,
        subject: &SubtitleSubject,
        final_path: &str,
    ) -> Result<(), DownloadError> {
        let Some(library) = subject.library_path_id else {
            return Ok(());
        };
        let Some((dir, filename)) = final_path.rsplit_once('/') else {
            return Ok(());
        };
        let siblings = self
            .library
            .files_in_dir(library, dir)
            .await
            .map_err(|e| DownloadError::Internal(e.to_string()))?;
        let matches: Vec<_> = siblings
            .into_iter()
            .filter_map(|s| {
                let base = basename_str(&s.path);
                filename
                    .starts_with(&base)
                    .then_some((s, base.chars().count()))
            })
            .collect();
        let Some(longest) = matches.iter().map(|(_, n)| *n).max() else {
            return Ok(());
        };
        let owner = best_sibling(
            matches
                .into_iter()
                .filter(|(_, n)| *n == longest)
                .map(|(s, _)| s)
                .collect(),
        );
        match owner {
            Some(owner) if owner.id != subject.file.id => {
                Err(DownloadError::OwnedByOther(owner.id))
            }
            _ => Ok(()),
        }
    }
}

/// `MediaFile.storage_path/1` for a subtitle subject's file.
fn media_storage_path(subject: &SubtitleSubject) -> Option<String> {
    if let Some(local) = &subject.file.local_path {
        return Some(local.to_string_lossy().into_owned());
    }
    let root = subject.file.library_root.as_deref()?;
    let rel = subject.file.relative_path.as_deref()?;
    if root.starts_with("s3://") {
        Some(format!(
            "{}/{}",
            root.trim_end_matches('/'),
            rel.trim_start_matches('/')
        ))
    } else {
        None
    }
}

/// `Sidecars.basename_for/1`: the file name without its extension.
fn basename_str(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .map_or(name, |(stem, _)| stem)
        .to_owned()
}

fn destination(media: &str, language: &str, format: &str) -> String {
    let base = basename_str(media);
    match media.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => format!("{dir}/{base}.{language}.{format}"),
        Some((_, _)) => format!("/{base}.{language}.{format}"),
        None => format!("{base}.{language}.{format}"),
    }
}

async fn write_subtitle(
    search: &SubtitleSearch,
    path: &str,
    content: &[u8],
) -> Result<(), DownloadError> {
    if path.starts_with("s3://") {
        let storage = search.library.storage();
        let source = storage
            .at(path)
            .await
            .map_err(|e| DownloadError::Store(e.to_string()))?;
        return source
            .put_binary(content.to_vec(), true, true)
            .await
            .map_err(|e| {
                if e.kind == mydia_library::storage::StorageErrorKind::Exists {
                    DownloadError::Store(":eexist".into())
                } else {
                    DownloadError::Store(e.to_string())
                }
            });
    }
    write_exclusive(Path::new(path), content).await
}

async fn write_exclusive(path: &Path, content: &[u8]) -> Result<(), DownloadError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| DownloadError::Store(e.to_string()))?;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => DownloadError::Store(":eexist".into()),
            _ => DownloadError::Store(e.to_string()),
        })?;
    let written = async {
        file.write_all(content).await?;
        file.flush().await
    }
    .await;
    if let Err(e) = written {
        let _ = tokio::fs::remove_file(path).await;
        return Err(DownloadError::Store(e.to_string()));
    }
    Ok(())
}

/// `SubtitleSearch.missing_languages/2`: the wanted languages no track has,
/// in the order wanted.
pub fn missing_languages(present: &[String], wanted: &[String]) -> Vec<String> {
    wanted
        .iter()
        .filter(|w| !present.contains(w))
        .cloned()
        .collect()
}
