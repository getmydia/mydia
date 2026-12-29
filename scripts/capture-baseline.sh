#!/usr/bin/env bash
# Capture the Elixir mydia schema at a given commit as SQL baselines.
#
#   scripts/capture-baseline.sh <mydia-repo> <commit>
#
# Writes crates/kernel/db/baseline/{sqlite.sql,postgres.sql,BASELINE.toml}.
#
# What was learned from mydia's config (config/test.exs, config/runtime.exs):
#   - Backend is chosen at COMPILE time by DATABASE_TYPE ("postgres"/"postgresql";
#     anything else is SQLite). Hence a separate MIX_BUILD_PATH per backend.
#   - Test env SQLite DB path: <worktree>/mydia_test<MIX_TEST_PARTITION>.db
#     (runtime.exs: Path.expand("../mydia_test#{partition}.db", __DIR__)).
#   - Test env Postgres: DATABASE_NAME (default mydia_test<partition>),
#     DATABASE_HOST (default localhost), DATABASE_PORT (test.exs default 5433),
#     DATABASE_USER / DATABASE_PASSWORD (default postgres/postgres).
#     We set host/port/user/password explicitly anyway.
# Requires Elixir ~> 1.20 / OTP 29 on PATH (see mydia .elixir-version, .otp-version).
# The mydia checkout is never modified: only a detached temp worktree is added
# (and removed in the trap), and builds go to MIX_BUILD_PATH under the temp dir.
#
# Elixir-migrated Postgres database for checking adoption by hand (the Phase 0
# exit check). This script always removes its container; to keep a database,
# run the same steps by hand. <tmp> is any scratch directory, 55439 any free
# port (not 5432/5433, which the test container and this script use):
#
#   docker run -d --rm --name mydia-exitcheck-pg -p 55439:5432 \
#     -e POSTGRES_PASSWORD=pw postgres:17
#   git -C ../mydia worktree add --detach <tmp>/mydia "$(sed -n \
#     's/^mydia_commit = "\(.*\)"$/\1/p' crates/kernel/db/baseline/BASELINE.toml)"
#   cp -a ../mydia/deps <tmp>/mydia/deps
#   (cd <tmp>/mydia && DATABASE_TYPE=postgres DATABASE_HOST=localhost \
#     DATABASE_PORT=55439 DATABASE_USER=postgres DATABASE_PASSWORD=pw \
#     DATABASE_NAME=mydia_exitcheck MIX_ENV=test MIX_BUILD_PATH=<tmp>/_build_pg \
#     mix do ecto.create, ecto.migrate)
#   # Copies to break later (before mydia-rs adopts the original):
#   docker exec mydia-exitcheck-pg psql -U postgres \
#     -c 'CREATE DATABASE mydia_exitcheck_old TEMPLATE mydia_exitcheck'
#   # `mydia serve` refuses to start without a SECRET_KEY_BASE and a
#   # GUARDIAN_SECRET_KEY of at least 32 characters each (scripts/replay.sh
#   # generates them the same way):
#   key() { head -c 48 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 64; }
#   DATABASE_TYPE=postgres DATABASE_HOST=localhost DATABASE_PORT=55439 \
#     DATABASE_USER=postgres DATABASE_PASSWORD=pw DATABASE_NAME=mydia_exitcheck \
#     SECRET_KEY_BASE="$(key)" GUARDIAN_SECRET_KEY="$(key)" \
#     HOST=127.0.0.1 PORT=4471 cargo run -p mydia-server -- serve
#   # expect "outcome=Adopted { elixir_version: <baseline> }", and
#   # `curl http://127.0.0.1:4471/api/v1/health` -> 200. Then delete the max
#   # schema_migrations row in mydia_exitcheck_old and start against it: it
#   # must refuse, naming the versions. Clean up:
#   docker rm -f mydia-exitcheck-pg
#   git -C ../mydia worktree remove --force <tmp>/mydia && git -C ../mydia worktree prune
set -euo pipefail

