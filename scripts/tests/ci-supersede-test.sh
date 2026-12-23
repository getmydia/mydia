#!/usr/bin/env bash
#
# Assert which runs scripts/ci-supersede.sh cancels, with a stub `gh`.
set -euo pipefail
cd "$(dirname "$0")/../.."

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
cat > "$tmp/bin/gh" <<'STUB'
#!/usr/bin/env bash
# gh api [flags] <path> [--jq <filter>]: canned answers from $FX.
filter=.
while [ $# -gt 0 ]; do
  case "$1" in
    repos/*) path="$1" ;;
    --jq) filter="$2"; shift ;;
  esac
  shift
done
case "$path" in
  */cancel) path="${path%/cancel}"; echo "${path##*/}" >> "$FX/canceled" ;;
  */jobs*) path="${path%/jobs*}"; jq -c "$filter" "$FX/jobs-${path##*/}" ;;
  *) jq -r "$filter" "$FX/runs" ;;
esac
STUB
chmod +x "$tmp/bin/gh"
export PATH="$tmp/bin:$PATH" FX="$tmp" GITHUB_REPOSITORY=o/r

fail=0
# check <label> <wanted canceled ids>; run 9 is the new one.
check() {
  : > "$tmp/canceled"
  scripts/ci-supersede.sh 9 > "$tmp/log"
  got="$(paste -sd' ' "$tmp/canceled")"
  [ "$got" = "$2" ] || { echo "FAIL: $1: canceled '$got', wanted '$2'" >&2; fail=1; }
}
runs() { jq -n '{workflow_runs: [$ARGS.positional[] | split(":") | {id: (.[0] | tonumber), status: .[1]}]}' --args "$@" > "$tmp/runs"; }
# jobs <run> <name=conclusion>...; an empty conclusion is a running job.
jobs() {
  local run="$1"
  shift
  jq -n '{jobs: [$ARGS.positional[] | split("=")
    | {name: .[0], status: (if .[1] == "" then "in_progress" else "completed" end),
       conclusion: (if .[1] == "" then null else .[1] end)}]}' --args "$@" > "$tmp/jobs-$run"
}

runs 9:in_progress
check "nothing older" ""

runs 9:in_progress 7:in_progress 6:queued 5:in_progress 4:completed
jobs 5 "Changes=success" "Server / lint="
jobs 6; jobs 7
check "the oldest is kept, the ones between are not" "6 7"

jobs 5 "Server / test (1)=failure"
check "a run whose checks failed cannot publish" "5 7"

jobs 5 "Changes=failure" "Server / lint=skipped" "Docker / VPN netns e2e="
check "nor one whose Changes job failed, which skips the server jobs" "5 7"

jobs 5 "Nix / Input (player-codegen)=failure" "Nix / player="
check "a failed input does not hold the image back, so its run is kept" "6 7"

jobs 5 "Publish :master=success" "Server / lint="
check "nor can one that already did" "5 7"

jobs 5 "Repo checks=failure" "CI=failure" "Server / lint=success" "Nix / Pins=skipped"
check "jobs outside the gate do not count" "6 7"

[ "$fail" -eq 0 ] && echo "ci-supersede-test.sh: ok"
exit "$fail"
