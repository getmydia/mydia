# shellcheck shell=bash
# Identity and paths of the git worktree containing the current directory.
# Sourced by scripts/dev-env, scripts/dev-pg and scripts/worktree-seed.

MYDIA_SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export MYDIA_SCRIPTS

# Sets and exports WT_ROOT, WT_ID, MYDIA_DEV_STATE, MYDIA_PG_SOCKET_DIR,
# WT_MAIN_ROOT and WT_IS_MAIN. Returns 1 outside a git checkout.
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
  export WT_ROOT WT_ID MYDIA_DEV_STATE MYDIA_PG_SOCKET_DIR WT_MAIN_ROOT WT_IS_MAIN
}
