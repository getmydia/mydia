//! Sidecar subtitle reconciliation (`Mydia.Subtitles.Sidecars.reconcile_all/1`)
//! and the sidecar hooks `repoint_paths` / `tracked_paths` over the real
//! service, on both backends.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::Env;
use mydia_db::harness::backends;
use mydia_library::Library;
use mydia_library::hooks::SubtitleTracks as _;
use mydia_library::maintenance::sidecars;
use mydia_subtitles::Subtitles;
use mydia_subtitles::entities::subtitles;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\nHello.\n";

async fn subtitle_rows(env: &Env, file: Uuid) -> Vec<subtitles::Model> {
    subtitles::Entity::find()
        .filter(subtitles::Column::MediaFileId.eq(mydia_db::types::DbUuid(file)))
        .all(env.db.db().conn())
        .await
        .unwrap()
}

async fn insert_file(env: &Env, movie: Uuid, relative: &str, resolution: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    let res = resolution.map_or_else(|| "NULL".to_owned(), |r| format!("'{r}'"));
    let sql = format!(
        "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, resolution, \
         inserted_at, updated_at) VALUES ('{id}', '{movie}', '{}', '{relative}', {res}, \
         '{}', '{}')",
        env.library,
        common::TS,
        common::TS
    );
    env.sql(&[sql]).await;
    let path = env.dir.path().join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"video").unwrap();
    id
}

async fn insert_sidecar_row(
    env: &Env,
    file: Uuid,
    path: &str,
    hash: &str,
    provider: &str,
    origin: &str,
) -> Uuid {
    let id = Uuid::new_v4();
    env.sql(&[format!(
        "INSERT INTO subtitles (id, media_file_id, language, provider, subtitle_hash, file_path, \
         format, hearing_impaired, forced, origin, inserted_at, updated_at) VALUES ('{id}', \
         '{file}', 'en', '{provider}', '{hash}', '{path}', 'srt', FALSE, FALSE, '{origin}', \
         '{}', '{}')",
        common::TS,
        common::TS
    )])
    .await;
    id
}

#[tokio::test]
async fn reconcile_adopts_owned_sidecars_and_reaps_vanished_rows() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let dir = env.dir.path().join(file.to_string());
        let sidecar = dir.join("film.en.srt");
        std::fs::write(&sidecar, SRT).unwrap();
        let sidecar_path = mydia_core::paths::to_stored(&sidecar);

        let vanished = dir.join("film.es.srt");
        let vanished_path = mydia_core::paths::to_stored(&vanished);
        let orphan =
            insert_sidecar_row(&env, file, &vanished_path, "old-hash", "relay", "provider").await;
        env.offset(file, &orphan.to_string(), 500).await;

        let lib = Library::from_state(&env.state);
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!(
            (tally.adopted, tally.reaped, tally.skipped),
            (1, 1, 0),
            "{backend:?}: {tally:?}"
        );
        let rows = subtitle_rows(&env, file).await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.language, "en");
        assert_eq!(row.format, "srt");
        assert_eq!(row.provider, "sidecar");
        assert_eq!(row.origin, "sidecar");
        assert_eq!(row.file_path, sidecar_path);
        assert!(!row.forced && !row.hearing_impaired);
        assert!(env.offsets_of(file).await.is_empty());
    }
}

#[tokio::test]
async fn reconcile_keeps_provider_rows_skips_bad_and_duplicate_sidecars() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;

        // An existing provider row at the sidecar path is left alone.
        let file = env.file(movie, Some(b"video"), "{}").await;
        let dir = env.dir.path().join(file.to_string());
        let path = dir.join("film.en.srt");
        std::fs::write(&path, SRT).unwrap();
        let existing = insert_sidecar_row(
            &env,
            file,
            &mydia_core::paths::to_stored(&path),
            "provider-hash",
            "opensubtitles",
            "provider",
        )
        .await;
        let lib = Library::from_state(&env.state);
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!(tally.adopted, 0, "{backend:?}");
        let rows = subtitle_rows(&env, file).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.0, existing);
        assert_eq!(rows[0].origin, "provider");

        // Unrecognizable content is skipped.
        let bad = env.file(movie, Some(b"video"), "{}").await;
        let bad_dir = env.dir.path().join(bad.to_string());
        std::fs::write(bad_dir.join("film.en.srt"), [0, 1, 2, 3]).unwrap();
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!((tally.adopted, tally.skipped), (0, 1));
        assert!(subtitle_rows(&env, bad).await.is_empty());

        // Byte-identical sidecars for one file: one row, the second skipped.
        let dup = env.file(movie, Some(b"video"), "{}").await;
        let dup_dir = env.dir.path().join(dup.to_string());
        std::fs::write(dup_dir.join("film.en.srt"), SRT).unwrap();
        std::fs::write(dup_dir.join("film.eng.srt"), SRT).unwrap();
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!(
            (tally.adopted, tally.skipped),
            (1, 2),
            "{backend:?}: {tally:?}"
        );
        assert_eq!(subtitle_rows(&env, dup).await.len(), 1);
    }
}

