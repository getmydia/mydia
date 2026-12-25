#!/usr/bin/env bash
#
# Assert that release.yml puts nothing in front of users before `publish`. That
# job is where a failed platform stops a release, so whatever ran earlier has
# already shipped a release that may never come out.
set -euo pipefail
export LC_ALL=C.UTF-8

WORKFLOW="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/release.yml"
fail=0
note_failure() { echo "FAIL: $*" >&2; fail=1; }

# The body of one job, without comments.
job() {
  awk -v name="  $1:" '$0 == name {on=1; next} on && /^  [^ #]/ {exit} on' "$WORKFLOW" |
    { grep -v '^ *#' || true; }
}
expect_line() {
  grep -qF -- "$2" <<<"$(job "$1")" || note_failure "$1: expected '$2'"
}

for name in docker-float ios-distribute docs web-player flatpak-publish appcast; do
  expect_line "$name" "      - publish"
  expect_line "$name" "needs.publish.result == 'success'"
done

expect_line docker-float "scripts/release-float-tags.sh"
expect_line ios-distribute "bundle exec fastlane distribute"

# These run before publish, so they may only build and stage.
expect_line player-ios "distribute_external: false"
expect_line player-android "upload_to_play_store: false"
if grep -qE ':(latest|beta|\$\{?MAJOR)' <<<"$(job docker-merge)"; then
  note_failure "docker-merge must not move a floating tag"
fi

[ "$fail" -eq 0 ] && echo "release-publish-order: ok"
exit "$fail"
