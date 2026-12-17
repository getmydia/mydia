# shellcheck shell=bash
# Identity and paths of the git worktree containing the current directory.
# Sourced by scripts/dev-env and scripts/dev-pg.

MYDIA_SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export MYDIA_SCRIPTS

# Sets and exports WT_ROOT, WT_ID, MYDIA_DEV_STATE, MYDIA_PG_SOCKET_DIR,
# WT_MAIN_ROOT, WT_IS_MAIN, CARGO_TARGET_DIR and the ports PORT, VITE_PORT,
# MYDIA_PG_PORT and MYDIA_REDIS_PORT, then sources .dev/env.local, which may
# override any of them. Every worktree builds into the main checkout's target/
# so artifacts are shared and the disk footprint stays bounded. Returns 1
# outside a git checkout.
wt_identity() {
  local top common
  top="$(git rev-parse --show-toplevel 2>/dev/null)" || return 1
  common="$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null)" || return 1
  WT_ROOT="$(cd "$top" && pwd)"
  WT_MAIN_ROOT="$(cd "$common/.." && pwd)"
  WT_ID="$(printf %s "$WT_ROOT" | sha256sum | cut -c1-8)"
  MYDIA_DEV_STATE="$WT_ROOT/.dev"
  # Not under the worktree: Unix socket paths are limited to 107 bytes.
  MYDIA_PG_SOCKET_DIR="${XDG_RUNTIME_DIR:-/tmp}/mydia-pg/$WT_ID"
  if [ "$WT_ROOT" = "$WT_MAIN_ROOT" ]; then WT_IS_MAIN=1; else WT_IS_MAIN=0; fi
  CARGO_TARGET_DIR="$WT_MAIN_ROOT/target"
  # 400 slots of 10 ports from 20000, chosen by the worktree path.
  PORT=$((20000 + (0x$WT_ID % 400) * 10))
  VITE_PORT=$((PORT + 1))
  MYDIA_PG_PORT=$((PORT + 2))
  MYDIA_REDIS_PORT=$((PORT + 3))
  export WT_ROOT WT_ID MYDIA_DEV_STATE MYDIA_PG_SOCKET_DIR WT_MAIN_ROOT WT_IS_MAIN \
    CARGO_TARGET_DIR PORT VITE_PORT MYDIA_PG_PORT MYDIA_REDIS_PORT
  if [ -f "$MYDIA_DEV_STATE/env.local" ]; then
    # shellcheck source=/dev/null
    source "$MYDIA_DEV_STATE/env.local"
  fi
}
