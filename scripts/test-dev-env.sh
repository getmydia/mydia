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
# Cases that load the real checkout's shell keep its socket dir, so they reuse
# (and never restart) its server.
REAL_XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR-}"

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

test_test_url_uses_worktree_pg_port() {
  make_repo "$T/main"
  local out sock port pgport
  out="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/main" MYDIA_PG_SOCKET_DIR MYDIA_TEST_POSTGRES_URL WT_ID PORT MYDIA_PG_PORT 2>/dev/null)"
  sock="$(var MYDIA_PG_SOCKET_DIR <<<"$out")"
  port="$(var PORT <<<"$out")"
  pgport="$(var MYDIA_PG_PORT <<<"$out")"
  assert_eq "$sock" "$XDG_RUNTIME_DIR/mydia-pg/$(var WT_ID <<<"$out")" MYDIA_PG_SOCKET_DIR
  assert_eq "$pgport" "$((port + 2))" MYDIA_PG_PORT
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "postgres://postgres@127.0.0.1:$pgport/postgres" MYDIA_TEST_POSTGRES_URL
  local path="$sock/.s.PGSQL.$pgport"
  [ "${#path}" -lt 107 ] || fail "socket path is ${#path} bytes: $path"
}

test_env_local_overrides_pg_port() {
  make_repo "$T/main"
  mkdir -p "$T/main/.dev"
  echo 'export MYDIA_PG_PORT=31339' > "$T/main/.dev/env.local"
  local out
  out="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/main" MYDIA_PG_PORT MYDIA_TEST_POSTGRES_URL 2>/dev/null)"
  assert_eq "$(var MYDIA_PG_PORT <<<"$out")" 31339 MYDIA_PG_PORT
  assert_contains "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" ":31339/" URL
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

# ── dev-redis ─────────────────────────────────────────────────────────────────

redis_in() { # dir dev-redis-args...
  local dir="$1"
  shift
  (cd "$dir" && "$SCRIPTS/dev-redis" "$@")
}

redis_cmd() { # port command...
  local port="$1"
  shift
  redis-cli -h 127.0.0.1 -p "$port" "$@"
}

test_redis_url_and_isolation() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  make_worktree "$T/main" "$T/wt-b"
  local out port rport
  out="$(MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt-a" PORT MYDIA_REDIS_PORT MYDIA_TEST_REDIS_URL 2>&1)"
  port="$(var PORT <<<"$out")"
  rport="$(var MYDIA_REDIS_PORT <<<"$out")"
  assert_eq "$rport" "$((port + 3))" MYDIA_REDIS_PORT
  assert_eq "$(var MYDIA_TEST_REDIS_URL <<<"$out")" "redis://127.0.0.1:$rport" MYDIA_TEST_REDIS_URL
  assert_eq "$(redis_cmd "$rport" ping)" PONG "wt-a answers"
  assert_eq "$(ss -Hltn "sport = :$rport" | awk '{print $4}')" "127.0.0.1:$rport" "TCP listener is loopback only"
  redis_in "$T/wt-b" ensure
  redis_cmd "$rport" set only-in-a 1 >/dev/null
  local out_b rport_b
  out_b="$(MYDIA_DEV_NO_PG=1 dev_env_vars "$T/wt-b" MYDIA_REDIS_PORT 2>/dev/null)"
  rport_b="$(var MYDIA_REDIS_PORT <<<"$out_b")"
  assert_eq "$(redis_cmd "$rport_b" exists only-in-a)" 0 "wt-b does not see wt-a's keys"
  redis_in "$T/wt-a" ensure
  redis_in "$T/wt-a" status >/dev/null || fail "status says stopped"
  redis_in "$T/wt-a" stop
  sleep 0.5
  redis_in "$T/wt-a" status >/dev/null && fail "status says running after stop"
  redis_in "$T/wt-b" stop
}

