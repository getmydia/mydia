#!/usr/bin/env bash
#
# Assert which floating image tags scripts/release-float-tags.sh moves, with
# stand-ins for gh and docker. A release is the only other place it runs.
set -euo pipefail
export LC_ALL=C.UTF-8

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SCRIPT="$ROOT/scripts/release-float-tags.sh"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

fail=0
note_failure() { echo "FAIL: $*" >&2; fail=1; }

mkdir "$WORK/bin"
# Runs the script's own --jq filter over the fixture, as gh does.
cat > "$WORK/bin/gh" <<'STUB'
#!/usr/bin/env bash
[ -z "${GH_FAILS:-}" ] || exit 1
while [ $# -gt 0 ]; do
  if [ "$1" = --jq ]; then exec jq -r "$2" "$RELEASES"; fi
  shift
done
exit 1
STUB
# Records "<source> <tag>..." per call.
cat > "$WORK/bin/docker" <<'STUB'
#!/usr/bin/env bash
[ "$1 $2 $3 $4" = "buildx imagetools create --prefer-index=false" ] || exit 1
shift 4
tags=()
while [ "$1" = --tag ]; do tags+=("$2"); shift 2; done
[ $# -eq 1 ] || exit 1
echo "$1 ${tags[*]}" >> "$CALLS"
STUB
chmod +x "$WORK/bin/gh" "$WORK/bin/docker"
export PATH="$WORK/bin:$PATH" RELEASES="$WORK/releases.json" CALLS="$WORK/calls"
export REPO=owner/repo
unset GITHUB_STEP_SUMMARY

release() { printf '{"tagName":"%s","isDraft":%s,"isPrerelease":%s}\n' "$1" "$2" "$3"; }
{
  release v0.12.0 false false
  release v0.11.1 false false
  release v0.14.0 true false
  release v0.13.0-beta.9 false true
  release metadata-relay-v0.9.0 false false
} | jq -s . > "$RELEASES"

expect() {
  local label="$1" version="$2" prerelease="$3" want="$4"
  : > "$CALLS"
  "$SCRIPT" img "$version" "$prerelease" >/dev/null || note_failure "$label: failed"
  [ "$(cat "$CALLS")" = "$want" ] || note_failure "$label: got '$(cat "$CALLS")', wanted '$want'"
}

expect "newest stable, not listed yet" 0.13.0 false \
  "img:0.13.0 img:0.13 img:0 img:latest
img:0.13.0-pg img:0.13-pg img:0-pg img:latest-pg"
expect "newest stable, already listed" 0.12.0 false \
  "img:0.12.0 img:0.12 img:0 img:latest
img:0.12.0-pg img:0.12-pg img:0-pg img:latest-pg"
expect "patch of an older line" 0.11.2 false ""
expect "newest prerelease" 0.13.0-beta.10 true \
  "img:0.13.0-beta.10 img:beta
img:0.13.0-beta.10-pg img:beta-pg"
expect "older prerelease" 0.13.0-beta.8 true ""

: > "$CALLS"
if GH_FAILS=1 "$SCRIPT" img 0.13.0 false >/dev/null 2>&1; then
  note_failure "an unreadable release list should fail"
fi
[ ! -s "$CALLS" ] || note_failure "an unreadable release list still moved tags"
if "$SCRIPT" img 0.13.0 "" >/dev/null 2>&1; then
  note_failure "an empty is_prerelease should fail"
fi

[ "$fail" -eq 0 ] && echo "release-float-tags: ok"
exit "$fail"
