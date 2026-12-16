#!/usr/bin/env bash
# Snapshot of the GraphQL contracts from Elixir mydia: the player schema and
# the Library API schema.
#
#   scripts/sync-graphql-contract.sh <mydia-repo> <commit>
#
# Copies, as they are at <commit> (read with `git show`, so the checkout's
# working tree is never touched):
#
#   priv/graphql/schema.graphql      -> parity/graphql/schema.graphql
#   priv/graphql/library.graphql     -> parity/graphql/library.graphql
#   player/lib/graphql/**/*.graphql  -> parity/graphql/player/** (same subpaths)
#
# parity/graphql/player is replaced wholesale, so documents deleted upstream
# disappear here too. The commit is recorded in parity/graphql/COMMIT.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <mydia-repo> <commit>" >&2
  exit 2
fi

repo=$1
commit=$2
root=$(cd "$(dirname "$0")/.." && pwd)
dest="$root/parity/graphql"

resolved=$(git -C "$repo" rev-parse --verify "$commit^{commit}")

mkdir -p "$dest"
git -C "$repo" show "$resolved:priv/graphql/schema.graphql" >"$dest/schema.graphql"
git -C "$repo" show "$resolved:priv/graphql/library.graphql" >"$dest/library.graphql"

rm -rf "$dest/player"
git -C "$repo" ls-tree -r --name-only "$resolved" -- player/lib/graphql |
  grep '\.graphql$' |
  while IFS= read -r path; do
    rel=${path#player/lib/graphql/}
    mkdir -p "$dest/player/$(dirname "$rel")"
    git -C "$repo" show "$resolved:$path" >"$dest/player/$rel"
  done

echo "$resolved" >"$dest/COMMIT"
echo "synced parity/graphql from $resolved"
