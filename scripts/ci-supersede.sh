#!/usr/bin/env bash
#
# Cancel the CI runs on `master` that a newer push made pointless.
#
# Usage: scripts/ci-supersede.sh <this run's id>
# Env:   GITHUB_REPOSITORY, GH_TOKEN (actions: write), DRY_RUN=1 to only print
#
# Canceling every older run, which a concurrency group does, never moves :master
# while pushes arrive faster than a run finishes. So the oldest run that can
# still publish is kept, and every other older run is canceled: :master moves
# about once per run length, and at most two runs compete for runners.
#
# A run can still publish when `Publish :master` has not finished and none of the
# checks it waits for has failed, nor `Changes`, without which `Server` is skipped.
# `Publish :master` does not wait for the `Nix / Input` and `Nix / Pins` jobs.
set -euo pipefail

this="${1:?usage: $0 <run id>}"
repo="${GITHUB_REPOSITORY:?}"

can_publish() {
  gh api --paginate "repos/$repo/actions/runs/$1/jobs?per_page=100" --jq '.jobs[]' | jq -es '
    def gates: test("^(Changes$|Nix / |Rust / SMB|Docker / |Server / )") and (test("^Nix / (Input|Pins)") | not);
    all(.name != "Publish :master" or .status != "completed")
    and all((.name | gates | not) or (.conclusion // "success" | IN("success", "skipped")))
  ' > /dev/null
}

runs="$(gh api "repos/$repo/actions/workflows/ci.yml/runs?branch=master&event=push&per_page=50" \
  --jq "[.workflow_runs[] | select(.status != \"completed\" and .id < $this) | .id] | sort | .[]")"

kept=""
for run in $runs; do
  if [ -z "$kept" ] && can_publish "$run"; then
    kept="$run"
    echo "Keeping $run: the oldest run that can still move :master."
    continue
  fi
  echo "Canceling $run: superseded by $this."
  # It may have finished since the listing.
  [ -n "${DRY_RUN:-}" ] || gh api -X POST "repos/$repo/actions/runs/$run/cancel" > /dev/null ||
    echo "::warning::could not cancel run $run"
done
