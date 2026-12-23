#!/usr/bin/env bash
# Tests for the dev environment: devenv.nix (ports, overrides, Postgres under
# `devenv up`, the Playwright guard) and the Claude Code hook
# (scripts/agent-env, scripts/devenv-exports).
#
# Run in the devenv shell: `devenv shell -- scripts/test-dev-env.sh [case...]`.
# With no arguments every `test_*` function runs. Each case builds throwaway
# repos holding this checkout's devenv files under $MYDIA_TEST_TMP (default: a
# fresh directory under ${TMPDIR:-/tmp}) and evaluates devenv there, so a case
# takes tens of seconds.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPTS="$REPO/scripts"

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

# A git repo at $1 with this checkout's devenv files and a pnpm lock that pins
# @playwright/test to the shell's browsers (or to $2).
make_repo() { # dir [playwright-version]
  git init -q -b main "$1"
  cp "$REPO"/{devenv.nix,devenv.yaml,devenv.lock,rust-toolchain.toml,.gitignore} "$1/"
  mkdir -p "$1/web" "$1/scripts" "$1/player" "$1/nix/packages"
  cp "$REPO"/player/{flutter-version.nix,nativeapi-pkg-config.nix,.fvmrc} "$1/player/"
  cp "$REPO"/nix/packages/rqbit.nix "$1/nix/packages/"
  cp "$SCRIPTS/devenv-exports" "$SCRIPTS/agent-env" "$SCRIPTS/seed-target" "$SCRIPTS/test-postgres-url" "$1/scripts/"
  printf "  '@playwright/test@%s':\n" "${2:-$MYDIA_NIX_PLAYWRIGHT_VERSION}" >"$1/web/pnpm-lock.yaml"
  git -C "$1" add -A
  git -C "$1" -c user.name=t -c user.email=t@t commit -q -m init
}

make_worktree() { # repo dir
  git -C "$1" worktree add -q "$2" -b "wt-$RANDOM$RANDOM"
}

# Runs `devenv shell` in $1 and prints the named variables, one `NAME=value`
# per line. devenv's own output goes to $T/devenv.log.
shell_vars() { # dir var...
  local dir="$1"
  shift
  (cd "$dir" && VARS="$*" devenv shell -- bash -c 'for v in $VARS; do printf "%s=%s\n" "$v" "${!v-}"; done' 2>>"$T/devenv.log") |
    grep -E '^[A-Za-z_][A-Za-z0-9_]*='
}

var() { # name, reads "NAME=value" lines on stdin
  sed -n "s/^$1=//p"
}

expected_port() { # dir
  local id
  id="$(printf %s "$(cd "$1" && pwd)" | sha256sum | cut -c1-8)"
  echo $((20000 + (0x$id % 400) * 10))
}

# Stops every process `devenv up` started in $1.
down() { # dir
  (cd "$1" && devenv processes down) >>"$T/devenv.log" 2>&1 || true
}

wait_pg() { # port
  local _
  for _ in $(seq 120); do
    pg_isready -q -h 127.0.0.1 -p "$1" && return 0
    sleep 0.5
  done
  return 1
}

# ── devenv.nix ────────────────────────────────────────────────────────────────

test_ports_follow_worktree_path() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  local dir out port
  for dir in "$T/main" "$T/wt-a"; do
    out="$(shell_vars "$dir" PORT VITE_PORT MYDIA_PG_PORT MYDIA_TEST_POSTGRES_URL CARGO_TARGET_DIR)"
    port="$(expected_port "$dir")"
    assert_eq "$(var PORT <<<"$out")" "$port" "$dir PORT"
    assert_eq "$(var VITE_PORT <<<"$out")" "$((port + 1))" "$dir VITE_PORT"
    assert_eq "$(var MYDIA_PG_PORT <<<"$out")" "$((port + 2))" "$dir MYDIA_PG_PORT"
    assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "postgres://postgres@127.0.0.1:$((port + 2))/postgres" "$dir MYDIA_TEST_POSTGRES_URL"
    # Every worktree builds into its own target/.
    assert_eq "$(var CARGO_TARGET_DIR <<<"$out")" "" "$dir CARGO_TARGET_DIR"
  done
}

