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
git -C "$repo" worktree add --detach "$tmp/src" "$full"
# mix.lock pins versions; copying deps avoids a network fetch.
cp -a "$repo/deps" "$tmp/src/deps"

# ---- SQLite -----------------------------------------------------------------
(
  cd "$tmp/src"
  MIX_ENV=test MIX_TEST_PARTITION=_baseline MIX_BUILD_PATH="$tmp/_build_sqlite" \
    mix do ecto.create, ecto.migrate
)
python3 -I - "$tmp/src/mydia_test_baseline.db" "$out/sqlite.sql" <<'PY'
import sqlite3, sys
db, dest = sys.argv[1], sys.argv[2]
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
    ins = "NULL" if inserted_at is None else "'" + str(inserted_at).replace("'", "''") + "'"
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
  # Drop session preamble (SET ..., set_config) and pg_dump 17.x \restrict
  # guards, whose random token would make output non-reproducible.
  grep -v -E '^(SET |SELECT pg_catalog\.set_config|\\restrict |\\unrestrict )' \
    | cat -s
}
{
  docker exec "$container" pg_dump -U postgres --schema-only --no-owner \
    --no-privileges --no-comments mydia_baseline | pg_clean
  docker exec "$container" pg_dump -U postgres --data-only --inserts \
    --no-owner --no-privileges --no-comments -t schema_migrations mydia_baseline | pg_clean
} > "$out/postgres.sql"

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
