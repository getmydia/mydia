//! `Mydia.Jobs.MediaImport.Paths` and `Mydia.Library.TargetResolver`:
//! choosing the destination library and building item/season folders and
//! filenames.

use std::collections::HashMap;
use std::sync::LazyLock;

use mydia_db::types::DbUuid;
use regex::Regex;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use serde_json::Value;
use uuid::Uuid;

use super::ImportContext;
use crate::entities::{episodes, media_files, media_items};
use crate::hooks::LibraryPathData;
use crate::item_settings::TargetReason;
use crate::maintenance::namer::QualityInfo;
use crate::{Library, LibraryError};

impl ImportContext {
    pub(crate) fn download_client_name(&self) -> String {
        self.download
            .download_client
            .clone()
            .unwrap_or_else(|| "Unknown".to_owned())
    }

    pub(crate) fn media_type_name(&self) -> &'static str {
        match (&self.episode, &self.item) {
            (Some(_), Some(_)) => "TV show episode",
            (_, Some(item)) if item.r#type == "movie" => "movie",
            (_, Some(item)) if item.r#type == "tv_show" => "TV show",
            _ => "media",
        }
    }
}

/// What the filename says about itself (`ReleaseParser.parse/2`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ParsedImportFile {
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
}

/// `FileImport.import_file/5`'s file-name parse: a `TargetContext` from the
/// download's bound media item when there is one, else an unbound parse
/// matching `FileImport.parser_opts_for/1`'s empty options.
pub(crate) fn parse_import_file(ctx: &ImportContext, file_name: &str) -> ParsedImportFile {
    let parsed = if let Some(item) = &ctx.item {
        let target = crate::duplicates::names::Target::from_item(item);
        let context = target.context();
        mydia_release_parser::parse_with_options(
            file_name,
            &mydia_release_parser::ParseOptions {
                standardize: false,
                target: Some(&context),
            },
        )
    } else {
        mydia_release_parser::parse(file_name)
    };
    let mut file = ParsedImportFile {
        season: parsed.season,
        episodes: parsed.episodes.unwrap_or_default(),
    };
    // "Episode 13 Title.mkv". A download bound to an episode already knows
    // which one it is.
    if file.season.is_none()
        && file.episodes.is_empty()
        && ctx.episode.is_none()
        && ctx.item.as_ref().is_some_and(|i| i.r#type == "tv_show")
    {
        file.episodes
            .extend(mydia_release_parser::series_pack::leading_episode(
                file_name,
            ));
    }
    file
}

/// The only season of a show besides its specials: the one a file that
/// numbers its episode without naming a season belongs to. `None` when there
/// are several to choose from.
#[must_use]
pub fn only_season(seasons: impl IntoIterator<Item = i32>) -> Option<i32> {
    let mut regular = seasons.into_iter().filter(|season| *season > 0);
    let first = regular.next()?;
    regular.all(|season| season == first).then_some(first)
}

/// [`only_season`] of a stored show.
pub(crate) async fn show_only_season(
    lib: &Library,
    show_id: Uuid,
) -> Result<Option<i32>, LibraryError> {
    let seasons: Vec<i32> = episodes::Entity::find()
        .select_only()
        .column(episodes::Column::SeasonNumber)
        .distinct()
        .filter(episodes::Column::MediaItemId.eq(DbUuid(show_id)))
        .into_tuple()
        .all(lib.db.conn())
        .await?;
    Ok(only_season(seasons))
}

/// `Paths.sanitize_filename/1` (unlike `FileOrganizer.sanitize_filename/1`,
/// `/` becomes `-` and whitespace is not collapsed).
pub(crate) fn sanitize_filename(name: &str) -> String {
    #[expect(clippy::expect_used, reason = "static regex is valid")]
    static INVALID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[<>:"|?*]"#).expect("static"));
    #[expect(clippy::expect_used, reason = "static regex is valid")]
    static SLASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\/\\]").expect("static"));
    let s = INVALID.replace_all(name, "");
    let s = SLASH.replace_all(&s, "-");
    crate::maintenance::organizer::plain_name(s.trim())
}

#[expect(clippy::expect_used, reason = "static regex is valid")]
static TITLE_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)\s*\((\d{4})\)\s*$").expect("static"));
#[expect(clippy::expect_used, reason = "static regex is valid")]
static EXTERNAL_TAGS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\[{](?:tmdb|tvdb|imdb)(?:id)?-[^\]}\s]+[\]}]").expect("static")
});

