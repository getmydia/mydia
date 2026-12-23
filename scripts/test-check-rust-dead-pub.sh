#!/usr/bin/env bash
# Positive and negative cases for scripts/check_rust_dead_pub.py, each in a
# throwaway git repository.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# case <name> <pass|fail> <text expected in the output>; reads the crate's
# source from stdin. A second file calls `used` through its module.
case_() {
  local name=$1 want=$2 expect=$3 dir="$TMP/$1" got=pass out
  mkdir -p "$dir/crates/a/src" "$dir/crates/shared/s/src"
  cat > "$dir/crates/a/src/lib.rs"
  echo 'fn main() { a::used(); }' > "$dir/crates/a/src/main.rs"
  echo 'pub fn external_api() {}' > "$dir/crates/shared/s/src/lib.rs"
  git -C "$dir" init --quiet
  git -C "$dir" add -A
  out=$(python3 "$ROOT/scripts/check_rust_dead_pub.py" "$dir" 2>&1) || got=fail
  if [ "$got" != "$want" ] || ! grep -qF -- "$expect" <<<"$out"; then
    echo "FAIL: $name: wanted $want with '$expect', got $got: $out"
    exit 1
  fi
}

case_ used pass "" <<<'pub fn used() {}'
case_ unused fail "crates/a/src/lib.rs:1: fn \`lonely\`" <<<'pub fn lonely() {}'
case_ comment_is_no_use fail "\`lonely\`" <<'E2'
/// See [`lonely`].
pub async fn lonely() {} // lonely
/* lonely /* nested */ lonely */
E2
case_ reexport_is_no_use fail "\`Lonely\`" <<'E2'
mod m {
    pub struct Lonely;
}
pub use m::{Lonely};
E2
case_ renamed_reexport_is_a_use pass "" <<'E2'
mod m {
    pub struct Old;
}
pub use m::Old as New;
E2
case_ reexport_next_to_a_renamed_one fail "\`Lonely\`" <<'E2'
mod m {
    pub struct Lonely;
    pub struct Old;
}
pub use m::{Lonely, Old as New};
E2
# serde and sea-orm name functions and types in attribute strings.
case_ string_is_a_use pass "" <<'E2'
pub fn fallback() {}
#[serde(default = "fallback")]
struct S;
E2
# "//" in a string starts no comment, and '"' starts no string.
case_ lexing pass "" <<'E2'
pub fn one() {}
pub fn two() {}
fn f() { let _ = ("http://x", one()); let _ = ('"', two()); let _ = r#"a"b"#; }
E2
case_ test_use_is_a_use pass "" <<'E2'
pub fn seam() {}
#[cfg(test)]
mod tests { fn t() { super::seam(); } }
E2
case_ pub_crate_is_left_to_rustc pass "" <<<'pub(crate) fn lonely() {}'
case_ excused pass "" <<'E2'
// unused-pub: called by generated code
#[must_use]
pub fn lonely() {}
E2
case_ excused_above_a_wrapped_attribute pass "" <<'E2'
// unused-pub: called by generated code
#[expect(
    clippy::too_many_lines,
    reason = "one table"
)]
pub fn lonely() {}
E2
case_ excuse_of_the_item_before fail "\`lonely\`" <<'E2'
// unused-pub: called by generated code
pub fn excused() {}
#[expect(
    clippy::too_many_lines,
    reason = "one table"
)]
pub fn lonely() {}
E2
case_ excuse_needs_a_reason fail "needs a reason" <<'E2'
// unused-pub:
pub fn lonely() {}
E2
case_ stale_excuse fail "is used" <<'E2'
// unused-pub: called by generated code
pub fn used() {}
E2

echo "check-rust-dead-pub: all cases pass"
