//! Files that belong to no movie or episode: grouped by folder, then moved out
//! of `media_files` to a table of their own.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mydia_db::Backend;
use mydia_db::types::{DbUuid, UtcSeconds};
use regex::Regex;
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, OnConflict};
use serde_json::Value;
use uuid::Uuid;

use super::dedupe::{DEPENDENTS, rank};
use super::{StepCtx, get, insert, text};
use crate::StepError;
use crate::rebuild::rebuild;

/// The group of files that lie in no folder of their own.
const ROOT: &str = "__root__";

struct Unresolved {
    id: String,
    relative_path: Option<String>,
    provider_type: Option<String>,
    provider_id: Option<String>,
    title: Option<String>,
    year: Option<i32>,
    media_type: Option<String>,
    confidence: Option<f64>,
}

/// Groups the files without a movie or episode, those of a show by its folder.
/// Nothing sees the groups: `split_import_candidates_from_media_files` drops
/// them again.
pub(super) async fn backfill_import_groups(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let sql = "SELECT CAST(id AS TEXT), type FROM library_paths \
               WHERE type IN ('series', 'movies') ORDER BY id";
    for row in ctx.txn.query_all_raw(ctx.statement(sql, [])).await? {
        let (library, kind): (String, String) = (get(&row, 0)?, get(&row, 1)?);
        let mut groups: BTreeMap<String, Vec<Unresolved>> = BTreeMap::new();
        for file in unresolved(ctx, &library).await? {
            let is_movie = kind == "movies" || file.media_type.as_deref() == Some("movie");
            let key = if is_movie {
                format!("file-{}", encoded_id(ctx.backend, &file.id))
            } else {
                folder_key(file.relative_path.as_deref().unwrap_or_default())
            };
            groups.entry(key).or_default().push(file);
        }
        for (key, files) in &groups {
            add_group(ctx, &library, key, files).await?;
        }
    }
    Ok(())
}

async fn unresolved(ctx: &StepCtx<'_>, library: &str) -> Result<Vec<Unresolved>, StepError> {
    let sql = format!(
        "SELECT CAST(f.id AS TEXT), {}, m.provider_type, m.provider_id, m.title, m.year, \
         m.media_type, CAST(m.confidence AS double precision) \
         FROM media_files AS f \
         LEFT JOIN media_file_match_candidates AS m ON m.media_file_id = f.id AND m.rank = 0 \
         WHERE f.library_path_id = {} AND f.media_item_id IS NULL AND f.episode_id IS NULL \
         AND f.trashed_at IS NULL ORDER BY f.id",
        ctx.bytes("f.relative_path"),
        ctx.id_parameter("$1"),
    );
    let rows = ctx
        .txn
        .query_all_raw(ctx.statement(&sql, [library.into()]))
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Unresolved {
                id: get(row, 0)?,
                relative_path: text(row, 1)?,
                provider_type: get(row, 2)?,
                provider_id: get(row, 3)?,
                title: get(row, 4)?,
                year: get(row, 5)?,
                media_type: get(row, 6)?,
                confidence: get(row, 7)?,
            })
        })
        .collect()
}

/// Of the id as the database stores it: text or bytes.
fn encoded_id(backend: Backend, id: &str) -> String {
    match (backend, Uuid::parse_str(id)) {
        (Backend::Postgres, Ok(id)) => URL_SAFE_NO_PAD.encode(id.as_bytes()),
        _ => URL_SAFE_NO_PAD.encode(id),
    }
}

/// By the first folder of a path in the library.
fn folder_key(relative_path: &str) -> String {
    let key = match relative_path.split_once('/') {
        Some((folder, file)) if !file.trim_matches('/').is_empty() => normalize(folder),
        _ => String::new(),
    };
    if key.is_empty() { ROOT.to_owned() } else { key }
}

