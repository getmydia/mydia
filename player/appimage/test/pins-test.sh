#!/usr/bin/env bash
# pins.sh reads the libass and libplacebo tags and the mpv commit out of the
# Flatpak manifest. If that manifest is reordered or a module renamed, this
# fails instead of the AppImage quietly building a different mpv than the
# Flatpak.
set -euo pipefail
cd "$(dirname "$0")/../../.."

out="$(player/appimage/pins.sh)"
eval "$out"

manifest=player/flatpak/dev.mydia.player.yml
for pair in "libass:$LIBASS_TAG" "libplacebo:$LIBPLACEBO_TAG"; do
  module="${pair%%:*}" tag="${pair#*:}"
  [ -n "$tag" ] || { echo "FAIL: empty tag for $module"; exit 1; }
  # The tag must appear inside that module's block, not merely somewhere.
  awk -v m="  - name: $module" -v t="$tag" '
    $0 == m {inside=1; next}
    /^  - name: / {inside=0}
    inside && index($0, "tag: ") && index($0, t) {found=1}
    END {exit !found}' "$manifest" \
    || { echo "FAIL: $module tag $tag not in its manifest block"; exit 1; }
done

# mpv is pinned to a commit with no tag (the render-API renderer is not in a
# release yet). pins.sh must print that commit, and an empty MPV_TAG.
block="$(awk -v m="  - name: mpv" '
  $0 == m {inside=1; next}
  /^  - name: / {inside=0}
  inside {print}' "$manifest")"
mpv_commit="$(printf '%s\n' "$block" | sed -n 's/^ *commit: //p')"
[[ "$mpv_commit" =~ ^[0-9a-f]{40}$ ]] || { echo "FAIL: mpv commit '$mpv_commit' is not 40 hex"; exit 1; }
[ "${MPV_COMMIT:-}" = "$mpv_commit" ] || { echo "FAIL: MPV_COMMIT '${MPV_COMMIT:-}' != manifest $mpv_commit"; exit 1; }
if printf '%s\n' "$block" | grep -q '^ *tag: '; then
  [ -n "$MPV_TAG" ] || { echo "FAIL: mpv has a tag but MPV_TAG is empty"; exit 1; }
else
  [ -z "$MPV_TAG" ] || { echo "FAIL: mpv has no tag but MPV_TAG is '$MPV_TAG'"; exit 1; }
  ! grep -n -- '--branch "\$MPV_TAG"' player/appimage/build.sh || { echo "FAIL: build.sh passes --branch for mpv"; exit 1; }
fi

[[ "$FFMPEG_TAG" =~ ^n[0-9]+\.[0-9]+(\.[0-9]+)?$ ]] \
  || { echo "FAIL: FFMPEG_TAG '$FFMPEG_TAG' is not an FFmpeg release tag"; exit 1; }

echo "OK: $out" | tr '\n' ' '; echo