test_redis_gc_stops_deleted_worktree() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  make_worktree "$T/main" "$T/wt-b"
  redis_in "$T/wt-a" ensure
  redis_in "$T/wt-b" ensure
  local pid_b reg_b
  reg_b="$(grep -l "$(cd "$T/wt-b" && pwd)" "$XDG_RUNTIME_DIR"/mydia-redis/*/root | xargs dirname)"
  pid_b="$(cat "$reg_b/pid")"
  git -C "$T/main" worktree remove --force "$T/wt-b"
  pg_in "$T/wt-a" gc
  gone "$pid_b" || fail "gc left the removed worktree's redis running"
  [ ! -e "$reg_b" ] || fail "gc left $reg_b"
  redis_in "$T/wt-a" status >/dev/null || fail "gc stopped the live worktree's redis"
  redis_in "$T/wt-a" stop
}

test_redis_port_collision_withholds_url() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  make_worktree "$T/main" "$T/wt-b"
  redis_in "$T/wt-a" ensure
  local port_a
  port_a="$(MYDIA_DEV_NO_PG=1 dev_env_vars "$T/wt-a" MYDIA_REDIS_PORT 2>/dev/null | var MYDIA_REDIS_PORT)"
  mkdir -p "$T/wt-b/.dev"
  echo "export MYDIA_REDIS_PORT=$port_a" >"$T/wt-b/.dev/env.local"
  local out
  out="$(MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt-b" MYDIA_TEST_REDIS_URL 2>&1)"
  assert_eq "$(var MYDIA_TEST_REDIS_URL <<<"$out")" "" "URL must not point at wt-a's server"
  assert_contains "$out" "$port_a" "message names the port"
  redis_in "$T/wt-a" stop
}

# ── dev-pg ────────────────────────────────────────────────────────────────────

pg_in() { # dir dev-pg-args...
  local dir="$1"
  shift
  (cd "$dir" && "$SCRIPTS/dev-pg" "$@")
}

sock_of() { # dir
  MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$1" MYDIA_PG_SOCKET_DIR 2>/dev/null | var MYDIA_PG_SOCKET_DIR
}

sql_in() { # dir sql
  pg_in "$1" psql -XAtqc "$2"
}

url_of() { # dir
  MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$1" MYDIA_TEST_POSTGRES_URL 2>/dev/null | var MYDIA_TEST_POSTGRES_URL
}

gone() { # pid: waits up to 10 s for the process to exit
  local i
  for i in $(seq 50); do
    kill -0 "$1" 2>/dev/null || return 0
    sleep 0.2
  done
  return 1
}

test_pg_ensure_and_reach() {
  make_repo "$T/main"
  pg_in "$T/main" ensure
  local sock pid
  sock="$(sock_of "$T/main")"
  assert_eq "$(sql_in "$T/main" 'select 1')" 1 "select 1"
  assert_eq "$(cat "$sock/root")" "$(cd "$T/main" && pwd)" "root file"
  pid="$(cat "$sock/pid")"
  kill -0 "$pid" || fail "pid file names a dead process"
  assert_eq "$(psql "$(url_of "$T/main")" -XAtqc 'select 1')" 1 "select 1 over TCP"
  local pgport
  pgport="$(MYDIA_DEV_NO_PG=1 dev_env_vars "$T/main" MYDIA_PG_PORT 2>/dev/null | var MYDIA_PG_PORT)"
  assert_eq "$(ss -Hltn "sport = :$pgport" | awk '{print $4}')" "127.0.0.1:$pgport" "TCP listener is loopback only"
  pg_in "$T/main" status >/dev/null || fail "status says stopped"
  pg_in "$T/main" stop
  gone "$pid" || fail "stop left the server running"
  pg_in "$T/main" status >/dev/null && fail "status says running after stop"
  return 0
}

test_pg_two_worktrees() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  make_worktree "$T/main" "$T/wt-b"
  pg_in "$T/wt-a" ensure
  pg_in "$T/wt-b" ensure
  [ "$(sock_of "$T/wt-a")" != "$(sock_of "$T/wt-b")" ] || fail "socket dirs are equal"
  sql_in "$T/wt-a" 'create database x'
  assert_eq "$(sql_in "$T/wt-b" "select count(*) from pg_database where datname = 'x'")" 0 "database x in wt-b"
  assert_eq "$(sql_in "$T/wt-a" "select count(*) from pg_database where datname = 'x'")" 1 "database x in wt-a"
}

