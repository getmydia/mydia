//! The removal of music, books and adult videos.

use std::io;
use std::path::{Path, PathBuf};

use mydia_db::Backend;
use mydia_db::table_archive::{TableArchiveError, archive_tables, sync_dir};
use sea_orm::ConnectionTrait as _;

use super::{StepCtx, get};
use crate::{Dirs, StepError};

/// Children before parents: SQLite fires the foreign key actions of the tables
/// that reference a dropped one.
const TABLES: [&str; 12] = [
    "playlist_tracks",
    "music_files",
    "playlists",
    "tracks",
    "albums",
    "artists",
    "book_files",
    "books",
    "authors",
    "adult_files",
    "scenes",
    "studios",
];

/// Writes the tables of music, books and adult videos to files, then drops
/// them. Their libraries stay, with the files other tables hold for them, as
/// unmonitored `mixed` ones. A scan of such a library finds the videos in it
/// and leaves every other file alone.
pub(super) async fn archive_and_drop_mba_tables(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let mut tables = Vec::new();
    for table in TABLES {
        if exists(ctx, table).await? && has_rows(ctx, table).await? {
            tables.push(table);
        }
    }
    // Without rows it needs no folder it can write to.
    if !tables.is_empty() {
        archive(ctx, &tables).await?;
    }
    convert_libraries(ctx).await?;
    for table in TABLES {
        let drop = format!("DROP TABLE IF EXISTS {table}");
        ctx.txn.execute_unprepared(&drop).await?;
    }
    Ok(())
}

async fn exists(ctx: &StepCtx<'_>, table: &str) -> Result<bool, StepError> {
    let sql = match ctx.backend {
        Backend::Sqlite => "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = $1",
        Backend::Postgres => {
            "SELECT 1 FROM pg_tables WHERE schemaname = current_schema() AND tablename = $1"
        }
    };
    let found = ctx.txn.query_one_raw(ctx.statement(sql, [table.into()]));
    Ok(found.await?.is_some())
}

async fn has_rows(ctx: &StepCtx<'_>, table: &str) -> Result<bool, StepError> {
    let sql = format!("SELECT 1 FROM {table} LIMIT 1");
    let row = ctx.txn.query_one_raw(ctx.statement(&sql, [])).await?;
    Ok(row.is_some())
}

/// Returns once the files are complete on disk.
async fn archive(ctx: &StepCtx<'_>, tables: &[&str]) -> Result<(), StepError> {
    let database = database_dir(ctx).await?;
    let roots = candidates(ctx.dirs, database);
    let name = format!("mba-{}", ctx.now.format("%Y%m%dT%H%M%S%6fZ"));
    let dir = create_folder(&roots, &name).map_err(|error| StepError::Archive {
        tried: roots,
        source: TableArchiveError::Directory(error.to_string()),
    })?;
    // Before anything is in it: whatever fails from here on, it goes again.
    let _ = ctx.written.set(dir.clone());
    let counts = archive_tables(ctx.txn, tables, &dir)
        .await
        .map_err(|source| StepError::Archive {
            tried: vec![dir.clone()],
            source,
        })?;
    tracing::warn!(
        rows = counts.values().sum::<u64>(),
        "Archived the music, book and adult tables to {}. They are dropped now: keep that \
         folder if you want the data.",
        dir.display()
    );
    Ok(())
}

/// Where an archive may go, best first: where the operator said, beside the
/// SQLite file, on the volume, in the data root.
fn candidates(dirs: &Dirs, database: Option<PathBuf>) -> Vec<PathBuf> {
    let roots = [dirs.configured.clone(), database, dirs.volume.clone()];
    let mut roots: Vec<_> = roots.into_iter().flatten().collect();
    roots.push(dirs.fallback.clone());
    roots
}

/// Creates `archives/<name>` in the first of `roots` that takes it, which must
/// not be there yet: an earlier attempt may have archived more.
fn create_folder(roots: &[PathBuf], name: &str) -> io::Result<PathBuf> {
    let mut failure = io::Error::from(io::ErrorKind::NotFound);
    for root in roots {
        match create_archive_folder(root, name) {
            Ok(dir) => return Ok(dir),
            Err(error) => {
                tracing::warn!(root = %root.display(), %error, "Cannot archive to this folder");
                failure = error;
            }
        }
    }
    Err(failure)
}