test_local_overrides_derive_ports() {
  make_repo "$T/main"
  echo '{ env.PORT = "31330"; }' >"$T/main/devenv.local.nix"
  local out
  out="$(shell_vars "$T/main" PORT VITE_PORT MYDIA_PG_PORT MYDIA_TEST_POSTGRES_URL)"
  assert_eq "$(var PORT <<<"$out")" 31330 PORT
  assert_eq "$(var VITE_PORT <<<"$out")" 31331 VITE_PORT
  assert_eq "$(var MYDIA_PG_PORT <<<"$out")" 31332 MYDIA_PG_PORT
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "postgres://postgres@127.0.0.1:31332/postgres" MYDIA_TEST_POSTGRES_URL
}

test_playwright_guard() {
  make_repo "$T/ok"
  make_repo "$T/bad" 0.0.1
  (cd "$T/ok" && devenv shell -- true) >/dev/null 2>"$T/ok.err" || fail "devenv shell failed in ok"
  (cd "$T/bad" && devenv shell -- true) >/dev/null 2>"$T/bad.err" || fail "devenv shell failed in bad"
  if grep -q '@playwright/test' "$T/ok.err"; then fail "matching pin warned: $(cat "$T/ok.err")"; fi
  assert_contains "$(cat "$T/bad.err")" "pin @playwright/test to $MYDIA_NIX_PLAYWRIGHT_VERSION" "mismatch warning"
}

# `devenv up` starts this worktree's Postgres, the URL reaches it as a
# superuser, mydia_dev exists, fsync is off, and `devenv processes down` stops it.
test_postgres_up_and_down() {
  make_repo "$T/main"
  local port url
  port="$(($(expected_port "$T/main") + 2))"
  url="postgres://postgres@127.0.0.1:$port/postgres"
  (cd "$T/main" && devenv up -d postgres) >>"$T/devenv.log" 2>&1 || fail "devenv up failed, see $T/devenv.log"
  trap 'down "$T/main"' EXIT
  wait_pg "$port" || fail "Postgres is not up on $port"
  assert_eq "$(psql "$url" -XAtqc 'show fsync')" off fsync
  assert_eq "$(psql "$url" -XAtqc "select 1 from pg_database where datname = 'mydia_dev'")" 1 mydia_dev
  psql "$url" -XAtqc 'create database mydia_test_probe' >/dev/null || fail "postgres cannot create databases"
  down "$T/main"
  trap - EXIT
  if pg_isready -q -h 127.0.0.1 -p "$port"; then fail "Postgres still answers after devenv processes down"; fi
}

# A worktree's server from the old scripts/dev-pg holds the same port; entering
# the shell stops it, so `devenv up` can start its own.
test_postgres_replaces_legacy_server() {
  make_repo "$T/main"
  local port data
  port="$(($(expected_port "$T/main") + 2))"
  data="$T/main/.dev/pg/data"
  initdb -D "$data" -U postgres --auth=trust --no-sync >/dev/null 2>&1 || fail initdb
  pg_ctl -D "$data" -l "$T/legacy.log" -w -o "-c listen_addresses=127.0.0.1 -p $port -k ''" start >/dev/null 2>&1 || fail "legacy start, see $T/legacy.log"
  # shellcheck disable=SC2064 # expanded now: the trap runs after this function returns
  trap "down '$T/main'; pg_ctl -D '$data' -m immediate stop >/dev/null 2>&1; true" EXIT
  (cd "$T/main" && devenv shell -- true) >>"$T/devenv.log" 2>&1 || fail "devenv shell failed, see $T/devenv.log"
  [ -f "$data/postmaster.pid" ] && fail "shell entry left the legacy server running"
  (cd "$T/main" && devenv up -d postgres) >>"$T/devenv.log" 2>&1 || fail "devenv up failed, see $T/devenv.log"
  wait_pg "$port" || fail "Postgres is not up on $port"
  assert_eq "$(psql "postgres://postgres@127.0.0.1:$port/postgres" -XAtqc "select 1 from pg_database where datname = 'mydia_dev'")" 1 "devenv's server answers"
  down "$T/main"
  trap - EXIT
}

