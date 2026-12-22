//! `Mydia.Downloads.WantedFiles`: decides which files of a multi-file torrent
//! Mydia will download.
//!
//! Season packs often contain episodes the library already owns. Given the
//! torrent's file list (relative paths) this module keeps the files worth
//! importing and reports which episode each kept video belongs to. Junk is
//! decided by [`crate::file_selection`], the same rules the importer applies.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use mydia_library::Library;
use mydia_library::api_items::{ApiEpisode, ApiItem};
use mydia_release_parser::ParsedFileInfo;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::error::DownloadsError;
use crate::file_selection;
use crate::model::TorrentFileEntry;

/// The selection context for a search result
/// (`WantedFiles.context_for/2`).
#[derive(Debug, Clone, Default)]
pub struct WantedFilesContext {
    /// The target media item's type (`tv_show`, `movie`, ...), when it exists.
    pub media_item_kind: Option<String>,
    /// The show's episodes (season number, episode number and id).
    pub show_episodes: Vec<ApiEpisode>,
    pub season_number: Option<i32>,
    pub targeted_episode_ids: HashSet<Uuid>,
    pub single_episode: bool,
}

/// The inputs `context_for/2` reads from the grab options and the release
/// metadata.
#[derive(Debug, Clone, Default)]
pub struct ContextInput {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub metadata_season_number: Option<i32>,
    pub metadata_episode_ids: Vec<Uuid>,
}

/// Who chose the files of a selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SelectionSource {
    #[default]
    Auto,
    Manual,
}

/// A file selection (`WantedFiles.t/0`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WantedFiles {
    /// The chosen file indexes, or `None` when every file is kept.
    pub only_files: Option<Vec<u32>>,
    pub selected_bytes: i64,
    pub file_episodes: HashMap<u32, Uuid>,
    pub skipped_owned_episode_ids: Vec<Uuid>,
    pub skipped_files: usize,
    pub source: SelectionSource,
}

impl WantedFilesContext {
    /// `WantedFiles.context_for/2`: builds the selection context for a search
    /// result. `item` is the target media item the caller already resolved;
    /// when there is none (an episode-only grab) the show is looked up
    /// through the episode.
    pub async fn for_grab(
        library: &Library,
        input: &ContextInput,
        item: Option<&ApiItem>,
    ) -> Result<Self, DownloadsError> {
        let resolved: Option<ApiItem> = match item {
            Some(item) => Some(item.clone()),
            None if input.media_item_id.is_none() && input.episode_id.is_some() => {
                let Some(episode_id) = input.episode_id else {
                    return Ok(Self::default());
                };
                let show = library
                    .episode_show(episode_id)
                    .await
                    .map_err(|error| DownloadsError::internal(error.to_string()))?;
                let Some(show) = show else {
                    return Ok(Self::from_parts(input, None, None));
                };
                library
                    .api_items(&[show])
                    .await
                    .map_err(|error| DownloadsError::internal(error.to_string()))?
                    .into_iter()
                    .next()
            }
            None => None,
        };
        let episode_season = input.episode_id.and_then(|episode_id| {
            resolved.as_ref().and_then(|item| {
                item.episodes
                    .iter()
                    .find(|episode| episode.id == episode_id)
                    .map(|episode| episode.season_number)
            })
        });
        let kind = resolved.as_ref().map(|item| item.kind.clone());
        let show_episodes = resolved.map(|item| item.episodes);
        let season_number = input.metadata_season_number.or(episode_season);
        Ok(Self::from_parts(input, kind, season_number)
            .with_episodes(show_episodes.unwrap_or_default()))
    }

    fn from_parts(
        input: &ContextInput,
        media_item_kind: Option<String>,
        season_number: Option<i32>,
    ) -> Self {
        let mut targeted: HashSet<Uuid> = input.metadata_episode_ids.iter().copied().collect();
        if let Some(episode_id) = input.episode_id {
            targeted.insert(episode_id);
        }
        Self {
            media_item_kind,
            show_episodes: Vec::new(),
            season_number,
            targeted_episode_ids: targeted,
            single_episode: input.episode_id.is_some(),
        }
    }

    fn with_episodes(mut self, show_episodes: Vec<ApiEpisode>) -> Self {
        self.show_episodes = show_episodes;
        self
    }
}