fn split_title_year(title: &str) -> (String, Option<i32>) {
    if let Some(caps) = TITLE_YEAR.captures(title)
        && let (Some(base), Some(year)) = (caps.get(1), caps.get(2))
    {
        let base = base.as_str().trim();
        if !base.is_empty()
            && let Ok(year) = year.as_str().parse::<i32>()
        {
            return (base.to_owned(), Some(year));
        }
    }
    (title.to_owned(), None)
}

fn year_contradiction(a: Option<i32>, b: Option<i32>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if (a - b).abs() > 1)
}

fn folder_names_item(name: &str, item: &media_items::Model) -> bool {
    let stripped = EXTERNAL_TAGS.replace_all(name, "");
    let (folder_title, folder_year) = split_title_year(stripped.trim());
    let (item_title, item_year) = split_title_year(&item.title);
    let item_year = item.year.or(item_year);
    crate::duplicates::text::title_similarity(&folder_title, &item_title) >= 0.9
        && !year_contradiction(item_year, folder_year)
}

async fn item_files_in_library(
    lib: &Library,
    item: &media_items::Model,
    lp: &LibraryPathData,
) -> Result<Vec<media_files::Model>, LibraryError> {
    let Ok(lp_id) = Uuid::parse_str(&lp.id) else {
        return Ok(Vec::new());
    };
    let (files, _) = crate::maintenance::move_item::item_files(lib, item.id.0)
        .await
        .map_err(|e| LibraryError::Db(mydia_db::DbError::Query(sea_orm::DbErr::Custom(e))))?;
    Ok(files
        .into_iter()
        .filter(|f| f.library_path_id.map(|u| u.0) == Some(lp_id))
        .filter(|f| f.trashed_at.is_none() && f.extra_kind.is_none())
        .filter(|f| f.relative_path.is_some())
        .collect())
}

async fn existing_item_folder(
    lib: &Library,
    item: &media_items::Model,
    lp: &LibraryPathData,
    prefer_episode_id: Option<Uuid>,
    prefer_file_id: Option<Uuid>,
) -> Result<Option<String>, LibraryError> {
    let files = item_files_in_library(lib, item, lp).await?;
    let trusted: Vec<(media_files::Model, String)> = files
        .into_iter()
        .filter_map(|file| {
            let rel = file.relative_path.as_deref()?;
            let anchor = crate::duplicates::anchor::anchor_for(rel);
            if anchor.path.is_empty() {
                return None;
            }
            let folder_name = anchor.path.rsplit('/').next().unwrap_or(&anchor.path);
            folder_names_item(folder_name, item).then_some((file, anchor.path))
        })
        .collect();

    let pick_folder = |subset: &[(media_files::Model, String)]| -> Option<String> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (_, folder) in subset {
            *counts.entry(folder.as_str()).or_default() += 1;
        }
        counts
            .into_iter()
            .min_by(|(a_rel, a_cnt), (b_rel, b_cnt)| {
                b_cnt.cmp(a_cnt).then_with(|| a_rel.cmp(b_rel))
            })
            .map(|(rel, _)| rel.to_owned())
    };

    if let Some(episode_id) = prefer_episode_id {
        let subset: Vec<_> = trusted
            .iter()
            .filter(|(file, _)| file.episode_id.map(|u| u.0) == Some(episode_id))
            .cloned()
            .collect();
        if let Some(folder) = pick_folder(&subset) {
            return Ok(Some(crate::maintenance::dirs::join_storage(
                &lp.path, &folder,
            )));
        }
    }
    if let Some(file_id) = prefer_file_id
        && let Some((_, folder)) = trusted.iter().find(|(file, _)| file.id.0 == file_id)
    {
        return Ok(Some(crate::maintenance::dirs::join_storage(
            &lp.path, folder,
        )));
    }
    Ok(pick_folder(&trusted)
        .map(|folder| crate::maintenance::dirs::join_storage(&lp.path, &folder)))
}

