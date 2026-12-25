#!/usr/bin/env bash
#
# Point the floating image tags at a published release.
#
#   scripts/release-float-tags.sh <image> <version> <is_prerelease>
#
# A prerelease moves :beta, a stable release :MAJOR.MINOR, :MAJOR and :latest,
# each with its -pg counterpart. release.yml runs this after it publishes the
# release, so that a failed or refused release never reaches an install that
# follows a floating tag. Running it again is harmless.
#
# Needs REPO (owner/name), GH_TOKEN for gh, and docker logged in to the registry.
set -euo pipefail

if [ $# -ne 3 ]; then
  echo "usage: $0 <image> <version> <is_prerelease>" >&2
  exit 2
fi
IMAGE="$1"
VERSION="$2"
IS_PRERELEASE="$3"
SUMMARY="${GITHUB_STEP_SUMMARY:-/dev/null}"

case "$IS_PRERELEASE" in
  true)
    CLASS=prerelease
    FLOATING=(beta)
    ;;
  false)
    CLASS=stable
    MAJOR_MINOR="$(grep -oE '^[0-9]+\.[0-9]+' <<<"$VERSION")"
    FLOATING=("$MAJOR_MINOR" "${MAJOR_MINOR%%.*}" latest)
    ;;
  *)
    echo "::error::is_prerelease must be true or false, got '$IS_PRERELEASE'" >&2
    exit 2
    ;;
esac

# The tags move only when this release is the newest of its class, so that
# patching an older line (v0.11.2 after v0.12.0) cannot drag :latest, :0 and
# :0.11 backwards onto the older build. The same applies to :beta against other
# prereleases.
#
# Only Mydia's own `vX.Y.Z` tags count. This repository also publishes the
# metadata relay under `metadata-relay-vX.Y.Z`, which `ltrimstr("v")` leaves
# intact and `sort -V` puts above every numeric version. The pattern requires
# all three numeric components so it admits only what `sort -V` can order. A
# prerelease suffix still matches, since the pattern has no end anchor.
PUBLISHED="$(gh release list --repo "$REPO" --limit 100 \
  --json tagName,isDraft,isPrerelease \
  --jq ".[] | select(.isDraft == false and .isPrerelease == $IS_PRERELEASE) | .tagName | select(test(\"^v[0-9]+[.][0-9]+[.][0-9]+\")) | ltrimstr(\"v\")")"

# This release counts whether or not the list already shows it.
NEWEST="$(printf '%s\n%s\n' "$VERSION" "$PUBLISHED" | sort -V | tail -n1)"
if [ "$NEWEST" != "$VERSION" ]; then
  echo "::warning::${VERSION} is older than the newest published ${CLASS} release (${NEWEST}). The floating tags keep pointing at ${NEWEST}."
  echo "- Floating tags left on \`${NEWEST}\`" >> "$SUMMARY"
  exit 0
fi

for suffix in "" "-pg"; do
  source="${IMAGE}:${VERSION}${suffix}"
  tags=()
  for tag in "${FLOATING[@]}"; do
    tags+=(--tag "${IMAGE}:${tag}${suffix}")
  done
  # --prefer-index=false copies the index as it is, so a floating tag has the
  # digest that was attested for the version tag.
  docker buildx imagetools create --prefer-index=false "${tags[@]}" "$source"
  echo "- \`${FLOATING[*]/%/$suffix}\` moved to \`${VERSION}${suffix}\`" >> "$SUMMARY"
done
