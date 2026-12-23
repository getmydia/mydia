#!/usr/bin/env bash
# Negative and positive checks for scripts/check-rust-lints.sh, run against a
# throwaway copy of the repo's manifests so the real tree is never edited.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

copy_tree() {
  (cd "$ROOT" && git ls-files -- '*Cargo.toml' rust-lints.toml clippy.toml scripts/check-rust-lints.sh scripts/check_rust_lints.py) |
    while read -r f; do mkdir -p "$TMP/$(dirname "$f")"; cp "$ROOT/$f" "$TMP/$f"; done
}

copy_tree
"$TMP/scripts/check-rust-lints.sh" >/dev/null || { echo "FAIL: clean tree rejected"; exit 1; }

# Toolchains in a devenv or direnv profile vendor crates with their own
# clippy.toml (rust-src ships cc and hashbrown), and the profile is a symlink
# into the Nix store. They are not first-party and must not be flagged.
mkdir -p "$TMP/.devenv/profile/vendor/cc" "$TMP/.direnv/vendor/cc"
cp "$TMP/clippy.toml" "$TMP/.devenv/profile/vendor/cc/clippy.toml"
cp "$TMP/clippy.toml" "$TMP/.direnv/vendor/cc/clippy.toml"
"$TMP/scripts/check-rust-lints.sh" >/dev/null || { echo "FAIL: vendored clippy.toml in a dev profile rejected"; exit 1; }
rm -rf "$TMP/.devenv" "$TMP/.direnv"

# Dropping a canonical entry from one crate must fail.
sed -i '/^unwrap_used = /d' "$TMP/crates/shared/mydia_subsync/Cargo.toml"
if "$TMP/scripts/check-rust-lints.sh" >/dev/null 2>&1; then echo "FAIL: missing entry accepted"; exit 1; fi
copy_tree

# Weakening a value must fail.
sed -i 's/^unsafe_code = "deny"/unsafe_code = "warn"/' "$TMP/plugins/plex/Cargo.toml"
if "$TMP/scripts/check-rust-lints.sh" >/dev/null 2>&1; then echo "FAIL: weakened entry accepted"; exit 1; fi
copy_tree

# A workspace member without `[lints] workspace = true` must fail.
sed -i '/^\[lints\]$/,/^workspace = true$/d' "$TMP/crates/kernel/db/Cargo.toml"
if "$TMP/scripts/check-rust-lints.sh" >/dev/null 2>&1; then echo "FAIL: unlinked member accepted"; exit 1; fi
copy_tree

# A second clippy.toml must fail.
cp "$TMP/clippy.toml" "$TMP/crates/server/clippy.toml"
if "$TMP/scripts/check-rust-lints.sh" >/dev/null 2>&1; then echo "FAIL: nested clippy.toml accepted"; exit 1; fi
copy_tree

# A root .clippy.toml must fail.
cp "$TMP/clippy.toml" "$TMP/.clippy.toml"
if "$TMP/scripts/check-rust-lints.sh" >/dev/null 2>&1; then echo "FAIL: root .clippy.toml accepted"; exit 1; fi
copy_tree

# A missing root clippy.toml must fail.
rm "$TMP/clippy.toml"
if "$TMP/scripts/check-rust-lints.sh" >/dev/null 2>&1; then echo "FAIL: missing clippy.toml accepted"; exit 1; fi

echo "check-rust-lints: all cases pass"
