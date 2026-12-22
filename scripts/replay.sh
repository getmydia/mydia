#!/usr/bin/env bash
# Differential replay of /api/v1 between Elixir mydia and mydia-rs.
#
#   scripts/replay.sh [--requests <file>] <elixir-db-copy> <port-left> <port-right>
#   scripts/replay.sh --init <dest>
#
# <elixir-db-copy> is a copy of an Elixir install's database: a SQLite file,
# or postgres://user:password@host:port/dbname. It is never modified. The run:
#
#   1. copies it to a staging database and creates one admin API key there
#      through the Elixir Repo (parity/elixir/replay-seed.exs `prepare`, run with
#      `mix run --no-start`), which also picks the first movie and show ids;
#   2. copies the staging database twice, so each server gets its own copy
#      with the same key and rows;
#   3. starts Elixir mydia (`mix phx.server`, MIX_ENV=prod) on copy 1 at
#      <port-left> and `mydia serve` on copy 2 at <port-right>;
#   4. runs `parity replay` with the request file (parity/replay/v1.toml, or
#      --requests, e.g. parity/replay/player.toml), then stops both servers and
#      removes every copy it made.
#
# `prepare` also gives the staging database a library path and two media file
# rows (a movie's and the first episode's) on a 2 s clip that ffmpeg makes in
# the work directory, for requests that need a file. Each of these is passed
# as `--var` when the request file mentions it: movie_id, show_id, episode_id,
# movie_file_id, episode_file_id.
#
# `--init <dest>` builds a small install to replay against: it runs every
# Elixir migration on <dest> (a new SQLite file, or a postgres:// URL whose
# database must not exist yet; it is created) and seeds an admin, two movies
# and a show with episodes (parity/elixir/replay-seed.exs `init`).
#
# Environment:
#   MYDIA_ELIXIR          Elixir mydia checkout (default: ../mydia next to this
#                         repo). Should be at the commit in BASELINE.toml. Only
#                         its git-ignored build outputs (priv/plugins/*.wasm)
#                         may be rewritten by the compile.
#   MYDIA_ELIXIR_PATH     prepended to PATH for mix (e.g. <mydia>/.devenv/profile/bin
#                         when the system Elixir is older than mydia's .elixir-version)
#   MYDIA_REPLAY_CACHE    Elixir prod builds, one per backend (the adapter is a
#                         compile-time choice) (default: ~/.cache/mydia-rs-replay)
#   MYDIA_REPLAY_PG_CONTAINER  docker container used to run psql for Postgres
#                         copies (default: mydia-rs-test-pg); set it empty to use
#                         the host's psql against the URL's host and port (the
#                         dev shell's per-worktree Postgres)
#   MYDIA_REPLAY_KEEP=1   keep the work directory (logs, SQLite copies)
#
# Elixir runs as a production install would (config/runtime.exs, prod): with
# throwaway SECRET_KEY_BASE and GUARDIAN_SECRET_KEY generated per run, the
# player (and with it the HTTPS listener) off unless the request file is
# player.toml or MYDIA_REPLAY_PLAYER=1, remote access (p2p) off, NIFs from
# priv/native (MYDIA_PREBUILT_NIFS=1), and data under the work directory.
# Both servers get the same environment apart from their port and database.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
target_dir=${CARGO_TARGET_DIR:-$root/target}
case "$target_dir" in /*) ;; *) target_dir="$root/$target_dir" ;; esac
mydia=$(cd "${MYDIA_ELIXIR:-$root/../mydia}" && pwd)
cache=${MYDIA_REPLAY_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/mydia-rs-replay}
pg_container=${MYDIA_REPLAY_PG_CONTAINER-mydia-rs-test-pg}
seed="$root/parity/elixir/replay-seed.exs"
if [ -n "${MYDIA_ELIXIR_PATH:-}" ]; then
  PATH="$MYDIA_ELIXIR_PATH:$PATH"
fi

usage() {
  echo "usage: $0 [--requests <file>] <elixir-db-copy> <port-left> <port-right>" >&2
  echo "       $0 --init <dest>" >&2
  exit 2
}

secret() { head -c 48 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 64; }

# ---- database helpers ---------------------------------------------------------
# A database is a SQLite path or a postgres:// URL.
is_pg() { [[ "$1" == postgres://* || "$1" == postgresql://* ]]; }

# Splits a postgres URL into pg_user pg_pass pg_host pg_port pg_name.
pg_parse() {
  eval "$(python3 -I - "$1" <<'PY'
import shlex, sys
from urllib.parse import urlsplit, unquote
u = urlsplit(sys.argv[1])
for k, v in (("pg_user", u.username or "postgres"), ("pg_pass", u.password or ""),
             ("pg_host", u.hostname or "localhost"), ("pg_port", str(u.port or 5432)),
             ("pg_name", u.path.lstrip("/"))):
    print(f"{k}={shlex.quote(unquote(v))}")
PY
)"
  [ -n "$pg_name" ] || { echo "no database name in $1" >&2; exit 2; }
}

# psql inside the container (or the host's psql, when the container name is
# empty), as the URL's user, against its maintenance db.
pg_sql() {
  if [ -z "$pg_container" ]; then
    PGPASSWORD="$pg_pass" psql -h "$pg_host" -p "$pg_port" -U "$pg_user" -d postgres \
      -v ON_ERROR_STOP=1 -qtAc "$1"
    return
  fi
  docker exec -e PGPASSWORD="$pg_pass" "$pg_container" \
    psql -U "$pg_user" -d postgres -v ON_ERROR_STOP=1 -qtAc "$1"
}

# A database URL with another database name.
pg_url() { echo "postgres://$pg_user:$pg_pass@$pg_host:$pg_port/$1"; }

# copy_db <src> <dest-name>: sets `copied` to the copy (a SQLite path in
# $work, or a URL). Not called in a subshell, so created_pg sees the name.
created_pg=()
copy_db() {
  if is_pg "$1"; then
    pg_parse "$1"
    # Short and unique per run: Postgres truncates names at 63 bytes.
    local name="replay_$$_$2"
    pg_sql "CREATE DATABASE \"$name\" TEMPLATE \"$pg_name\"" >/dev/null
    # Only once it exists, so the trap never drops a database it did not make.
    created_pg+=("$name")
    copied=$(pg_url "$name")
  else
    python3 -I - "$1" "$work/$2.db" <<'PY'
import sqlite3, sys
src = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
dst = sqlite3.connect(sys.argv[2])
src.backup(dst)
dst.close()
PY
    copied="$work/$2.db"
  fi
}

# Environment shared by mix and the servers; `db_env <db>` sets the database.
backend_of() { if is_pg "$1"; then echo pg; else echo sqlite; fi; }
db_env() {
  if is_pg "$1"; then
    pg_parse "$1"
    echo DATABASE_TYPE=postgres DATABASE_HOST="$pg_host" DATABASE_PORT="$pg_port" \
      DATABASE_NAME="$pg_name" DATABASE_USER="$pg_user" DATABASE_PASSWORD="$pg_pass" \
      DATABASE_SSL_MODE=disable
  else
    echo DATABASE_PATH="$1"
  fi
}

# mix in the Elixir checkout, prod, against database $1 (data dir $2).
elixir_env() {
  local backend
  backend=$(backend_of "$1")
  # shellcheck disable=SC2046
  echo MIX_ENV=prod MYDIA_PREBUILT_NIFS=1 MIX_BUILD_PATH="$cache/build-$backend" \
    SECRET_KEY_BASE="$secret_key_base" GUARDIAN_SECRET_KEY="$guardian_secret_key" \
    ENABLE_PLAYER="$player" ENABLE_REMOTE_ACCESS=false PUBLIC_IP_ENABLED=false \
    LOG_LEVEL=warning \
    MYDIA_DATA_DIR="$2" P2P_KEYPAIR_PATH="$2/p2p_keypair.bin" $(db_env "$1")
}
# Compiler chatter goes to $work/mix.log, shown when mix fails.
mix_seed() {
  # shellcheck disable=SC2046
  if ! (cd "$mydia" && env $(elixir_env "$1" "$work/data-seed") \
    mix run --no-start "$seed" "$2" 2>>"$work/mix.log"); then
    tail -n 40 "$work/mix.log" >&2
    return 1
  fi
}

# The player stays off (its routes answer 404) unless the request file is the
# player's or MYDIA_REPLAY_PLAYER=1; remote access (p2p, relays) is always off.
player=${MYDIA_REPLAY_PLAYER:-false}
secret_key_base=$(secret)
guardian_secret_key=$(secret)
work=$(mktemp -d)
pids=()
cleanup() {
  set +e
  for pid in "${pids[@]}"; do
    kill -TERM -- "-$pid" 2>/dev/null
  done
  for pid in "${pids[@]}"; do
    wait "$pid" 2>/dev/null
  done
  for name in "${created_pg[@]}"; do
    pg_sql "DROP DATABASE IF EXISTS \"$name\" WITH (FORCE)" >/dev/null
  done
  if [ "${MYDIA_REPLAY_KEEP:-}" = 1 ]; then
    echo "kept $work" >&2
  else
    rm -rf "$work"
  fi
}
trap cleanup EXIT
mkdir -p "$cache" "$work/data-seed"

baseline=$(sed -n 's/^mydia_commit = "\(.*\)"$/\1/p' "$root/crates/kernel/db/baseline/BASELINE.toml")
head=$(git -C "$mydia" rev-parse HEAD)
if [ "$(git -C "$mydia" rev-parse "$baseline^{commit}")" != "$head" ]; then
  echo "warning: $mydia is at $head, not the baseline commit $baseline" >&2
fi

# ---- --init -------------------------------------------------------------------
if [ "${1:-}" = "--init" ]; then
  [ $# -eq 2 ] || usage
  dest=$2
  if is_pg "$dest"; then
    pg_parse "$dest"
    pg_sql "CREATE DATABASE \"$pg_name\"" >/dev/null
  else
    [ ! -e "$dest" ] || { echo "$dest exists" >&2; exit 1; }
    dest=$(cd "$(dirname "$dest")" && pwd)/$(basename "$dest")
  fi
  mix_seed "$dest" init
  echo "initialized $dest"
  exit 0
fi

requests="$root/parity/replay/v1.toml"
if [ "${1:-}" = "--requests" ]; then
  [ $# -ge 2 ] || usage
  requests=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
  [ -f "$requests" ] || { echo "$requests: no such file" >&2; exit 1; }
  shift 2
fi
[ $# -eq 3 ] || usage
if [ "$(basename "$requests")" = player.toml ] || [ "${MYDIA_REPLAY_PLAYER:-}" = 1 ]; then
  player=true
fi
src=$1
left_port=$2
right_port=$3
if ! is_pg "$src"; then
  src=$(cd "$(dirname "$src")" && pwd)/$(basename "$src")
  [ -f "$src" ] || { echo "$src: no such file" >&2; exit 1; }
fi

# ---- 1. staging copy with an API key ---------------------------------------------
copy_db "$src" stage
stage=$copied
# A small clip both servers can read (the rows point at it by absolute path).
mkdir -p "$work/media"
ffmpeg -v error -f lavfi -i testsrc=size=320x240:rate=24:duration=2 \
  -f lavfi -i sine=frequency=440:duration=2 -c:v libx264 -pix_fmt yuv420p \
  -c:a aac -shortest "$work/media/replay.mp4"
cp "$work/media/replay.mp4" "$work/media/episode-replay.mp4"
export REPLAY_MEDIA_FILE="$work/media/replay.mp4"
prepared=$(mix_seed "$stage" prepare | grep -E '^[A-Z_]+_ID=|^API_KEY=')
api_key=$(sed -n 's/^API_KEY=//p' <<<"$prepared")
movie_id=$(sed -n 's/^MOVIE_ID=//p' <<<"$prepared")
show_id=$(sed -n 's/^SHOW_ID=//p' <<<"$prepared")
episode_id=$(sed -n 's/^EPISODE_ID=//p' <<<"$prepared")
movie_file_id=$(sed -n 's/^MOVIE_FILE_ID=//p' <<<"$prepared")
episode_file_id=$(sed -n 's/^EPISODE_FILE_ID=//p' <<<"$prepared")
[ -n "$api_key" ] && [ -n "$movie_id" ] && [ -n "$show_id" ] \
  && [ -n "$episode_id" ] && [ -n "$movie_file_id" ] && [ -n "$episode_file_id" ] || {
  echo "prepare did not print every id" >&2
  exit 1
}
# Only the variables the request file uses (an unused --var is a warning).
vars=()
for name in movie_id show_id episode_id movie_file_id episode_file_id; do
  if grep -q "{$name}" "$requests"; then
    vars+=(--var "$name=${!name}")
  fi
done

# ---- 2. one copy per server --------------------------------------------------------
copy_db "$stage" left
left_db=$copied
copy_db "$stage" right
right_db=$copied

# ---- 3. servers ----------------------------------------------------------------------
# A port something else already answers on would make wait_up see the wrong
# server.
for port in "$left_port" "$right_port"; do
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "port $port is already in use" >&2
    exit 1
  fi
done
(cd "$root" && cargo build -q -p mydia-server -p mydia-parity)
mkdir -p "$work/data-left" "$work/data-right"
# Same variables on both sides (each server reports env-sourced settings).
common=(HOST=127.0.0.1 PHX_IP=127.0.0.1 PHX_SERVER=true)
# shellcheck disable=SC2046
(cd "$mydia" && exec setsid env "${common[@]}" PORT="$left_port" HTTPS_PORT=$((left_port + 100)) \
  $(elixir_env "$left_db" "$work/data-left") mix phx.server) >"$work/elixir.log" 2>&1 &
pids+=($!)
# shellcheck disable=SC2046
(cd "$work" && exec setsid env "${common[@]}" PORT="$right_port" \
  $(elixir_env "$right_db" "$work/data-right") "$target_dir/debug/mydia" serve) \
  >"$work/rust.log" 2>&1 &
pids+=($!)

# wait_up <port> <log> <pid>: our server, still alive, answers /health.
wait_up() {
  for _ in $(seq 1 300); do
    if ! kill -0 "$3" 2>/dev/null; then
      echo "server for port $1 exited; log: $2" >&2
      tail -n 40 "$2" >&2
      MYDIA_REPLAY_KEEP=1
      return 1
    fi
    curl -fsS -o /dev/null "http://127.0.0.1:$1/health" 2>/dev/null && return 0
    sleep 1
  done
  echo "server on port $1 did not come up; log: $2" >&2
  tail -n 40 "$2" >&2
  MYDIA_REPLAY_KEEP=1
  return 1
}
wait_up "$left_port" "$work/elixir.log" "${pids[0]}"
wait_up "$right_port" "$work/rust.log" "${pids[1]}"

# ---- 4. replay -----------------------------------------------------------------------
echo "replay: $(backend_of "$src") source $src, $(basename "$requests"), movie $movie_id, show $show_id"
status=0
MYDIA_REPLAY_API_KEY="$api_key" "$target_dir/debug/parity" replay \
  --left "http://127.0.0.1:$left_port" --right "http://127.0.0.1:$right_port" \
  --requests "$requests" --documents-root "$root" "${vars[@]}" || status=$?
if [ "$status" -ne 0 ]; then
  MYDIA_REPLAY_KEEP=1
fi
exit "$status"