pub(crate) async fn season_folder_name(
    lib: &Library,
    item: &media_items::Model,
    lp: &LibraryPathData,
    base: &str,
    season: i32,
) -> Result<Option<String>, LibraryError> {
    let files = item_files_in_library(lib, item, lp).await?;
    let prefix = format!("{}/", base.trim_end_matches('/'));
    let mut counts: HashMap<String, usize> = HashMap::new();
    for file in files {
        let Some(rel) = file.relative_path.as_deref() else {
            continue;
        };
        let path = crate::maintenance::dirs::join_storage(&lp.path, rel);
        let Some(rest) = path.strip_prefix(&prefix) else {
            continue;
        };
        let first = rest.split('/').next().unwrap_or("");
        if matches!(
            crate::duplicates::anchor::classify_segment(first),
            crate::duplicates::anchor::Segment::Season(s) if s == season
        ) {
            *counts.entry(first.to_owned()).or_default() += 1;
        }
    }
    Ok(counts
        .into_iter()
        .min_by(|(a, ac), (b, bc)| bc.cmp(ac).then_with(|| a.cmp(b)))
        .map(|(name, _)| name))
}

async fn category_map(
    lib: &Library,
    lp: &LibraryPathData,
) -> Result<std::collections::BTreeMap<String, String>, LibraryError> {
    match &lib.paths {
        Some(paths) => paths
            .category_paths(&lp.id)
            .await
            .map_err(LibraryError::LibraryPaths),
        None => Ok(std::collections::BTreeMap::new()),
    }
}

pub(crate) async fn item_destination_dir(
    lib: &Library,
    item: &media_items::Model,
    episode: Option<&episodes::Model>,
    lp: &LibraryPathData,
    prefer_file_id: Option<Uuid>,
) -> Result<String, LibraryError> {
    if item.r#type == "movie" {
        if let Some(existing) = existing_item_folder(lib, item, lp, None, prefer_file_id).await? {
            return Ok(existing);
        }
        if lp.auto_organize {
            let cats = category_map(lib, lp).await?;
            return Ok(crate::maintenance::organizer::destination_path(
                item, lp, &cats,
            ));
        }
        let title = sanitize_filename(&item.title);
        let name = match item.year {
            Some(year) => format!("{title} ({year})"),
            None => title,
        };
        return Ok(crate::maintenance::dirs::join_storage(&lp.path, &name));
    }
    let base = series_base_path(lib, item, lp, episode).await?;
    match episode {
        None => Ok(base),
        Some(ep) => {
            let season_name = season_folder_name(lib, item, lp, &base, ep.season_number)
                .await?
                .unwrap_or_else(|| format!("Season {:02}", ep.season_number));
            Ok(crate::maintenance::dirs::join_storage(&base, &season_name))
        }
    }
}

pub(crate) async fn series_base_path(
    lib: &Library,
    item: &media_items::Model,
    lp: &LibraryPathData,
    episode: Option<&episodes::Model>,
) -> Result<String, LibraryError> {
    if let Some(existing) =
        existing_item_folder(lib, item, lp, episode.map(|e| e.id.0), None).await?
    {
        return Ok(existing);
    }
    if lp.auto_organize {
        let cats = category_map(lib, lp).await?;
        return Ok(crate::maintenance::organizer::destination_path(
            item, lp, &cats,
        ));
    }
    let title = sanitize_filename(&item.title);
    Ok(crate::maintenance::dirs::join_storage(&lp.path, &title))
}

