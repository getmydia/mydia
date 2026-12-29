#!/usr/bin/env bash
# Point the live services Mydia talks to at this machine, on a macOS or Windows
# CI runner, before anything there runs Mydia's code. It edits the hosts file and
# does not undo it: for runners that are thrown away after the job.
#
# Linux jobs use scripts/ci/offline.sh, which blocks everything and reports what
# tried. These systems have no such thing, so this is a list. The same tests run
# on Linux, where a new service missing from the list still fails them.
set -euo pipefail

if [ "${GITHUB_ACTIONS:-}" != true ]; then
  echo "This edits the machine's hosts file; it only runs on a CI runner." >&2
  exit 1
fi

names=(
  # Ours: the metadata relay, the p2p relays, the player's updates, the store.
  relay.mydia.dev cae1-1.relay.mydia.dev cae1-2.relay.mydia.dev
  updates.mydia.dev plugins.mydia.dev
  # iroh's own relays and address lookup.
  use1-1.relay.n0.iroh.link usw1-1.relay.n0.iroh.link
  euc1-1.relay.n0.iroh.link aps1-1.relay.n0.iroh.link dns.iroh.link
  # Metadata, artwork and subtitles.
  api.themoviedb.org image.tmdb.org api4.thetvdb.com artworks.thetvdb.com
  musicbrainz.org coverartarchive.org openlibrary.org
  api.opensubtitles.com api.gestdown.info api.subdl.com dl.subdl.com
  # Accounts and downloads.
  plex.tv app.plex.tv api.simkl.com discord.com
  api.real-debrid.com api.alldebrid.com api.torbox.app www.premiumize.me
  # What is my address?
  ifconfig.me icanhazip.com api.ipify.org
)

lines="$(printf '127.0.0.1 %s\n' "${names[@]}")"
if [ "$(uname -s)" = Darwin ]; then
  printf '\n%s\n' "$lines" | sudo tee -a /etc/hosts >/dev/null
  sudo dscacheutil -flushcache
else
  printf '\n%s\n' "$lines" >>/c/Windows/System32/drivers/etc/hosts
fi

python="$(command -v python3 || command -v python)"
"$python" - "${names[@]}" <<'PY'
import socket, sys

for name in sys.argv[1:]:
    address = socket.gethostbyname(name)
    if address != "127.0.0.1":
        sys.exit(f"{name} still resolves to {address}")
print(f"{len(sys.argv) - 1} live services now resolve to this machine")
PY
