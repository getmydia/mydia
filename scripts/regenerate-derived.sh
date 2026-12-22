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
#   nix/packages/web-deps.json
#                  the hash of the web UI's npm dependencies, for the Nix
#                  package, and the sha256 of the web/pnpm-lock.yaml it is for
#
# The flutter_rust_bridge bindings are not regenerated here;
# .github/dependabot.yml ignores the dependency that would move them.
#
# No tool here executes dependency code: `cargo metadata`
# resolves without running build scripts, and the npm dependencies are fetched
# with --ignore-scripts. dependabot-fixup.yml runs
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

# Fetching with an empty hash fails, naming the right one.
web_lock="$(sha256sum web/pnpm-lock.yaml | cut -d' ' -f1)"
if ! grep -qF "\"$web_lock\"" nix/packages/web-deps.json || ! grep -q '"sha256-' nix/packages/web-deps.json; then
  echo "nix/packages/web-deps.json <- web/pnpm-lock.yaml"
  write_web_deps() { printf '{\n  "lock": "%s",\n  "hash": "%s"\n}\n' "$web_lock" "$1" > nix/packages/web-deps.json; }
  write_web_deps ""
  log="$(nix build --no-link .#mydia.webDeps 2>&1)" || true
  hash="$(sed -n 's/^ *got: *\(sha256-.*\)$/\1/p' <<<"$log")"
  if [ -z "$hash" ]; then
    git checkout -- nix/packages/web-deps.json
    echo "could not fetch the web UI's dependencies:" >&2
    printf '%s\n' "$log" >&2
    exit 1
  fi
  write_web_deps "$hash"
fi

echo "devenv.lock nixpkgs <- flake.lock nixpkgs"
scripts/sync-devenv-nixpkgs.sh

./scripts/check-generated-freshness.sh