# A worktree with no Postgres of its own reuses another worktree's answering
# server: `devenv shell` exports that URL and says so, and
# scripts/test-postgres-url prints it. Its own server wins when it answers.
test_postgres_reuses_other_worktree() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  local main_port main_url wt_port wt_url out err
  main_port="$(($(expected_port "$T/main") + 2))"
  main_url="postgres://postgres@127.0.0.1:$main_port/postgres"
  wt_port="$(($(expected_port "$T/wt-a") + 2))"
  wt_url="postgres://postgres@127.0.0.1:$wt_port/postgres"
  (cd "$T/main" && devenv up -d postgres) >>"$T/devenv.log" 2>&1 || fail "devenv up failed, see $T/devenv.log"
  # shellcheck disable=SC2064 # expanded now: the trap runs after this function returns
  trap "down '$T/main'; down '$T/wt-a'" EXIT
  wait_pg "$main_port" || fail "Postgres is not up on $main_port"
  out="$(shell_vars "$T/wt-a" MYDIA_TEST_POSTGRES_URL)" || fail "devenv shell failed in wt-a"
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "$main_url" "wt-a reuses main's Postgres"
  err="$( (cd "$T/wt-a" && devenv shell -- true) 2>&1 >/dev/null )" || fail "devenv shell failed in wt-a"
  assert_contains "$err" "using $main_url" "reuse notice"
  assert_eq "$( (cd "$T/wt-a" && devenv shell -- scripts/test-postgres-url) 2>>"$T/devenv.log")" "$main_url" "test-postgres-url picks main"
  # Once the worktree has its own server, that one wins.
  down "$T/main"
  if pg_isready -q -h 127.0.0.1 -p "$main_port"; then fail "main's Postgres still answers"; fi
  (cd "$T/wt-a" && devenv up -d postgres) >>"$T/devenv.log" 2>&1 || fail "devenv up failed in wt-a, see $T/devenv.log"
  wait_pg "$wt_port" || fail "Postgres is not up on $wt_port"
  out="$(shell_vars "$T/wt-a" MYDIA_TEST_POSTGRES_URL)" || fail "devenv shell failed in wt-a"
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "$wt_url" "wt-a uses its own Postgres"
  down "$T/wt-a"
  trap - EXIT
}

# With no server answering anywhere the URL stays this worktree's own port and
# shell entry warns loudly that database tests run on SQLite only.
test_postgres_missing_warns() {
  make_repo "$T/main"
  local url out err
  url="postgres://postgres@127.0.0.1:$(($(expected_port "$T/main") + 2))/postgres"
  out="$(shell_vars "$T/main" MYDIA_TEST_POSTGRES_URL)" || fail "devenv shell failed"
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "$url" "own URL kept"
  err="$( (cd "$T/main" && devenv shell -- true) 2>&1 >/dev/null )" || fail "devenv shell failed"
  assert_contains "$err" "WARNING: no Postgres answers at $url" "missing server warning"
  assert_contains "$err" "database tests will run on SQLite only" "warning says the consequence"
  assert_contains "$err" "devenv up -d postgres" "warning says how to start it"
  if (cd "$T/main" && devenv shell -- scripts/test-postgres-url) >/dev/null 2>>"$T/devenv.log"; then
    fail "test-postgres-url found a server when none answers"
  fi
  true
}

# ── scripts/seed-target ───────────────────────────────────────────────────────

# A main checkout with a fake build: target/debug holding one artifact.
make_built_repo() { # dir
  make_repo "$1"
  mkdir -p "$1/target/debug/deps"
  echo artifact >"$1/target/debug/deps/libfoo-0123456789abcdef.rlib"
  touch "$1/target/CACHEDIR.TAG"
}

test_seed_copies_main_target() {
  make_built_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  if [ -n "${CI-}" ]; then
    # CI leaves the task out of devenv.nix (no main checkout to seed from).
    (cd "$T/wt-a" && scripts/seed-target) >>"$T/devenv.log" 2>&1 || fail "seed-target failed"
  else
    # Shell entry runs it.
    (cd "$T/wt-a" && devenv shell -- true) >>"$T/devenv.log" 2>&1 || fail "devenv shell failed"
  fi
  assert_eq "$(cat "$T/wt-a/target/debug/deps/libfoo-0123456789abcdef.rlib" 2>/dev/null)" artifact "seeded artifact"
  [ -f "$T/wt-a/target/CACHEDIR.TAG" ] || fail "CACHEDIR.TAG not copied"
  [ -e "$T/wt-a/target.seeding" ] && fail "temp dir left behind"
  # A worktree's own target/ is never replaced, and the main checkout is never seeded.
  echo mine >"$T/wt-a/target/debug/deps/libfoo-0123456789abcdef.rlib"
  (cd "$T/wt-a" && scripts/seed-target) >/dev/null
  assert_eq "$(cat "$T/wt-a/target/debug/deps/libfoo-0123456789abcdef.rlib")" mine "existing target kept"
  (cd "$T/main" && scripts/seed-target) >/dev/null
  true
}