#[tokio::test]
async fn reconcile_uses_longest_prefix_ownership_and_file_ranking() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let movie_file = insert_file(&env, movie, "Movie/Movie.mkv", Some("720p")).await;
        let extended_file =
            insert_file(&env, movie, "Movie/Movie.Extended.mkv", Some("1080p")).await;
        let dir = env.dir.path().join("Movie");
        std::fs::write(dir.join("Movie.Extended.en.srt"), SRT).unwrap();
        let sidecar = dir.join("Movie.Extended.en.srt");

        let lib = Library::from_state(&env.state);
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!(tally.adopted, 1, "{backend:?}");
        assert!(subtitle_rows(&env, movie_file).await.is_empty());
        let rows = subtitle_rows(&env, extended_file).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].file_path, mydia_core::paths::to_stored(&sidecar));

        // Identical basenames (Movie.mkv beside Movie.mp4): FileRanking.best
        // wins the shared sidecar, the other adopts nothing.
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let low = insert_file(&env, movie, "Tie/Movie.mp4", Some("480p")).await;
        let high = insert_file(&env, movie, "Tie/Movie.mkv", Some("1080p")).await;
        let dir = env.dir.path().join("Tie");
        std::fs::write(dir.join("Movie.en.srt"), SRT).unwrap();
        let lib = Library::from_state(&env.state);
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!(tally.adopted, 1);
        assert!(subtitle_rows(&env, low).await.is_empty());
        assert_eq!(subtitle_rows(&env, high).await.len(), 1);
    }
}

// The sidecar ownership guard looks siblings up by their stored directory.
#[tokio::test]
async fn files_in_dir_finds_a_file_by_its_stored_directory() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = insert_file(&env, movie, "Movie/Movie.mkv", Some("720p")).await;
        let dir = mydia_core::paths::to_stored(&env.dir.path().join("Movie"));
        let lib = Library::from_state(&env.state);
        let found = lib.files_in_dir(env.library, &dir).await.unwrap();
        assert_eq!(
            found.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![file],
            "{backend:?}"
        );
        assert_eq!(found[0].path, format!("{dir}/Movie.mkv"));
    }
}

#[tokio::test]
async fn a_trashed_sibling_still_claims_its_sidecar() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let active = insert_file(&env, movie, "Movie/Movie.mkv", Some("720p")).await;
        let trashed = insert_file(&env, movie, "Movie/Movie.Extended.mkv", Some("1080p")).await;
        env.sql(&[format!(
            "UPDATE media_files SET trashed_at = '{}', trashed_reason = 'missing' WHERE id = '{trashed}'",
            common::TS
        )])
        .await;
        let dir = env.dir.path().join("Movie");
        std::fs::write(dir.join("Movie.Extended.en.srt"), SRT).unwrap();
        let lib = Library::from_state(&env.state);
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!(tally.adopted, 0, "{backend:?}");
        assert!(subtitle_rows(&env, active).await.is_empty());
        assert!(subtitle_rows(&env, trashed).await.is_empty());
    }
}

#[tokio::test]
async fn an_unreadable_directory_errors_and_reaps_nothing() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let dir = env.dir.path().join(file.to_string());
        let path = dir.join("film.en.srt");
        let row = insert_sidecar_row(
            &env,
            file,
            &mydia_core::paths::to_stored(&path),
            "survivor-hash",
            "opensubtitles",
            "provider",
        )
        .await;
        std::fs::remove_dir_all(&dir).unwrap();
        let lib = Library::from_state(&env.state);
        let tally = lib.reconcile_library_sidecars(env.library).await;
        assert_eq!(tally.reaped, 0, "{backend:?}");
        assert_eq!(tally.errors.len(), 1);
        let rows = subtitle_rows(&env, file).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.0, row);
    }
}