/// `files` are those of the group in the order of their ids. At least one.
async fn add_group(
    ctx: &StepCtx<'_>,
    library: &str,
    key: &str,
    files: &[Unresolved],
) -> Result<(), StepError> {
    let Some(first) = files.first() else {
        return Ok(());
    };
    let path = first.relative_path.as_deref();
    let providers: BTreeSet<_> = files
        .iter()
        .filter_map(|f| f.provider_id.as_ref())
        .collect();
    let disagree = providers.len() > 1;
    let confidence = files.iter().filter_map(|f| f.confidence);
    let confidence = confidence.reduce(f64::min).filter(|_| !disagree);
    let anchor = if key == ROOT {
        ""
    } else {
        path.and_then(|path| path.rsplit_once('/'))
            .map_or(".", |(folder, _)| folder)
    };
    let title = first.title.clone().unwrap_or_else(|| {
        if key != ROOT {
            return key.to_owned();
        }
        let path = path.unwrap_or("Loose files");
        let name = path.rsplit('/').next().unwrap_or_default();
        let stem = name.rsplit_once('.').map(|(stem, _)| stem);
        stem.filter(|stem| !stem.is_empty())
            .unwrap_or(name)
            .to_owned()
    });
    let evidence = format!(
        r#"{{"disagreement":{disagree},"candidates":{}}}"#,
        providers.len()
    );
    let count = i32::try_from(files.len()).unwrap_or(i32::MAX);
    let now = UtcSeconds::new(ctx.now);
    // The first four stay when the group is there already: Elixir ran this
    // outside a transaction, so it can have stopped halfway.
    let columns = [
        "id",
        "library_path_id",
        "cluster_key",
        "inserted_at",
        "anchor_path",
        "display_title",
        "file_count",
        "unresolved_count",
        "media_type",
        "provider_type",
        "provider_id",
        "suggested_title",
        "suggested_year",
        "min_confidence",
        "evidence",
        "updated_at",
        "season_span",
    ];
    let row = [
        DbUuid(Uuid::new_v4()).into(),
        ctx.id(library),
        key.into(),
        now.into(),
        anchor.into(),
        title.into(),
        count.into(),
        count.into(),
        Expr::val(first.media_type.clone()),
        Expr::val(first.provider_type.clone()),
        Expr::val(first.provider_id.clone()),
        Expr::val(first.title.clone()),
        Expr::val(first.year),
        Expr::val(confidence),
        evidence.into(),
        now.into(),
        "[]".into(),
    ];
    let mut group = insert("import_groups", columns, [row])?;
    group.on_conflict(
        OnConflict::columns(["library_path_id", "cluster_key"].map(Alias::new))
            .update_columns(columns[4..16].iter().copied().map(Alias::new))
            .to_owned(),
    );
    ctx.txn.execute(&group).await?;

    let sql = format!(
        "UPDATE media_files SET import_group_id = (SELECT id FROM import_groups \
         WHERE library_path_id = {} AND cluster_key = $2) WHERE id = {}",
        ctx.id_parameter("$1"),
        ctx.id_parameter("$3"),
    );
    for file in files {
        let values = [library.into(), key.into(), file.id.as_str().into()];
        ctx.execute(&sql, values).await?;
    }
    Ok(())
}

