#!/usr/bin/env bash
#
# Build flake attributes for CI and record their output paths.
#
# Usage: scripts/ci-nix-build.sh <out-paths-file> <attr>...
# Env:   CI_NIX_MAX_JOBS  how many derivations to build at once (default: Nix's)
#
# Runs `nix build -L --keep-going --print-out-paths .#<attr>...`, writing the
# output paths to <out-paths-file> for the push step. When something fails the
# file holds the attributes that did build, so the next run need not build them
# again. On failure it repeats the last 200 lines of `nix log` for each
# derivation that failed (a dependency, not necessarily an <attr> itself), so the
# cause sits at the end of the job log instead of somewhere in the interleaved
# -L output above it.
set -uo pipefail

out="$1"
shift
refs=()
for attr in "$@"; do refs+=(".#$attr"); done
args=(-L --keep-going --print-out-paths)
if [ -n "${CI_NIX_MAX_JOBS:-}" ]; then args+=(--max-jobs "$CI_NIX_MAX_JOBS"); fi
log="$(mktemp)"
trap 'rm -f "$log"' EXIT

# stdout (the paths) goes to $out via fd 3; stderr is shown and kept for the
# failure scan.
{ nix build "${args[@]}" "${refs[@]}" 2>&1 1>&3 | tee "$log" >&2; } 3>"$out"
status="${PIPESTATUS[0]}"

if [ "$status" -eq 0 ]; then
  cat "$out"
  exit 0
fi

# A failed build prints no paths; path-info knows an output only once it exists.
for ref in "${refs[@]}"; do nix path-info "$ref" 2> /dev/null; done > "$out"

# Older Nix: "builder for '<drv>' failed". Newer: "Cannot build '<drv>'."
# followed by a "Reason:" line; a reason of "N dependency/dependencies
# failed" marks a parent with no log of its own, so it is skipped.
mapfile -t failed < <(
  awk -v q="'" '
    BEGIN { drv = "/nix/store/[^" q "]+[.]drv" }
    function drv_of(line) { match(line, drv); return substr(line, RSTART, RLENGTH) }
    pending != "" { if ($0 !~ /dependenc(y|ies) failed/) print pending; pending = "" }
    $0 ~ ("builder for " q drv q) { print drv_of($0) }
    $0 ~ ("Cannot build " q drv q) { pending = drv_of($0) }
    END { if (pending != "") print pending }
  ' "$log" | sort -u
)
if [ "${#failed[@]}" -eq 0 ]; then
  failed=("${refs[@]}")
fi
for drv in "${failed[@]}"; do
  echo "::error::nix build failed in $drv"
  echo "----- last 200 lines of nix log $drv -----"
  nix log "$drv" 2>&1 | tail -n 200
  echo "----- end of $drv -----"
done
exit "$status"
