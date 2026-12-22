//! Restoring a file Smart Space trashed keeps its episode (`Rules.keep/2`)
//! through the library's `EpisodeKeeps` hook, from a scan and from the trash
//! page.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use common::{Env, movie, show};
use mydia_collections::smart_space::SmartSpace;
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_library::Library;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::scan::Scanner;
use uuid::Uuid;

const TS: &str = "2026-11-01T12:00:00Z";

#[derive(Clone)]
struct Dir(LibraryPathData);

#[async_trait]
impl LibraryPathDirectory for Dir {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![self.0.clone()])
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok((self.0.id == id).then(|| self.0.clone()))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        let id = Uuid::parse_str(&self.0.id).ok();
        Ok(ids
            .iter()
            .filter(|i| id == Some(**i))
            .map(|i| (*i, self.0.path.clone()))
            .collect())
    }
}

struct Paths {
    root: tempfile::TempDir,
    lp: LibraryPathData,
    lp_id: Uuid,
}

async fn library_path(env: &Env) -> Paths {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().display().to_string();
    let lp_id = Uuid::new_v4();
    env.sql(&[format!(
        "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
         VALUES ('{lp_id}', '{path}', 'mixed', '{TS}', '{TS}')"
    )])
    .await;
    let lp = LibraryPathData {
        id: lp_id.to_string(),
        path,
        r#type: "mixed".to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: None,
    };
    Paths { root, lp, lp_id }
}

fn put_file(root: &tempfile::TempDir, rel: &str, len: usize) {
    let path = root.path().join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![0u8; len]).unwrap();
}

async fn add_episode(env: &Env, show: Uuid, season: i32, number: i32) -> Uuid {
    let id = Uuid::new_v4();
    env.sql(&[format!(
        "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, \
         inserted_at, updated_at) \
         VALUES ('{id}', '{show}', {season}, {number}, TRUE, '{TS}', '{TS}')"
    )])
    .await;
    id
}

struct TrashedFile<'a> {
    id: Uuid,
    episode: Option<Uuid>,
    media_item: Option<Uuid>,
    rel: &'a str,
    size: usize,
    trashed_path: &'a str,
}

/// Inserts a trashed media file row whose bytes are recorded at
/// `trashed_path`.
async fn add_trashed_file(env: &Env, paths: &Paths, file: TrashedFile<'_>) {
    let episode = file
        .episode
        .map_or_else(|| "NULL".to_owned(), |e| format!("'{e}'"));
    let item = file
        .media_item
        .map_or_else(|| "NULL".to_owned(), |i| format!("'{i}'"));
    env.sql(&[format!(
        "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, relative_path, \
         size, trashed_at, trashed_reason, metadata, inserted_at, updated_at) \
         VALUES ('{}', {item}, {episode}, '{}', '{}', {}, '{TS}', 'smart_space', \
         '{{\"trashed_path\":\"{}\"}}', '{TS}', '{TS}')",
        file.id, paths.lp_id, file.rel, file.size, file.trashed_path
    )])
    .await;
}

async fn assert_episode_kept(env: &Env, show: Uuid, episode: Uuid, backend: Backend) {
    let keeps = SmartSpace::from_state(&env.state)
        .list_keeps(Some(show))
        .await
        .unwrap();
    assert_eq!(keeps.len(), 1, "{backend:?}");
    assert_eq!(keeps[0].media_item_id, show, "{backend:?}");
    assert_eq!(keeps[0].episode_id, Some(episode), "{backend:?}");
    assert_eq!(keeps[0].season_number, None, "{backend:?}");
    assert_eq!(keeps[0].created_by_id, None, "{backend:?}");
}

async fn run_scan_restore(backend: Backend) {
    let env = Env::new(backend).await;
    let paths = library_path(&env).await;

    // An episode file Smart Space cleaned up, with no `media_item_id`: the
    // show comes from the episode.
    let dark = env.item(show("Dark")).await;
    let episode = add_episode(&env, dark, 2, 1).await;
    let rel = "tv/Dark/S02E01.mkv";
    put_file(&paths.root, rel, 10);
    add_trashed_file(
        &env,
        &paths,
        TrashedFile {
            id: Uuid::new_v4(),
            episode: Some(episode),
            media_item: None,
            rel,
            size: 10,
            trashed_path: "/nonexistent/trash/S02E01.mkv",
        },
    )
    .await;

    // A movie file restored the same way gets no keep (`Rules.keep/2` on a
    // restored file only keeps an episode).
    let film = env.item(movie("Film")).await;
    let film_rel = "movies/Film.mkv";
    put_file(&paths.root, film_rel, 20);
    add_trashed_file(
        &env,
        &paths,
        TrashedFile {
            id: Uuid::new_v4(),
            episode: None,
            media_item: Some(film),
            rel: film_rel,
            size: 20,
            trashed_path: "/nonexistent/trash/Film.mkv",
        },
    )
    .await;

    let scanner = Scanner::new(
        env.state.db.clone(),
        env.state.clock.clone(),
        env.state.events.clone(),
    )
    .with_library_paths(Arc::new(Dir(paths.lp.clone())))
    .with_library(Library::from_state(&env.state));
    let summary = scanner.scan_library_path(&paths.lp).await.unwrap();
    assert_eq!(summary.restored, 2, "{backend:?}");

    assert_episode_kept(&env, dark, episode, backend).await;
    assert!(
        SmartSpace::from_state(&env.state)
            .list_keeps(Some(film))
            .await
            .unwrap()
            .is_empty(),
        "{backend:?}"
    );
}

#[tokio::test]
async fn scan_restore_keeps_a_smart_space_cleaned_episode() {
    for backend in backends() {
        run_scan_restore(backend).await;
    }
}

async fn run_trash_restore(backend: Backend) {
    let env = Env::new(backend).await;
    let paths = library_path(&env).await;
    let dark = env.item(show("Dark")).await;
    let episode = add_episode(&env, dark, 3, 2).await;
    let file = Uuid::new_v4();
    let trash = paths
        .root
        .path()
        .join(".mydia-trash")
        .join(file.to_string())
        .join("S03E02.mkv");
    std::fs::create_dir_all(trash.parent().unwrap()).unwrap();
    std::fs::write(&trash, vec![0u8; 12]).unwrap();
    let trash_path = mydia_core::paths::to_stored(&trash);
    add_trashed_file(
        &env,
        &paths,
        TrashedFile {
            id: file,
            episode: Some(episode),
            media_item: None,
            rel: "tv/Dark/S03E02.mkv",
            size: 12,
            trashed_path: &trash_path,
        },
    )
    .await;

    let library = Library::from_state(&env.state).with_library_paths(Arc::new(Dir(paths.lp)));
    library.restore_media_file(file).await.unwrap();

    assert_episode_kept(&env, dark, episode, backend).await;
}

#[tokio::test]
async fn trash_restore_keeps_a_smart_space_cleaned_episode() {
    for backend in backends() {
        run_trash_restore(backend).await;
    }
}
