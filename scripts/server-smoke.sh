#!/usr/bin/env bash
# Run a release build of the server the way a user does: it starts on an empty
# data directory and serves the admin UI and the web player it embeds. Runs on
# Linux, macOS and Windows (Git Bash). The server gets a closed port for the
# metadata relay and as its proxy, so it reaches no live service.
#
# Usage: scripts/server-smoke.sh <binary>
set -euo pipefail

binary="${1:?usage: $0 <binary>}"
server="$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")"
work="$(mktemp -d)"
# A native Windows program does not know Git Bash's paths.
data="$work/data"
if command -v cygpath >/dev/null; then data="$(cygpath -m "$data")"; fi
pid=""

cleanup() {
  status=$?
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  if [ "$status" -ne 0 ] && [ -f "$work/server.log" ]; then
    echo "── server log ──" >&2
    tail -n 80 "$work/server.log" >&2
  fi
  # Windows can hold a file for a moment after the process is gone.
  rm -rf "${work:?}" 2>/dev/null || true
  exit "$status"
}
trap cleanup EXIT

port="${SMOKE_PORT:-43117}"
url="http://127.0.0.1:$port"

secret() { head -c 48 /dev/urandom | base64 | tr -d '\n'; }

# From another directory, so nothing can come from the checkout.
cd "$work"
env -u MYDIA_PLAYER_WEB_DIR -u MYDIA_GENERATED_DIR -u DATABASE_URL -u DATABASE_TYPE \
  PORT="$port" HTTPS_PORT="$((port + 1))" DATABASE_PATH="$data/mydia.db" \
  ENABLE_REMOTE_ACCESS=false \
  METADATA_RELAY_URL="http://127.0.0.1:9" MYDIA_PROXY_URL="http://127.0.0.1:9" \
  SECRET_KEY="$(secret)" \
  JWT_SECRET_KEY="$(secret)" \
  "$server" --data-dir "$data" serve >"$work/server.log" 2>&1 &
pid=$!

for _ in $(seq 60); do
  curl -sf -o /dev/null "$url/health" && break
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "FAIL: the server exited" >&2
    exit 1
  fi
  sleep 1
done

check() {
  local label="$1"
  shift
  if "$@"; then echo "ok   $label"; else echo "FAIL $label" >&2; exit 1; fi
}
# Read to the end: a closed pipe would fail curl.
page_has() { curl -sfL -H 'Accept: text/html' "$url$1" | grep -e "$2" >/dev/null; }

check "/health answers" curl -sf -o /dev/null "$url/health"
check "the admin UI is embedded" page_has / 'id="root"'
check "the web player is embedded" page_has /player/flutter_bootstrap.js flutter
