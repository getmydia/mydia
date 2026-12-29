#!/usr/bin/env bash
# Differential replay of the metadata relay: the Elixir relay (left) against
# mydia-relay (right), spec §8.2.
#
#   scripts/relay-replay.sh <mydia-repo>
#
# Run it in the dev shell (`devenv shell -- scripts/relay-replay.sh ...`): it
# needs mix and redis-server. The run:
#
#   1. builds mydia-relay and parity;
#   2. makes a throwaway worktree of <mydia-repo> at parity/relay/COMMIT and
#      applies parity/relay/replay.patch (the RELAY_UPSTREAM_* overrides),
#      failing if it no longer applies. Hex deps are not fetched: the worktree
#      links the deps of MYDIA_RELAY_DEPS (a checkout of the pin where `mix
#      deps.get` was done), and compiles into MYDIA_RELAY_REPLAY_CACHE;
#   3. migrates a SQLite file with the Elixir relay (Release.migrate) and
#      copies it to each side's data directory (relay.db, player_logs/,
#      backup/ beside it);
#   4. starts `parity relay-upstream` (recorded answers in
#      parity/relay/upstream, left port U, right port U+1), then both relays
#      with the same environment apart from PORT, SQLITE_DB_PATH, REDIS_URL
#      and the upstream port. Each relay gets its own throwaway redis-server:
#      both ignore the database number in REDIS_URL (Elixir's
#      parse_redis_url keeps host, port and password only, and so does
#      mydia-relay, R12), so two databases of one server would share a cache;
#   5. runs `parity replay --requests parity/replay/relay.toml`, then
#      `parity relay-state` on the two data directories and the upstream
#      counts;
#   6. stops everything and removes the worktree.
#
# Both relays run as production: MIX_ENV=prod for Elixir (`mix phx.server`),
# MYDIA_RELAY_ENV=prod for Rust, with dummy keys (TMDB_API_KEY=replay-tmdb,
# ...), dashboard credentials replay:replay-pass (Elixir), a stand-in for the
# dashboards' sign-in proxy (Rust) and a pepper. No request
# leaves the machine: every upstream is the fake one.
#
# Environment:
#   MYDIA_RELAY_DEPS          deps directory to link (default: the elixir-pin
#                             checkout under .superpowers, if present)
#   MYDIA_RELAY_REPLAY_CACHE  Elixir prod build (default:
#                             ~/.cache/mydia-rs-relay-replay)
#   MYDIA_RELAY_REPLAY_PORT   first of the 6 ports used (default PORT + 4):
#                             left relay, right relay, upstream left, right,
#                             Redis left, right
#   MYDIA_REPLAY_KEEP=1       keep the work directory (logs, data directories)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
[ $# -eq 1 ] || { echo "usage: $0 <mydia-repo>" >&2; exit 2; }
mydia=$(cd "$1" && pwd)
commit=$(tr -d '[:space:]' <"$root/parity/relay/COMMIT")
cache=${MYDIA_RELAY_REPLAY_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/mydia-rs-relay-replay}
deps=${MYDIA_RELAY_DEPS:-$root/.superpowers/sdd/2026-12-16-metadata-relay-rust/elixir-pin/metadata-relay/deps}
[ -d "$deps" ] || { echo "no Elixir deps at $deps (set MYDIA_RELAY_DEPS)" >&2; exit 1; }
deps=$(cd "$deps" && pwd)
base=${MYDIA_RELAY_REPLAY_PORT:-$((${PORT:?run in the dev shell} + 4))}
left_port=$base
right_port=$((base + 1))
up_port=$((base + 2))
redis_left=$((base + 4))
redis_right=$((base + 5))

work=$(mktemp -d)
wt="$work/mydia"
pids=()
cleanup() {
  set +e
  [ -z "${auth_pid:-}" ] || pids+=("$auth_pid")
  for pid in "${pids[@]}"; do
    kill -TERM -- "-$pid" 2>/dev/null
  done
  for pid in "${pids[@]}"; do
    wait "$pid" 2>/dev/null
  done
  if [ -d "$wt" ]; then
    git -C "$mydia" worktree remove --force "$wt" >/dev/null 2>&1
  fi
  git -C "$mydia" worktree prune
  if [ "${MYDIA_REPLAY_KEEP:-}" = 1 ]; then
    echo "kept $work" >&2
  else
    rm -rf "$work"
  fi
}
trap cleanup EXIT

for port in "$left_port" "$right_port" "$up_port" $((up_port + 1)) "$redis_left" "$redis_right"; do
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "port $port is already in use" >&2
    exit 1
  fi
done

# ---- 1. build ------------------------------------------------------------------
(cd "$root" && cargo build -q -p mydia-relay -p mydia-parity)
parity="$root/target/debug/parity"

# ---- 2. the patched Elixir relay ---------------------------------------------------
git -C "$mydia" worktree add --detach -q "$wt" "$commit"
if ! git -C "$wt" apply --check "$root/parity/relay/replay.patch"; then
  echo "parity/relay/replay.patch no longer applies at $commit" >&2
  exit 1
fi
git -C "$wt" apply "$root/parity/relay/replay.patch"
relay_src="$wt/metadata-relay"
ln -s "$deps" "$relay_src/deps"
mkdir -p "$cache"
mix_env=(MIX_ENV=prod MIX_BUILD_PATH="$cache/build-prod" HEX_OFFLINE=1)
echo "compiling the Elixir relay (prod)..."
if ! (cd "$relay_src" && env "${mix_env[@]}" mix compile >"$work/mix.log" 2>&1); then
  tail -n 40 "$work/mix.log" >&2
  MYDIA_REPLAY_KEEP=1
  exit 1
fi

# ---- 3. seed ---------------------------------------------------------------------
# What both relays share. Each side adds PORT, SQLITE_DB_PATH, REDIS_URL and
# its upstream URLs.
common=(
  TMDB_API_KEY=replay-tmdb TVDB_API_KEY=replay-tvdb SUBDL_API_KEY=replay-subdl
  RENDEZVOUS_MASTER_PEPPER=replay-pepper
  DASHBOARD_USERNAME=replay DASHBOARD_PASSWORD=replay-pass
  PHX_HOST=relay.replay.test PLAYER_LOGS_REPORT_BUDGET_BYTES=3000
)
seed="$work/seed/relay.db"
mkdir -p "$work/seed"
if ! (cd "$relay_src" && env "${mix_env[@]}" "${common[@]}" SQLITE_DB_PATH="$seed" \
  mix run --no-start -e 'MetadataRelay.Release.migrate()' >>"$work/mix.log" 2>&1); then
  tail -n 40 "$work/mix.log" >&2
  MYDIA_REPLAY_KEEP=1
  exit 1
fi
for side in left right; do
  mkdir -p "$work/$side"
  python3 -I - "$seed" "$work/$side/relay.db" <<'PY'
import sqlite3, sys
src = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
dst = sqlite3.connect(sys.argv[2])
src.backup(dst)
dst.close()
PY
done
for port in "$redis_left" "$redis_right"; do
  mkdir -p "$work/redis-$port"
  (cd "$work/redis-$port" && exec setsid redis-server --port "$port" --bind 127.0.0.1 \
    --save "" --appendonly no) >"$work/redis-$port.log" 2>&1 &
  pids+=($!)
done

# ---- 4. servers ------------------------------------------------------------------
(exec setsid "$parity" relay-upstream --port "$up_port" --dir "$root/parity/relay/upstream" \
  --counts-file "$work/counts.json") >"$work/upstream.log" 2>&1 &
pids+=($!)

# Rust's dashboards take a GitHub sign-in instead of basic auth. A stand-in for
# its proxy, on a free port, counts any cookie as a session.
(exec setsid python3 -I -c '
import http.server, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(202 if self.headers["cookie"] else 401)
        self.end_headers()
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
with open(sys.argv[1], "w") as f:
    print(server.server_port, file=f)
server.serve_forever()
' "$work/auth.port") >"$work/auth.log" 2>&1 &
auth_pid=$!
for _ in $(seq 1 100); do
  [ -s "$work/auth.port" ] && break
  sleep 0.1
done
auth_port=$(cat "$work/auth.port") || { cat "$work/auth.log" >&2; exit 1; }

upstream_env() {
  local u="http://127.0.0.1:$1"
  echo RELAY_UPSTREAM_TMDB_URL="$u/tmdb" RELAY_UPSTREAM_TVDB_URL="$u/tvdb" \
    RELAY_UPSTREAM_MUSICBRAINZ_URL="$u/musicbrainz" RELAY_UPSTREAM_COVERART_URL="$u/coverart" \
    RELAY_UPSTREAM_OPENLIBRARY_URL="$u/openlibrary" RELAY_UPSTREAM_SUBDL_API_URL="$u/subdl" \
    RELAY_UPSTREAM_SUBDL_DL_URL="$u/subdl-dl" \
    RELAY_UPSTREAM_GITHUB_URL="$u/github/repos/getmydia/mydia/releases"
}
side_env() { # side port upstream-port redis-port
  echo PORT="$2" SQLITE_DB_PATH="$work/$1/relay.db" \
    REDIS_URL="redis://127.0.0.1:$4" $(upstream_env "$3")
}

wait_port() { # port
  for _ in $(seq 1 100); do
    (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null && return 0
    sleep 0.1
  done
  return 1
}
for port in "$up_port" "$redis_left" "$redis_right"; do
  wait_port "$port" || { cat "$work"/*.log >&2; exit 1; }
done

# shellcheck disable=SC2046
(cd "$relay_src" && exec setsid env "${mix_env[@]}" "${common[@]}" \
  $(side_env left "$left_port" "$up_port" "$redis_left") mix phx.server) >"$work/elixir.log" 2>&1 &
pids+=($!)
# shellcheck disable=SC2046
(cd "$work/right" && exec setsid env "${common[@]}" MYDIA_RELAY_ENV=prod \
  DASHBOARD_AUTH_URL="http://127.0.0.1:$auth_port/oauth2/auth" \
  DASHBOARD_SIGN_IN_URL=http://auth.replay.test/oauth2/start \
  $(side_env right "$right_port" $((up_port + 1)) "$redis_right") "$root/target/debug/mydia-relay") \
  >"$work/rust.log" 2>&1 &
pids+=($!)

wait_up() { # port log pid
  for _ in $(seq 1 300); do
    if ! kill -0 "$3" 2>/dev/null; then
      echo "relay on port $1 exited; log: $2" >&2
      tail -n 40 "$2" >&2
      MYDIA_REPLAY_KEEP=1
      return 1
    fi
    curl -fsS -o /dev/null "http://127.0.0.1:$1/health" 2>/dev/null && return 0
    sleep 0.5
  done
  echo "relay on port $1 did not come up; log: $2" >&2
  tail -n 40 "$2" >&2
  MYDIA_REPLAY_KEEP=1
  return 1
}
wait_up "$left_port" "$work/elixir.log" "${pids[3]}"
wait_up "$right_port" "$work/rust.log" "${pids[4]}"
# Boot traffic (the TVDB login, the GitHub releases read) is not compared.
sleep 1
curl -fsS -X POST -o /dev/null "http://127.0.0.1:$up_port/__reset"

# ---- 5. replay ---------------------------------------------------------------------
status=0
"$parity" replay --left "http://127.0.0.1:$left_port" --right "http://127.0.0.1:$right_port" \
  --requests "$root/parity/replay/relay.toml" --documents-root "$root" \
  --keys-dir "$root/parity/relay/keys" --basic-auth replay:replay-pass || status=$?
# Let fire-and-forget work (feedback mail, ingest bookkeeping) settle.
sleep 1
"$parity" relay-state "$work/left" "$work/right" --upstream "http://127.0.0.1:$up_port" \
  --config "$root/parity/relay/state.toml" || status=$?
if [ "$status" -ne 0 ]; then
  MYDIA_REPLAY_KEEP=1
fi
exit "$status"
