#!/usr/bin/env bash
# Seeds a fresh Jellyfin for the player E2E (integration_test/
# jellyfin_playback_test.dart): one movie a desktop player decodes but an
# h264-only profile cannot, and a user to sign in as.
#
#   JELLYFIN_URL         the server, e.g. http://localhost:8096
#   JELLYFIN_USER        the admin user the wizard creates
#   JELLYFIN_PASSWORD    its password
#   JELLYFIN_MEDIA_DIR   where the movie is written (on this machine)
#   JELLYFIN_LIBRARY_DIR the same folder as the server sees it (defaults to
#                        JELLYFIN_MEDIA_DIR; differs when it runs in Docker)
#
# The movie is HEVC Main 10 with two EAC3 5.1 tracks (Italian default,
# English) and an embedded English SubRip track, in Matroska. Before #1585
# a player with no Mydia source sent Jellyfin's PlaybackInfo an h264/aac
# profile, so Jellyfin refused direct play and remux and transcoded it.
#
# Exits 0 once Jellyfin lists the movie with both audio tracks probed.
set -euo pipefail

: "${JELLYFIN_URL:?}" "${JELLYFIN_USER:?}" "${JELLYFIN_PASSWORD:?}" "${JELLYFIN_MEDIA_DIR:?}"
LIBRARY_DIR="${JELLYFIN_LIBRARY_DIR:-$JELLYFIN_MEDIA_DIR}"
AUTH='MediaBrowser Client="mydia-e2e", Device="seed", DeviceId="mydia-e2e-seed", Version="1"'

movie_dir="$JELLYFIN_MEDIA_DIR/Harbor Lights (2001)"
movie="$movie_dir/Harbor Lights (2001).mkv"
if [ ! -s "$movie" ]; then
  mkdir -p "$movie_dir"
  srt="$(mktemp --suffix=.srt)"
  printf '1\n00:00:00,000 --> 00:00:10,000\nMydia embedded subtitle check\n' > "$srt"
  ffmpeg -hide_banner -loglevel error -y \
    -f lavfi -i testsrc2=size=1280x720:rate=24:duration=10 \
    -f lavfi -i sine=frequency=440:duration=10 \
    -f lavfi -i sine=frequency=660:duration=10 \
    -i "$srt" \
    -map 0:v -map 1:a -map 2:a -map 3:s \
    -c:v libx265 -pix_fmt yuv420p10le -preset ultrafast -x265-params log-level=error \
    -c:a eac3 -b:a 192k -ac 6 -c:s srt \
    -metadata:s:a:0 language=ita -metadata:s:a:1 language=eng \
    -metadata:s:s:0 language=eng -disposition:a:0 default \
    "$movie"
  rm -f "$srt"
fi

api() { # method path [json]
  curl -sf -X "$1" "$JELLYFIN_URL$2" -H "Authorization: $AUTH${TOKEN:+, Token=\"$TOKEN\"}" \
    -H 'Content-Type: application/json' ${3:+--data "$3"}
}

echo "[seed-jellyfin] waiting for $JELLYFIN_URL"
info=
for _ in $(seq 1 120); do
  info="$(curl -sf "$JELLYFIN_URL/System/Info/Public" || true)"
  [ -n "$info" ] && break
  sleep 1
done
[ -n "$info" ] || { echo "[seed-jellyfin] no answer from $JELLYFIN_URL" >&2; exit 1; }

TOKEN=
if [ "$(jq -r '.StartupWizardCompleted' <<<"$info")" != "true" ]; then
  echo "[seed-jellyfin] running the startup wizard"
  # The wizard's endpoints answer 503 for a moment after /System/Info/Public
  # does, while the server finishes starting.
  for _ in $(seq 1 60); do
    api POST /Startup/Configuration \
      '{"UICulture":"en-US","MetadataCountryCode":"US","PreferredMetadataLanguage":"en"}' \
      >/dev/null && break
    sleep 1
  done
  api GET /Startup/User >/dev/null
  api POST /Startup/User \
    "$(jq -nc --arg n "$JELLYFIN_USER" --arg p "$JELLYFIN_PASSWORD" '{Name:$n,Password:$p}')" >/dev/null
  api POST /Startup/RemoteAccess '{"EnableRemoteAccess":true,"EnableAutomaticPortMapping":false}' >/dev/null
  api POST /Startup/Complete >/dev/null
fi

auth="$(api POST /Users/AuthenticateByName \
  "$(jq -nc --arg n "$JELLYFIN_USER" --arg p "$JELLYFIN_PASSWORD" '{Username:$n,Pw:$p}')")"
TOKEN="$(jq -r '.AccessToken' <<<"$auth")"
user_id="$(jq -r '.User.Id' <<<"$auth")"

if ! api GET /Library/VirtualFolders | jq -e '.[] | select(.Name=="Movies")' >/dev/null; then
  echo "[seed-jellyfin] adding the Movies library at $LIBRARY_DIR"
  api POST "/Library/VirtualFolders?name=Movies&collectionType=movies&refreshLibrary=true" \
    "$(jq -nc --arg p "$LIBRARY_DIR" '{LibraryOptions:{PathInfos:[{Path:$p}]}}')" >/dev/null
fi

# The scan the library's creation starts can come and go without finding the
# file (seen in the VM, which has no network, about one run in two), so the
# library is refreshed again every 20 s until the movie lists.
echo "[seed-jellyfin] waiting for the scan to probe the movie"
items='{}'
for i in $(seq 1 180); do
  items="$(api GET "/Items?userId=$user_id&Recursive=true&IncludeItemTypes=Movie&Fields=MediaSources,Path" || echo '{}')"
  audio="$(jq '[.Items[]?.MediaSources[]?.MediaStreams[]? | select(.Type=="Audio")] | length' <<<"$items" || echo 0)"
  if [ "${audio:-0}" -ge 2 ]; then
    echo "[seed-jellyfin] seeded"
    exit 0
  fi
  if [ $((i % 20)) -eq 0 ]; then
    echo "[seed-jellyfin] no movie yet after ${i}s; refreshing the library"
    api POST /Library/Refresh >/dev/null || true
  fi
  sleep 1
done
echo "[seed-jellyfin] the movie never appeared with both audio tracks" >&2
echo "[seed-jellyfin] last /Items answer: $(jq -c '[.Items[]? | {Name, Path, streams: [.MediaSources[]?.MediaStreams[]?.Type]}]' <<<"$items")" >&2
echo "[seed-jellyfin] library folders: $(api GET /Library/VirtualFolders | jq -c '[.[] | {Name, Locations}]')" >&2
ls -laR "$JELLYFIN_MEDIA_DIR" >&2 || true
exit 1