test_seed_skips_while_main_builds() {
  make_built_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  # Hold cargo's lock as a build in the main checkout would.
  flock "$T/main/target/debug/.cargo-lock" sleep 30 &
  local holder=$!
  sleep 0.5
  local out
  out="$(cd "$T/wt-a" && MYDIA_SEED_WAIT=1 scripts/seed-target 2>&1)"
  kill "$holder" 2>/dev/null
  assert_contains "$out" "stayed locked" "skip message"
  [ -e "$T/wt-a/target" ] && fail "target/ created while main was locked"
  [ -e "$T/wt-a/target.seeding" ] && fail "temp dir left behind"
  true
}

# Outside CI the shell wraps rustc with kache and puts its shims first on PATH;
# in CI the shell leaves kache out.
test_kache_setup() {
  make_repo "$T/main"
  local out wrapper path first
  out="$(shell_vars "$T/main" RUSTC_WRAPPER PATH)"
  wrapper="$(var RUSTC_WRAPPER <<<"$out")"
  path="$(var PATH <<<"$out")"
  first="${path%%:*}"
  if [ -n "${CI-}" ]; then
    assert_eq "$wrapper" "" "RUSTC_WRAPPER in CI"
    case ":$path:" in
      */kache-*-shims/bin:*) fail "kache shims on PATH in CI: $path" ;;
    esac
  else
    assert_contains "$wrapper" "-kache-" "RUSTC_WRAPPER is kache"
    case "$wrapper" in
      */bin/kache) ;;
      *) fail "RUSTC_WRAPPER is not .../bin/kache: $wrapper" ;;
    esac
    [ -x "$wrapper" ] || fail "RUSTC_WRAPPER is not executable: $wrapper"
    [ -x "$wrapper-engine" ] || fail "kache-engine missing beside kache: $wrapper"
    assert_contains "$first" "-kache-" "PATH starts with kache shims"
    assert_contains "$first" "-shims/bin" "PATH starts with kache shims"
    [ -x "$first/cargo" ] || fail "no cargo shim in $first"
    [ -x "$first/rustdoc" ] || fail "no rustdoc shim in $first"
    [ -x "$first/cc" ] || fail "no cc shim in $first"
  fi
}

# Dart's build hooks (nativeapi's, in every player test and build) take the
# first `clang` on PATH, resolve its symlinks and run the result, so it has to
# be a compiler of the shell's own and not a link to kache.
test_clang_for_dart_build_hooks() {
  [ -z "${CI-}" ] || return 0 # the player is not in CI's shell
  make_repo "$T/main"
  local clang
  clang="$(cd "$T/main" && devenv shell -- bash -c 'echo "clang=$(readlink -f "$(command -v clang)")"' 2>>"$T/devenv.log" | var clang)"
  assert_contains "$clang" "/nix/store/" "clang comes from the shell"
  assert_contains "${clang##*/}" "clang" "clang resolves to a clang"
  printf '#include <string>\nint main() { return std::string("a").size() - 1; }\n' >"$T/hook.cc"
  "$clang" -fPIC -std=c++17 -x c++ "$T/hook.cc" -l stdc++ -o "$T/hook" || fail "$clang does not compile C++"
  "$T/hook" || fail "the compiled program fails"
}

# ── scripts/agent-env ─────────────────────────────────────────────────────────

# Sources $1 (a CLAUDE_ENV_FILE) the way Claude Code does before a command, in
# directory $2, from the clean environment saved as the session's, and prints
# the named variables.
claude_command() { # env-file dir var...
  local file="$1" dir="$2"
  shift 2
  local -a session_env=(env -i)
  while IFS= read -r -d '' kv; do session_env+=("$kv"); done <"$file.mydia-base"
  (cd "$dir" && "${session_env[@]}" VARS="$*" bash -c 'source "$0" && for v in $VARS; do printf "%s=%s\n" "$v" "${!v-}"; done' "$file")
}