/// `Paths.build_destination_path/2`: where the download's file goes.
pub(crate) async fn build_destination_path(
    lib: &Library,
    ctx: &ImportContext,
    lp: &LibraryPathData,
) -> Result<String, LibraryError> {
    if let Some(item) = &ctx.item
        && (matches!(item.r#type.as_str(), "movie" | "tv_show") || ctx.episode.is_some())
    {
        // `Paths.upgrade_target_id/1`: a movie upgrade lands in the folder its
        // replaced file already occupies, not the item's fullest folder.
        let prefer_file_id = ctx
            .download
            .metadata
            .as_ref()
            .and_then(|m| m.get("upgrade_target_media_file_id"))
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        return item_destination_dir(lib, item, ctx.episode.as_ref(), lp, prefer_file_id).await;
    }
    Ok(crate::maintenance::dirs::join_storage(
        &lp.path,
        &sanitize_filename(&ctx.download.title),
    ))
}

/// `Paths.generate_filename/4` / `item_filename/5`.
pub(crate) fn generate_filename(
    ctx: &ImportContext,
    episode: Option<&episodes::Model>,
    original_filename: &str,
    rename_files: bool,
) -> String {
    if !rename_files {
        return original_filename.to_owned();
    }
    let Some(item) = &ctx.item else {
        return original_filename.to_owned();
    };
    let quality_source = if ctx.download.title.is_empty() {
        original_filename
    } else {
        &ctx.download.title
    };
    let quality = QualityInfo::from_release_title(quality_source);
    if item.r#type == "tv_show"
        && let Some(ep) = episode
    {
        return crate::maintenance::namer::generate_episode_filename(
            &item.title,
            item.year,
            ep.season_number,
            ep.episode_number,
            ep.title.as_deref(),
            &quality,
            original_filename,
        );
    }
    if item.r#type == "movie" {
        return crate::maintenance::namer::generate_movie_filename(
            &item.title,
            item.year,
            &quality,
            original_filename,
        );
    }
    original_filename.to_owned()
}

impl Library {
    async fn path_disabled(&self, id: &str) -> Result<bool, LibraryError> {
        match &self.paths {
            Some(paths) => paths.disabled(id).await.map_err(LibraryError::LibraryPaths),
            None => Ok(false),
        }
    }

    pub(crate) async fn path_list(&self) -> Result<Vec<LibraryPathData>, LibraryError> {
        match &self.paths {
            Some(paths) => paths.list().await.map_err(LibraryError::LibraryPaths),
            None => Ok(Vec::new()),
        }
    }

    pub(crate) async fn path_get(&self, id: &str) -> Result<Option<LibraryPathData>, LibraryError> {
        match &self.paths {
            Some(paths) => paths.get(id).await.map_err(LibraryError::LibraryPaths),
            None => Ok(None),
        }
    }

    async fn path_default(&self, kind: &str) -> Result<Option<LibraryPathData>, LibraryError> {
        match &self.paths {
            Some(paths) => paths
                .default_path(kind)
                .await
                .map_err(LibraryError::LibraryPaths),
            None => Ok(None),
        }
    }

    async fn acceptable_path(
        &self,
        candidate: &LibraryPathData,
        allowed: &[&str],
        explicit: bool,
    ) -> Result<bool, LibraryError> {
        if !allowed.contains(&candidate.r#type.as_str()) {
            return Ok(false);
        }
        if self.path_disabled(&candidate.id).await? {
            return Ok(false);
        }
        if !explicit && !candidate.monitored {
            return Ok(false);
        }
        Ok(true)
    }

    async fn existing_files_folder(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<LibraryPathData>, LibraryError> {
        let rows: Vec<(Option<DbUuid>, mydia_db::types::UtcSeconds)> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::LibraryPathId)
            .column(media_files::Column::InsertedAt)
            .filter(media_files::Column::MediaItemId.eq(item.id))
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::LibraryPathId.is_not_null())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut stats: HashMap<DbUuid, (usize, mydia_db::types::UtcSeconds)> = HashMap::new();
        for (lp_id, inserted) in rows {
            let Some(lp_id) = lp_id else { continue };
            let entry = stats.entry(lp_id).or_insert((0, inserted));
            entry.0 += 1;
            if inserted.get() > entry.1.get() {
                entry.1 = inserted;
            }
        }
        let chosen = stats
            .into_iter()
            .min_by(|(a_id, (a_count, a_at)), (b_id, (b_count, b_at))| {
                b_count
                    .cmp(a_count)
                    .then_with(|| b_at.get().cmp(&a_at.get()))
                    .then_with(|| a_id.0.to_string().cmp(&b_id.0.to_string()))
            })
            .map(|(id, _)| id.0);
        let Some(chosen) = chosen else {
            return Ok(None);
        };
        let list = self.path_list().await?;
        let id_string = chosen.to_string();
        Ok(list.into_iter().find(|p| p.id == id_string))
    }

    /// `TargetResolver.resolve/2` for an import download.
    pub(crate) async fn resolve_import_library_path(
        &self,
        ctx: &ImportContext,
    ) -> Result<Option<LibraryPathData>, LibraryError> {
        let list = self.path_list().await?;
        if let Some(lp_id) = ctx.download.library_path_id
            && let Some(lp) = self.path_get(&lp_id.to_string()).await?
        {
            return Ok(Some(lp));
        }
        let Some(item) = &ctx.item else {
            return Ok(list
                .into_iter()
                .find(|p| p.r#type == "mixed" && p.monitored));
        };
        self.resolve_item_library_path(item).await
    }

    /// `TargetResolver.resolve/2`'s steps 2-5 for `item` with no download
    /// override: the item's explicit `library_path_id`, where its files
    /// already live, the kind's default library, then the first compatible
    /// monitored library. Shared by imports and
    /// `download_imports::rematch_destination`.
    pub async fn resolve_target_library_path(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<LibraryPathData>, LibraryError> {
        self.resolve_item_library_path(item).await
    }

    async fn resolve_item_library_path(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<LibraryPathData>, LibraryError> {
        Ok(self.resolve_item_library(item).await?.map(|(path, _)| path))
    }

    /// [`Library::resolve_target_library_path`] with the step that chose the
    /// library.
    pub(crate) async fn resolve_item_library(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<(LibraryPathData, TargetReason)>, LibraryError> {
        let list = self.path_list().await?;
        let (kind, allowed): (&str, &[&str]) = if item.r#type == "movie" {
            ("movies", &["movies", "mixed"])
        } else {
            ("series", &["series", "mixed"])
        };
        if let Some(lp_id) = item.library_path_id {
            let id_string = lp_id.0.to_string();
            let candidate = list
                .iter()
                .find(|p| p.id == id_string)
                .cloned()
                .or(self.path_get(&id_string).await?);
            if let Some(candidate) = candidate
                && self.acceptable_path(&candidate, allowed, true).await?
            {
                return Ok(Some((candidate, TargetReason::Explicit)));
            }
        }
        if let Some(candidate) = self.existing_files_folder(item).await?
            && self.acceptable_path(&candidate, allowed, false).await?
        {
            return Ok(Some((candidate, TargetReason::ExistingFiles)));
        }
        if let Some(candidate) = self.path_default(kind).await?
            && self.acceptable_path(&candidate, allowed, false).await?
        {
            return Ok(Some((candidate, TargetReason::TypeDefault)));
        }
        for candidate in list {
            if self.acceptable_path(&candidate, allowed, false).await? {
                return Ok(Some((candidate, TargetReason::FirstCompatible)));
            }
        }
        Ok(None)
    }
}