impl WantedFiles {
    /// `WantedFiles.to_metadata/1`: the selection for download metadata
    /// (string keys). A selection that left files out also records
    /// `FileSelectionPolicy`'s final `"auto"` entry, so the policy treats the
    /// torrent as decided and never re-selects files this selection skipped;
    /// the operator's own choice records `"manual"`, which is as final.
    #[must_use]
    pub fn to_metadata(&self) -> Map<String, Value> {
        let mut metadata = Map::new();
        metadata.insert(
            "selected_files".to_owned(),
            self.only_files
                .as_ref()
                .map_or(Value::Null, |indexes| json!(indexes)),
        );
        let episodes: Map<String, Value> = self
            .file_episodes
            .iter()
            .map(|(index, episode_id)| (index.to_string(), json!(episode_id)))
            .collect();
        metadata.insert("file_episodes".to_owned(), Value::Object(episodes));
        metadata.insert(
            "skipped_owned_episode_ids".to_owned(),
            json!(self.skipped_owned_episode_ids),
        );
        if self.source == SelectionSource::Manual {
            metadata.insert(
                crate::torrent_files::KEY.to_owned(),
                json!({"source": "manual"}),
            );
        } else if let Some(only_files) = &self.only_files
            && !only_files.is_empty()
            && self.skipped_files > 0
        {
            metadata.insert(
                crate::torrent_files::KEY.to_owned(),
                json!({"source": "auto", "skipped": self.skipped_files}),
            );
        }
        metadata
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Video,
    Subtitle,
}

struct Classified<'a> {
    file: &'a TorrentFileEntry,
    kind: FileKind,
}

struct ParsedEntry<'a> {
    entry: &'a Classified<'a>,
    parsed: ParsedFileInfo,
}

fn classify(file: &TorrentFileEntry) -> Option<Classified<'_>> {
    if file_selection::importable(&file.path) {
        Some(Classified {
            file,
            kind: FileKind::Video,
        })
    } else if file_selection::subtitle(&file.path) {
        Some(Classified {
            file,
            kind: FileKind::Subtitle,
        })
    } else {
        None
    }
}

fn parse_entry<'a>(entry: &'a Classified<'a>) -> ParsedEntry<'a> {
    let name = std::path::Path::new(&entry.file.path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&entry.file.path);
    ParsedEntry {
        entry,
        parsed: mydia_release_parser::parse(name),
    }
}

/// Only a file naming exactly one episode of the targeted season maps to an
/// episode.
fn episode_for(
    parsed: &ParsedFileInfo,
    context: &WantedFilesContext,
    episode_map: &HashMap<(i32, i32), Uuid>,
) -> Option<Uuid> {
    let episodes = parsed.episodes.as_ref()?;
    if episodes.len() != 1 {
        return None;
    }
    let number = *episodes.first()?;
    let season = parsed.season?;
    if context.season_number.is_some_and(|target| target != season) {
        return None;
    }
    episode_map.get(&(season, number)).copied()
}