test_agent_env() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  local out
  out="$(CLAUDE_ENV_FILE="$T/env" CLAUDE_PROJECT_DIR="$T/main" "$T/main/scripts/agent-env" 2>>"$T/devenv.log")"
  assert_contains "$out" "PORT=$(expected_port "$T/main")" "summary line"

  out="$(claude_command "$T/env" "$T/main" PORT RUSTC_WRAPPER PATH)"
  assert_eq "$(var PORT <<<"$out")" "$(expected_port "$T/main")" "main PORT"
  # The session's own PATH entries (profiles, wrappers) survive.
  local entry
  while IFS= read -r entry; do
    assert_contains ":$(var PATH <<<"$out"):" ":$entry:" "PATH keeps the session's entries"
  done < <(tr '\0' '\n' <"$T/env.mydia-base" | sed -n 's/^PATH=//p' | tr ':' '\n' | grep -v '^/nix/store/' | grep .)

  # A command in another worktree gets that worktree's environment.
  out="$(claude_command "$T/env" "$T/wt-a" PORT DEVENV_ROOT)"
  assert_eq "$(var PORT <<<"$out")" "$(expected_port "$T/wt-a")" "wt-a PORT"
  assert_eq "$(var DEVENV_ROOT <<<"$out")" "$(cd "$T/wt-a" && pwd)" "wt-a DEVENV_ROOT"

  # Cached: no devenv evaluation the second time, rebuilt after devenv.nix changes.
  local cached="$T/main/.devenv/agent-exports.sh" before
  before="$(stat -c %Y.%N "$cached")"
  "$T/main/scripts/devenv-exports" "$T/main" "$T/env.mydia-base" >/dev/null 2>&1
  assert_eq "$(stat -c %Y.%N "$cached")" "$before" "cache reused"
  sleep 1
  touch "$T/main/devenv.nix"
  "$T/main/scripts/devenv-exports" "$T/main" "$T/env.mydia-base" >/dev/null 2>>"$T/devenv.log"
  [ "$T/main/devenv.nix" -nt "$cached" ] && fail "cache not rebuilt after devenv.nix changed"
  true
}

# The session's cached exports name the server that answered when they were
# built; the hook's snippet resolves MYDIA_TEST_POSTGRES_URL before each
# command, so a worktree reaches Postgres another worktree started later.
test_agent_env_reuses_other_worktree_postgres() {
  make_repo "$T/main"
  make_worktree "$T/main" "$T/wt-a"
  local port url summary out
  port="$(($(expected_port "$T/main") + 2))"
  url="postgres://postgres@127.0.0.1:$port/postgres"
  summary="$(CLAUDE_ENV_FILE="$T/env-wt" CLAUDE_PROJECT_DIR="$T/wt-a" "$T/wt-a/scripts/agent-env" 2>>"$T/devenv.log")" ||
    fail "agent-env failed"
  assert_contains "$summary" "WARNING: no Postgres answers" "summary warns when nothing answers"
  (cd "$T/main" && devenv up -d postgres) >>"$T/devenv.log" 2>&1 || fail "devenv up failed, see $T/devenv.log"
  # shellcheck disable=SC2064 # expanded now: the trap runs after this function returns
  trap "down '$T/main'" EXIT
  wait_pg "$port" || fail "Postgres is not up on $port"
  out="$(claude_command "$T/env-wt" "$T/wt-a" MYDIA_TEST_POSTGRES_URL)"
  assert_eq "$(var MYDIA_TEST_POSTGRES_URL <<<"$out")" "$url" "wt-a command reuses main's Postgres"
  down "$T/main"
  trap - EXIT
}

test_agent_env_without_devenv() {
  make_repo "$T/main"
  # A PATH with the tools the hook needs, but no devenv.
  mkdir -p "$T/bin"
  local c
  for c in bash env git dirname cat cp mv rm mkdir mktemp sort stat; do
    ln -s "$(command -v "$c")" "$T/bin/$c"
  done
  local out
  out="$(PATH="$T/bin" CLAUDE_ENV_FILE="$T/env" CLAUDE_PROJECT_DIR="$T/main" "$T/main/scripts/agent-env" 2>&1)" ||
    fail "agent-env failed without devenv: $out"
  assert_contains "$out" "not loaded" "message"
}

# ── runner ────────────────────────────────────────────────────────────────────

command -v devenv >/dev/null || fail "devenv is not on PATH"
[ -n "${MYDIA_NIX_PLAYWRIGHT_VERSION-}" ] || fail "run this in the devenv shell: devenv shell -- scripts/test-dev-env.sh"

cases=("$@")
[ ${#cases[@]} -gt 0 ] || mapfile -t cases < <(declare -F | awk '$3 ~ /^test_/ {print $3}')

base="${MYDIA_TEST_TMP:-$(mktemp -d "${TMPDIR:-/tmp}/mydia-dev-env.XXXXXX")}"
failed=0
for c in "${cases[@]}"; do
  T="$base/$c"
  rm -rf "$T"
  mkdir -p "$T"
  T="$(cd "$T" && pwd)"
  if (set -e; "$c") 2>"$T/stderr"; then
    echo "ok   $c"
  else
    echo "FAIL $c"
    sed 's/^/     /' "$T/stderr"
    failed=1
  fi
done
[ "$failed" = 0 ] && rm -rf "$base"
exit "$failed"