test_gc_reaps_removed_worktree() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  make_worktree "$T/main" "$T/wt-b"
  pg_in "$T/wt-a" ensure
  pg_in "$T/wt-b" ensure
  local sock_b pid_b
  sock_b="$(sock_of "$T/wt-b")"
  pid_b="$(cat "$sock_b/pid")"
  git -C "$T/main" worktree remove --force "$T/wt-b"
  pg_in "$T/wt-a" gc
  gone "$pid_b" || fail "gc left the removed worktree's server running"
  [ ! -e "$sock_b" ] || fail "gc left $sock_b"
  assert_eq "$(sql_in "$T/wt-a" 'select 1')" 1 "wt-a still answers"
}

test_gc_ignores_reused_pid() {
  make_repo "$T/main"
  sleep 60 &
  local spid=$!
  local d="$XDG_RUNTIME_DIR/mydia-pg/deadbeef"
  mkdir -p "$d"
  echo /nonexistent > "$d/root"
  echo "$spid" > "$d/pid"
  pg_in "$T/main" gc
  [ ! -e "$d" ] || fail "gc left the stale socket dir"
  kill -0 "$spid" 2>/dev/null || fail "gc killed an unrelated process"
  kill "$spid"
}

test_pg_recovers_after_kill() {
  make_repo "$T/main"
  pg_in "$T/main" ensure
  local sock pid
  sock="$(sock_of "$T/main")"
  pid="$(cat "$sock/pid")"
  kill -9 "$pid"
  gone "$pid" || fail "postmaster survived SIGKILL"
  rm -rf "$sock"
  pg_in "$T/main" ensure
  assert_eq "$(sql_in "$T/main" 'select 1')" 1 "select 1 after recovery"
}

test_pg_concurrent_ensure() {
  make_repo "$T/main"
  pg_in "$T/main" ensure &
  local a=$!
  pg_in "$T/main" ensure &
  local b=$!
  wait "$a" || fail "first ensure failed"
  wait "$b" || fail "second ensure failed"
  assert_eq "$(sql_in "$T/main" 'select 1')" 1 "select 1"
  assert_eq "$(pgrep -f -c -- "-D $(cd "$T/main" && pwd)/.dev/pg/data")" 1 "postmasters for this data dir"
}

test_path_with_spaces() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt with space"
  local out
  out="$(MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt with space" WT_ROOT 2>&1)" || fail "dev-env failed: $out"
  assert_eq "$(sql_in "$T/wt with space" 'select 1')" 1 "select 1"
}

test_pg_closes_inherited_fds() {
  # A server inheriting a caller's descriptors keeps it alive: Determinate
  # Nix's crash reporter, and the pipe of `nix develop -c … | tail`, hung.
  [ -d /proc/self/fd ] || return 0
  make_repo "$T/main"
  local marker="$T/inherited"
  : >"$marker"
  (exec 7>>"$marker"; pg_in "$T/main" ensure)
  local pid
  pid="$(cat "$(sock_of "$T/main")/pid")"
  local f
  for f in /proc/"$pid"/fd/*; do
    [ "$(readlink "$f")" != "$marker" ] || fail "postgres inherited fd ${f##*/} -> $marker"
  done
}

test_pg_follows_port_change() {
  # A server still running with old settings (another port) is restarted.
  make_repo "$T/main"
  pg_in "$T/main" ensure
  mkdir -p "$T/main/.dev"
  echo "export MYDIA_PG_PORT=$((30000 + RANDOM % 5000))" >> "$T/main/.dev/env.local"
  pg_in "$T/main" ensure || fail "ensure after the port change failed"
  assert_eq "$(psql "$(url_of "$T/main")" -XAtqc 'select 1')" 1 "select 1 on the new port"
}

# ── worktree-seed ─────────────────────────────────────────────────────────────

make_main_target() { # repo
  mkdir -p "$1/target/debug/deps" "$1/target/debug/incremental/x"
  echo rlib >"$1/target/debug/deps/a.rlib"
  echo inc >"$1/target/debug/incremental/x/y"
}

seed_in() { # dir: prints worktree-seed's output (stdout and stderr)
  (cd "$1" && "$SCRIPTS/worktree-seed" 2>&1)
}

can_reflink() { # dir
  echo probe >"$1/.reflink-src"
  cp --reflink=always "$1/.reflink-src" "$1/.reflink-dst" 2>/dev/null
  local rc=$?
  rm -f "$1/.reflink-src" "$1/.reflink-dst"
  return "$rc"
}