fn create_archive_folder(root: &Path, name: &str) -> io::Result<PathBuf> {
    let archives = root.join("archives");
    std::fs::create_dir_all(&archives)?;
    let dir = archives.join(name);
    std::fs::create_dir(&dir)?;
    // The files are flushed when written, but the way to them is not.
    if let Err(error) = sync_dir(&archives).and_then(|()| sync_dir(root)) {
        // Another folder is tried, so nothing will be written to this one.
        let _ = std::fs::remove_dir(&dir);
        return Err(error);
    }
    sync_ancestors(root);
    Ok(dir)
}

/// Flushes the folders above `root`: it, and some of them, may be new. As far as
/// they can be, because this server may not be allowed to read one of them.
fn sync_ancestors(root: &Path) {
    let Ok(root) = std::path::absolute(root) else {
        return;
    };
    for folder in root.ancestors().skip(1) {
        if let Err(error) = sync_dir(folder) {
            tracing::debug!(folder = %folder.display(), %error, "Cannot flush this folder");
        }
    }
}

/// The folder of the SQLite file, if there is one.
async fn database_dir(ctx: &StepCtx<'_>) -> Result<Option<PathBuf>, StepError> {
    if ctx.backend != Backend::Sqlite {
        return Ok(None);
    }
    let sql = "SELECT file FROM pragma_database_list WHERE name = 'main'";
    let Some(row) = ctx.txn.query_one_raw(ctx.statement(sql, [])).await? else {
        return Ok(None);
    };
    let file: Option<String> = get(&row, 0)?;
    let file = file.filter(|file| !file.is_empty());
    Ok(file.and_then(|file| Path::new(&file).parent().map(Path::to_owned)))
}

async fn convert_libraries(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let sql = format!(
        "SELECT CAST(id AS TEXT), type, {} FROM library_paths \
         WHERE type IN ('music', 'books', 'adult')",
        ctx.bytes("path")
    );
    for row in ctx.txn.query_all_raw(ctx.statement(&sql, [])).await? {
        let (id, kind): (String, String) = (get(&row, 0)?, get(&row, 1)?);
        let path = super::text(&row, 2)?;
        tracing::warn!(
            table = "library_paths",
            id,
            kind,
            path,
            "Stopped monitoring a library of a kind that is no longer supported. It is a mixed one \
             now and its files are untouched. Remove it, or point it at videos: a scan finds \
             nothing else"
        );
    }
    ctx.txn
        .execute_unprepared(
            "UPDATE library_paths SET type = 'mixed', monitored = false \
             WHERE type IN ('music', 'books', 'adult')",
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_tried_in_order() {
        let path = |name: &str| Some(PathBuf::from(name));
        let dirs = |configured, volume| Dirs {
            configured,
            volume,
            fallback: PathBuf::from("root"),
        };
        let all = candidates(&dirs(path("configured"), path("volume")), path("database"));
        assert_eq!(
            all,
            ["configured", "database", "volume", "root"].map(PathBuf::from)
        );
        assert_eq!(candidates(&dirs(None, None), None), [PathBuf::from("root")]);
    }

    #[test]
    fn a_folder_that_exists_is_not_used_again() {
        let folder = tempfile::tempdir().unwrap();
        let (one, two) = (folder.path().join("one"), folder.path().join("two"));
        let roots = [one.clone(), two.clone()];
        let first = create_folder(&roots, "mba-1").unwrap();
        assert_eq!(first, one.join("archives/mba-1"));
        let second = create_folder(&roots, "mba-1").unwrap();
        assert_eq!(second, two.join("archives/mba-1"));
        assert!(create_folder(&roots, "mba-1").is_err());
    }

    /// One that can be entered but not read cannot be flushed.
    #[cfg(unix)]
    #[test]
    fn a_folder_below_one_that_cannot_be_flushed_is_used() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let parent = folder.path().join("parent");
        let root = parent.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let mode = |mode| std::fs::set_permissions(&parent, PermissionsExt::from_mode(mode));
        mode(0o300).unwrap();
        let used = create_archive_folder(&root, "mba-1");
        mode(0o700).unwrap();
        assert!(used.unwrap().is_dir());
    }

    /// One that can be written to but not read cannot be flushed.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_flushed_is_removed() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let archives = folder.path().join("archives");
        std::fs::create_dir(&archives).unwrap();
        let mode = |mode| std::fs::set_permissions(&archives, PermissionsExt::from_mode(mode));
        mode(0o300).unwrap();
        if std::fs::read_dir(&archives).is_ok() {
            return; // root reads everything
        }
        assert!(create_archive_folder(folder.path(), "mba-1").is_err());
        mode(0o700).unwrap();
        assert_eq!(std::fs::read_dir(&archives).unwrap().count(), 0);
    }
}
