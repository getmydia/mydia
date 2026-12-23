#!/usr/bin/env bash
#
# Decide whether a CI run passed: the `CI` job of ci.yml, the one required check.
#
# Env: NEEDS  toJSON(needs) of that job
#
# A job passes as `success`. It may be `skipped` only when the run decided it was
# not needed, so a job that was skipped because something before it broke fails
# the run. A job missing from NEEDS, or one this script does not know, fails it
# too: a new job cannot be left out by accident.
set -euo pipefail

verdict="$(jq -rn --arg needs "${NEEDS:-}" '
  ($needs | fromjson) as $needs
  | {
      "changes": false,
      "repo-checks": false,
      "plan": false,
      # Skipped for forks and Dependabot, which cannot push to the cache: each
      # check job then builds what it needs.
      "inputs": true,
      "checks": ($needs.plan.outputs.checks == "[]"),
      "server": ($needs.changes.outputs.server == "false"),
      "smb": ($needs.changes.outputs.smb == "false")
    } as $maySkip
  | (($maySkip + $needs) | keys_unsorted[]) as $job
  | ($needs[$job].result // "missing") as $result
  | if ($maySkip | has($job) | not) then "::error::\($job) is not known to scripts/ci-verdict.sh"
    elif $result == "success" then "\($job): success"
    elif $result == "skipped" and $maySkip[$job] then "\($job): skipped, not needed"
    else "::error::\($job): \($result)" end
')"
echo "$verdict"
[ -n "$verdict" ] && ! grep -q '^::error::' <<<"$verdict"
