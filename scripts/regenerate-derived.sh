#!/usr/bin/env bash
# Regenerate the files derived from dependency manifests: the repairing half
# of check-generated-freshness.sh.
#
# Dependabot edits manifests and their own lockfiles and nothing else, so
# derived artifacts go stale behind it. Each is mechanical:
#
#   */Cargo.lock   path crates are shared between workspaces, so a bump in one
#                  crate's manifest leaves every other lock that includes it
#                  unsatisfied
#   devenv.lock    its nixpkgs node, copied from flake.lock's so the devenv
#                  shell and the Nix build share one package set
#   player/pubspec.lock.json
#                  yq's JSON form of player/pubspec.lock, which nix/ci/player.nix
#                  reads with lib.importJSON (Nix has no YAML parser)
#
# The flutter_rust_bridge bindings are not regenerated here;
# .github/dependabot.yml ignores the dependency that would move them.
#
# No tool here executes dependency code: `cargo metadata`
# resolves without running build scripts. dependabot-fixup.yml runs
# this on Dependabot branches and relies on that.
#
# Needs nix and cargo on PATH. Idempotent: on a fresh tree it changes nothing.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

# shellcheck source=scripts/lib/cargo-lock-dirs.sh
source scripts/lib/cargo-lock-dirs.sh

# --inputs-from . resolves nixpkgs to this flake's pinned input, so the tools
# match what the Nix build uses rather than whatever is newest.
nixpkgs_run() {
  local pkg="$1"; shift
  nix run --inputs-from . "nixpkgs#$pkg" -- "$@"
}

trap 'rm -f player/pubspec.lock.json.tmp' EXIT

for d in "${cargo_lock_dirs[@]}"; do
  [ -f "$d/Cargo.lock" ] || continue
  echo "$d/Cargo.lock <- $d/Cargo.toml"
  (cd "$d" && cargo metadata --format-version 1 > /dev/null)
done

echo "player/pubspec.lock.json <- player/pubspec.lock"
nixpkgs_run yq-go -o json player/pubspec.lock > player/pubspec.lock.json.tmp
mv player/pubspec.lock.json.tmp player/pubspec.lock.json

echo "devenv.lock nixpkgs <- flake.lock nixpkgs"
scripts/sync-devenv-nixpkgs.sh

./scripts/check-generated-freshness.sh