test_seed_copies_or_explains() {
  make_repo "$T/main"
  make_main_target "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  local out
  out="$(seed_in "$T/wt-a")"
  assert_eq "$(grep -c . <<<"$out")" 1 "one line of output"
  if can_reflink "$T"; then
    assert_contains "$out" "mydia: seeded target/debug from" message
    assert_eq "$(cat "$T/wt-a/target/debug/deps/a.rlib")" rlib "copied artifact"
    [ ! -e "$T/wt-a/target/debug/incremental" ] || fail "incremental/ was copied"
  else
    assert_contains "$out" "filesystem cannot reflink" message
    [ ! -e "$T/wt-a/target" ] || fail "target/ created without reflink"
  fi
}

test_seed_skips_during_build() {
  make_repo "$T/main"
  make_main_target "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  flock "$T/main/target/debug/.cargo-lock" sleep 5 &
  local holder=$!
  sleep 0.5
  local out
  out="$(seed_in "$T/wt-a")"
  kill "$holder" 2>/dev/null || true
  assert_contains "$out" "a build is running in the main checkout" message
  [ ! -e "$T/wt-a/target" ] || fail "target/ created during a build"
}

test_seed_never_in_main() {
  make_repo "$T/main"
  make_main_target "$T/main"
  assert_contains "$(seed_in "$T/main")" "this is the main checkout" message
}

test_seed_without_main_target() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  assert_contains "$(seed_in "$T/wt-a")" "main checkout has no target/debug" message
}

test_seed_leaves_no_partial() {
  can_reflink "$T" || return 0
  [ "$(id -u)" != 0 ] || return 0 # root reads mode-000 files
  make_repo "$T/main"
  make_main_target "$T/main"
  echo b >"$T/main/target/debug/deps/b"
  chmod 000 "$T/main/target/debug/deps/b"
  make_worktree "$T/main" "$T/wt-a"
  local out
  out="$(seed_in "$T/wt-a")"
  chmod 644 "$T/main/target/debug/deps/b"
  assert_contains "$out" "mydia: not seeding target/" message
  [ ! -e "$T/wt-a/target" ] || fail "partial target/ left behind"
  [ -z "$(ls -d "$T/wt-a/.dev"/seed-* 2>/dev/null)" ] || fail "seed temp dir left behind"
}

test_dev_env_seeds_new_worktree() {
  can_reflink "$T" || return 0
  make_repo "$T/main"
  make_main_target "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  MYDIA_DEV_NO_PG=1 dev_env_vars "$T/wt-a" WT_ROOT >/dev/null 2>&1
  [ -f "$T/wt-a/target/debug/deps/a.rlib" ] || fail "dev-env did not seed"
}

# ── agent-env ─────────────────────────────────────────────────────────────────

test_agent_env() {
  local envf="$T/claude-env" out
  # A clean environment, as outside the dev shell: system tools only.
  local sys_path
  sys_path="$(dirname "$(command -v nix)"):$(dirname "$(command -v git)"):/usr/bin:/bin"
  out="$(cd "$T" && env -i HOME="$HOME" PATH="$sys_path" XDG_RUNTIME_DIR="$REAL_XDG_RUNTIME_DIR" \
    CLAUDE_ENV_FILE="$envf" CLAUDE_PROJECT_DIR="$REPO" UNRELATED_VAR=keep \
    "$(command -v bash)" "$SCRIPTS/agent-env" 2>"$T/agent-env.err")" ||
    fail "agent-env failed"
  assert_contains "$out" "MYDIA_TEST_POSTGRES_URL" "summary on stdout"
  assert_eq "$(grep -c . <<<"$out")" 1 "stdout is one line"
  grep -q '^export PATH=' "$envf" || fail "no PATH export"
  grep -q '^export MYDIA_TEST_POSTGRES_URL=' "$envf" || fail "no MYDIA_TEST_POSTGRES_URL export"
  local v
  for v in TMPDIR TMP TEMP TEMPDIR NIX_BUILD_TOP PWD OLDPWD SHLVL HOME UNRELATED_VAR CLAUDE_ENV_FILE; do
    ! grep -q "^export $v=" "$envf" || fail "$v must not be exported"
  done
  grep -q "^export PATH=.*$(dirname "$(command -v git)")" "$envf" || fail "PATH lost the system PATH"
  local got
  got="$(env -i HOME="$HOME" "$(command -v bash)" -c 'source "$1"; rustc --version; psql "$MYDIA_TEST_POSTGRES_URL" -XAtqc "select 1"' _ "$envf" 2>&1)"
  assert_contains "$got" "rustc 1.97.0" rustc
  assert_eq "$(tail -n1 <<<"$got")" 1 "postgres reachable"
}

