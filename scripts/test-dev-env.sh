#!/usr/bin/env bash
# Tests for the per-worktree dev environment scripts (scripts/dev-env,
# scripts/dev-pg, scripts/worktree-seed, scripts/agent-env).
#
# Run inside the dev shell: `nix develop -c scripts/test-dev-env.sh [case...]`.
# With no arguments every `test_*` function runs. Each case gets a fresh temp
# directory under $MYDIA_TEST_TMP (default: <repo>/.dev/test-tmp, the repo's own
# filesystem, so reflink behaviour matches real worktrees) and its own
# XDG_RUNTIME_DIR (a short path under /tmp: Unix socket paths are limited).
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPTS="$REPO/scripts"
MYDIA_TEST_TMP="${MYDIA_TEST_TMP:-$REPO/.dev/test-tmp}"

# ── helpers ───────────────────────────────────────────────────────────────────

fail() {
  echo "$*" >&2
  exit 1
}

assert_eq() { # got want msg
  [ "$1" = "$2" ] || fail "$3: got '$1', want '$2'"
}

assert_contains() { # haystack needle msg
  case "$1" in
    *"$2"*) ;;
    *) fail "$3: '$1' does not contain '$2'" ;;
  esac
}

make_repo() { # dir
  git init -q -b main "$1"
  mkdir -p "$1/web"
  printf "  '@playwright/test@1.64.1':\n" > "$1/web/pnpm-lock.yaml"
  git -C "$1" add -A
  git -C "$1" -c user.name=t -c user.email=t@t commit -q -m init
}

make_worktree() { # repo dir
  git -C "$1" worktree add -q "$2" -b "wt-$RANDOM$RANDOM"
}

# Sources dev-env in a subshell rooted at $1 and prints the named variables,
# one `NAME=value` per line. Extra environment comes from the caller.
dev_env_vars() { # dir var...
  local dir="$1"
  shift
  (
    cd "$dir" || exit 1
    # shellcheck source=/dev/null
    source "$SCRIPTS/dev-env"
    for v in "$@"; do printf '%s=%s\n' "$v" "${!v-}"; done
  )
}

var() { # name, reads "NAME=value" lines on stdin
  sed -n "s/^$1=//p"
}

# ── dev-env ───────────────────────────────────────────────────────────────────

test_ports_follow_formula() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  local out
  out="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt-a" PORT VITE_PORT WT_ID WT_ROOT 2>/dev/null)"
  local port vite id root
  port="$(var PORT <<<"$out")"
  vite="$(var VITE_PORT <<<"$out")"
  id="$(var WT_ID <<<"$out")"
  root="$(var WT_ROOT <<<"$out")"
  assert_eq "$root" "$(cd "$T/wt-a" && pwd)" WT_ROOT
  assert_eq "$id" "$(printf %s "$root" | sha256sum | cut -c1-8)" WT_ID
  assert_eq "$port" "$((20000 + (0x$id % 400) * 10))" PORT
  assert_eq "$vite" "$((port + 1))" VITE_PORT
}

test_env_local_overrides() {
  make_repo "$T/main"
  mkdir -p "$T/main/.dev"
  echo 'export PORT=31337' > "$T/main/.dev/env.local"
  local out
  out="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/main" PORT 2>/dev/null)"
  assert_eq "$(var PORT <<<"$out")" 31337 PORT
}

test_main_vs_worktree() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  local m w
  m="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/main" WT_IS_MAIN WT_MAIN_ROOT 2>/dev/null)"
  w="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt-a" WT_IS_MAIN WT_MAIN_ROOT 2>/dev/null)"
  assert_eq "$(var WT_IS_MAIN <<<"$m")" 1 "main WT_IS_MAIN"
  assert_eq "$(var WT_IS_MAIN <<<"$w")" 0 "worktree WT_IS_MAIN"
  assert_eq "$(var WT_MAIN_ROOT <<<"$m")" "$(cd "$T/main" && pwd)" "main WT_MAIN_ROOT"
  assert_eq "$(var WT_MAIN_ROOT <<<"$w")" "$(cd "$T/main" && pwd)" "worktree WT_MAIN_ROOT"
}