fn lookup_episodes(
    context: &WantedFilesContext,
    parsed: &[ParsedEntry<'_>],
) -> HashMap<(i32, i32), Uuid> {
    let mut keys: HashSet<(i32, i32)> = HashSet::new();
    for entry in parsed {
        let Some(season) = entry.parsed.season else {
            continue;
        };
        let Some(episodes) = entry.parsed.episodes.as_ref() else {
            continue;
        };
        if episodes.len() != 1 {
            continue;
        }
        if context.season_number.is_some_and(|target| target != season) {
            continue;
        }
        if let Some(number) = episodes.first() {
            keys.insert((season, *number));
        }
    }
    if keys.is_empty() {
        return HashMap::new();
    }
    context
        .show_episodes
        .iter()
        .filter(|episode| keys.contains(&(episode.season_number, episode.episode_number)))
        .map(|episode| ((episode.season_number, episode.episode_number), episode.id))
        .collect()
}

fn finish(
    files: &[TorrentFileEntry],
    kept: &[&Classified<'_>],
    file_episodes: HashMap<u32, Uuid>,
    dropped_ids: &[Uuid],
) -> WantedFiles {
    let kept_indices: HashSet<u32> = kept.iter().map(|entry| entry.file.index).collect();
    let keeps_video = kept.iter().any(|entry| entry.kind == FileKind::Video);
    if kept.len() == files.len() || !keeps_video {
        return WantedFiles {
            only_files: None,
            selected_bytes: files.iter().map(|file| file.length).sum(),
            file_episodes: file_episodes
                .into_iter()
                .filter(|(index, _)| kept_indices.contains(index))
                .collect(),
            skipped_owned_episode_ids: Vec::new(),
            skipped_files: 0,
            source: SelectionSource::Auto,
        };
    }
    let mut only_files: Vec<u32> = kept.iter().map(|entry| entry.file.index).collect();
    only_files.sort_unstable();
    let mut skipped_owned_episode_ids = Vec::new();
    for id in dropped_ids {
        if !skipped_owned_episode_ids.contains(id) {
            skipped_owned_episode_ids.push(*id);
        }
    }
    WantedFiles {
        only_files: Some(only_files),
        selected_bytes: kept.iter().map(|entry| entry.file.length).sum(),
        file_episodes,
        skipped_owned_episode_ids,
        skipped_files: files.len() - kept.len(),
        source: SelectionSource::Auto,
    }
}

/// `WantedFiles.select/2` with the owned episodes supplied by the caller.
pub fn select_with_owned<S: BuildHasher>(
    context: &WantedFilesContext,
    files: &[TorrentFileEntry],
    owned: &HashSet<Uuid, S>,
) -> WantedFiles {
    let classified: Vec<Classified<'_>> = files.iter().filter_map(classify).collect();
    if context.media_item_kind.as_deref() != Some("tv_show") {
        let kept: Vec<&Classified<'_>> = classified.iter().collect();
        return finish(files, &kept, HashMap::new(), &[]);
    }
    let parsed: Vec<ParsedEntry<'_>> = classified.iter().map(parse_entry).collect();
    let episode_map = lookup_episodes(context, &parsed);
    let targeted = &context.targeted_episode_ids;
    let keep = |episode_id: Uuid| {
        context.single_episode || targeted.contains(&episode_id) || !owned.contains(&episode_id)
    };
    let mut kept: Vec<&Classified<'_>> = Vec::new();
    let mut dropped: Vec<Uuid> = Vec::new();
    let mut file_episodes: HashMap<u32, Uuid> = HashMap::new();
    for entry in &parsed {
        match episode_for(&entry.parsed, context, &episode_map) {
            None => kept.push(entry.entry),
            Some(episode_id) => {
                if keep(episode_id) {
                    if entry.entry.kind == FileKind::Video {
                        file_episodes.insert(entry.entry.file.index, episode_id);
                    }
                    kept.push(entry.entry);
                } else {
                    dropped.push(episode_id);
                }
            }
        }
    }
    // Elixir prepends dropped ids and dedups the list in that order.
    dropped.reverse();
    finish(files, &kept, file_episodes, &dropped)
}

/// `WantedFiles.select/2`: looks up the owned episodes of the kept videos
/// and selects the wanted files.
pub async fn select_for_grab(
    library: &Library,
    context: &WantedFilesContext,
    files: &[TorrentFileEntry],
) -> Result<WantedFiles, DownloadsError> {
    let mut owned = HashSet::new();
    if context.media_item_kind.as_deref() == Some("tv_show") {
        let classified: Vec<Classified<'_>> = files.iter().filter_map(classify).collect();
        let parsed: Vec<ParsedEntry<'_>> = classified.iter().map(parse_entry).collect();
        let episode_ids: Vec<Uuid> = lookup_episodes(context, &parsed).into_values().collect();
        if !episode_ids.is_empty() {
            owned = library
                .episodes_with_files(&episode_ids)
                .await
                .map_err(|error| DownloadsError::internal(error.to_string()))?;
        }
    }
    Ok(select_with_owned(context, files, &owned))
}

/// Whether a choice of `indexes` keeps a video the importer would take.
pub(crate) fn keeps_video(files: &[TorrentFileEntry], indexes: &[u32]) -> bool {
    files
        .iter()
        .any(|file| indexes.contains(&file.index) && file_selection::importable(&file.path))
}

/// The one episode each video names, as `(file index, episode id)`.
fn named_episodes(context: &WantedFilesContext, files: &[&TorrentFileEntry]) -> Vec<(u32, Uuid)> {
    if context.media_item_kind.as_deref() != Some("tv_show") {
        return Vec::new();
    }
    let videos: Vec<Classified<'_>> = files
        .iter()
        .filter_map(|file| classify(file))
        .filter(|entry| entry.kind == FileKind::Video)
        .collect();
    let parsed: Vec<ParsedEntry<'_>> = videos.iter().map(parse_entry).collect();
    let episodes = lookup_episodes(context, &parsed);
    parsed
        .iter()
        .filter_map(|entry| {
            episode_for(&entry.parsed, context, &episodes)
                .map(|episode_id| (entry.entry.file.index, episode_id))
        })
        .collect()
}

/// `WantedFiles.manual/3`: the operator's own choice of `indexes`. Every
/// chosen video is kept and mapped to the one episode it names, owned or not,
/// of any season; the owned episodes of the videos left out are recorded,
/// targeted ones included. `None` without an importable video.
pub(crate) async fn manual_for_grab(
    library: &Library,
    context: &WantedFilesContext,
    files: &[TorrentFileEntry],
    indexes: &[u32],
) -> Result<Option<WantedFiles>, DownloadsError> {
    if !keeps_video(files, indexes) {
        return Ok(None);
    }
    let context = WantedFilesContext {
        season_number: None,
        ..context.clone()
    };
    let (kept, unchosen): (Vec<&TorrentFileEntry>, Vec<&TorrentFileEntry>) =
        files.iter().partition(|file| indexes.contains(&file.index));
    let mut left_out: Vec<Uuid> = Vec::new();
    for (_, episode_id) in named_episodes(&context, &unchosen) {
        if !left_out.contains(&episode_id) {
            left_out.push(episode_id);
        }
    }
    if !left_out.is_empty() {
        let owned = library
            .episodes_with_files(&left_out)
            .await
            .map_err(|error| DownloadsError::internal(error.to_string()))?;
        left_out.retain(|id| owned.contains(id));
    }
    let mut only_files: Vec<u32> = kept.iter().map(|file| file.index).collect();
    only_files.sort_unstable();
    Ok(Some(WantedFiles {
        only_files: Some(only_files),
        selected_bytes: kept.iter().map(|file| file.length).sum(),
        file_episodes: named_episodes(&context, &kept).into_iter().collect(),
        skipped_owned_episode_ids: left_out,
        skipped_files: unchosen.len(),
        source: SelectionSource::Manual,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mydia_library::api_items::ApiEpisode;

    fn file(index: u32, path: &str, length: i64) -> TorrentFileEntry {
        TorrentFileEntry {
            index,
            path: path.to_owned(),
            length,
        }
    }

    fn episode(show: Uuid, id: Uuid, season: i32, number: i32) -> ApiEpisode {
        ApiEpisode {
            id,
            media_item_id: show,
            season_number: season,
            episode_number: number,
            title: None,
            air_date: None,
            monitored: true,
            has_file: false,
        }
    }

    #[test]
    fn movie_selection_keeps_video_and_subtitle_and_drops_junk() {
        let files = vec![
            file(0, "Movie.1999.mkv", 1000),
            file(1, "Movie.1999.srt", 10),
            file(2, "Sample/sample.mkv", 50),
            file(3, "release.nfo", 1),
        ];
        let context = WantedFilesContext {
            media_item_kind: Some("movie".to_owned()),
            ..WantedFilesContext::default()
        };
        let selection = select_with_owned(&context, &files, &HashSet::new());
        assert_eq!(selection.only_files, Some(vec![0, 1]));
        assert_eq!(selection.selected_bytes, 1010);
        assert_eq!(selection.skipped_files, 2);
        let metadata = selection.to_metadata();
        assert_eq!(metadata["selected_files"], json!([0, 1]));
        assert_eq!(
            metadata["file_selection"],
            json!({"source": "auto", "skipped": 2})
        );
        assert_eq!(metadata["file_episodes"], json!({}));
    }

    #[test]
    fn season_pack_skips_owned_untargeted_episode() {
        let show = Uuid::new_v4();
        let ep1 = Uuid::new_v4();
        let ep2 = Uuid::new_v4();
        let files = vec![
            file(0, "Show.S01E01.1080p.mkv", 1000),
            file(1, "Show.S01E02.1080p.mkv", 2000),
            file(2, "Show.S01E02.1080p.srt", 10),
            file(3, "Sample/sample.mkv", 50),
            file(4, "Show.S01E03.1080p.mkv", 3000),
        ];
        let context = WantedFilesContext {
            media_item_kind: Some("tv_show".to_owned()),
            show_episodes: vec![episode(show, ep1, 1, 1), episode(show, ep2, 1, 2)],
            season_number: Some(1),
            targeted_episode_ids: HashSet::from([ep2]),
            single_episode: false,
        };
        let owned = HashSet::from([ep1]);
        let selection = select_with_owned(&context, &files, &owned);
        // E01 is owned and not targeted; E03 maps to no library episode so it
        // stays; sample is junk.
        assert_eq!(selection.only_files, Some(vec![1, 2, 4]));
        assert_eq!(selection.selected_bytes, 5010);
        assert_eq!(selection.skipped_files, 2);
        assert_eq!(selection.file_episodes, HashMap::from([(1, ep2)]));
        assert_eq!(selection.skipped_owned_episode_ids, vec![ep1]);
        let metadata = selection.to_metadata();
        assert_eq!(metadata["file_episodes"], json!({"1": ep2}));
        assert_eq!(metadata["skipped_owned_episode_ids"], json!([ep1]));
    }

    #[test]
    fn every_video_owned_keeps_everything_without_a_selection() {
        let show = Uuid::new_v4();
        let ep1 = Uuid::new_v4();
        let files = vec![file(0, "Show.S01E01.mkv", 1000)];
        let context = WantedFilesContext {
            media_item_kind: Some("tv_show".to_owned()),
            show_episodes: vec![episode(show, ep1, 1, 1)],
            season_number: Some(1),
            targeted_episode_ids: HashSet::new(),
            single_episode: false,
        };
        let owned = HashSet::from([ep1]);
        let selection = select_with_owned(&context, &files, &owned);
        assert_eq!(selection.only_files, None);
        assert_eq!(selection.selected_bytes, 1000);
        assert!(selection.file_episodes.is_empty());
    }
}
