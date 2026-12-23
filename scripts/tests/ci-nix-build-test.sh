#!/usr/bin/env bash
#
# Assert scripts/ci-nix-build.sh builds a group of attributes and, when one
# fails, still records the ones that built: the job pushes those to the cache.
# No Nix: a stub on PATH that fails the attributes in $BROKEN.
set -euo pipefail
cd "$(dirname "$0")/../.."

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
cat > "$tmp/bin/nix" <<'STUB'
#!/usr/bin/env bash
echo "$*" >> "$CALLS"
cmd="$1"
status=0
paths=()
for arg in "$@"; do
  case "$arg" in
    .#*)
      if [[ " $BROKEN " == *" ${arg#.#} "* ]]; then
        status=1
        echo "error: Cannot build '/nix/store/x-${arg#.#}.drv'." >&2
        echo "       Reason: builder failed with exit code 1." >&2
      else
        paths+=("/nix/store/x-${arg#.#}")
      fi
      ;;
  esac
done
[ "$cmd" = log ] && { echo "the log of $2"; exit 0; }
# Like Nix: a build that fails prints no path at all.
[ "$status" -eq 0 ] && printf '%s\n' "${paths[@]}"
exit "$status"
STUB
chmod +x "$tmp/bin/nix"
export PATH="$tmp/bin:$PATH" CALLS="$tmp/calls"

fail=0
note_failure() { echo "FAIL: $*" >&2; fail=1; }
# run <broken attrs> <attr>...
run() {
  export BROKEN="$1"
  shift
  : > "$CALLS"
  status=0
  scripts/ci-nix-build.sh "$tmp/out" "$@" > "$tmp/log" 2>&1 || status=$?
  got="$(sort "$tmp/out" | paste -sd' ')"
}

run "" a b
[ "$status" -eq 0 ] || note_failure "a passing group: exit $status"
[ "$got" = "/nix/store/x-a /nix/store/x-b" ] || note_failure "a passing group: recorded '$got'"
grep -q '^build .*--keep-going' "$CALLS" || note_failure "--keep-going not passed"
grep -q -- '--max-jobs' "$CALLS" && note_failure "--max-jobs passed without CI_NIX_MAX_JOBS"

run "b" a b c
[ "$status" -ne 0 ] || note_failure "a failing group: exited zero"
[ "$got" = "/nix/store/x-a /nix/store/x-c" ] || note_failure "a failing group: recorded '$got'"
grep -q '^::error::.*x-b\.drv' "$tmp/log" || note_failure "a failing group: no ::error:: naming the derivation"
grep -q 'the log of /nix/store/x-b.drv' "$tmp/log" || note_failure "a failing group: the log is not repeated"

CI_NIX_MAX_JOBS=2 run "" a
grep -q '^build .*--max-jobs 2' "$CALLS" || note_failure "CI_NIX_MAX_JOBS not passed on"

[ "$fail" -eq 0 ] && echo "ci-nix-build-test.sh: ok"
exit "$fail"
