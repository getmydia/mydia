//! Portable catalog export (`Mydia.Library.Export`): JSON (with nested
//! files), per-item CSV, and per-file CSV.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, SecondsFormat, Utc};
use mydia_db::types::DbUuid;
use sea_orm::{EntityTrait as _, QuerySelect as _};
use serde::Serialize;
use uuid::Uuid;

use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::files::{FileMeta, StreamKind, versions};
use crate::{Library, LibraryError};

const FORMAT: &str = "mydia-library";
const VERSION: u32 = 2;

/// Export format (`format` query param).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Json,
    Csv,
    FilesCsv,
}

impl ExportFormat {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "json" => Some(Self::Json),
            "csv" => Some(Self::Csv),
            "files_csv" => Some(Self::FilesCsv),
            _ => None,
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Json => "application/json; charset=utf-8",
            Self::Csv | Self::FilesCsv => "text/csv; charset=utf-8",
        }
    }

    pub fn filename(self, at: DateTime<Utc>) -> String {
        let date = at.format("%Y-%m-%d");
        match self {
            Self::Json => format!("mydia-library-{date}.json"),
            Self::Csv => format!("mydia-library-{date}.csv"),
            Self::FilesCsv => format!("mydia-library-files-{date}.csv"),
        }
    }
}

/// One media file in a library export (`Mydia.Library.Export.FileRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportFileRow {
    pub path: Option<String>,
    pub library_path: Option<String>,
    pub size_bytes: Option<i64>,
    pub resolution: Option<String>,
    pub video_codec: Option<String>,
    pub video_profile: Option<String>,
    pub bit_depth: Option<i64>,
    pub hdr_format: Option<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<String>,
    pub container: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<String>,
}

/// One media item in a library export (`Mydia.Library.Export.Row`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportRow {
    #[serde(rename = "type")]
    pub r#type: String,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub metadata_source: Option<String>,
    pub category: Option<String>,
    pub monitored: Option<bool>,
    pub quality_profile: Option<String>,
    pub library_path: Option<String>,
    pub file_count: u64,
    pub size_bytes: u64,
    pub episode_count: Option<u64>,
    pub episodes_with_files: Option<u64>,
    pub added_at: String,
    pub files: Vec<ExportFileRow>,
}

#[derive(Serialize)]
struct JsonEnvelope<'a> {
    format: &'static str,
    version: u32,
    exported_at: String,
    mydia_version: String,
    items: &'a [ExportRow],
}

impl Library {
    /// Builds every media item export row sorted by `(type, downcase(title), year)`.
    pub async fn export_rows(&self, include_files: bool) -> Result<Vec<ExportRow>, LibraryError> {
        let profiles = self.quality_profile_names().await?;
        let roots: HashMap<Uuid, String> = match &self.paths {
            Some(paths) => paths
                .all_roots()
                .await
                .map_err(LibraryError::LibraryPaths)?
                .into_iter()
                .collect(),
            None => HashMap::new(),
        };

        let all_items = media_items::Entity::find().all(self.db.conn()).await?;
        let (episode_totals, episode_info) = self.export_episode_maps().await?;

        // Snapshot version files and media_file_episodes together in one txn.
        let (version_files, link_rows) = self.export_files_snapshot().await?;
        let version_ids: HashSet<Uuid> = version_files.iter().map(|f| f.id.0).collect();
        let (covered_episodes, file_links) =
            collect_episode_links(&version_ids, &episode_info, link_rows);

        let (mut files_by_owner, totals_by_owner) = group_export_files(
            version_files,
            &roots,
            &episode_info,
            &file_links,
            include_files,
        );

        let mut rows: Vec<ExportRow> = all_items
            .into_iter()
            .map(|m| {
                let mut files = files_by_owner.remove(&m.id.0).unwrap_or_default();
                files.sort_by(|a, b| file_sort_key(a).cmp(&file_sort_key(b)));
                let totals = totals_by_owner.get(&m.id.0).copied().unwrap_or((0, 0));
                build_export_row(
                    m,
                    &profiles,
                    &roots,
                    &episode_totals,
                    &covered_episodes,
                    files,
                    totals,
                    include_files,
                )
            })
            .collect();

        rows.sort_by(|a, b| {
            (
                a.r#type.as_str(),
                a.title.to_lowercase(),
                a.year.unwrap_or(i32::MIN),
            )
                .cmp(&(
                    b.r#type.as_str(),
                    b.title.to_lowercase(),
                    b.year.unwrap_or(i32::MIN),
                ))
        });

        Ok(rows)
    }

    async fn export_episode_maps(
        &self,
    ) -> Result<(HashMap<Uuid, u64>, HashMap<Uuid, (Uuid, i32, i32)>), LibraryError> {
        let all_episodes = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Id)
            .column(episodes::Column::MediaItemId)
            .column(episodes::Column::SeasonNumber)
            .column(episodes::Column::EpisodeNumber)
            .into_tuple::<(DbUuid, DbUuid, i32, i32)>()
            .all(self.db.conn())
            .await?;