test_test_url_uses_socket() {
  make_repo "$T/main"
  local out sock
  out="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/main" MYDIA_PG_SOCKET_DIR MYDIA_TEST_POSTGRES_URL WT_ID 2>/dev/null)"
  sock="$(var MYDIA_PG_SOCKET_DIR <<<"$out")"
  assert_eq "$sock" "$XDG_RUNTIME_DIR/mydia-pg/$(var WT_ID <<<"$out")" MYDIA_PG_SOCKET_DIR
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "postgres://postgres@/postgres?host=$sock" MYDIA_TEST_POSTGRES_URL
  local path="$sock/.s.PGSQL.5432"
  [ "${#path}" -lt 107 ] || fail "socket path is ${#path} bytes: $path"
}

test_outside_git() {
  # Outside the repo too: $T lives under the real checkout's .dev/.
  local plain="$XDG_RUNTIME_DIR/plain"
  mkdir -p "$plain"
  local err rc
  err="$(cd "$plain" && MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 bash -c 'source "$1"; rc=$?; echo "PORT=${PORT-}" >&2; exit $rc' _ "$SCRIPTS/dev-env" 2>&1 >/dev/null)"
  rc=$?
  assert_eq "$rc" 0 "exit status"
  assert_contains "$err" "not a git checkout" message
  assert_contains "$err" "PORT=" "PORT line"
  assert_eq "$(grep -c . <<<"$err")" 2 "line count (message + PORT probe)"
  assert_eq "$(var PORT <<<"$err")" "" "PORT stays unset"
}

test_playwright_guard() {
  make_repo "$T/main"
  local err
  err="$(cd "$T/main" && MYDIA_NIX_PLAYWRIGHT_VERSION=0.0.1 MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 bash -c 'source "$1"' _ "$SCRIPTS/dev-env" 2>&1 >/dev/null)"
  assert_contains "$err" "0.0.1" "guard names nix version"
  assert_contains "$err" "1.64.1" "guard names lockfile version"
  err="$(cd "$T/main" && MYDIA_NIX_PLAYWRIGHT_VERSION=1.64.1 MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 bash -c 'source "$1"' _ "$SCRIPTS/dev-env" 2>&1 >/dev/null)"
  assert_eq "$err" "" "no output when versions match"
}

# ── runner ────────────────────────────────────────────────────────────────────

cleanup_case() { # stop any postgres a case left behind, then remove its dirs
  local pidf pid
  for pidf in "$XDG_RUNTIME_DIR"/mydia-pg/*/pid; do
    [ -f "$pidf" ] || continue
    pid="$(cat "$pidf")"
    kill -TERM "$pid" 2>/dev/null || true
  done
  rm -rf "$T" "$XDG_RUNTIME_DIR"
}

main() {
  # The calling shell has already sourced dev-env for the real checkout.
  unset PORT VITE_PORT MYDIA_TEST_POSTGRES_URL WT_ROOT WT_ID WT_MAIN_ROOT WT_IS_MAIN \
    MYDIA_DEV_STATE MYDIA_PG_SOCKET_DIR DATABASE_URL
  local cases=("$@")
  if [ ${#cases[@]} -eq 0 ]; then
    mapfile -t cases < <(declare -F | awk '{print $3}' | grep '^test_')
  fi
  mkdir -p "$MYDIA_TEST_TMP"
  local failed=0 c err
  for c in "${cases[@]}"; do
    T="$(mktemp -d "$MYDIA_TEST_TMP/case.XXXXXX")"
    XDG_RUNTIME_DIR="$(mktemp -d /tmp/mdt.XXXXXX)"
    export T XDG_RUNTIME_DIR
    if err="$( (set -e; "$c") 2>&1)"; then
      echo "ok $c"
    else
      echo "FAIL $c: $(tail -n 5 <<<"$err")"
      failed=1
    fi
    cleanup_case
  done
  return "$failed"
}

main "$@"
