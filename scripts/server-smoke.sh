#!/usr/bin/env bash
# Run a release build of the server the way a user does: it starts on an empty
# data directory, serves the admin UI and the web player it embeds, and runs a
# plugin (macOS kills a signed build that may not run compiled code). Runs on
# Linux, macOS and Windows (Git Bash). The server gets a closed port for the
# metadata relay and as its proxy, so it reaches no live service.
#
# Usage: scripts/server-smoke.sh <binary>
set -euo pipefail

binary="${1:?usage: $0 <binary>}"
server="$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")"
fixture="$(cd "$(dirname "$0")/.." && pwd)/crates/features/plugins/tests/fixtures/page_fixture.wasm"
work="$(mktemp -d)"
# A native Windows program does not know Git Bash's paths.
data="$work/data"
manifest="$work/plugin.json"
if command -v cygpath >/dev/null; then
  data="$(cygpath -m "$data")"
  manifest="$(cygpath -m "$manifest")"
  fixture="$(cygpath -m "$fixture")"
fi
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

# CI runners have more than a user's machine. On a Mac, only the programs Apple
# ships, not Homebrew's; on Linux, no CA certificates, as without the
# ca-certificates package.
machine=()
case "$(uname -s)" in
  Darwin) machine=(PATH=/usr/bin:/bin:/usr/sbin:/sbin) ;;
  Linux) machine=(SSL_CERT_FILE=/nonexistent SSL_CERT_DIR=/nonexistent) ;;
esac

secret() { head -c 48 /dev/urandom | base64 | tr -d '\n'; }

# From another directory, so nothing can come from the checkout.
cd "$work"
env -u MYDIA_PLAYER_WEB_DIR -u GENERATED_DIR -u MYDIA_GENERATED_DIR -u DATABASE_URL -u DATABASE_TYPE \
  ${machine[@]+"${machine[@]}"} \
  PORT="$port" HTTPS_PORT="$((port + 1))" DATABASE_PATH="$data/mydia.db" \
  ENABLE_REMOTE_ACCESS=false \
  METADATA_RELAY_URL="http://127.0.0.1:9" PROXY_URL="http://127.0.0.1:9" \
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
serves_wasm() {
  local type
  type="$(curl -sf -o /dev/null -w '%{content_type}' "$url$1")" || return 1
  [ "$type" = application/wasm ]
}

check "/health answers" curl -sf -o /dev/null "$url/health"
check "HTTPS answers" curl -skf -o /dev/null "https://127.0.0.1:$((port + 1))/health"
check "the admin UI is embedded" page_has / 'id="root"'
check "the web player is embedded" page_has /player/flutter_bootstrap.js flutter
check "the web player loads CanvasKit from the server" \
  page_has /player/flutter_bootstrap.js '"useLocalCanvasKit":true'
# A missing file redirects to the sign-in page, so look at the type.
check "CanvasKit is embedded" serves_wasm /player/canvaskit/canvaskit.wasm

# The fixture answers every path it does not know with "no route", so that
# answer is its own compiled code running.
plugin_runs() {
  local account='{"username":"smoke","password":"smoke-password-1","password_mode":"custom"}'
  local json='content-type: application/json' jar="$work/cookies" token
  printf '%s' '{"slug":"smoke","name":"Smoke","version":"1.0.0","description":"Smoke test.","author":"Mydia","capabilities":{"surfaces:page":true},"page":{"title":"Smoke","icon":"hero-film"}}' >"$work/plugin.json"
  DATABASE_PATH="$data/mydia.db" "$server" --data-dir "$data" \
    plugin install "$fixture" "$manifest" --approve || return 1
  curl -sf -o /dev/null -H "$json" -d "$account" "$url/api/v1/accounts/setup" || return 1
  curl -sf -o /dev/null -c "$jar" -H "$json" -d "$account" "$url/api/v1/accounts/session" || return 1
  token="$(curl -sf -b "$jar" -H 'x-mydia-csrf: 1' -X POST \
    "$url/api/v1/plugins/smoke/page-session" | sed -n 's/.*"frame_token":"\([^"]*\)".*/\1/p')"
  curl -s "$url/plugins/smoke/app/?frame_token=$token" | grep 'no route' >/dev/null
}
check "a plugin runs" plugin_runs
check "the server is still running" kill -0 "$pid"
