#!/usr/bin/env bash
#
# The source of the GPLv3 libmpv-2.dll in the Windows player, for release.yml.
#
#   scripts/release-libmpv-source.sh check <url>
#   scripts/release-libmpv-source.sh notes <url>   (release notes on stdin)
#
# check  fails unless the archive can be downloaded without credentials.
# notes  prints the notes with a link to it, once however often it runs.
#
# <url> is what player/tool/bundle_windows_licenses.ps1 wrote into the
# installer. Empty means that script did not run, which check refuses.

set -euo pipefail

mode="${1:-}"
url="${2:-}"

case "$mode" in
  check)
    if [ -z "$url" ]; then
      echo "::error::The Windows build named no libmpv source archive, so its installer has no GPLv3 notice. Refusing to publish." >&2
      exit 1
    fi
    if ! curl --fail --silent --show-error --location --head --output /dev/null \
      --retry 5 --retry-all-errors --max-time 60 "$url"; then
      echo "::error::The Windows installer ships a GPLv3 libmpv-2.dll, but its source is not at $url. Build and upload it with tool/libmpv_source.py in getmydia/media_kit_hdr (see its media_kit_hdr_libs_windows README), then re-run the failed jobs." >&2
      exit 1
    fi
    echo "libmpv source available: $url"
    ;;
  notes)
    [ -n "$url" ] || { echo "notes: missing <url>" >&2; exit 2; }
    body="$(cat)"
    printf '%s\n' "$body"
    if [[ "$body" != *"$url"* ]]; then
      printf '\n---\n\nThe Windows player includes libmpv, licensed under GPLv3. [Download its source code](%s).\n' "$url"
    fi
    ;;
  *)
    echo "usage: $0 check|notes <url>" >&2
    exit 2
    ;;
esac