        let mut episode_totals: HashMap<Uuid, u64> = HashMap::new();
        let mut episode_info: HashMap<Uuid, (Uuid, i32, i32)> = HashMap::new();
        for (ep_id, item_id, season, episode) in all_episodes {
            *episode_totals.entry(item_id.0).or_default() += 1;
            episode_info.insert(ep_id.0, (item_id.0, season, episode));
        }
        Ok((episode_totals, episode_info))
    }

    async fn export_files_snapshot(
        &self,
    ) -> Result<(Vec<media_files::Model>, Vec<(DbUuid, DbUuid)>), LibraryError> {
        Ok(self
            .db
            .write_txn(|txn| {
                Box::pin(async move {
                    let files = versions().all(txn).await?;
                    let links = media_file_episodes::Entity::find()
                        .select_only()
                        .column(media_file_episodes::Column::MediaFileId)
                        .column(media_file_episodes::Column::EpisodeId)
                        .into_tuple::<(DbUuid, DbUuid)>()
                        .all(txn)
                        .await?;
                    Ok::<_, mydia_db::DbError>((files, links))
                })
            })
            .await?)
    }

    async fn quality_profile_names(&self) -> Result<HashMap<Uuid, String>, LibraryError> {
        let Some(quality) = &self.quality else {
            return Ok(HashMap::new());
        };
        let list = quality
            .list_profiles()
            .await
            .map_err(|e| LibraryError::Invalid(format!("quality profiles: {e}")))?;
        Ok(list.into_iter().map(|p| (p.id, p.name)).collect())
    }
}

type EpisodeMap = HashMap<Uuid, (Uuid, i32, i32)>;
type CoveredMap = HashMap<Uuid, HashSet<Uuid>>;
type FileLinksMap = HashMap<Uuid, Vec<(i32, i32)>>;
type FilesByOwner = HashMap<Uuid, Vec<ExportFileRow>>;
type TotalsByOwner = HashMap<Uuid, (u64, u64)>;

fn collect_episode_links(
    version_ids: &HashSet<Uuid>,
    episode_info: &EpisodeMap,
    link_rows: Vec<(DbUuid, DbUuid)>,
) -> (CoveredMap, FileLinksMap) {
    let mut covered_episodes: CoveredMap = HashMap::new();
    let mut file_links: FileLinksMap = HashMap::new();
    for (mf_id, ep_id) in link_rows {
        if !version_ids.contains(&mf_id.0) {
            continue;
        }
        if let Some(&(item_id, season, episode)) = episode_info.get(&ep_id.0) {
            covered_episodes.entry(item_id).or_default().insert(ep_id.0);
            file_links
                .entry(mf_id.0)
                .or_default()
                .push((season, episode));
        }
    }
    (covered_episodes, file_links)
}

fn group_export_files(
    version_files: Vec<media_files::Model>,
    roots: &HashMap<Uuid, String>,
    episode_info: &EpisodeMap,
    file_links: &FileLinksMap,
    include_files: bool,
) -> (FilesByOwner, TotalsByOwner) {
    let mut files_by_owner: HashMap<Uuid, Vec<ExportFileRow>> = HashMap::new();
    let mut totals_by_owner: HashMap<Uuid, (u64, u64)> = HashMap::new();
    for mf in version_files {
        let ep_meta = mf
            .episode_id
            .and_then(|eid| episode_info.get(&eid.0).copied());
        let Some(owner_id) = mf
            .media_item_id
            .map(|id| id.0)
            .or_else(|| ep_meta.map(|(item_id, _, _)| item_id))
        else {
            continue;
        };

        let entry = totals_by_owner.entry(owner_id).or_default();
        entry.0 += 1;
        entry.1 += u64::try_from(mf.size.unwrap_or(0)).unwrap_or(0);

        if include_files {
            let lp = mf.library_path_id.and_then(|id| roots.get(&id.0).cloned());
            let row = build_file_row(&mf, lp, ep_meta, file_links.get(&mf.id.0));
            files_by_owner.entry(owner_id).or_default().push(row);
        }
    }
    (files_by_owner, totals_by_owner)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal row assembly from pre-fetched lookup maps"
)]
fn build_export_row(
    m: media_items::Model,
    profiles: &HashMap<Uuid, String>,
    roots: &HashMap<Uuid, String>,
    episode_totals: &HashMap<Uuid, u64>,
    covered_episodes: &HashMap<Uuid, HashSet<Uuid>>,
    files: Vec<ExportFileRow>,
    totals: (u64, u64),
    include_files: bool,
) -> ExportRow {
    let id = m.id.0;
    let tv = m.r#type == "tv_show";
    let (file_count, size_bytes) = if include_files {
        let count = u64::try_from(files.len()).unwrap_or(u64::MAX);
        let size: u64 = files
            .iter()
            .map(|f| u64::try_from(f.size_bytes.unwrap_or(0)).unwrap_or(0))
            .sum();
        (count, size)
    } else {
        totals
    };

    ExportRow {
        r#type: m.r#type,
        title: m.title,
        original_title: m.original_title,
        year: m.year,
        tmdb_id: m.tmdb_id,
        tvdb_id: m.tvdb_id,
        imdb_id: m.imdb_id,
        metadata_source: m.metadata_source,
        category: m.category,
        monitored: m.monitored,
        quality_profile: m
            .quality_profile_id
            .and_then(|qp_id| profiles.get(&qp_id.0).cloned()),
        library_path: m
            .library_path_id
            .and_then(|lp_id| roots.get(&lp_id.0).cloned()),
        file_count,
        size_bytes,
        episode_count: tv.then(|| episode_totals.get(&id).copied().unwrap_or(0)),
        episodes_with_files: tv.then(|| {
            covered_episodes
                .get(&id)
                .map_or(0, |set| u64::try_from(set.len()).unwrap_or(u64::MAX))
        }),
        added_at: m
            .inserted_at
            .get()
            .to_rfc3339_opts(SecondsFormat::Secs, true),
        files,
    }
}

