//! One row per file, and the episodes each file holds.

use std::collections::BTreeMap;

use mydia_core::paths::expand;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::OnConflict;
use uuid::Uuid;

use super::{StepCtx, get, insert, text};
use crate::StepError;

/// The tables with rows of a file, and what a row of each is unique by for one
/// file.
pub(super) const DEPENDENTS: [(&str, &[&str]); 5] = [
    ("subtitles", &["subtitle_hash"]),
    ("media_hashes", &[]),
    ("subtitle_track_settings", &["track_ref"]),
    ("transcode_jobs", &["resolution", "type"]),
    ("media_segments", &["type"]),
];

/// Of several rows for one file, how much there is attached to each, its time
/// and its id: the least of these wins. Most attached, then oldest.
pub(super) type Rank = (i64, String, String);

pub(super) async fn rank(
    ctx: &StepCtx<'_>,
    id: &str,
    inserted_at: &str,
) -> Result<Rank, StepError> {
    let file = ctx.id_parameter("$1");
    let counts = DEPENDENTS
        .map(|(table, _)| format!("(SELECT count(*) FROM {table} WHERE media_file_id = {file})"));
    let sql = format!("SELECT {}", counts.join(" + "));
    let row = ctx.txn.query_one_raw(ctx.statement(&sql, [id.into()]));
    let attached: i64 = match row.await? {
        Some(row) => get(&row, 0)?,
        None => 0,
    };
    Ok((-attached, inserted_at.to_owned(), id.to_owned()))
}

struct File {
    id: String,
    inserted_at: String,
    /// The movie and the episode it is of.
    parent: (Option<String>, Option<String>),
    path: String,
}

/// What two rows for the same file have in common.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Absolute(String),
    /// In a library whose own path is relative, and so depends on where Elixir
    /// was started: only the same text is surely the same file.
    InLibrary(String, String),
}

/// Leaves one row of those for the same file, with everything attached to the
/// others that it lacks, and makes the database refuse a second one. The
/// others are deleted and not trashed: the file must stay.
pub(super) async fn fold_duplicate_media_files(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let sql = format!(
        "SELECT CAST(f.id AS TEXT), CAST(f.library_path_id AS TEXT), {}, {}, \
         CAST(f.inserted_at AS TEXT), CAST(f.media_item_id AS TEXT), CAST(f.episode_id AS TEXT) \
         FROM media_files AS f JOIN library_paths AS l ON l.id = f.library_path_id \
         WHERE f.trashed_at IS NULL AND f.relative_path IS NOT NULL",
        ctx.bytes("l.path"),
        ctx.bytes("f.relative_path"),
    );
    let mut places: BTreeMap<Place, Vec<File>> = BTreeMap::new();
    for row in ctx.txn.query_all_raw(ctx.statement(&sql, [])).await? {
        let library: String = get(&row, 1)?;
        let root = text(&row, 2)?.unwrap_or_default();
        let relative = text(&row, 3)?.unwrap_or_default();
        let path = format!("{root}/{relative}");
        let place = match expand(&path) {
            Some(absolute) => Place::Absolute(absolute),
            None => Place::InLibrary(library, relative),
        };
        places.entry(place).or_default().push(File {
            id: get(&row, 0)?,
            inserted_at: get(&row, 4)?,
            parent: (get(&row, 5)?, get(&row, 6)?),
            path,
        });
    }
    let relative = places
        .keys()
        .filter(|place| matches!(place, Place::InLibrary(..)));
    let relative = relative.count();
    if relative > 0 {
        tracing::warn!(
            files = relative,
            "Libraries with a relative path hold these files. Duplicates of them in other \
             libraries were not looked for"
        );
    }
    for files in places.into_values().filter(|files| files.len() > 1) {
        let mut ranked = Vec::with_capacity(files.len());
        for file in files {
            ranked.push((rank(ctx, &file.id, &file.inserted_at).await?, file));
        }
        ranked.sort_by(|(a, _), (b, _)| a.cmp(b));
        let mut files = ranked.into_iter().map(|(_, file)| file);
        if let Some(winner) = files.next() {
            for loser in files {
                fold(ctx, &loser, &winner).await?;
            }
        }
    }
    ctx.txn
        .execute_unprepared(
            r#"CREATE UNIQUE INDEX "media_files_active_library_path_relative_path_index" ON "media_files" ("library_path_id", "relative_path") WHERE trashed_at IS NULL"#,
        )
        .await?;
    Ok(())
}

/// A subtitle's timing correction is saved under its id. Moves those of the
/// loser's subtitles that the winner has too to the winner's ids, before the
/// subtitles are deleted. A `track_ref` that is no such id, as an embedded
/// track's number, stays, and so does one whose new name is taken.
async fn repoint_corrections(
    ctx: &StepCtx<'_>,
    loser: &File,
    winner: &File,
) -> Result<(), StepError> {
    let (from, to) = (ctx.id_parameter("$1"), ctx.id_parameter("$2"));
    // One at most: a file has each hash once.
    let same = format!(
        "SELECT CAST(kept.id AS TEXT) FROM subtitles AS gone \
         JOIN subtitles AS kept ON kept.subtitle_hash = gone.subtitle_hash \
         WHERE gone.media_file_id = {from} AND kept.media_file_id = {to} \
         AND CAST(gone.id AS TEXT) = subtitle_track_settings.track_ref"
    );
    let sql = format!(
        "UPDATE subtitle_track_settings SET track_ref = ({same}) \
         WHERE media_file_id = {from} AND EXISTS ({same}) AND NOT EXISTS (\
         SELECT 1 FROM subtitle_track_settings AS taken \
         WHERE taken.media_file_id = {from} AND taken.track_ref = ({same}))"
    );
    let both = [loser.id.as_str().into(), winner.id.as_str().into()];
    ctx.execute(&sql, both).await
}

