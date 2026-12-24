# elixir_upgrade

Kernel crate `mydia-elixir-upgrade`: upgrades a database that an older Elixir mydia left behind to the baseline, by replaying the Elixir migrations it lacks. `mydia_db::migrate` then adopts it. Everything about old Elixir schemas lives here, so the crate can be deleted whole once those databases are no longer supported.

Depends on kernel crates and the shared release name parser, never on a feature crate.

## Use

`check(&db)` returns the `Upgrade`, `None` when there is nothing to do, or a refusal that changed nothing. Order at boot: `check`, backup, `Upgrade::run`, `mydia_db::migrate` (`prepare_database` in `crates/server/src/database.rs`, for the server and the CLI commands).

## Steps

There is one step per baseline version, listed in `steps/sqlite.sql` and `steps/postgres.sql` (a unit test compares them with the baseline). The source of each is `priv/repo/migrations/<version>_*.exs` at tag `v0.21.0`; port what it does, malformed data included, without improving it.

- `sql`: the statements Elixir sent, captured by `scripts/elixir-upgrade/capture.py`. Never edit the files by hand: a statement that must differ from Elixir's goes in `REWRITES` of that script. A step runs as one script and may be empty.
- `rust`: migrations that read data or the schema. Register the function in `STEPS` (`src/steps/mod.rs`). A unit test fails for a version without one, and `check` refuses the database (`UpgradeError::NoStep`).

Rust steps name tables and columns in SQL and never use SeaORM entities, which describe the final schema and not the one a step finds. A step that rebuilds a SQLite table goes through `rebuild` (`src/rebuild.rs`), whose doc says what it assumes: dropping a table under `foreign_keys=ON` deletes or nulls the rows that reference it. It also keeps only the columns it lists. Compare them with those the table has once every lower version has run, because a lower version may have been released later: a release lacking the rebuild then has its column too. The releases' tests fail when a baseline column is gone at the end.

A step that reads JSON uses `json::Documents`, and one that changes it `json::rewrite` (`src/steps/json.rs`). They read in pages, take `text` and `jsonb` columns, pass over what is not an object and keep the text of every value the step leaves alone. `Documents::or_empty` is for a migration that takes anything but an object for an empty one, and so replaces it, with a warning; of an object that only Elixir can read it keeps the members whose value `serde_json` can, or none when it cannot read a key. Where Elixir would raise on a malformed row, and so not start, leave the row as it is and log a warning with its table and id: this deviation is always allowed.

A row the step deletes or cannot carry over is always named in the log. Rows deleted because they were attached to such a file are counted, per table, with the file's id (`media_file`).

Smaller ones: `20260604120100` counts a `provider_id` that is an object or array as absent, `20251112034834` skips an air date that is no date (Elixir stored it on SQLite, and one such row breaks every episode query), `20260731120000` marks every trashed row whose `trashed_path` is no path, and on PostgreSQL `20260628000000` accepts a database that has lost the columns it drops, as on SQLite.

`20251129040723` is empty. Elixir's marked every library of a database older than 0.7 as set by the environment, also those added in the web interface, and the next start hid each one the environment does not name (`sync_from_runtime_config` of the `settings` slice). Adding it again was refused, because the hidden row has the path. That start marks the ones it does name.

Inherited from Elixir and kept: `20251129041018` matches a library's path as a prefix without a folder boundary. With only `/movies` configured, `/movies-4k/a.mkv` goes to that library as `-4k/a.mkv`.

Other deviations, on SQLite databases that Elixir mydia created before 24 November 2025 or where Elixir failed or damaged a row:

- `20260119194743` names the columns it copies. Elixir copied `indexer_configs` by position into another column order and failed on every SQLite database older than 0.8 with an indexer. 0.14 fails there too.
- `20260906003007` keeps `media_items.content_rating_age`. `20260824141207` adds it but was released later, so on a database that skips 0.15 Elixir's rebuild dropped the column, without which no library query works. The `library` slice repairs the databases Elixir 0.21 left so (`src/age_column.rs`).
- `20260911131949` first drops the category `CHECK` of `config_settings` (the work of `20261013015421`) when remote access is off: the `CHECK` refuses the category of the setting to insert, and Elixir failed there.
- `20260911131949` counts an `enabled` that is neither `0`, `1` nor `NULL` as off, with a warning. Elixir tested for `false` and `0` only and so left remote access on.
- `20260929141855` moves a Plex server with an unreadable `enabled` turned off, because one left behind breaks the list of media servers. A user link it cannot read is dropped with a warning, and the server moves with its other links.

The steps that move and delete library rows deviate as follows:

