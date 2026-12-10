#!/usr/bin/env bash
#
# Assert scripts/check-no-scratch-docs.sh holds its contract.
set -euo pipefail
export LC_ALL=C.UTF-8

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/.." && pwd)"
readonly CHECK_SRC="$root/scripts/check-no-scratch-docs.sh"

fail=0
note_failure() { echo "FAIL: $*" >&2; fail=1; }

run_in_repo() {
  local tmpdir
  tmpdir="$(mktemp -d)"
  trap 'rm -rf "$tmpdir"' RETURN

  cp "$CHECK_SRC" "$tmpdir/check-no-scratch-docs.sh"
  chmod +x "$tmpdir/check-no-scratch-docs.sh"

  git -C "$tmpdir" init -q
  git -C "$tmpdir" config user.email test@example.com
  git -C "$tmpdir" config user.name test

  (
    cd "$tmpdir"
    "$@"
  )
}

# Clean tree: nothing staged.
if ! run_in_repo ./check-no-scratch-docs.sh; then
  note_failure "empty index should pass"
fi

# Implementation files are fine.
if ! run_in_repo bash -c '
  mkdir -p lib
  echo ok > lib/example.ex
  git add lib/example.ex
  ./check-no-scratch-docs.sh
'; then
  note_failure "non-scratch staged file should pass"
fi

# Each scratch root is rejected when staged.
for path in \
  docs/superpowers/plan.md \
  docs/plans/plan.md \
  docs/brainstorms/idea.md \
  docs/solutions/learning.md \
  docs/research/notes.md
do
  if run_in_repo bash -c "
    mkdir -p \"\$(dirname '$path')\"
    echo scratch > '$path'
    git add '$path'
    ./check-no-scratch-docs.sh
  "; then
    note_failure "staged $path should fail"
  fi
done

# Specs and plans live in Linear: design/ is rejected too, and the error says where they go.
design_stderr="$(run_in_repo bash -c '
  mkdir -p design/specs
  echo spec > design/specs/2026-01-01-example-design.md
  git add design/specs/2026-01-01-example-design.md
  ./check-no-scratch-docs.sh
' 2>&1)" && note_failure "staged design/ file should fail"
case "$design_stderr" in
  *Linear*) ;;
  *) note_failure "design/ rejection should point at Linear, got: $design_stderr" ;;
esac

# design/brand/ holds the logo sources and rendered assets, not planning docs.
if ! run_in_repo bash -c '
  mkdir -p design/brand/png
  echo svg > design/brand/mydia-mark.svg
  echo png > design/brand/png/mydia-mark.png
  git add design/brand
  ./check-no-scratch-docs.sh
'; then
  note_failure "staged design/brand/ files should pass"
fi

# The exemption is design/brand/ exactly, not every design/brand* path, and a
# brand file staged next to a spec does not let the spec through.
if run_in_repo bash -c '
  mkdir -p design/brand-notes
  echo notes > design/brand-notes/idea.md
  git add design/brand-notes/idea.md
  ./check-no-scratch-docs.sh
' 2>/dev/null; then
  note_failure "staged design/brand-notes/ file should fail"
fi
if run_in_repo bash -c '
  mkdir -p design/brand design/specs
  echo svg > design/brand/mydia-mark.svg
  echo spec > design/specs/example.md
  git add design
  ./check-no-scratch-docs.sh
' 2>/dev/null; then
  note_failure "a spec staged alongside design/brand/ should still fail"
fi

if [ "$fail" -ne 0 ]; then
  exit 1
fi

echo "ok   check-no-scratch-docs.sh"
