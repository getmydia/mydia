#!/usr/bin/env bash
# Boot a built image the way a user runs it and check that it works: the
# server answers on both ports, serves the SPA and the web player, survives a
# restart on the same volumes, its CLI and bundled tools run, and nothing is
# written outside the volumes. Then the same for an install without secret keys,
# whose container is replaced.
#
# The containers run on an internal Docker network, so the server under test,
# whose defaults name the live metadata relay and p2p relays, reaches none.
#
# Usage: scripts/docker-smoke.sh <image> [sqlite database to start from]
set -euo pipefail

image="${1:?usage: $0 <image> [database]}"
database="${2:-}"
name="mydia-smoke-$$"
keyless_volume="$name-config"

cleanup() {
  status=$?
  if [ "$status" -ne 0 ]; then
    echo "── container log ──" >&2
    docker logs "$name" 2>&1 | tail -n 80 >&2 || true
  fi
  docker rm -f -v "$name" >/dev/null 2>&1 || true
  docker volume rm "$keyless_volume" >/dev/null 2>&1 || true
  docker network rm "$name" >/dev/null 2>&1 || true
  rm -f "${jar:-}" "${config:-}"
  exit "$status"
}
trap cleanup EXIT

docker network create --internal "$name" >/dev/null
docker create --name "$name" --network "$name" \
  -e PUID=1234 -e PGID=1234 -e TZ=Europe/Paris \
  -e SECRET_KEY="$(head -c 48 /dev/urandom | base64 -w0)" \
  -e JWT_SECRET_KEY="$(head -c 48 /dev/urandom | base64 -w0)" \
  "$image" >/dev/null
if [ -n "$database" ]; then
  docker cp -q "$database" "$name:/config/mydia.db"
fi

wait_healthy() {
  # An internal network publishes no ports; this machine reaches the address.
  local address
  address="$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$name")"
  http="http://$address:4000"
  https="https://$address:4443"
  for _ in $(seq 60); do
    curl -sf "$http/health" >/dev/null && return 0
    [ "$(docker inspect -f '{{.State.Running}}' "$name")" = true ] || break
    sleep 1
  done
  echo "FAIL: /health did not answer" >&2
  return 1
}

check() {
  local label="$1"
  shift
  if "$@"; then echo "ok   $label"; else echo "FAIL $label" >&2; return 1; fi
}
jar="$(mktemp)"
# Ask as a browser does: the server sends its pages only to a client that
# accepts HTML. Read to the end: grep -q closes the pipe at the first match, and
# curl then fails whenever it still had something to write.
page_has() { curl -sfkL -b "$jar" -H 'Accept: text/html' "$1" | grep -e "$2" >/dev/null; }
sign_in() {
  curl -sf -o /dev/null -c "$jar" -H "Origin: $http" \
    -d "user[username]=smoke" -d "user[password]=smoke-password-123" "$http/auth/local/login" &&
    grep -q mydia_session "$jar"
}
in_container() { docker exec "$name" "$@" >/dev/null; }

docker start "$name" >/dev/null
wait_healthy
offline() { ! in_container curl -s -m 3 https://1.1.1.1; }
check "the internet is out of reach" offline
check "HTTPS answers" curl -sfk -o /dev/null "$https/health"
check "the admin SPA is the real build" page_has "$http/" 'id="root"'
if curl -sf "$http/assets/placeholder.js" -o /dev/null; then
  echo "FAIL the image embeds the placeholder SPA" >&2
  exit 1
fi
# Plugin pages link this name.
themes_plugins() { curl -sf "$http/assets/css/app.css" | grep -e '--color-base-content' >/dev/null; }
check "plugin pages get the app stylesheet" themes_plugins
check "the CLI creates a user" in_container mydia-cli user add smoke@test.local smoke --password=smoke-password-123 --role=admin
check "that user can sign in" sign_in
check "the web player is served" page_has "$http/player/" 'flutter_bootstrap.js'
check "the built-in torrent client runs" in_container pidof rqbit
for tool in ffmpeg ffprobe fpcalc; do check "$tool runs" in_container su-exec mydia "$tool" -version; done
for tool in rqbit sqlite3; do check "$tool runs" in_container su-exec mydia "$tool" --version; done
check "the server runs as PUID" test "$(docker exec "$name" sh -c 'stat -c %u /proc/$(pgrep -o -f "bin/mydia serve")')" = 1234

config="$(mktemp)"
printf 'library_paths:\n  - path: /media/smoke-movies\n    type: movies\n' >"$config"
docker cp -q "$config" "$name:/config/config.yml"
docker restart "$name" >/dev/null
wait_healthy
echo "ok   restarts on its volumes"
yaml_path_listed() { curl -sf -b "$jar" "$http/api/v1/settings/library-paths" | grep -e /media/smoke-movies >/dev/null; }
check "/config/config.yml is read" yaml_path_listed

# Whatever the server wrote must be on a volume, or an image update loses it.
stray="$(docker diff "$name" | grep '^A' |
  grep -vE '^A /(tmp|run|proc|dev|sys)(/|$)|^A /etc/(timezone|localtime|passwd-|group-|shadow-|\.pwd\.lock|subuid|subgid)|^A /home/mydia(/\.cache(/(mesa_shader_cache|com\.rqbit\.dht).*)?)?$|^A /(config|data|media)$' || true)"
if [ -n "$stray" ]; then
  echo "FAIL files written outside the volumes:" >&2
  echo "$stray" >&2
  exit 1
fi
echo "ok   nothing written outside the volumes"

# An open browser tab holds an event stream. Docker kills a server that waits
# for it, and every image update would then be an unclean stop.
curl -sN -b "$jar" -o /dev/null "$http/api/v1/events?topics=download.updated" &
sleep 1
docker stop "$name" >/dev/null
check "stops cleanly with a browser connected" test "$(docker inspect -f '{{.State.ExitCode}}' "$name")" = 0

# A new install without secret keys creates them on the /config volume. They, and
# with them its sign-ins, survive a new container that runs as another user.
docker rm -v "$name" >/dev/null
keyless() {
  docker run -d --name "$name" --network "$name" \
    -v "$keyless_volume:/config" -e PUID="$1" -e PGID="$1" "$image" >/dev/null
  wait_healthy
}
signed_in() { curl -sf -o /dev/null -b "$jar" "$http/api/v1/accounts/me"; }
keyless 1234
: >"$jar"
check "starts without secret keys" in_container mydia-cli user add smoke@test.local smoke --password=smoke-password-123 --role=admin
check "a user can sign in with the generated keys" sign_in
check "the session is accepted" signed_in
docker rm -f -v "$name" >/dev/null
keyless 2345
check "the session outlives the container" signed_in
check "the generated keys are private" test "$(docker exec "$name" stat -c '%a %u' /config/secrets.json)" = "600 2345"
echo "Smoke test passed: $image"