async fn fold(ctx: &StepCtx<'_>, loser: &File, winner: &File) -> Result<(), StepError> {
    repoint_corrections(ctx, loser, winner).await?;
    let (from, to) = (ctx.id_parameter("$1"), ctx.id_parameter("$2"));
    let both = || [loser.id.as_str().into(), winner.id.as_str().into()];
    for (table, keys) in DEPENDENTS {
        let mut same = vec![format!("w.media_file_id = {to}")];
        same.extend(keys.iter().map(|key| {
            let (kept, moved) = (format!("w.{key}"), format!("{table}.{key}"));
            format!("({kept} = {moved} OR ({kept} IS NULL AND {moved} IS NULL))")
        }));
        let same = same.join(" AND ");
        let sql = format!(
            "UPDATE {table} SET media_file_id = {to} WHERE media_file_id = {from} \
             AND NOT EXISTS (SELECT 1 FROM {table} AS w WHERE {same})"
        );
        ctx.execute(&sql, both()).await?;
        // What the winner has already.
        let sql = format!("DELETE FROM {table} WHERE media_file_id = {from}");
        let delete = ctx.statement(&sql, [loser.id.as_str().into()]);
        let rows = ctx.txn.execute_raw(delete).await?.rows_affected();
        if rows > 0 {
            let (media_file, kept) = (&loser.id, &winner.id);
            let message = "Deleted rows attached to a duplicate, like ones the kept entry has";
            tracing::info!(table, media_file, kept, rows, "{message}");
        }
    }
    // The winner must not end up superseding itself: that would trash it.
    let sql = format!(
        "UPDATE media_files SET supersedes_media_file_id = CASE WHEN id = {to} THEN NULL \
         ELSE {to} END WHERE supersedes_media_file_id = {from}"
    );
    ctx.execute(&sql, both()).await?;
    let sql = format!("DELETE FROM media_files WHERE id = {from}");
    ctx.execute(&sql, [loser.id.as_str().into()]).await?;

    let (id, kept, path) = (&loser.id, &winner.id, &loser.path);
    if loser.parent == winner.parent {
        tracing::info!(id, kept, path, "Folded two entries for the same file");
    } else {
        let (movie, episode) = &loser.parent;
        let message = "Folded two entries for the same file that were of different movies or \
                       episodes: this one no longer has it";
        tracing::warn!(
            table = "media_files",
            id,
            kept,
            path,
            movie,
            episode,
            "{message}"
        );
    }
    Ok(())
}

const PAGE: usize = 500;

/// Links each file to every episode its name holds. Until now one had a link
/// to the first of them only.
pub(super) async fn relink_existing_multi_episode_files(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let page = |after: &str| {
        format!(
            "SELECT CAST(f.id AS TEXT), {}, CAST(e.media_item_id AS TEXT), e.season_number \
             FROM media_files AS f JOIN episodes AS e ON e.id = f.episode_id \
             WHERE f.trashed_at IS NULL AND f.relative_path IS NOT NULL {after} \
             ORDER BY f.id LIMIT {PAGE}",
            ctx.bytes("f.relative_path"),
        )
    };
    let next = page(&format!("AND f.id > {}", ctx.id_parameter("$1")));
    let mut query = ctx.statement(&page(""), []);
    let mut relinked = 0;
    loop {
        let rows = ctx.txn.query_all_raw(query).await?;
        let Some(last) = rows.last() else {
            break;
        };
        let last: String = get(last, 0)?;
        for row in rows {
            let path = text(&row, 1)?.unwrap_or_default();
            let name = path.rsplit('/').find(|name| !name.is_empty());
            let parsed = mydia_release_parser::parse(name.unwrap_or_default());
            let numbers = parsed.episodes.unwrap_or_default();
            if numbers.len() < 2 {
                continue;
            }
            let (file, show): (String, String) = (get(&row, 0)?, get(&row, 2)?);
            // The season in the name may be misread; the episode's is known.
            let season: i32 = get(&row, 3)?;
            relinked += usize::from(link(ctx, &file, &show, season, &numbers).await?);
        }
        query = ctx.statement(&next, [last.into()]);
    }
    if relinked > 0 {
        tracing::info!(files = relinked, "Linked files to every episode they hold");
    }
    Ok(())
}

/// Adds the links to the episodes that exist, if those are several. Whether it
/// did.
async fn link(
    ctx: &StepCtx<'_>,
    file: &str,
    show: &str,
    season: i32,
    numbers: &[i32],
) -> Result<bool, StepError> {
    let find = format!(
        "SELECT CAST(id AS TEXT) FROM episodes WHERE media_item_id = {} AND season_number = $2 \
         AND episode_number = $3",
        ctx.id_parameter("$1")
    );
    let mut episodes: Vec<String> = Vec::new();
    for number in numbers {
        let query = ctx.statement(&find, [show.into(), season.into(), (*number).into()]);
        if let Some(episode) = ctx.txn.query_one_raw(query).await? {
            episodes.push(get(&episode, 0)?);
        }
    }
    if episodes.len() < 2 {
        return Ok(false);
    }
    let now = UtcSeconds::new(ctx.now);
    let columns = [
        "id",
        "media_file_id",
        "episode_id",
        "inserted_at",
        "updated_at",
    ];
    let rows = episodes.iter().map(|episode| {
        [
            DbUuid(Uuid::new_v4()).into(),
            ctx.id(file),
            ctx.id(episode),
            now.into(),
            now.into(),
        ]
    });
    let mut links = insert("media_file_episodes", columns, rows)?;
    links.on_conflict(OnConflict::new().do_nothing().to_owned());
    ctx.txn.execute(&links).await?;
    Ok(true)
}