fn build_file_row(
    mf: &media_files::Model,
    library_path: Option<String>,
    ep_meta: Option<(Uuid, i32, i32)>,
    links: Option<&Vec<(i32, i32)>>,
) -> ExportFileRow {
    let path = match (&library_path, &mf.relative_path) {
        (Some(root), Some(rel)) => Some(join_storage_path(root, rel)),
        _ => mf.path.clone().or_else(|| mf.relative_path.clone()),
    };
    let (ep_season, ep_num) = ep_meta.map_or((None, None), |(_, s, e)| (Some(s), Some(e)));
    let (season, episode) = episode_span(ep_season, ep_num, links.map(Vec::as_slice));
    let streams = FileMeta::parse(mf.metadata.as_deref())
        .streams()
        .unwrap_or_default();
    let video = streams.iter().find(|s| s.kind == Some(StreamKind::Video));
    let audio = streams.iter().find(|s| s.kind == Some(StreamKind::Audio));
    let audio_channels = audio.and_then(|a| {
        a.channel_layout
            .as_deref()
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .or_else(|| a.channels.map(|c| c.to_string()))
    });

    ExportFileRow {
        container: path.as_deref().and_then(container_ext),
        path,
        library_path,
        size_bytes: mf.size,
        resolution: mf.resolution.clone(),
        video_codec: mf.codec.clone(),
        video_profile: video.and_then(|v| v.profile.clone()),
        bit_depth: video.and_then(|v| v.bit_depth),
        hdr_format: mf.hdr_format.clone(),
        audio_codec: mf.audio_codec.clone(),
        audio_channels,
        season,
        episode,
    }
}

fn join_storage_path(root: &str, rel: &str) -> String {
    let r = root.trim_end_matches('/');
    let rel = rel.trim_start_matches('/');
    if r.is_empty() {
        rel.to_owned()
    } else if rel.is_empty() {
        r.to_owned()
    } else {
        format!("{r}/{rel}")
    }
}

fn container_ext(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .map(str::to_ascii_lowercase)
}

fn episode_span(
    ep_season: Option<i32>,
    ep_num: Option<i32>,
    links: Option<&[(i32, i32)]>,
) -> (Option<i32>, Option<String>) {
    if let Some(links) = links
        && !links.is_empty()
    {
        let season = ep_season.or_else(|| links.iter().map(|(s, _)| *s).min());
        if let Some(s) = season {
            let sorted: Vec<i32> = links
                .iter()
                .filter(|(ls, _)| *ls == s)
                .map(|(_, e)| *e)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if !sorted.is_empty() {
                return (Some(s), Some(episode_label(&sorted)));
            }
        }
    }
    (ep_season, ep_num.map(|e| e.to_string()))
}

