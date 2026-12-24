#!/usr/bin/env bash
# Unpack a Linux server archive and run it the way a user does: it starts on an
# empty data directory and serves the admin UI and the web player beside it.
#
# Usage: scripts/server-archive-smoke.sh <mydia-server-linux-*.tar.gz>
set -euo pipefail

archive="${1:?usage: $0 <archive>}"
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
  rm -rf "${work:?}"
  exit "$status"
}
trap cleanup EXIT

tar -C "$work" -xzf "$archive"
server="$(cd "$work"/mydia-server-*/ && pwd)"
port="${SMOKE_PORT:-43117}"
url="http://127.0.0.1:$port"

# From another directory and through a link, so nothing depends on either.
ln -s "$server/mydia" "$work/mydia"
cd "$work"
env -u MYDIA_PLAYER_WEB_DIR -u MYDIA_GENERATED_DIR -u DATABASE_URL -u DATABASE_TYPE \
  PORT="$port" HTTPS_PORT="$((port + 1))" DATABASE_PATH="$work/data/mydia.db" \
  ENABLE_REMOTE_ACCESS=false \
  SECRET_KEY_BASE="$(head -c 48 /dev/urandom | base64 -w0)" \
  GUARDIAN_SECRET_KEY="$(head -c 48 /dev/urandom | base64 -w0)" \
  "$work/mydia" --data-dir "$work/data" serve >"$work/server.log" 2>&1 &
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
check "the web player is served" curl -sf -o /dev/null "$url/player/flutter_bootstrap.js"