test_agent_env_without_nix() {
  local envf="$T/claude-env"
  echo "# untouched" >"$envf"
  local err rc
  err="$(cd "$T" && PATH="$(dirname "$(command -v bash)")" CLAUDE_ENV_FILE="$envf" CLAUDE_PROJECT_DIR="$REPO" \
    "$(command -v bash)" "$SCRIPTS/agent-env" 2>&1 >/dev/null)"
  rc=$?
  assert_eq "$rc" 0 "exit status"
  assert_contains "$err" "nix" "message names nix"
  assert_eq "$(cat "$envf")" "# untouched" "env file untouched"
}

# ── final review fixes ────────────────────────────────────────────────────────

test_pg_stale_pid_reused() {
  # After a crash, postmaster.pid can name a PID that now belongs to one of
  # our own processes: never signal it, just start a fresh server.
  make_repo "$T/main"
  pg_in "$T/main" ensure
  local sock pid data
  sock="$(sock_of "$T/main")"
  pid="$(cat "$sock/pid")"
  data="$(cd "$T/main" && pwd)/.dev/pg/data"
  kill -9 "$pid"
  gone "$pid" || fail "postmaster survived SIGKILL"
  rm -rf "$sock"
  sleep 60 &
  local spid=$!
  sed -i "1s/.*/$spid/" "$data/postmaster.pid"
  timeout 20 bash -c 'cd "$1" && "$2/dev-pg" ensure' _ "$T/main" "$SCRIPTS" || fail "ensure failed with a reused PID"
  kill -0 "$spid" 2>/dev/null || fail "ensure signalled an unrelated process"
  kill "$spid"
  assert_eq "$(sql_in "$T/main" 'select 1')" 1 "select 1"
}

test_pg_tcp_requires_password() {
  make_repo "$T/main"
  local out url pgport pwf
  out="$(dev_env_vars "$T/main" MYDIA_TEST_POSTGRES_URL MYDIA_PG_PORT 2>/dev/null)"
  url="$(var MYDIA_TEST_POSTGRES_URL <<<"$out")"
  pgport="$(var MYDIA_PG_PORT <<<"$out")"
  pwf="$T/main/.dev/pg/password"
  [ -f "$pwf" ] || fail "no password file"
  assert_eq "$(stat -c %a "$pwf")" 600 "password file mode"
  assert_eq "$(psql "$url" -XAtqc 'select 1')" 1 "URL from dev-env connects"
  PGPASSWORD= psql -w "postgres://postgres@127.0.0.1:$pgport/postgres" -XAtqc 'select 1' >/dev/null 2>&1 &&
    fail "TCP login without a password succeeded"
  return 0
}

test_pg_port_collision_withholds_url() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  make_worktree "$T/main" "$T/wt-b"
  pg_in "$T/wt-a" ensure
  local port_a
  port_a="$(MYDIA_DEV_NO_PG=1 dev_env_vars "$T/wt-a" MYDIA_PG_PORT 2>/dev/null | var MYDIA_PG_PORT)"
  mkdir -p "$T/wt-b/.dev"
  echo "export MYDIA_PG_PORT=$port_a" >"$T/wt-b/.dev/env.local"
  local out
  out="$(MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt-b" MYDIA_TEST_POSTGRES_URL 2>&1)"
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "" "URL must not point at wt-a's server"
  assert_contains "$out" "$port_a" "message names the port"
}

test_flake_evaluates_on_declared_systems() {
  local systems sys
  systems="$(nix eval --json "$REPO#devShells" --apply builtins.attrNames 2>/dev/null)" || fail "cannot list systems"
  for sys in $(tr -d '[]"' <<<"$systems" | tr , ' '); do
    nix eval --raw "$REPO#devShells.$sys.default.drvPath" >/dev/null 2>&1 || fail "devShell does not evaluate on $sys"
  done
}

