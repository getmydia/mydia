# elixir_upgrade

Kernel crate `mydia-elixir-upgrade`: upgrades a database that an older Elixir mydia left behind to the baseline, by replaying the Elixir migrations it lacks. `mydia_db::migrate` then adopts it. Everything about old Elixir schemas lives here, so the crate can be deleted whole once those databases are no longer supported.

Depends on kernel crates only, never on a feature crate.

## Use

`check(&db)` returns the `Upgrade`, `None` when there is nothing to do, or a refusal that changed nothing. Order at boot: `check`, backup, `Upgrade::run`, `mydia_db::migrate`.

## Steps

There is one step per baseline version, listed in `steps/sqlite.sql` and `steps/postgres.sql` (a unit test compares them with the baseline). The source of each is `priv/repo/migrations/<version>_*.exs` at tag `v0.21.0`; port what it does, malformed data included, without improving it.

- `sql`: the statements Elixir sent, captured by `scripts/elixir-upgrade/capture.py`. Never edit the files by hand. A step runs as one script and may be empty.
- `rust`: migrations that read data or the schema. Register the function in `STEPS` (`src/steps/mod.rs`). A version without one is refused by `check` as `UpgradeError::Unsupported`.

Rust steps name tables and columns in SQL and never use SeaORM entities, which describe the final schema and not the one a step finds. A step that rebuilds a SQLite table goes through `rebuild` (`src/rebuild.rs`), whose doc says what it assumes: dropping a table under `foreign_keys=ON` deletes or nulls the rows that reference it.

Each step runs in one `Db::write_txn_with` transaction that takes `mydia_db::migrate::lock`, skips the step when another instance has recorded it, and commits with its `schema_migrations` row (`inserted_at` is a `naive_datetime`: `NaiveSeconds`). A failure keeps the earlier steps and the next start resumes. On SQLite a second instance waits for a running step at most the 30 s busy timeout, then stops with "database is locked"; restarting it recovers.

## Tests

Database tests run on both backends. `Upgrade::unchecked` and `run_before(version)` (hidden from the docs, for tests) give the schema a step finds, also while later steps have no implementation.
