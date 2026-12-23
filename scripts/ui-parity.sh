#!/usr/bin/env bash
# Differential visual parity run against the Elixir mydia UI.
#
# Usage:
#   scripts/ui-parity.sh [options]
#
# Options:
#   --live                 start Elixir and SPA together; compare directly
#   --refresh-baselines    recapture Elixir baselines for selected screens
#   --slice <batch>        restrict to a catalog slice
#   --screen <id>          restrict to one screen id
#   --seed <full|empty|fresh> restrict to one seed
#   --out-dir <dir>        artifact parent directory
#   --no-build             skip pnpm build and cargo build
#   --keep                 keep work directory, logs, databases
#   --elixir <path>        Elixir checkout (default ../mydia)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
target_dir=${MYDIA_UI_TARGET_DIR:-$root/target}
case "$target_dir" in /*) ;; *) target_dir="$root/$target_dir" ;; esac
mydia_arg=${MYDIA_ELIXIR:-$root/../mydia}
ui_cache=${MYDIA_UI_CACHE:-$HOME/.cache/mydia-rs-ui}
elixir_build=${MYDIA_ELIXIR_BUILD_PATH:-${MYDIA_REPLAY_CACHE:-$HOME/.cache/mydia-rs-replay}/build-sqlite}
seed_script="$root/parity/elixir/ui-seed.exs"
runner="$root/web/visual/run.mjs"
baselines="$ui_cache/baselines"
seeds_cache="$ui_cache/seeds"

live=false
refresh=false
no_build=false
keep=false
slice=""
screen=""
seed_filter=""
out_base=""

while [ $# -gt 0 ]; do
  case "$1" in
    --live) live=true; shift ;;
    --refresh-baselines) refresh=true; shift ;;
    --no-build) no_build=true; shift ;;
    --keep) keep=true; shift ;;
    --slice) slice=${2:-}; shift 2 ;;
    --screen) screen=${2:-}; shift 2 ;;
    --seed) seed_filter=${2:-}; shift 2 ;;
    --out-dir) out_base=${2:-}; shift 2 ;;
    --elixir) mydia_arg=${2:-}; shift 2 ;;
    --all) shift ;;
    -h|--help)
      sed -n '2,18p' "$0"
      exit 0
      ;;
    *)
      echo "unknown option: $1" >&2
      exit 2
      ;;
  esac
done

mydia=$(cd "$mydia_arg" && pwd)
elixir_bin=${MYDIA_ELIXIR_PATH:-$mydia/.devenv/profile/bin}

if [ ! -f "$mydia/mix.exs" ]; then
  echo "Elixir mydia checkout not found at $mydia" >&2
  exit 1
fi
if [ ! -x "$elixir_bin/mix" ] && ! command -v mix >/dev/null 2>&1; then
  echo "mix not found; set MYDIA_ELIXIR_PATH or check $mydia/.devenv/profile/bin" >&2
  exit 1
fi

baseline_commit=$(sed -n 's/^mydia_commit = "\(.*\)"$/\1/p' "$root/crates/kernel/db/baseline/BASELINE.toml")
mydia_head=$(git -C "$mydia" rev-parse HEAD)
if [ "$(git -C "$mydia" rev-parse "$baseline_commit^{commit}" 2>/dev/null || true)" != "$mydia_head" ]; then
  echo "warning: $mydia is at $mydia_head, not baseline commit $baseline_commit" >&2
fi
if [ -f "$mydia/assets/css/app.css" ] && [ -f "$mydia/priv/static/assets/css/app.css" ] \
  && [ "$mydia/assets/css/app.css" -nt "$mydia/priv/static/assets/css/app.css" ]; then
  echo "warning: Elixir compiled assets may be stale; run (cd $mydia && mix assets.build) before parity captures" >&2
fi
if [ -f "$mydia/priv/static/assets/css/app.css" ] && [ -f "$mydia/priv/static/assets/js/app.js" ]; then
  elixir_assets_revision=$(sha256sum "$mydia/priv/static/assets/css/app.css" "$mydia/priv/static/assets/js/app.js" | sha256sum | awk '{print substr($1, 1, 24)}')
else
  elixir_assets_revision="missing"
fi

filter_args=()
[ -n "$slice" ] && filter_args+=(--slice "$slice")
[ -n "$screen" ] && filter_args+=(--screen "$screen")

seed_revision() {
  local kind=$1
  printf '%s\n%s\n' "$baseline_commit" "$kind" | cat - "$seed_script" | sha256sum | awk '{print substr($1, 1, 24)}'
}

if [ -z "${PLAYWRIGHT_BROWSERS_PATH:-}" ] && [ -z "${MYDIA_E2E_CHROMIUM:-}" ]; then
  for candidate in \
    "${CHROME_PATH:-}" \
    "$mydia/.devenv/profile/bin/chromium" \
    "$(command -v chromium 2>/dev/null || true)" \
    "$(command -v chromium-browser 2>/dev/null || true)"; do
    if [ -n "$candidate" ] && [ -x "$candidate" ]; then
      export MYDIA_E2E_CHROMIUM="$candidate"
      break
    fi
  done
fi

# Resolve the seeds that the selected catalog screens need.
if [ -n "$seed_filter" ]; then
  seed_list=("$seed_filter")
else
  seeds_json=$(node "$runner" --list-seeds "${filter_args[@]}")
  mapfile -t seed_list < <(python3 -c 'import json,sys; [print(x) for x in json.load(sys.stdin)]' <<<"$seeds_json")
fi

if [ ${#seed_list[@]} -eq 0 ]; then
  echo "no catalog screens selected"
  exit 0
fi

run_ts=$(date +%Y%m%d-%H%M%S)
[ -n "$out_base" ] || out_base="$root/web/visual/out/$run_ts"

if [ "$no_build" = false ]; then
  echo "building SPA and Rust server..."
  pnpm -C "$root/web" build
  cargo build -q -p mydia-server --manifest-path "$root/Cargo.toml"
fi

work=""
pids=()

stop_servers() {
  local pid
  for pid in "${pids[@]:-}"; do
    kill -TERM -- "-$pid" 2>/dev/null || true
  done
  for pid in "${pids[@]:-}"; do
    wait "$pid" 2>/dev/null || true
  done
  pids=()
}

cleanup() {
  stop_servers
  if [ -n "$work" ] && [ -d "$work" ]; then
    if [ "$keep" = true ]; then
      echo "kept work directory: $work" >&2
    else
      rm -rf "$work"
    fi
  fi
  work=""
}
trap cleanup EXIT

run_seed() {
  local kind=$1
  local revision
  revision=$(seed_revision "$kind")
  local seed_db="$seeds_cache/$revision.db"
  local seed_ids="$seeds_cache/$revision.json"

  if [ ! -f "$seed_db" ] || [ ! -f "$seed_ids" ]; then
    echo "seeding Elixir database ($kind)..."
    mkdir -p "$seeds_cache"
    local partition="uip$$$RANDOM$RANDOM"
    local partition_db="$mydia/mydia_test$partition.db"
    local ids_tmp
    ids_tmp=$(mktemp)
    rm -f "$partition_db" "$partition_db-wal" "$partition_db-shm"
    if ! (cd "$mydia" && env MIX_ENV=test PATH="$elixir_bin:$PATH" \
      UI_SEED_DB="$partition_db" mix run --no-start "$seed_script" migrate) >"$ui_cache/seed-migrate.log" 2>&1; then
      echo "Elixir migrate failed; see $ui_cache/seed-migrate.log" >&2
      tail -n 40 "$ui_cache/seed-migrate.log" >&2
      rm -f "$partition_db" "$partition_db-wal" "$partition_db-shm" "$ids_tmp"
      exit 1
    fi
    if ! (cd "$mydia" && env MIX_ENV=test MIX_TEST_PARTITION="$partition" PATH="$elixir_bin:$PATH" \
      UI_SEED_OUT="$ids_tmp" mix run "$seed_script" seed "$kind") >"$ui_cache/seed-$kind.log" 2>&1; then
      echo "Elixir seed failed; see $ui_cache/seed-$kind.log" >&2
      tail -n 60 "$ui_cache/seed-$kind.log" >&2
      rm -f "$partition_db" "$partition_db-wal" "$partition_db-shm" "$ids_tmp"
      exit 1
    fi
    if [ ! -s "$ids_tmp" ]; then
      echo "Elixir seed produced no IDs" >&2
      rm -f "$partition_db" "$partition_db-wal" "$partition_db-shm" "$ids_tmp"
      exit 1
    fi
    python3 - "$partition_db" "$seed_db" <<'PY'
import sqlite3, sys
src = sqlite3.connect(sys.argv[1])
dst = sqlite3.connect(sys.argv[2])
src.backup(dst)
dst.close()
src.close()
PY
    cp "$ids_tmp" "$seed_ids"
    rm -f "$partition_db" "$partition_db-wal" "$partition_db-shm" "$ids_tmp"
  fi

  local seed_out="$out_base/$kind"
  mkdir -p "$seed_out"

  local need_elixir=false
  if [ "$live" = true ] || [ "$refresh" = true ]; then
    need_elixir=true
  elif ! node "$runner" --seed "$kind" --check-baseline \
      --baseline-dir="$baselines" --elixir-commit="$baseline_commit" \
      --seed-revision="$revision" --assets-revision="$elixir_assets_revision" "${filter_args[@]}" >/dev/null 2>&1; then
    need_elixir=true
  fi

  work=$(mktemp -d)
  pids=()

  local elixir_port=0 rust_port=0 https_port=0
  read -r elixir_port https_port rust_port < <(python3 - <<'PY'
import socket
socks = []
ports = []
for _ in range(3):
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    ports.append(s.getsockname()[1])
    socks.append(s)
for s in socks:
    s.close()
print(*ports)
PY
)

  copy_db() {
    python3 - "$1" "$2" <<'PY'
import sqlite3, sys
src = sqlite3.connect(sys.argv[1])
dst = sqlite3.connect(sys.argv[2])
src.backup(dst)
dst.close()
src.close()
PY
  }
  copy_db "$seed_db" "$work/rust.db"
  [ "$need_elixir" = true ] && copy_db "$seed_db" "$work/elixir.db"

  local secret64
  secret64=$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')
  local secret32
  secret32=$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')

  mkdir -p "$work/rust-data" "$work/torrent-state"
  (
    cd "$work"
    exec setsid env HOST=127.0.0.1 PORT="$rust_port" DATABASE_PATH="$work/rust.db" \
      GUARDIAN_SECRET_KEY="$secret32" SECRET_KEY_BASE="$secret64" \
      MYDIA_DATA_DIR="$work/rust-data" ENABLE_REMOTE_ACCESS=false ENABLE_PLAYER=true \
      METADATA_RELAY_URL="http://127.0.0.1:9" MYDIA_TORRENT_STATE_PATH="$work/torrent-state" \
      "$target_dir/debug/mydia" serve
  ) >"$work/rust.log" 2>&1 &
  pids+=($!)

  if [ "$need_elixir" = true ]; then
    mkdir -p "$work/elixir-data"
    (
      cd "$mydia"
      exec setsid env MIX_ENV=prod MIX_BUILD_PATH="$elixir_build" PATH="$elixir_bin:$PATH" \
        SECRET_KEY_BASE="$secret64" GUARDIAN_SECRET_KEY="$secret32" \
        ENABLE_PLAYER=true ENABLE_REMOTE_ACCESS=false PUBLIC_IP_ENABLED=false \
        LOG_LEVEL=warning MYDIA_PREBUILT_NIFS=1 MYDIA_DATA_DIR="$work/elixir-data" \
        METADATA_RELAY_URL="http://127.0.0.1:9" MYDIA_TORRENT_STATE_PATH="$work/torrent-state" \
        P2P_KEYPAIR_PATH="$work/elixir-data/p2p_keypair.bin" DATABASE_PATH="$work/elixir.db" \
        HOST=127.0.0.1 PHX_HOST=127.0.0.1 PHX_CHECK_ORIGIN=false PHX_IP=127.0.0.1 PHX_SERVER=true PORT="$elixir_port" HTTPS_PORT="$https_port" \
        mix phx.server
    ) >"$work/elixir.log" 2>&1 &
    pids+=($!)
  fi

  wait_up() {
    local port=$1 path=$2 pid=$3 log=$4
    for _ in $(seq 1 180); do
      if ! kill -0 "$pid" 2>/dev/null; then
        echo "server for port $port exited; log: $log" >&2
        tail -n 60 "$log" >&2
        return 1
      fi
      if curl -fsS -o /dev/null "http://127.0.0.1:$port$path" 2>/dev/null; then
        return 0
      fi
      sleep 0.5
    done
    echo "server on port $port did not come up; log: $log" >&2
    tail -n 60 "$log" >&2
    return 1
  }
  wait_up "$rust_port" "/api/v1/health" "${pids[0]}" "$work/rust.log"
  if [ "$need_elixir" = true ]; then
    wait_up "$elixir_port" "/health" "${pids[1]}" "$work/elixir.log"
  fi

  local runner_args=(
    --seed "$kind"
    --spa-url "http://127.0.0.1:$rust_port"
    --ids "$seed_ids"
    --out-dir "$seed_out"
    --run-id "$run_ts-$kind"
    --baseline-dir "$baselines"
    --elixir-commit "$baseline_commit"
    --seed-revision "$revision"
    --assets-revision "$elixir_assets_revision"
  )
  if [ "$need_elixir" = true ]; then
    runner_args+=(--elixir-url "http://127.0.0.1:$elixir_port" --write-baseline)
  fi
  if [ ${#filter_args[@]} -gt 0 ]; then
    runner_args+=("${filter_args[@]}")
  fi

  set +e
  node "$runner" "${runner_args[@]}"
  status=$?
  set -e
  stop_servers
  cleanup
  return $status
}

overall=0
for kind in "${seed_list[@]}"; do
  if ! run_seed "$kind"; then
    overall=1
  fi
done

exit "$overall"
