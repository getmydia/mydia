#!/usr/bin/env bash
# Check a server binary before a release ships it: it reports the version and
# commit it was built from, boots on an empty data directory, answers /health
# and serves the real SPA. Runs on Linux, macOS and Windows (Git Bash).
#
# Usage: scripts/server-smoke.sh <binary> <version> <commit sha>
set -euo pipefail

binary="${1:?usage: $0 <binary> <version> <commit>}"
version="${2:?usage: $0 <binary> <version> <commit>}"
commit="${3:?usage: $0 <binary> <version> <commit>}"

fail() {
  echo "::error::$(basename "$binary"): $*" >&2
  exit 1
}

work="$(mktemp -d)"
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
  # Windows can hold the database open for a moment after the kill.
  rm -rf "$work" 2>/dev/null || true
  exit "$status"
}
trap cleanup EXIT

printed="$("$binary" --version | tr -d '\r')"
expected="mydia ${version}*${commit:0:7}"
[ "$printed" = "$expected" ] || fail "--version printed '$printed', expected '$expected'"
echo "ok   $printed"

"$binary" openapi > "$work/openapi.json"
api_version="$(jq -r '.info.version' "$work/openapi.json" | tr -d '\r')"
[ "$api_version" = "$version" ] || fail "OpenAPI info.version is '$api_version', expected '$version'"
echo "ok   OpenAPI version"

# A native Windows program needs C:/ paths; elsewhere the path is already native.
data="$work/data"
mkdir -p "$data"
if command -v cygpath >/dev/null; then data="$(cygpath -m "$data")"; fi
port="${SMOKE_PORT:-43117}"
url="http://127.0.0.1:$port"
if curl -s -o /dev/null "$url/health"; then fail "port $port is already in use"; fi

# Remote access and the player's HTTPS listener are off: this checks the
# binary, not the network it runs on.
env MYDIA_DATA_DIR="$data" \
  MYDIA_GENERATED_DIR="$data/generated" \
  DATABASE_PATH="$data/mydia.db" \
  GUARDIAN_SECRET_KEY="$(openssl rand -hex 32)" \
  SECRET_KEY_BASE="$(openssl rand -hex 64)" \
  PHX_IP=127.0.0.1 PORT="$port" \
  ENABLE_PLAYER=false ENABLE_REMOTE_ACCESS=false \
  "$binary" serve > "$work/server.log" 2>&1 &
pid=$!

healthy=false
for _ in $(seq 60); do
  if curl -sf -o /dev/null "$url/health"; then healthy=true; break; fi
  kill -0 "$pid" 2>/dev/null || fail "the server exited during boot"
  sleep 1
done
[ "$healthy" = true ] || fail "/health did not answer within 60 seconds"
echo "ok   /health answers"

# The server sends its pages only to a client that accepts HTML.
curl -sf -H 'Accept: text/html' "$url/" > "$work/index.html" || fail "/ did not answer"
grep -q 'id="root"' "$work/index.html" || fail "/ is not the SPA"
if curl -sf -o /dev/null "$url/assets/placeholder.js"; then fail "the placeholder SPA is embedded"; fi
echo "ok   serves the SPA"
