-- Library rows for the e2e listing tests, in the encodings Elixir stores on
-- SQLite (as crates/features/library/tests/common/mod.rs writes them): UUID
-- text ids, ISO-8601 UTC timestamps, `YYYY-MM-DD` dates, JSON text metadata,
-- booleans as TRUE/FALSE, `category` as Elixir's category strings.
-- Executed by e2e/seed.ts against MYDIA_E2E_DB once `setup` has run.

-- Movies: one plain, one anime rated TV-MA, one with no category.
INSERT INTO media_items (id, type, title, original_title, year, monitored, category,
  content_rating_age, metadata, library_path_id, inserted_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-00000000e101', 'movie', 'The Matrix', NULL, 1999, TRUE, 'movie',
   17, '{"overview":"A hacker learns the truth about his reality.","content_rating":"R","vote_average":8.2,"release_date":"1999-03-31"}',
   NULL, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e102', 'movie', 'Akira', 'AKIRA', 1988, TRUE, 'anime_movie',
   17, '{"overview":"Neo-Tokyo, 2019.","content_rating":"TV-MA","vote_average":8.0,"release_date":"1988-07-16"}',
   NULL, '2026-08-19T21:01:36Z', '2026-08-19T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e103', 'movie', 'Zulu Dawn', NULL, 1979, FALSE, NULL,
   NULL, '{"overview":"Isandlwana, 1879.","vote_average":6.6,"release_date":"1979-05-14"}',
   NULL, '2026-08-20T21:01:36Z', '2026-08-20T21:01:36Z');

-- Shows: one ended, one with an episode airing next week.
INSERT INTO media_items (id, type, title, original_title, year, monitored, category,
  content_rating_age, metadata, library_path_id, inserted_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-00000000e201', 'tv_show', 'Breaking Bad', NULL, 2008, TRUE, 'tv_show',
   17, '{"overview":"A chemistry teacher turns to crime.","content_rating":"TV-MA","status":"Ended"}',
   NULL, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e202', 'tv_show', 'Severance', NULL, 2022, TRUE, 'tv_show',
   15, '{"overview":"Work and personal memories are surgically divided.","content_rating":"TV-MA","status":"Returning Series"}',
   NULL, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z');

INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, air_date,
  metadata, monitored, inserted_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-00000000e311', '00000000-0000-4000-8000-00000000e201', 1, 1, 'Pilot', '2008-01-20',
   NULL, TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e312', '00000000-0000-4000-8000-00000000e201', 1, 2, 'Cat''s in the Bag...', '2008-01-27',
   NULL, TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e313', '00000000-0000-4000-8000-00000000e201', 2, 1, 'Seven Thirty-Seven', '2009-03-08',
   NULL, TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e321', '00000000-0000-4000-8000-00000000e202', 1, 1, 'Good News About Hell', '2022-02-18',
   NULL, TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e322', '00000000-0000-4000-8000-00000000e202', 1, 2, 'Half Loop', '2022-02-18',
   NULL, TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e323', '00000000-0000-4000-8000-00000000e202', 2, 1, 'Hello, Ms. Cobel', date('now', '+7 days'),
   NULL, TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z');

-- Files: two movies, and episode files linked through media_file_episodes as
-- the importer writes them (`episode_id` is the first episode). Their
-- `inserted_at` is relative to now, so "recently added" (the last 30 days)
-- is never empty: Severance gets 2 new episodes, Breaking Bad 1.
INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, relative_path,
  resolution, size, trashed_at, extra_kind, inserted_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-00000000e401', '00000000-0000-4000-8000-00000000e101', NULL, NULL,
   'f/00000000-0000-4000-8000-00000000e401.mkv', '1080p', 8589934592, NULL, NULL, strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-3 days'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-3 days')),
  ('00000000-0000-4000-8000-00000000e402', '00000000-0000-4000-8000-00000000e102', NULL, NULL,
   'f/00000000-0000-4000-8000-00000000e402.mkv', '2160p', 21474836480, NULL, NULL, strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-2 days'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-2 days')),
  ('00000000-0000-4000-8000-00000000e411', NULL, '00000000-0000-4000-8000-00000000e311', NULL,
   'f/00000000-0000-4000-8000-00000000e411.mkv', '720p', 1073741824, NULL, NULL, strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-4 days'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-4 days')),
  ('00000000-0000-4000-8000-00000000e412', NULL, '00000000-0000-4000-8000-00000000e321', NULL,
   'f/00000000-0000-4000-8000-00000000e412.mkv', '2160p', 4294967296, NULL, NULL, strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-1 days'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-1 days')),
  ('00000000-0000-4000-8000-00000000e413', NULL, '00000000-0000-4000-8000-00000000e322', NULL,
   'f/00000000-0000-4000-8000-00000000e413.mkv', '2160p', 4294967296, NULL, NULL, strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-1 days'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-1 days'));

INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-00000000e511', '00000000-0000-4000-8000-00000000e411', '00000000-0000-4000-8000-00000000e311', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e512', '00000000-0000-4000-8000-00000000e412', '00000000-0000-4000-8000-00000000e321', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z'),
  ('00000000-0000-4000-8000-00000000e513', '00000000-0000-4000-8000-00000000e413', '00000000-0000-4000-8000-00000000e322', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z');
