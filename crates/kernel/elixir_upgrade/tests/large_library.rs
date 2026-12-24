//! A large library upgrades in a time someone waits for.
#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use mydia_db::Backend;
use mydia_db::harness::execute_all;
use mydia_elixir_upgrade::{Dirs, check};

use crate::fixtures::Fixture;
use crate::support::column;

/// 500 shows of 100 episodes with a file each. Of every hundred files one
/// holds two episodes, one is there twice and one belongs to nothing yet.
const LIBRARY: &str = "
CREATE TEMP TABLE numbers AS
  WITH RECURSIVE n(n) AS (SELECT 0 UNION ALL SELECT n + 1 FROM n WHERE n < 49999) SELECT n FROM n;
INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at)
  VALUES ('7e570000-0000-4000-8000-000000000000', '/tide', 'series', 1,
          '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z');
INSERT INTO media_items (id, type, title, inserted_at, updated_at)
  SELECT printf('7e570001-0000-4000-8000-%012d', n), 'tv_show', 'Harbor Bells ' || n,
         '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z' FROM numbers WHERE n < 500;
INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, updated_at)
  SELECT printf('7e570002-0000-4000-8000-%012d', n),
         printf('7e570001-0000-4000-8000-%012d', n / 100), 1, n % 100 + 1,
         '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z' FROM numbers;
INSERT INTO media_files (id, episode_id, library_path_id, relative_path, metadata, inserted_at, updated_at)
  SELECT printf('7e570003-0000-4000-8000-%012d', n),
         CASE WHEN n % 100 = 3 THEN NULL ELSE printf('7e570002-0000-4000-8000-%012d', n) END,
         '7e570000-0000-4000-8000-000000000000',
         printf('Harbor Bells %d (2019)/Season 01/Harbor Bells %d - S01E%02d%s - Low Tide 1080p WEB-DL x265-TIDE.mkv',
                n / 100, n / 100, n % 100 + 1 - (n % 100 = 2),
                CASE WHEN n % 100 = 1 THEN 'E03' ELSE '' END),
         '{\"container\":\"mkv\"}', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z' FROM numbers;
UPDATE media_files SET relative_path = (
    SELECT other.relative_path FROM media_files AS other
    WHERE other.id = printf('7e570003-0000-4000-8000-%012d', CAST(substr(media_files.id, 25) AS INTEGER) - 1))
  WHERE id LIKE '7e570003%02';
INSERT INTO subtitles (id, media_file_id, language, provider, subtitle_hash, file_path, format, inserted_at, updated_at)
  SELECT printf('7e570004-0000-4000-8000-%012d', n), printf('7e570003-0000-4000-8000-%012d', n),
         'en', 'invented', 'hash ' || n, '/tide/' || n || '.srt', 'srt',
         '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z' FROM numbers;
DROP TABLE numbers;
";

/// The real limit is a person's patience with a server that does not answer:
/// a release build is several times as fast.
#[tokio::test]
async fn a_large_library_upgrades_in_time() {
    let db = Fixture::read("0.13.0", Backend::Sqlite).load().await;
    let db = db.db();
    execute_all(db, &[LIBRARY]).await;
    let folder = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        configured: Some(folder.path().to_owned()),
        volume: None,
        fallback: PathBuf::from("unused"),
    };

    let started = Instant::now();
    check(db)
        .await
        .unwrap()
        .unwrap()
        .run(db, &dirs)
        .await
        .unwrap();
    let took = started.elapsed();

    let count = |sql: &'static str| async move { column::<i64>(db, sql).await[0] };
    let files = "SELECT count(*) FROM media_files WHERE id LIKE '7e570003%'";
    let candidates = "SELECT count(*) FROM import_candidates WHERE library_path_id LIKE '7e57%'";
    let links = "SELECT count(*) FROM media_file_episodes WHERE media_file_id LIKE '7e570003%'";
    assert_eq!(count(candidates).await, 500);
    assert_eq!(count(files).await, 50_000 - 500 - 500);
    assert_eq!(count(links).await, 50_000 - 500 - 500 + 500);
    assert!(took < Duration::from_mins(1), "took {took:?}");
}
