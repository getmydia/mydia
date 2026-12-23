#!/usr/bin/env bash
# Positive and negative cases for scripts/check_rust_size_budget.py, each in a
# throwaway git repository whose budget allows crate `a` one long function.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

run() { python3 "$ROOT/scripts/check_rust_size_budget.py" "$@" 2>&1; }

fail() {
  echo "FAIL: $1"
  exit 1
}

# repo <name>: a repository with crate `a`, its source read from stdin.
repo() {
  dir="$TMP/$1"
  mkdir -p "$dir/crates/a/src" "$dir/crates/a/tests"
  touch "$dir/crates/a/Cargo.toml"
  printf '[too_many_lines]\n"crates/a" = 1\n\n[too_many_arguments]\n' > "$dir/rust-size-budget.toml"
  cat > "$dir/crates/a/src/lib.rs"
  # Never counted.
  echo '#[expect(clippy::too_many_lines, reason = "")] fn t() {}' > "$dir/crates/a/tests/t.rs"
  git -C "$dir" init --quiet
  git -C "$dir" add -A
}

# case <name> <pass|fail> <text expected in the output>; source from stdin.
case_() {
  local got=pass out
  repo "$1"
  out=$(run "$dir") || got=fail
  if [ "$got" != "$2" ] || ! grep -qF -- "$3" <<<"$out"; then
    fail "$1: wanted $2 with '$3', got $got: $out"
  fi
}

LONG='#[expect(clippy::too_many_lines, reason = "one flow")] fn a() {}'

case_ within_budget pass "" <<<"$LONG"
case_ over_budget fail "too_many_lines on 2 function(s), budget 1" <<<"$LONG $LONG"
case_ under_budget fail "too_many_lines on 0 function(s), budget still 1" <<<'fn a() {}'
case_ other_lint_has_no_budget fail "too_many_arguments on 1 function(s), budget 0" <<E2
$LONG
#[expect(clippy::too_many_arguments, reason = "inputs")] fn b() {}
E2
case_ one_attribute_for_both fail "too_many_arguments" <<'E2'
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "[both]"
)]
fn a() {}
E2
case_ cfg_attr_counts pass "" <<'E2'
#[cfg_attr(feature = "x", expect(clippy::too_many_lines, reason = ""))] fn a() {}
E2
case_ inner_allow_is_refused fail "crates/a/src/lib.rs:2: " <<E2
$LONG
#![allow(clippy::too_many_lines, reason = "all of them")]
E2
case_ module_exception_is_refused fail "crates/a/src/lib.rs:1: " <<'E2'
#[expect(clippy::too_many_lines, reason = "both")]
mod m {
    pub fn a() {}
    pub fn b() {}
}
E2
case_ impl_exception_is_refused fail "crates/a/src/lib.rs:2: " <<'E2'
struct S;
#[expect(clippy::too_many_lines, reason = "both")]
#[rustfmt::skip]
impl S { fn a() {} fn b() {} }
E2
case_ function_forms_count pass "" <<'E2'
#[expect(clippy::too_many_lines, reason = "[one] flow")]
#[doc = "]"]
/// Docs.
pub(in crate::x) async unsafe extern "C" fn a() {}
E2
case_ test_items_do_not_count pass "" <<E2
#[cfg(test)]
use x::y;
$LONG
#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "}")]
mod tests {
    #![allow(clippy::too_many_lines, reason = "{")]
    $LONG
    fn b() { let _ = '}'; }
}
E2
case_ code_after_tests_counts fail "on 2 function(s)" <<E2
$LONG
#[cfg(test)]
mod tests {}
$LONG
E2
case_ comments_and_strings_do_not_count pass "" <<E2
$LONG
// $LONG
const S: &str = r##"$LONG"##;
E2

# --update lowers a number and drops a crate that has none left.
repo update_lowers <<<'fn a() {}'
run --update "$dir" || fail "update_lowers: --update failed"
grep -q 'crates/a' "$dir/rust-size-budget.toml" && fail "update_lowers: crate still listed"
run "$dir" || fail "update_lowers: check fails after --update"

# It never raises one.
repo update_does_not_raise <<<"$LONG $LONG"
run --update "$dir" >/dev/null && fail "update_does_not_raise: --update passed"
grep -q '"crates/a" = 1' "$dir/rust-size-budget.toml" || fail "update_does_not_raise: number changed"

echo "check-rust-size-budget: all cases pass"
