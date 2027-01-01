//! Matching a failed import's files by hand (`Mydia.Downloads.ImportCandidates.load/1`
//! and `Queue.resolve_file_mappings/2`).
//!
//! The folder is listed again only when it provably belongs to this download
//! alone: a client that saves straight into its shared folder would otherwise
//! have every other download's files offered here. In any other case the
//! listing the failed import recorded is shown.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use mydia_core::auth::Principal;
use mydia_library::Library;
use mydia_library::hooks::DownloadSourceFile;
use mydia_library::imports::{MEDIA_IMPORT, list_import_candidates, only_season};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::importer::list_files_recursive;
use crate::service::Downloads;

/// Where a listing comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchFilesSource {
    /// The download's folder, read just now.
    Live,
    /// What the failed import recorded.
    Snapshot,
}

/// What the files of a download can be matched to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchFilesTarget {
    Movie,
    TvShow,
    /// A show whose episodes are not known yet.
    TvShowNoEpisodes,
    /// The download has no title.
    Unmatched,
}

/// `ffprobe`'s verdict on a file rejected for its extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MatchFileProbe {
    /// `media`, `not_media` or `unknown`.
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MatchFile {
    pub path: String,
    pub name: String,
    pub size: Option<i64>,
    pub skip_reason: Option<String>,
    pub probe: Option<MatchFileProbe>,
    pub parsed_season: Option<i64>,
    pub parsed_episode: Option<i64>,
    /// The file is no longer on disk.
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MatchFileEpisode {
    pub id: Uuid,
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MatchFiles {
    pub source: MatchFilesSource,
    pub target: MatchFilesTarget,
    pub files: Vec<MatchFile>,
    pub episodes: Vec<MatchFileEpisode>,
}

/// One file and what to import it as: an episode of the download's show, or
/// no episode for the download's movie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MatchFileChoice {
    pub path: String,
    pub episode_id: Option<Uuid>,
}

fn non_blank(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// The recorded listing: the failure's snapshot, else the files an older
/// import flagged as unresolved, which carry no skip reason or verdict.
fn recorded(metadata: &Value) -> Vec<MatchFile> {
    let rows = |key: &str| {
        metadata
            .get(key)
            .and_then(Value::as_array)
            .filter(|rows| !rows.is_empty())
    };
    let snapshot = rows("import_candidates");
    snapshot
        .or_else(|| rows("unresolved_files"))
        .into_iter()
        .flatten()
        .filter_map(|row| file_from(row, snapshot.is_some()))
        .collect()
}

fn file_from(row: &Value, with_verdicts: bool) -> Option<MatchFile> {
    let path = non_blank(row.get("path"))?.to_owned();
    let name = non_blank(row.get("name")).map_or_else(|| basename(&path), str::to_owned);
    let probe = row
        .get("probe")
        .filter(|_| with_verdicts)
        .and_then(|probe| serde_json::from_value(probe.clone()).ok());
    Some(MatchFile {
        name,
        size: row.get("size").and_then(Value::as_i64),
        skip_reason: non_blank(row.get("skip_reason"))
            .filter(|_| with_verdicts)
            .map(str::to_owned),
        probe,
        parsed_season: row.get("parsed_season").and_then(Value::as_i64),
        parsed_episode: row.get("parsed_episode").and_then(Value::as_i64),
        missing: false,
        path,
    })
}

fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// `Path.wildcard(match_dot: false)`: nothing below a dot folder and no dot
/// file.
fn hidden(root: &str, path: &str) -> bool {
    Path::new(path).strip_prefix(root).is_ok_and(|rest| {
        rest.components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
    })
}

fn list_folder(folder: &str) -> Vec<DownloadSourceFile> {
    let path = Path::new(folder);
    if !path.is_dir() {
        return Vec::new();
    }
    list_files_recursive(path)
        .into_iter()
        .filter(|entry| !hidden(folder, &entry.path))
        .map(|entry| DownloadSourceFile {
            path: entry.path,
            size: entry.size,
        })
        .collect()
}

/// The fresh listing, keeping what the failed import knew about a file: its
/// `ffprobe` verdict, which is slow to get again, and the season and episode,
/// which that import parsed knowing the title.
fn merge(
    listed: Vec<DownloadSourceFile>,
    recorded: Vec<MatchFile>,
    library_type: &str,
    folder: &str,
) -> Vec<MatchFile> {
    let mut known: HashMap<String, MatchFile> = recorded
        .into_iter()
        .map(|file| (file.path.clone(), file))
        .collect();
    list_import_candidates(listed, library_type, folder)
        .iter()
        .filter_map(|row| file_from(row, true))
        .map(|mut file| {
            if let Some(before) = known.remove(&file.path) {
                file.probe = before.probe;
                if before.parsed_season.is_some() || before.parsed_episode.is_some() {
                    file.parsed_season = before.parsed_season;
                    file.parsed_episode = before.parsed_episode;
                }
            }
            file
        })
        .collect()
}

impl Downloads {
    /// `ImportCandidates.load/1` plus the episodes to choose from.
    /// `Conflict("no_listing")` when the folder cannot be read and no import
    /// recorded what was in it.
    pub async fn match_files(
        &self,
        library: &Library,
        principal: &Principal,
        row: &downloads::Model,
    ) -> Result<MatchFiles, DownloadsError> {
        let library_error =
            |error: mydia_library::LibraryError| DownloadsError::internal(error.to_string());
        let item = match row.media_item_id {
            Some(id) => library
                .visible_items(principal, &[id.0])
                .await
                .map_err(library_error)?
                .pop(),
            None => None,
        };
        let episodes: Vec<MatchFileEpisode> = match &item {
            Some(item) if item.r#type == "tv_show" => library
                .episodes_of(principal, item.id.0)
                .await
                .map_err(library_error)?
                .into_iter()
                .map(|episode| MatchFileEpisode {
                    id: episode.id.0,
                    season_number: episode.season_number,
                    episode_number: episode.episode_number,
                    title: episode.title,
                })
                .collect(),
            _ => Vec::new(),
        };
        let target = match item.as_ref().map(|item| item.r#type.as_str()) {
            Some("movie") => MatchFilesTarget::Movie,
            Some("tv_show") if episodes.is_empty() => MatchFilesTarget::TvShowNoEpisodes,
            Some("tv_show") => MatchFilesTarget::TvShow,
            _ => MatchFilesTarget::Unmatched,
        };
        let library_type = if target == MatchFilesTarget::Movie {
            "movies"
        } else {
            "series"
        };
        let (source, mut files) = self.listing(row, library_type).await?;
        // A file may number its episode without naming a season.
        if let Some(season) = only_season(episodes.iter().map(|e| e.season_number)) {
            for file in &mut files {
                if file.parsed_episode.is_some() && file.parsed_season.is_none() {
                    file.parsed_season = Some(i64::from(season));
                }
            }
        }
        Ok(MatchFiles {
            source,
            target,
            files,
            episodes,
        })
    }

    async fn listing(
        &self,
        row: &downloads::Model,
        library_type: &'static str,
    ) -> Result<(MatchFilesSource, Vec<MatchFile>), DownloadsError> {
        let metadata = crate::blacklist::download_metadata(row);
        let folder = self
            .own_folder(row, non_blank(metadata.get("save_path")))
            .await?;
        let (source, files) = tokio::task::spawn_blocking(move || {
            let recorded = recorded(&metadata);
            let folder = folder.unwrap_or_default();
            let listed = list_folder(&folder);
            if listed.is_empty() {
                let files = recorded
                    .into_iter()
                    .map(|mut file| {
                        file.missing = !Path::new(&file.path).is_file();
                        file
                    })
                    .collect();
                return (MatchFilesSource::Snapshot, files);
            }
            (
                MatchFilesSource::Live,
                merge(listed, recorded, library_type, &folder),
            )
        })
        .await
        .map_err(|error| DownloadsError::internal(error.to_string()))?;
        if files.is_empty() {
            return Err(DownloadsError::conflict("no_listing"));
        }
        Ok((source, files))
    }

    /// `save_path` when it provably is not the client's shared folder
    /// (`safe_to_list?/2`): without a client that names its folder there is
    /// nothing to compare with, so it is not listed.
    async fn own_folder(
        &self,
        row: &downloads::Model,
        save_path: Option<&str>,
    ) -> Result<Option<String>, DownloadsError> {
        let (Some(save_path), Some(client)) = (save_path, row.download_client.as_deref()) else {
            return Ok(None);
        };
        let Some(client) = self
            .list_client_configs()
            .await?
            .into_iter()
            .find(|config| config.name == client)
            .filter(|config| {
                config
                    .download_directory
                    .as_deref()
                    .is_some_and(|root| !root.is_empty())
            })
        else {
            return Ok(None);
        };
        let paths = self.client_paths(Some(&client)).await?;
        let shared = paths.is_download_root(save_path).await;
        Ok((!shared).then(|| save_path.to_owned()))
    }

    /// `match_files_import` and `Queue.resolve_file_mappings/2`: imports the
    /// chosen files. Every choice is checked against the download as it is
    /// now, because the importer trusts what it is given: an episode of
    /// another show would be filed under this one. Returns how many files the
    /// import was queued for. `match_status` and the recorded listing stay
    /// until that import succeeds.
    pub async fn import_matched_files(
        &self,
        library: &Library,
        principal: &Principal,
        row: &downloads::Model,
        choices: Vec<MatchFileChoice>,
    ) -> Result<usize, DownloadsError> {
        let known = self.match_files(library, principal, row).await?;
        let paths: HashSet<&str> = known
            .files
            .iter()
            .filter(|file| !file.missing)
            .map(|file| file.path.as_str())
            .collect();
        let choices: Vec<MatchFileChoice> = choices
            .into_iter()
            .filter(|choice| paths.contains(choice.path.as_str()))
            .collect();
        let valid = |choice: &MatchFileChoice| match choice.episode_id {
            None => known.target == MatchFilesTarget::Movie,
            Some(id) => known.episodes.iter().any(|episode| episode.id == id),
        };
        if !choices.iter().all(valid) {
            return Err(DownloadsError::invalid("invalid_target"));
        }
        if choices.is_empty() {
            return Err(DownloadsError::invalid("no_files"));
        }
        let args = json!({
            "download_id": row.id.0,
            "target_files": choices,
            "use_hardlinks": true,
            "partial": false,
        });
        self.replace_download_job(row.clone(), &MEDIA_IMPORT, args, |_| {})
            .await?;
        Ok(choices.len())
    }
}
