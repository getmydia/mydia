# Relay fixtures

Captured from the Elixir metadata relay at the commit in `parity/relay/COMMIT`
(OTP 28). Do not edit by hand; regenerate with

    scripts/relay-fixtures.sh <path-to-mydia-repo>

which runs `scripts/gen-relay-fixtures.exs` in a throwaway worktree of the
Elixir repo (`MIX_ENV=test`), then removes the worktree.

- `elixir.db`: the relay's migrations run on a fresh SQLite file, plus one row
  in every table (all columns non-null) written through the Elixir contexts:
  `Feedback.create_submission`, `PlayerLogs.ingest`, `UpdateCheck.record`,
  `Backup.create_vault` and `put_slot`, `ErrorTracker.report`.
- `../../baseline/sqlite.sql`: the schema of that database in creation order,
  plus its `schema_migrations` and `error_tracker_meta` rows.
- `etf/*.bin` and `etf/cases.json`: `:erlang.term_to_binary/1` of the cached
  response map `%{status, headers, body, ttl_ms, stored_at_ms}` that
  `Cache.Redis` stores. `cases.json` lists each case's term fields.

Timestamps in `elixir.db` and the `schema_migrations`/`error_tracker_meta`
inserts are the time of generation, so a regeneration changes them.
