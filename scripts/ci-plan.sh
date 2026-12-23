#!/usr/bin/env bash
#
# Plan a CI run of the flake checks: print the build matrices as JSON.
#
# Usage: scripts/ci-plan.sh [flake]          (flake defaults to .)
# Env:   CI_PLAN_SYSTEM   default x86_64-linux
#        CI_PLAN_WORKERS  nix-eval-jobs workers, default 2
#
# Output (stdout, one compact line):
#
#   {"inputs":[{"name","attr"}...],"checks":[{"name","attrs","also"}...],
#    "all":[{"name","out"}...]}
#
# `attr`, and each word of `attrs` and `also`, is what the workflow passes to
# `nix build .#<attr>`.
#
# all: every check and every ciInternal attribute (aliases included), cached
#   or not, with its output path ("out", or the first output), plus
#   ciAndroid.stamp as `android-stamp`, for the master-only pins job, which
#   refreshes the `master-<name>` pins without evaluating again.
#   ciAndroid.shell is left out on purpose: its closure holds the unfree
#   Android SDK, which must never be pushed (nix/ci/android.nix).
#
# checks: one entry, and so one job, per group of checks with something to
#   build. Most checks take a minute or two and a runner takes as long to set up,
#   so only the long ones have a job of their own:
#
#     player-test, player-e2e   themselves
#     player                    the other player-* checks
#     rust                      everything else: the crates outside the server
#                               workspace, the plugins, the guards
#
#   `attrs` names every `checks.<system>.*` attribute of the group whose
#   cacheStatus, from
#   `nix-eval-jobs --check-cache-status`, is not "cached". nix-eval-jobs
#   reports "cached" (in a configured substituter), "local" (in this store
#   only) or "notBuilt". "local" is kept on purpose: on a fresh runner it
#   means the cache lacks the path, and building it is a no-op that lets the
#   build job push it. The `nixos-*` checks (nix/tests, the NixOS module) are
#   neither built nor evaluated here: ci-nixos.yml owns them. Each evaluates
#   whole NixOS systems, which added over a minute to every plan, and the
#   package they boot compiles the server with the shipping profile.
#
# inputs: the `ciInternal` derivations (generated code, compiled deps, the p2p
#   library, ...) that the checks of two or more groups still need, so the
#   workflow builds each once, in a wave before the checks, instead of once per
#   job. "Still need" is each check's `neededBuilds`: nix-eval-jobs fills it from
#   the store's query-missing walk over the check's whole build closure, so it is
#   transitive and already excludes anything a substituter has. That is
#   `nix-store -q --requisites` of the check's .drv intersected with the uncached
#   paths, computed by Nix itself in the same pass, so the planner needs no
#   further store queries. The drv-to-name map comes from a second nix-eval-jobs
#   pass over `legacyPackages.<system>.ciInternal`; a derivation exposed under
#   two names is listed once, under the alphabetically first. A ciInternal entry
#   without a drvPath is ignored rather than allowed to break the map.
#
# also: what a group compiles for itself alone, built and pushed before its
#   checks: every `ciInternal` derivation that only this group still needs (the
#   Rust crates' compiled dependencies). player-e2e's is fixed and names the server's compiled dependencies and the
#   client's warm start: no input job builds what one group needs, and
#   a passing check pushes only its own closure, so without this nothing would
#   push them and every server edit recompiled both (12 minutes).
#
# An evaluation error on any attribute fails the plan with a ::error::
# annotation naming it.
set -euo pipefail

flake="${1:-.}"
system="${CI_PLAN_SYSTEM:-x86_64-linux}"
workers="${CI_PLAN_WORKERS:-2}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# run_eval_jobs <out-file> <flake attr> [extra args...]
run_eval_jobs() {
  local out="$1" attr="$2"
  shift 2
  local status=0
  nix-eval-jobs --flake "$flake#$attr" --force-recurse --workers "$workers" "$@" > "$out" || status=$?

  jq -r 'select(has("error"))
    | "::error::nix-eval-jobs failed on \(.attr // (.attrPath // [] | join("."))): \(.error | gsub("\n"; "%0A"))"' \
    "$out" >&2
  if [ "$status" -ne 0 ] || jq -e -s 'any(has("error"))' "$out" > /dev/null; then
    echo "ci-plan.sh: evaluating $flake#$attr failed (nix-eval-jobs exit $status)" >&2
    exit 1
  fi
}

run_eval_jobs "$tmp/checks.jsonl" "checks.$system" --check-cache-status --select \
  'checks: removeAttrs checks (builtins.filter (name: builtins.match "nixos-.*" name != null) (builtins.attrNames checks))'
run_eval_jobs "$tmp/internal.jsonl" "legacyPackages.$system.ciInternal"
run_eval_jobs "$tmp/android.jsonl" "legacyPackages.$system.ciAndroid"

jq -c -n --arg system "$system" \
  --slurpfile checks "$tmp/checks.jsonl" \
  --slurpfile internal "$tmp/internal.jsonl" \
  --slurpfile android "$tmp/android.jsonl" '
  def group:
    if . == "player-test" or . == "player-e2e" then .
    elif startswith("player-") then "player"
    else "rust" end;

  def out_path: .outputs.out // ((.outputs // {}) | to_entries | first | .value?);

  {"player-e2e": "ciInternal.e2e-binaries-deps ciInternal.player-e2e-bundle"} as $also
  | ($android | map(select(.attr == "stamp")) | first) as $stamp
  | if $stamp == null then error("legacyPackages.\($system).ciAndroid has no stamp") else . end
  | ($checks | map(select(.cacheStatus != "cached"))) as $uncached
  | ($internal
      | map(select(.drvPath))
      | group_by(.drvPath)
      | map({key: .[0].drvPath, value: (map(.attr) | sort | first)})
      | from_entries) as $nameOf
  | ($uncached
      | map((.attr | group) as $group
          | .neededBuilds // [] | unique | map(select($nameOf[.] != null) | {drv: ., group: $group}))
      | add // []
      | unique
      | group_by(.drv)) as $needed
  | ($needed | map(select(length >= 2) | $nameOf[.[0].drv]) | sort) as $inputs
  | ($needed | map(select(length == 1) | .[0] | {name: $nameOf[.drv], group: .group})) as $own
  | {
      inputs: ($inputs | map({name: ., attr: "ciInternal.\(.)"})),
      checks: ($uncached | map(.attr) | sort | group_by(group)
        | map((.[0] | group) as $name
            | {name: $name, attrs: (map("checks.\($system).\(.)") | join(" ")), also: ($also[$name] //
                ($own | map(select(.group == $name) | "ciInternal.\(.name)") | sort | join(" ")))})),
      all: ($checks + $internal + [$stamp | .attr = "android-stamp"]
              | map({name: .attr, out: out_path} | select(.out))
              | sort_by(.name))
    }'