#[tokio::test]
async fn hooks_track_and_repoint_rows_and_sidecar_moves_repoint_them() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, Some(b"video"), "{}").await;
        let other = env.file(movie, Some(b"video"), "{}").await;
        let dir = env.dir.path().join(file.to_string());
        let old_path = dir.join("film.en.srt");
        std::fs::write(&old_path, SRT).unwrap();
        let row = insert_sidecar_row(
            &env,
            file,
            &mydia_core::paths::to_stored(&old_path),
            "hash",
            "sidecar",
            "sidecar",
        )
        .await;
        let hook = Subtitles::from_state(&env.state);

        let tracked = hook
            .tracked_paths(&[
                mydia_core::paths::to_stored(&old_path),
                "/untracked.srt".into(),
            ])
            .await
            .unwrap();
        assert_eq!(
            tracked,
            std::collections::HashSet::from([mydia_core::paths::to_stored(&old_path)]),
            "{backend:?}"
        );

        // Scoped to another file: no change.
        hook.repoint_paths(
            Some(other),
            &mydia_core::paths::to_stored(&old_path),
            "/other.srt",
        )
        .await
        .unwrap();
        assert_eq!(
            subtitle_rows(&env, file).await[0].file_path,
            mydia_core::paths::to_stored(&old_path)
        );
        // Scoped to this file: the row follows the file.
        let new_path = dir.join("film.en.new.srt");
        hook.repoint_paths(
            Some(file),
            &mydia_core::paths::to_stored(&old_path),
            &mydia_core::paths::to_stored(&new_path),
        )
        .await
        .unwrap();
        assert_eq!(
            subtitle_rows(&env, file).await[0].file_path,
            mydia_core::paths::to_stored(&new_path)
        );
        // Unscoped repoints every row at the path.
        let final_path = dir.join("film.en.final.srt");
        hook.repoint_paths(
            None,
            &mydia_core::paths::to_stored(&new_path),
            &mydia_core::paths::to_stored(&final_path),
        )
        .await
        .unwrap();
        let rows = subtitle_rows(&env, file).await;
        assert_eq!(rows[0].id.0, row);
        assert_eq!(rows[0].file_path, mydia_core::paths::to_stored(&final_path));

        // `LibraryMove.Sidecars.move_all` repoints through the real hook when
        // a sidecar follows its video.
        let source_video = mydia_core::paths::to_stored(&dir.join("film.mkv"));
        let dest_dir = env.dir.path().join("Moved");
        let dest_video = mydia_core::paths::to_stored(&dest_dir.join("Film (2020).mkv"));
        let final_path_str = mydia_core::paths::to_stored(&final_path);
        let moved_sidecar = sidecars::dest_for(&final_path_str, &source_video, &dest_video);
        std::fs::write(&source_video, b"video").unwrap();
        std::fs::write(&final_path, SRT).unwrap();
        let lib = Library::from_state(&env.state);
        let left = sidecars::move_all(
            &lib,
            &[final_path_str],
            &source_video,
            &dest_video,
            file,
            env.dir.path().to_str().unwrap(),
        )
        .await;
        assert!(left.is_empty(), "{backend:?}");
        assert!(std::path::Path::new(&moved_sidecar).exists());
        let rows = subtitle_rows(&env, file).await;
        assert_eq!(rows[0].file_path, moved_sidecar);
    }
}

#[tokio::test]
async fn sidecar_cleanup_excludes_tracked_subtitles() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = insert_file(&env, movie, "Dune/Dune.mkv", None).await;
        let dir = env.dir.path().join("Dune");
        let tracked = dir.join("OldRelease.en.srt");
        std::fs::write(&tracked, SRT).unwrap();
        insert_sidecar_row(
            &env,
            file,
            &mydia_core::paths::to_stored(&tracked),
            "tracked-hash",
            "sidecar",
            "sidecar",
        )
        .await;
        let lp = mydia_library::hooks::LibraryPathData {
            id: env.library.to_string(),
            path: mydia_core::paths::to_stored(env.dir.path()),
            r#type: "mixed".into(),
            monitored: true,
            scan_interval: None,
            last_scan_at: None,
            auto_organize: false,
            auto_import: false,
            write_nfo: false,
            auto_rename: false,
            tv_metadata_source: None,
        };
        let lib = Library::from_state(&env.state);
        let preview = sidecars::preview_orphans(&lib, &lp).await.unwrap();
        assert_eq!(preview.count, 0, "{backend:?}: {preview:?}");
    }
}
