#!/usr/bin/env bash
# Regenerates crates/relay's fixtures from the Elixir metadata relay at the
# pinned commit: the SQLite baseline, a database written by the Elixir
# contexts, and Erlang term-format (ETF) cases.
#
#   scripts/relay-fixtures.sh <mydia-repo>
#
# Needs elixir/mix. Uses a throwaway git worktree of <mydia-repo> at
# parity/relay/COMMIT (removed on exit) and never touches the repo's own tree.
# MYDIA_RELAY_DEPS_FROM=<metadata-relay dir> reuses that checkout's deps/ when
# `mix deps.get` cannot reach the network (mix.lock at the pin must match).
set -euo pipefail

repo=${1:?usage: relay-fixtures.sh <mydia-repo>}
here=$(cd "$(dirname "$0")/.." && pwd)
pin=$(tr -d '[:space:]' < "$here/parity/relay/COMMIT")
repo=$(cd "$repo" && pwd)

tmp=$(mktemp -d)
wt=$tmp/wt
cleanup() {
    git -C "$repo" worktree remove --force "$wt" >/dev/null 2>&1 || true
    git -C "$repo" worktree prune
    rm -rf "$tmp"
}
trap cleanup EXIT

git -C "$repo" worktree add --detach "$wt" "$pin" >/dev/null
relay=$wt/metadata-relay
cd "$relay"

if [ -n "${MYDIA_RELAY_DEPS_FROM:-}" ]; then
    cmp -s mix.lock "$MYDIA_RELAY_DEPS_FROM/mix.lock" ||
        { echo "mix.lock differs from $MYDIA_RELAY_DEPS_FROM" >&2; exit 1; }
    cp -a "$MYDIA_RELAY_DEPS_FROM/deps" deps
else
    mix local.hex --force --if-missing >/dev/null
    mix deps.get
fi

out=$tmp/out
mkdir -p "$out"
MIX_ENV=test SQLITE_DB_PATH=$tmp/fixture.db RELAY_FIXTURE_TMP=$tmp \
    mix run --no-start "$here/parity/elixir/gen-relay-fixtures.exs" "$out"

dest=$here/crates/relay
mkdir -p "$dest/baseline" "$dest/tests/fixtures/etf"
cp "$out/sqlite.sql" "$dest/baseline/sqlite.sql"
cp "$out/elixir.db" "$dest/tests/fixtures/elixir.db"
rm -f "$dest"/tests/fixtures/etf/*.bin
cp "$out"/etf/*.bin "$out/etf/cases.json" "$dest/tests/fixtures/etf/"
echo "fixtures written under crates/relay"
