#!/usr/bin/env bash
#
# Assert scripts/check-brand-name.sh holds its contract: every fixture under
# fail/ is flagged (exit 1, file named in the output), every fixture under
# pass/ is clean (exit 0).
set -euo pipefail
export LC_ALL=C.UTF-8

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
check="$here/check-brand-name.sh"
fixtures="$here/tests/fixtures/brand-name"

fail=0
note_failure() { echo "FAIL: $*" >&2; fail=1; }

for f in "$fixtures"/fail/*; do
  code=0
  out="$("$check" "$f" 2>&1)" || code=$?
  [[ $code -eq 1 ]] || note_failure "$(basename "$f"): expected exit 1, got $code"
  [[ $out == *"$(basename "$f")"* ]] || note_failure "$(basename "$f"): not named in output: $out"
done

for f in "$fixtures"/pass/*; do
  code=0
  out="$("$check" "$f" 2>&1)" || code=$?
  [[ $code -eq 0 ]] || note_failure "$(basename "$f"): expected exit 0, got $code: $out"
done

if [[ $fail -ne 0 ]]; then
  exit 1
fi
echo "check-brand-name: all fixtures hold"