fn episode_label(sorted: &[i32]) -> String {
    if let [only] = sorted {
        return only.to_string();
    }
    let first = sorted[0];
    let last = sorted[sorted.len() - 1];
    let expected_len = usize::try_from(last - first + 1).ok();
    if expected_len == Some(sorted.len()) {
        format!("{first}-{last}")
    } else {
        sorted
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn file_sort_key(f: &ExportFileRow) -> (i32, i32, &str) {
    let ep_num = f
        .episode
        .as_deref()
        .and_then(|s| {
            let head = s.split(['-', ',']).next().unwrap_or("");
            head.parse::<i32>().ok()
        })
        .unwrap_or(0);
    (
        f.season.unwrap_or(0),
        ep_num,
        f.path.as_deref().unwrap_or(""),
    )
}

/// Encodes the export as JSON (`to_json/1`).
pub fn to_json(
    rows: &[ExportRow],
    now: DateTime<Utc>,
    mydia_version: &str,
) -> Result<Vec<u8>, serde_json::Error> {
    let envelope = JsonEnvelope {
        format: FORMAT,
        version: VERSION,
        exported_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
        mydia_version: mydia_version.to_owned(),
        items: rows,
    };
    serde_json::to_vec(&envelope)
}

/// Encodes the per-item RFC 4180 CSV (`to_csv/1`). UTF-8, no BOM, CRLF.
pub fn to_csv(rows: &[ExportRow]) -> String {
    let header = [
        "type",
        "title",
        "original_title",
        "year",
        "tmdb_id",
        "tvdb_id",
        "imdb_id",
        "metadata_source",
        "category",
        "monitored",
        "quality_profile",
        "library_path",
        "file_count",
        "size_bytes",
        "episode_count",
        "episodes_with_files",
        "added_at",
    ];
    let mut lines = Vec::with_capacity(rows.len() + 1);
    lines.push(csv_line(&header));
    for r in rows {
        let year = opt_num(r.year);
        let tmdb_col = opt_num(r.tmdb_id);
        let tvdb_id_col = opt_num(r.tvdb_id);
        let monitored = r.monitored.map(|b| b.to_string()).unwrap_or_default();
        let file_count = r.file_count.to_string();
        let size_bytes = r.size_bytes.to_string();
        let ep_count = opt_num(r.episode_count);
        let ep_files = opt_num(r.episodes_with_files);
        let cells = [
            r.r#type.as_str(),
            r.title.as_str(),
            r.original_title.as_deref().unwrap_or(""),
            year.as_str(),
            tmdb_col.as_str(),
            tvdb_id_col.as_str(),
            r.imdb_id.as_deref().unwrap_or(""),
            r.metadata_source.as_deref().unwrap_or(""),
            r.category.as_deref().unwrap_or(""),
            monitored.as_str(),
            r.quality_profile.as_deref().unwrap_or(""),
            r.library_path.as_deref().unwrap_or(""),
            file_count.as_str(),
            size_bytes.as_str(),
            ep_count.as_str(),
            ep_files.as_str(),
            r.added_at.as_str(),
        ];
        lines.push(csv_line(&cells));
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

/// Encodes the per-file RFC 4180 CSV (`to_files_csv/1`). UTF-8, no BOM, CRLF.
pub fn to_files_csv(rows: &[ExportRow]) -> String {
    let header = [
        "type",
        "title",
        "year",
        "tmdb_id",
        "tvdb_id",
        "imdb_id",
        "path",
        "library_path",
        "size_bytes",
        "resolution",
        "video_codec",
        "video_profile",
        "bit_depth",
        "hdr_format",
        "audio_codec",
        "audio_channels",
        "container",
        "season",
        "episode",
    ];
    let mut lines = Vec::new();
    lines.push(csv_line(&header));
    for r in rows {
        let year = opt_num(r.year);
        let tmdb_col = opt_num(r.tmdb_id);
        let tvdb_id_col = opt_num(r.tvdb_id);
        for f in &r.files {
            let size_bytes = opt_num(f.size_bytes);
            let bit_depth = opt_num(f.bit_depth);
            let season = opt_num(f.season);
            let cells = [
                r.r#type.as_str(),
                r.title.as_str(),
                year.as_str(),
                tmdb_col.as_str(),
                tvdb_id_col.as_str(),
                r.imdb_id.as_deref().unwrap_or(""),
                f.path.as_deref().unwrap_or(""),
                f.library_path.as_deref().unwrap_or(""),
                size_bytes.as_str(),
                f.resolution.as_deref().unwrap_or(""),
                f.video_codec.as_deref().unwrap_or(""),
                f.video_profile.as_deref().unwrap_or(""),
                bit_depth.as_str(),
                f.hdr_format.as_deref().unwrap_or(""),
                f.audio_codec.as_deref().unwrap_or(""),
                f.audio_channels.as_deref().unwrap_or(""),
                f.container.as_deref().unwrap_or(""),
                season.as_str(),
                f.episode.as_deref().unwrap_or(""),
            ];
            lines.push(csv_line(&cells));
        }
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

fn opt_num<T: ToString>(v: Option<T>) -> String {
    v.map(|n| n.to_string()).unwrap_or_default()
}

fn csv_line(cells: &[&str]) -> String {
    cells
        .iter()
        .map(|cell| {
            if cell.contains([',', '"', '\r', '\n']) {
                format!("\"{}\"", cell.replace('"', "\"\""))
            } else {
                (*cell).to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}