test_agent_env_follows_worktree_change() {
  # A session that starts in one worktree and runs commands in another must
  # get the other worktree's ports and Postgres, not the first one's.
  make_repo "$T/main"
  cp -r "$SCRIPTS" "$T/main/scripts"
  git -C "$T/main" add -A
  git -C "$T/main" -c user.name=t -c user.email=t@t commit -q -m scripts
  make_worktree "$T/main" "$T/wt-b"
  local envf="$T/claude-env" sys_path
  sys_path="$(dirname "$(command -v nix)"):$(dirname "$(command -v git)"):/usr/bin:/bin"
  (cd "$T" && env -i HOME="$HOME" PATH="$sys_path" XDG_RUNTIME_DIR="$REAL_XDG_RUNTIME_DIR" \
    CLAUDE_ENV_FILE="$envf" CLAUDE_PROJECT_DIR="$REPO" "$(command -v bash)" "$SCRIPTS/agent-env" >/dev/null 2>&1) ||
    fail "agent-env failed"
  local got want
  got="$(cd "$T/wt-b" && env -i HOME="$HOME" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 \
    "$(command -v bash)" -c 'source "$1"; echo "$WT_ROOT $PORT"' _ "$envf" 2>/dev/null)"
  want="$(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt-b" WT_ROOT PORT 2>/dev/null | var WT_ROOT) $(MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 dev_env_vars "$T/wt-b" PORT 2>/dev/null | var PORT)"
  assert_eq "$got" "$want" "WT_ROOT and PORT in the other worktree"
}

# ── runner ────────────────────────────────────────────────────────────────────

cleanup_case() { # stop any postgres and redis a case left behind, then remove its dirs
  local pidf pid
  local pids=()
  for pidf in "$XDG_RUNTIME_DIR"/mydia-redis/*/pid; do
    [ -f "$pidf" ] || continue
    pid="$(cat "$pidf")"
    case "$(ps -p "$pid" -o comm= 2>/dev/null)" in redis-server*) kill -TERM "$pid" 2>/dev/null && pids+=("$pid") ;; esac
  done
  for pidf in "$XDG_RUNTIME_DIR"/mydia-pg/*/pid; do
    [ -f "$pidf" ] || continue
    pid="$(cat "$pidf")"
    [ "$(ps -p "$pid" -o comm= 2>/dev/null)" = postgres ] || continue
    kill -TERM "$pid" 2>/dev/null && pids+=("$pid")
  done
  for pid in "${pids[@]}"; do gone "$pid" || kill -9 "$pid" 2>/dev/null; done
  rm -rf "$T" "$XDG_RUNTIME_DIR"
}

main() {
  # The calling shell has already sourced dev-env for the real checkout.
  unset PORT VITE_PORT MYDIA_PG_PORT MYDIA_REDIS_PORT MYDIA_TEST_POSTGRES_URL MYDIA_TEST_REDIS_URL WT_ROOT WT_ID WT_MAIN_ROOT WT_IS_MAIN \
    MYDIA_DEV_STATE MYDIA_PG_SOCKET_DIR DATABASE_URL
  local cases=("$@")
  if [ ${#cases[@]} -eq 0 ]; then
    mapfile -t cases < <(declare -F | awk '{print $3}' | grep '^test_')
  fi
  mkdir -p "$MYDIA_TEST_TMP"
  local failed=0 c err rc
  for c in "${cases[@]}"; do
    T="$(mktemp -d "$MYDIA_TEST_TMP/case.XXXXXX")"
    XDG_RUNTIME_DIR="$(mktemp -d /tmp/mdt.XXXXXX)"
    export T XDG_RUNTIME_DIR
    # Not inside an `if`: bash ignores `set -e` in a condition's subshell.
    (set -e; "$c") >"$T.log" 2>&1
    rc=$?
    err="$(cat "$T.log")"
    rm -f "$T.log"
    if [ "$rc" -eq 0 ]; then
      echo "ok $c"
    else
      echo "FAIL $c: $(tail -n 5 <<<"$err")"
      find "$T" -path '*/.dev/pg/log' -exec tail -n 3 {} + 2>/dev/null | sed 's/^/  pg log: /'
      failed=1
    fi
    cleanup_case
  done
  return "$failed"
}

main "$@"