const SQLITE_CANDIDATES: &str = r#"
CREATE TABLE "import_candidates" ("id" TEXT PRIMARY KEY, "library_path_id" TEXT NOT NULL CONSTRAINT "import_candidates_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE CASCADE, "relative_path" TEXT NOT NULL, "anchor_key" TEXT NOT NULL, "size" INTEGER, "mtime" TEXT, "parsed_info" TEXT, "provider_type" TEXT, "provider_id" TEXT, "title" TEXT, "year" INTEGER, "media_type" TEXT, "confidence" NUMERIC, "attempts" INTEGER DEFAULT 0 NOT NULL, "last_error" TEXT, "next_retry_at" TEXT, "dismissed_at" TEXT, "discovered_at" TEXT NOT NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
"#;

const POSTGRES_CANDIDATES: &str = r#"
CREATE TABLE "import_candidates" ("id" uuid, "library_path_id" uuid NOT NULL, CONSTRAINT "import_candidates_library_path_id_fkey" FOREIGN KEY ("library_path_id") REFERENCES "library_paths"("id") ON DELETE CASCADE, "relative_path" text NOT NULL, "anchor_key" text NOT NULL, "size" bigint, "mtime" timestamp(0), "parsed_info" text, "provider_type" text, "provider_id" text, "title" text, "year" integer, "media_type" text, "confidence" float, "attempts" integer DEFAULT 0 NOT NULL, "last_error" text, "next_retry_at" timestamp(0), "dismissed_at" timestamp(0), "discovered_at" timestamp(0) NOT NULL, "inserted_at" timestamp(0) NOT NULL, "updated_at" timestamp(0) NOT NULL, PRIMARY KEY ("id"));
"#;

const CANDIDATE_INDEXES: &str = r#"
CREATE UNIQUE INDEX "import_candidates_library_path_id_relative_path_index" ON "import_candidates" ("library_path_id", "relative_path");
CREATE INDEX "import_candidates_library_path_id_anchor_key_index" ON "import_candidates" ("library_path_id", "anchor_key");
CREATE INDEX "import_candidates_library_path_id_dismissed_at_index" ON "import_candidates" ("library_path_id", "dismissed_at");
"#;

/// As Elixir's `recreate_table` sent it, constraint names included. Only the
/// index for the `DROP` is new: that looks up each of its rows in the column.
const REBUILD_MEDIA_FILES: &str = r#"
CREATE TABLE "media_files_new" ("id" TEXT CONSTRAINT "media_files_has_parent" CHECK (media_item_id IS NOT NULL OR episode_id IS NOT NULL) PRIMARY KEY, "media_item_id" TEXT CONSTRAINT "media_files_new_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "media_files_new_episode_id_fkey" REFERENCES "episodes"("id"), "path" TEXT, "size" INTEGER, "quality_profile_id" TEXT CONSTRAINT "media_files_new_quality_profile_id_fkey" REFERENCES "quality_profiles"("id"), "resolution" TEXT, "codec" TEXT, "hdr_format" TEXT, "dolby_vision_profile" INTEGER, "dolby_vision_bl_compat_id" INTEGER, "hdr_backfilled_at" TEXT, "audio_codec" TEXT, "bitrate" INTEGER, "verified_at" TEXT, "analyzed_at" TEXT, "analysis_attempts" INTEGER DEFAULT 0 NOT NULL, "last_analysis_error" TEXT, "metadata" TEXT, "cover_blob" TEXT, "sprite_blob" TEXT, "vtt_blob" TEXT, "preview_blob" TEXT, "phash" TEXT, "generated_at" TEXT, "trashed_at" TEXT, "extra_kind" TEXT, "extra_source" TEXT, "extra_checked_at" TEXT, "segment_analysis_state" TEXT DEFAULT 'pending' NOT NULL, "segments_analyzed_at" TEXT, "segment_analysis_attempts" INTEGER DEFAULT 0 NOT NULL, "last_segment_analysis_error" TEXT, "fingerprint_blob" TEXT, "relative_path" TEXT, "library_path_id" TEXT CONSTRAINT "media_files_new_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE CASCADE, "supersedes_media_file_id" TEXT CONSTRAINT "media_files_new_supersedes_media_file_id_fkey" REFERENCES "media_files"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
INSERT INTO media_files_new (id, media_item_id, episode_id, path, size, quality_profile_id, resolution, codec, hdr_format, dolby_vision_profile, dolby_vision_bl_compat_id, hdr_backfilled_at, audio_codec, bitrate, verified_at, analyzed_at, analysis_attempts, last_analysis_error, metadata, cover_blob, sprite_blob, vtt_blob, preview_blob, phash, generated_at, trashed_at, extra_kind, extra_source, extra_checked_at, segment_analysis_state, segments_analyzed_at, segment_analysis_attempts, last_segment_analysis_error, fingerprint_blob, relative_path, library_path_id, supersedes_media_file_id, inserted_at, updated_at) SELECT id, media_item_id, episode_id, path, size, quality_profile_id, resolution, codec, hdr_format, dolby_vision_profile, dolby_vision_bl_compat_id, hdr_backfilled_at, audio_codec, bitrate, verified_at, analyzed_at, analysis_attempts, last_analysis_error, metadata, cover_blob, sprite_blob, vtt_blob, preview_blob, phash, generated_at, trashed_at, extra_kind, extra_source, extra_checked_at, segment_analysis_state, segments_analyzed_at, segment_analysis_attempts, last_segment_analysis_error, fingerprint_blob, relative_path, library_path_id, supersedes_media_file_id, inserted_at, updated_at FROM media_files;
CREATE INDEX __mydia_supersedes ON media_files_new (supersedes_media_file_id);
DROP TABLE "media_files";
DROP INDEX __mydia_supersedes;
ALTER TABLE "media_files_new" RENAME TO "media_files";
CREATE INDEX "media_files_media_item_id_index" ON "media_files" ("media_item_id");
CREATE INDEX "media_files_episode_id_index" ON "media_files" ("episode_id");
CREATE INDEX "media_files_library_path_id_index" ON "media_files" ("library_path_id");
CREATE INDEX "media_files_phash_index" ON "media_files" ("phash");
CREATE INDEX "media_files_trashed_at_index" ON "media_files" ("trashed_at");
CREATE INDEX "media_files_unanalyzed_idx" ON "media_files" ("analysis_attempts", "inserted_at", "id") WHERE analyzed_at IS NULL;
CREATE INDEX "media_files_supersedes_media_file_id_index" ON "media_files" ("supersedes_media_file_id");
CREATE INDEX "media_files_segment_analysis_state_index" ON "media_files" ("segment_analysis_state");
CREATE INDEX "media_files_library_path_id_relative_path_index" ON "media_files" ("library_path_id", "relative_path");
DROP TABLE "import_groups";
"#;

const REQUIRE_PARENT: &str = "
ALTER TABLE media_files DROP CONSTRAINT IF EXISTS media_files_episode_id_fkey;
ALTER TABLE media_files ADD CONSTRAINT media_files_episode_id_fkey
  FOREIGN KEY (episode_id) REFERENCES episodes(id) ON DELETE NO ACTION;
ALTER TABLE media_files ADD CONSTRAINT media_files_has_parent
  CHECK (media_item_id IS NOT NULL OR episode_id IS NOT NULL);
ALTER TABLE media_files DROP COLUMN import_group_id;
DROP TABLE import_groups;
";

/// Moves the files without a movie or episode to `import_candidates`, with the
/// best match found for each, and refuses such files from now on.
///
/// Elixir also deleted those it could not move, trashed ones above all, but
/// silently. On SQLite the rebuild clears `supersedes_media_file_id`, as it did
/// in Elixir: dropping the old table fires that column's `SET NULL`.
pub(super) async fn split_import_candidates_from_media_files(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let (table, media_files) = match ctx.backend {
        Backend::Sqlite => (SQLITE_CANDIDATES, REBUILD_MEDIA_FILES),
        Backend::Postgres => (POSTGRES_CANDIDATES, REQUIRE_PARENT),
    };
    ctx.txn.execute_unprepared(table).await?;
    ctx.txn.execute_unprepared(CANDIDATE_INDEXES).await?;
    for files in parentless(ctx).await?.into_values() {
        add_candidate(ctx, files).await?;
    }
    warn_about_attached(ctx).await?;
    ctx.txn
        .execute_unprepared(
            "DELETE FROM media_files WHERE media_item_id IS NULL AND episode_id IS NULL; \
             DROP TABLE media_file_match_candidates;",
        )
        .await?;
    if ctx.backend == Backend::Sqlite {
        warn_about_replacements(ctx).await?;
    }
    rebuild(ctx.txn, "media_files", media_files).await
}

/// Candidates have no place for what is attached to a file, so all of it goes
/// with the row.
async fn warn_about_attached(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    for (table, _) in DEPENDENTS {
        let sql = format!(
            "SELECT CAST(f.id AS TEXT), count(*) FROM {table} AS d \
             JOIN media_files AS f ON f.id = d.media_file_id \
             WHERE f.media_item_id IS NULL AND f.episode_id IS NULL GROUP BY f.id"
        );
        for row in ctx.txn.query_all_raw(ctx.statement(&sql, [])).await? {
            let (media_file, rows): (String, i64) = (get(&row, 0)?, get(&row, 1)?);
            let message = "Deleted rows attached to a file that has no movie or episode";
            tracing::warn!(table, media_file, rows, "{message}");
        }
    }
    Ok(())
}

async fn warn_about_replacements(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let sql = "SELECT count(*) FROM media_files WHERE supersedes_media_file_id IS NOT NULL";
    let row = ctx.txn.query_one_raw(ctx.statement(sql, [])).await?;
    let files: i64 = row.map_or(Ok(0), |row| get(&row, 0))?;
    if files > 0 {
        tracing::warn!(
            files,
            "Files downloaded to replace another are no longer compared with it: both stay"
        );
    }
    Ok(())
}

struct Parentless {
    id: String,
    inserted_at: String,
    root: String,
    relative_path: String,
    /// Whether a match was found for it.
    is_matched: bool,
}

/// The files to move, by library and path in it. Names the others in the log.
async fn parentless(
    ctx: &StepCtx<'_>,
) -> Result<BTreeMap<(String, String), Vec<Parentless>>, StepError> {
    let sql = format!(
        "SELECT CAST(f.id AS TEXT), CAST(f.inserted_at AS TEXT), CAST(l.id AS TEXT), {}, {}, {}, \
         CASE WHEN f.trashed_at IS NOT NULL THEN {} END, \
         CASE WHEN f.trashed_at IS NULL THEN 0 ELSE 1 END, \
         CASE WHEN EXISTS (SELECT 1 FROM media_file_match_candidates AS m \
         WHERE m.media_file_id = f.id AND m.rank = 0) THEN 1 ELSE 0 END \
         FROM media_files AS f LEFT JOIN library_paths AS l ON l.id = f.library_path_id \
         WHERE f.media_item_id IS NULL AND f.episode_id IS NULL ORDER BY f.id",
        ctx.bytes("l.path"),
        ctx.bytes("f.relative_path"),
        ctx.bytes("f.path"),
        ctx.bytes("f.metadata"),
    );
    let mut files: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for row in ctx.txn.query_all_raw(ctx.statement(&sql, [])).await? {
        let id: String = get(&row, 0)?;
        let library: Option<String> = get(&row, 2)?;
        let root = text(&row, 3)?.unwrap_or_default();
        let (relative, path) = (text(&row, 4)?, text(&row, 5)?);
        let dropped = |reason: &str, in_trash: Option<&str>| {
            tracing::warn!(
                table = "media_files",
                id,
                library = root,
                path = relative.as_deref().or(path.as_deref()),
                in_trash,
                "Removed a file that has no movie or episode: {reason}"
            );
        };
        if get::<i32>(&row, 7)? == 1 {
            let metadata = text(&row, 6)?.unwrap_or_default();
            let metadata: Value = serde_json::from_str(&metadata).unwrap_or_default();
            let in_trash = metadata["trashed_path"].as_str();
            dropped("it is in the trash", in_trash);
            continue;
        }
        let Some(library) = library else {
            dropped("it is in no library", None);
            continue;
        };
        // Elixir raised on one without a path in its library.
        let in_library = path.as_deref().and_then(|path| path_in(&root, path));
        let Some(relative_path) = relative.clone().or(in_library) else {
            dropped("its path is not in its library", None);
            continue;
        };
        let place = (library, relative_path.clone());
        files.entry(place).or_default().push(Parentless {
            id,
            inserted_at: get(&row, 1)?,
            root,
            relative_path,
            is_matched: get::<i32>(&row, 8)? == 1,
        });
    }
    Ok(files)
}

fn path_in(root: &str, path: &str) -> Option<String> {
    let rest = path.strip_prefix(root.trim_end_matches('/'))?;
    let rest = rest.strip_prefix('/')?.trim_start_matches('/');
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Moves one of `files`, which are at the same path. Elixir failed on more than
/// one. A match is what a candidate is for, so one that has it goes first; then
/// the order is that of `fold_duplicate_media_files`.
async fn add_candidate(ctx: &StepCtx<'_>, files: Vec<Parentless>) -> Result<(), StepError> {
    let mut ranked = Vec::with_capacity(files.len());
    let is_single = files.len() == 1;
    for file in files {
        let rank = if is_single {
            None
        } else {
            let rank = rank(ctx, &file.id, &file.inserted_at).await?;
            Some((!file.is_matched, rank))
        };
        ranked.push((rank, file));
    }
    ranked.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut files = ranked.into_iter().map(|(_, file)| file);
    let Some(file) = files.next() else {
        return Ok(());
    };
    // Copied in the database, so that times keep their text and a name its
    // bytes.
    let sql = format!(
        "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, size, \
         parsed_info, provider_type, provider_id, title, year, media_type, confidence, attempts, \
         last_error, next_retry_at, discovered_at, inserted_at, updated_at) \
         SELECT {}, f.library_path_id, COALESCE(f.relative_path, $3), $4, f.size, m.parsed_info, \
         m.provider_type, m.provider_id, m.title, m.year, m.media_type, m.confidence, \
         COALESCE(m.attempts, 0), m.last_error, m.next_retry_at, f.inserted_at, f.inserted_at, \
         f.inserted_at \
         FROM media_files AS f \
         LEFT JOIN media_file_match_candidates AS m ON m.media_file_id = f.id AND m.rank = 0 \
         WHERE f.id = {}",
        ctx.id_parameter("$1"),
        ctx.id_parameter("$2"),
    );
    let id = Uuid::new_v4().to_string();
    let anchor = anchor_key(&file.relative_path);
    let values = [
        id.into(),
        file.id.as_str().into(),
        file.relative_path.as_str().into(),
        anchor.into(),
    ];
    ctx.execute(&sql, values).await?;
    for other in files {
        tracing::warn!(
            table = "media_files",
            id = other.id,
            kept = file.id,
            library = other.root,
            path = other.relative_path,
            "Removed the second of two entries for a file that has no movie or episode"
        );
    }
    Ok(())
}

#[expect(
    clippy::expect_used,
    reason = "constant patterns, which the tests compile"
)]
fn pattern(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

static SEASON: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?i:Season[\s._-]?0?[0-9]{1,2}|S0?[0-9]{1,2}|Specials?)$"));
static DISC: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?i:(disc|disk|cd|dvd|part)[\s._-]?[0-9]+|bdmv|video_ts)$"));
static QUALITY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        "^(?i:2160p|1080p|720p|576p|480p|4k|uhd|bluray|blu-ray|bdrip|brrip|web-?dl|webrip|hdtv|\
         dvdrip|remux|proper|repack)$",
    )
});
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| pattern(r"\[[^\]]*\]"));
static YEAR: LazyLock<Regex> = LazyLock::new(|| pattern(r"\((?:18|19|20)[0-9]{2}\)"));
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| pattern(r"[^\p{L}\p{N}]+"));