if [ $# -ne 2 ]; then
  echo "usage: $0 <mydia-repo> <commit>" >&2
  exit 2
fi

repo=$(cd "$1" && pwd)
commit=$2
root=$(cd "$(dirname "$0")/.." && pwd)
out="$root/crates/kernel/db/baseline"
tmp=$(mktemp -d)
container="mydia-rs-baseline-pg-$$"
pg_port=5433

cleanup() {
  set +e
  docker rm -f "$container" >/dev/null 2>&1
  git -C "$repo" worktree remove --force "$tmp/src" >/dev/null 2>&1
  git -C "$repo" worktree prune
  rm -rf "$tmp"
}
trap cleanup EXIT

mkdir -p "$out"
full=$(git -C "$repo" rev-parse "$commit^{commit}")
# schema_migrations.inserted_at is pinned to the tracked commit's committer
# date (UTC) so re-running produces identical files.
pinned_ts=$(TZ=UTC git -C "$repo" log -1 --format=%cd --date=format-local:'%Y-%m-%d %H:%M:%S' "$full")
git -C "$repo" worktree add --detach "$tmp/src" "$full"
# mix.lock pins versions; copying deps avoids a network fetch.
cp -a "$repo/deps" "$tmp/src/deps"

# ---- SQLite -----------------------------------------------------------------
(
  cd "$tmp/src"
  MIX_ENV=test MIX_TEST_PARTITION=_baseline MIX_BUILD_PATH="$tmp/_build_sqlite" \
    mix do ecto.create, ecto.migrate
)
python3 -I - "$tmp/src/mydia_test_baseline.db" "$out/sqlite.sql" "$pinned_ts" <<'PY'
import sqlite3, sys
db, dest, pinned = sys.argv[1], sys.argv[2], sys.argv[3]
# Elixir stores utc_datetime on SQLite as ISO 8601 without zone, e.g. 2026-12-14T23:34:51
pinned = pinned.replace(" ", "T")
con = sqlite3.connect(db)
lines = []
for (sql,) in con.execute(
    "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL "
    "AND name NOT LIKE 'sqlite_%' ORDER BY rowid"
):
    lines.append(sql.rstrip().rstrip(";") + ";")
rows = con.execute(
    "SELECT version, inserted_at FROM schema_migrations ORDER BY version"
).fetchall()
for version, inserted_at in rows:
    ins = "NULL" if inserted_at is None else "'" + pinned + "'"
    lines.append(
        f"INSERT INTO schema_migrations (version, inserted_at) VALUES ({int(version)}, {ins});"
    )
with open(dest, "w", newline="\n") as f:
    f.write("\n".join(lines) + "\n")
print(f"sqlite: {len(lines) - len(rows)} schema statements, {len(rows)} migrations")
PY

# ---- Postgres ---------------------------------------------------------------
docker run -d --rm --name "$container" -p "$pg_port:5432" \
  -e POSTGRES_PASSWORD=postgres postgres:17 >/dev/null
for _ in $(seq 1 60); do
  docker exec "$container" pg_isready -U postgres >/dev/null 2>&1 && break
  sleep 1
done
# pg_isready can answer during the init-time restart; confirm with a real query.
for _ in $(seq 1 30); do
  docker exec "$container" psql -U postgres -tAc 'select 1' >/dev/null 2>&1 && break
  sleep 1
done
(
  cd "$tmp/src"
  DATABASE_TYPE=postgres DATABASE_HOST=localhost DATABASE_PORT="$pg_port" \
    DATABASE_USER=postgres DATABASE_PASSWORD=postgres DATABASE_NAME=mydia_baseline \
    MIX_ENV=test MIX_BUILD_PATH="$tmp/_build_pg" \
    mix do ecto.create, ecto.migrate
)
pg_clean() {
  # Strip only pg_dump's header preamble: SET / set_config lines and the
  # "-- Dumped from/by" version comments that precede the first "-- Name:" or
  # "-- Data for Name:" marker. Body lines (e.g. "SET revision = ..." inside a
  # function) are never touched. \restrict/\unrestrict guards (pg_dump 17.x,
  # random token) are dropped wherever they appear.
  awk '
    /^\\(un)?restrict / { next }
    !started && /^-- (Data for )?Name:/ { started = 1 }
    !started && (/^SET / || /^SELECT pg_catalog\.set_config/ || /^-- Dumped (from|by) /) { next }
    { print }
  ' | cat -s
}
{
  # LANGUAGE sql function bodies reference tables created later in the dump;
  # pg_dump's own preamble disables body validation, so emit it explicitly.
  echo "SET check_function_bodies = false;"
  echo
  docker exec "$container" pg_dump -U postgres --schema-only --no-owner \
    --no-privileges --no-comments mydia_baseline | pg_clean
  docker exec "$container" pg_dump -U postgres --data-only --inserts \
    --no-owner --no-privileges --no-comments -t schema_migrations mydia_baseline | pg_clean
} | sed "s/^\(INSERT INTO public\.schema_migrations VALUES ([0-9]*, \)'[^']*'/\1'$pinned_ts'/" \
  > "$out/postgres.sql"

# ---- Verify both files load into empty databases ----------------------------
python3 -I - "$out/sqlite.sql" <<'PY'
import sqlite3, sys, tempfile, os
with tempfile.TemporaryDirectory() as d:
    con = sqlite3.connect(os.path.join(d, "verify.db"))
    con.executescript(open(sys.argv[1]).read())
    n = con.execute("SELECT count(*) FROM schema_migrations").fetchone()[0]
    print(f"verify sqlite: loaded cleanly, {n} migrations")
PY
docker exec "$container" psql -U postgres -v ON_ERROR_STOP=1 -qc 'CREATE DATABASE mydia_verify'
docker exec -i "$container" psql -U postgres -d mydia_verify -v ON_ERROR_STOP=1 -q \
  < "$out/postgres.sql" >/dev/null
echo "verify postgres: loaded cleanly, $(docker exec "$container" psql -U postgres -d mydia_verify -tAc 'SELECT count(*) FROM schema_migrations') migrations"

# ---- BASELINE.toml ----------------------------------------------------------
mig_count=$(grep -c '^INSERT INTO schema_migrations' "$out/sqlite.sql")
pg_count=$(grep -c '^INSERT INTO public.schema_migrations' "$out/postgres.sql")
if [ "$mig_count" -ne "$pg_count" ]; then
  echo "migration row count mismatch: sqlite=$mig_count postgres=$pg_count" >&2
  exit 1
fi
max_version=$(sed -n 's/^INSERT INTO schema_migrations (version, inserted_at) VALUES (\([0-9]*\),.*/\1/p' \
  "$out/sqlite.sql" | sort -n | tail -1)
cat > "$out/BASELINE.toml" <<TOML
mydia_commit = "$commit"
elixir_version = $max_version
migration_count = $mig_count
TOML
echo "wrote $out (version $max_version, $mig_count migrations)"