- `20260815221245` archives through `mydia_db::table_archive` to `archives/mba-<time>` in the first folder that takes it: `MYDIA_DATA_DIR`, that of the SQLite file, the volume (the server gives `/data` if there is one), the data root (`Dirs`). The files and every folder above them are flushed before the first table is dropped; one above the root that cannot be flushed does not refuse the root. Each attempt creates its own folder, so a retry never writes over an earlier archive. When the step fails before its commit, its folder is removed (`StepCtx::written`): the tables are still there, and a server that restarts on the error would fill the disk. When the commit fails the folder stays, because the tables may be gone. When no folder takes it, the step fails with `StepError::Archive`, which names those tried, and nothing is dropped. A database without such rows needs no folder.
- `20260830143721` moves files without a movie or episode to `import_candidates`. Of several at one path of a library, where Elixir failed on the unique index, it moves one with a rank 0 match, or else the one the later `20260901234336` would keep. Lower ranked matches go with their table, as in Elixir. One without a `relative_path`, where Elixir failed too, gets it from its `path` when that is in its library. As in Elixir, the others are deleted: those in the trash, in no library, or with no path in it. Each is logged with its id and path, and one in the trash with where its file is there, because the audit of the trash page then lists that file as an orphan.
- `20260830143721` clears `supersedes_media_file_id` on SQLite, as Elixir did: dropping the old table fires the column's `SET NULL`. PostgreSQL keeps it. The ids of the candidates are text on SQLite, where Elixir wrote 16 bytes.
- `20260901234336` folds duplicates on PostgreSQL as on SQLite, where Elixir failed on the first one. Each fold is logged; one whose rows were of different movies or episodes is a warning. When both rows have the same subtitle, the timing correction (`subtitle_track_settings`) of the one that goes moves to the one that stays, unless that has its own. Elixir left it under the id of the deleted subtitle, where nothing finds it.
- `20260902200320` reads the names with `mydia-release-parser`.

`src/steps/plex.rs` handles account tokens: never log one, and give a type that holds one no `Debug`.

Each step runs in one `Db::write_txn_with` transaction that takes `mydia_db::migrate::lock`, skips the step when another instance has recorded it, and commits with its `schema_migrations` row (`inserted_at` is a `naive_datetime`: `NaiveSeconds`). A failure keeps the earlier steps and the next start resumes. On SQLite a second instance waits for a running step at most the 30 s busy timeout, then stops with "database is locked"; restarting it recovers.

## Tests

Each step has tests for its branches in `tests/steps_*.rs`: `Before::step(version, release, backend)` (`tests/support/step.rs`) is that release's database just before the step, and `run` runs only the step. No PostgreSQL release lacks the first two Rust steps: `Before::step_again` runs a step on a database that has done it. Database tests run on both backends. `run_before(version)` (hidden from the docs, for tests) gives the schema a step finds. `tests/large_library.rs` upgrades 50,000 files in under a minute, in a debug build: a step that runs a query per file, or drops a table another references by a column without an index, shows there.

`tests/releases.rs` upgrades the database each old Elixir release leaves behind and compares the whole result, schema and rows, with what Elixir 0.21 made of the same database. It also requires every table and column of the baseline, which the comparison cannot where Elixir lost one.

- **Fixtures** (`tests/fixtures/<release>-<backend>.{start.sql,expected.json}.gz`) are built by `scripts/elixir-upgrade/fixtures.py`, which needs Docker: a release's first boot plus the rows of `scripts/elixir-upgrade/seed.json`, then the upgrade by 0.21. To cover a case, add its rows to `seed.json` and rebuild; a step replaced by one that does nothing must fail a release's test, unless no release leaves such a database behind. Add a new release to the `releases!` list too. There is one per distinct set of migrations, named after the first release with that set, except 0.2.4, 0.4.1 and 0.7.3: the image of 0.2.2 does not exist, and those of 0.4.0 and, on PostgreSQL, 0.7.0 do not start. 0.1.0 has no image either and is made by 0.2.0's. PostgreSQL starts at 0.6.0. `--check` upgrades the committed starts again and compares.
- **What the seed leaves out**, which a step's own test must cover.
  Rows that real databases older than 0.14 can hold and Elixir 0.21 fails on, so that there is no result to compare with. The Rust steps accept them (`tests/steps_late.rs`, unless named otherwise):
  - `20260119194743`, SQLite: an indexer in a database older than 0.8 (`tests/steps_captured.rs`).
  - `20260830143721`: two files without a movie or episode at the same path of the same library (its unique index refuses the second), and one with a library but no `relative_path`.
  - `20260901234336`, PostgreSQL: any two rows for one file (it writes raw id bytes into the SQL).

  Cases no stable release leaves behind, because the table they need comes in the same release as the step:
  - `20260812170000`: a Plex server with user links, which is the only kind it stamps.
  - `20260817143638`: import groups. They are built, but `20260830143721` drops them, so `expected` never shows one.
  - `20260817143638` and `20260830143721`: match candidates (`media_file_match_candidates`) with data.
  - `20260811105000`: user links that must survive its rebuild of `media_server_configs`. Their table is created after it.

  Cases the seed excludes by holding another one, there being one seed per release:
  - `20260811173217`: a kind without any monitored library, which gets no default.
- **`20260902200320` is run by 0.14.** 0.21 fails on a multi-episode file, so the script has 0.14 run that one migration on databases older than 0.14 and the case is compared. The migration file is the same in both, but it calls `ReleaseParser`, which changed a lot in between. If the two parsers ever disagree on a name, 0.21's decides.
- `20260830143721` stores the ids of `import_candidates` on SQLite as the 16 bytes of the UUID in a text value, which no reader of UUIDs accepts. The Rust step writes them as text. `dump` shows Elixir's as that text in `expected`, and raw ones in Rust's result as `{"bytes": ..}`, so a step that repeats them fails.
- **`dump`** (`tests/support/dump.rs`) renders a database for the comparison. The `dump` example writes `expected` with the same code. Its doc says what it hides: new ids, new times and JSON key order. After changing it, run `fixtures.py --expected`, which leaves the starts alone.
- **`tests/exceptions.toml`** lists the differences that are meant to be there, each with its fixtures, both values and a reason. `*` in a path stands for one key. One that matches nothing in one of its fixtures, or other values, fails.
- Seed ids start with `5eed`, seed dates are before 2026, and titles are invented. The script blanks what a boot generates in columns named like secrets.