/// A folder's name without its year, tags and punctuation.
fn normalize(name: &str) -> String {
    let name = BRACKETS.replace_all(name, " ");
    let name = YEAR.replace_all(&name, " ").to_lowercase();
    SEPARATORS.replace_all(&name, " ").trim().to_owned()
}

/// Folders that never name a movie or show.
const GENERIC: [&str; 14] = [
    "media",
    "tv",
    "shows",
    "series",
    "television",
    "video",
    "videos",
    "library",
    "content",
    "data",
    "home",
    "usr",
    "mnt",
    "movies",
];

/// Elixir's `PathAnchor.anchor_for/2`: the innermost folder that names
/// something, rather than a season, a disc, a quality or its parent again.
fn anchor_key(relative_path: &str) -> String {
    let mut folders: Vec<&str> = Vec::new();
    for folder in relative_path
        .rsplit_once('/')
        .unwrap_or_default()
        .0
        .split('/')
    {
        match folder {
            "" | "." => {}
            ".." => {
                folders.pop();
            }
            folder => folders.push(folder),
        }
    }
    while let Some((folder, above)) = folders.split_last() {
        let describes = [&SEASON, &DISC, &QUALITY]
            .iter()
            .any(|pattern| pattern.is_match(folder));
        if !describes {
            let is_name = !GENERIC.contains(&folder.to_lowercase().as_str())
                && folder.chars().count() >= 2
                && !folder.starts_with('.');
            if !is_name {
                folders.pop();
                continue;
            }
            let parent = above.last().map(|parent| normalize(parent));
            let repeats = parent
                .is_some_and(|parent| !parent.is_empty() && normalize(folder).starts_with(&parent));
            if !repeats {
                return normalize(folder);
            }
        }
        // The library itself is no name.
        if above.is_empty() {
            return normalize(folder);
        }
        folders.pop();
    }
    ROOT.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_anchored_to_the_folder_that_names_it() {
        for (path, key) in [
            ("Tin Heron (1999)/Season 02/a.mkv", "tin heron"),
            ("Tin Heron/a.mkv", "tin heron"),
            (
                "Tin.Heron [tag-603]/season_3/1080p/Disc 2/a.mkv",
                "tin heron",
            ),
            (
                "Tin Heron/Tin.Heron.S01.1080p.BluRay/S01/a.mkv",
                "tin heron",
            ),
            ("Shorebirds/Tin Heron/Specials/a.mkv", "tin heron"),
            ("Tin Heron/.hidden/a.mkv", "tin heron"),
            ("Tin Heron/x/a.mkv", "tin heron"),
            ("Tin Heron/VIDEO_TS/a.vob", "tin heron"),
            ("Season 01/a.mkv", "season 01"),
            ("1080p/Season 01/a.mkv", "1080p"),
            ("Tin Heron/../Pewter/./a.mkv", "pewter"),
            ("Été Übung/a.mkv", "été übung"),
            ("[2019]/a.mkv", ""),
            ("a.mkv", ROOT),
            ("/a.mkv", ROOT),
            ("Movies/a.mkv", ROOT),
            ("tv/x/a.mkv", ROOT),
            ("", ROOT),
        ] {
            assert_eq!(anchor_key(path), key, "{path}");
        }
    }

    #[test]
    fn a_group_is_named_after_the_first_folder() {
        for (path, key) in [
            ("Tin Heron (1999)/Season 02/a.mkv", "tin heron"),
            ("Shorebirds/Tin Heron/a.mkv", "shorebirds"),
            ("[Tide]/a.mkv", ROOT),
            ("a.mkv", ROOT),
            ("/Tin Heron/a.mkv", ROOT),
            ("", ROOT),
        ] {
            assert_eq!(folder_key(path), key, "{path}");
        }
    }
}
