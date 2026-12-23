#!/usr/bin/env bash
#
# Assert scripts/ci-plan.sh holds its contract: no Nix, nix-eval-jobs is a
# stub on PATH that replays JSONL fixtures.
#
# The planner decides which flake checks CI builds. A check it wrongly calls
# cached is never built, and nothing else notices, so the selection rules are
# asserted directly.
set -euo pipefail
export LC_ALL=C.UTF-8

cd "$(dirname "$0")/../.."

readonly SCRIPT="scripts/ci-plan.sh"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

mkdir "$tmp/bin"
cat > "$tmp/bin/nix-eval-jobs" <<'STUB'
#!/usr/bin/env bash
echo "$*" >> "$STUB_LOG"
case "$*" in
  *ciInternal*) cat "$FIXTURES/internal.jsonl" ;;
  *ciAndroid*) cat "$FIXTURES/android.jsonl" ;;
  *) cat "$FIXTURES/checks.jsonl" ;;
esac
exit "${STUB_EXIT:-0}"
STUB
chmod +x "$tmp/bin/nix-eval-jobs"
export PATH="$tmp/bin:$PATH" STUB_LOG="$tmp/calls" FIXTURES="$tmp/fx"
mkdir "$FIXTURES"

fail=0
note_failure() { echo "FAIL: $*" >&2; fail=1; }

expect_json() {
  local label="$1" want="$2" got="$3"
  want="$(jq -cS . <<<"$want")"
  got="$(jq -cS . <<<"$got" 2>/dev/null || printf '%s' "$got")"
  [ "$want" = "$got" ] || note_failure "$label:"$'\n'"  got    $got"$'\n'"  wanted $want"
}

# The build matrices alone; `all` has its own case.
matrices() { jq -c '{inputs, checks}' <<<"$1" 2>/dev/null || printf '%s' "$1"; }

# Store paths are fixture names, never real outputs.
drv() { printf '/nix/store/%032d-%s.drv' 0 "$1"; }
outp() { printf '/nix/store/%032d-%s' 1 "$1"; }

# One nix-eval-jobs line: job <attr> <cacheStatus> [neededBuild drv names...]
job() {
  local attr="$1" status="$2"
  shift 2
  local needed=()
  for n in "$@"; do needed+=("$(drv "$n")"); done
  jq -cn --arg attr "$attr" --arg status "$status" --arg drv "$(drv "$attr")" \
    --arg out "$(outp "$attr")" \
    --args '{attr: $attr, attrPath: [$attr], cacheStatus: $status,
             isCached: ($status != "notBuilt"), drvPath: $drv, outputs: {out: $out},
             neededBuilds: $ARGS.positional, neededSubstitutes: []}' "${needed[@]}"
}

# One ciInternal line: internal <attr> <drv name>
internal() {
  jq -cn --arg attr "$1" --arg drv "$(drv "$2")" --arg out "$(outp "$2")" \
    '{attr: $attr, attrPath: [$attr], drvPath: $drv, outputs: {out: $out}}'
}

# player-p2p-so and its alias are one derivation.
write_internal() {
  {
    internal player-codegen player-codegen
    internal player-p2p-so p2p-so
    internal p2p-so-alias p2p-so
    internal cargoDeps-mydia_smb smb-deps
  } > "$FIXTURES/internal.jsonl"
}
write_internal

# The ciAndroid pass: the shell and the stamp. write_android <stamp status>
write_android() {
  {
    job shell notBuilt
    job stamp "$1"
  } > "$FIXTURES/android.jsonl"
}
write_android cached

# 1. Three checks, two cached: only the uncached one, no inputs.
{
  job guards cached
  job rust-mydia_smb-fmt notBuilt rust-mydia_smb-fmt
  job rust-plugins cached
} > "$FIXTURES/checks.jsonl"
: > "$STUB_LOG"
out="$("$SCRIPT")" || note_failure "one uncached check: exited non-zero"
expect_json "one uncached check" \
  '{"inputs":[],"checks":[{"name":"rust","attrs":"checks.x86_64-linux.rust-mydia_smb-fmt","also":""}]}' \
  "$(matrices "$out")"
grep -q -- '--flake \.#checks\.x86_64-linux ' "$STUB_LOG" || note_failure "checks not evaluated from .#checks.x86_64-linux"
grep -q -- '--check-cache-status' "$STUB_LOG" || note_failure "--check-cache-status not passed"
grep -q -- '--flake \.#checks\.x86_64-linux .*--select .*nixos-' "$STUB_LOG" \
  || note_failure "the nixos-* checks are evaluated: they belong to ci-nixos.yml"
grep -q -- '--force-recurse' "$STUB_LOG" || note_failure "--force-recurse not passed"

# 2. Groups, and shared inputs. A ciInternal derivation that the uncached checks
#    of two or more groups still need is an input, named by its first alias. One
#    that only checks of a single group need (cargoDeps-mydia_smb) is not: it
#    goes in that group's `also`, which pushes it. Nor is a shared derivation outside ciInternal.
#    "local" is not "cached", and a name no rule knows goes to `rust`.
{
  job player-web notBuilt player-web player-codegen some-shared-tool
  job player-linux notBuilt player-linux player-codegen p2p-so
  job player-icons notBuilt player-icons player-codegen
  job player-l10n-test notBuilt player-l10n-test player-codegen
  job player-analyze notBuilt player-analyze player-codegen
  job player-test-web notBuilt player-test-web player-codegen
  job player-test notBuilt player-test player-codegen
  job player-e2e notBuilt player-e2e p2p-so
  job rust-mydia_smb-test notBuilt rust-mydia_smb-test smb-deps some-shared-tool
  job rust-mydia_smb-clippy local smb-deps
  job rust-mydia_media_names-test cached
  job guards notBuilt guards
  job ci-crate-list notBuilt ci-crate-list
  job zz-unknown notBuilt zz-unknown
} > "$FIXTURES/checks.jsonl"
out="$("$SCRIPT")" || note_failure "groups: exited non-zero"
expect_json "groups and shared inputs" '{
  "inputs": [
    {"name":"p2p-so-alias","attr":"ciInternal.p2p-so-alias"},
    {"name":"player-codegen","attr":"ciInternal.player-codegen"}
  ],
  "checks": [
    {"name":"player","also":"",
     "attrs":"checks.x86_64-linux.player-analyze checks.x86_64-linux.player-icons checks.x86_64-linux.player-l10n-test checks.x86_64-linux.player-linux checks.x86_64-linux.player-test-web checks.x86_64-linux.player-web"},
    {"name":"player-e2e","attrs":"checks.x86_64-linux.player-e2e",
     "also":"ciInternal.e2e-binaries-deps ciInternal.player-e2e-bundle"},
    {"name":"player-test","attrs":"checks.x86_64-linux.player-test","also":""},
    {"name":"rust","also":"ciInternal.cargoDeps-mydia_smb",
     "attrs":"checks.x86_64-linux.ci-crate-list checks.x86_64-linux.guards checks.x86_64-linux.rust-mydia_smb-clippy checks.x86_64-linux.rust-mydia_smb-test checks.x86_64-linux.zz-unknown"}
  ]
}' "$(matrices "$out")"

# 3. Everything cached: both matrices empty, printed as [] so the workflow's
#    empty-matrix guards match; `all` still lists every check and every
#    ciInternal attribute (aliases included) with its output path, for pins,
#    plus the Android stamp and never the Android shell, whose closure holds
#    the unfree SDK.
{
  job guards cached
  job player-test cached
} > "$FIXTURES/checks.jsonl"
out="$("$SCRIPT")" || note_failure "all cached: exited non-zero"
grep -q '"inputs":\[\],"checks":\[\],' <<<"$out" || note_failure "all cached: got '$out', wanted compact empty matrices"
expect_json "all for pins" "$(jq -cn --arg o "$(outp '')" '[
  {name: "android-stamp", out: "\($o)stamp"},
  {name: "cargoDeps-mydia_smb", out: "\($o)smb-deps"},
  {name: "guards", out: "\($o)guards"},
  {name: "p2p-so-alias", out: "\($o)p2p-so"},
  {name: "player-codegen", out: "\($o)player-codegen"},
  {name: "player-p2p-so", out: "\($o)p2p-so"},
  {name: "player-test", out: "\($o)player-test"}
]')" "$(jq -c .all <<<"$out")"

# 3a. A ciAndroid pass without a stamp fails the plan: the pins would lose it.
{ job shell notBuilt; } > "$FIXTURES/android.jsonl"
if "$SCRIPT" >/dev/null 2>&1; then
  note_failure "missing stamp: exited zero"
fi
write_android cached

# 3b. A ciInternal entry without a drvPath is ignored, not fatal.
{
  cat "$FIXTURES/internal.jsonl"
  jq -cn '{attr: "noDrv", attrPath: ["noDrv"]}'
} > "$FIXTURES/internal.jsonl.new"
mv "$FIXTURES/internal.jsonl.new" "$FIXTURES/internal.jsonl"
{
  job player-test notBuilt player-test player-codegen
  job player-web notBuilt player-web player-codegen
} > "$FIXTURES/checks.jsonl"
out="$("$SCRIPT")" || note_failure "entry without drvPath: exited non-zero"
expect_json "entry without drvPath" '["player-codegen"]' "$(jq -c '.inputs | map(.name)' <<<"$out")"
if jq -e '.all | any(.name == "noDrv")' <<<"$out" >/dev/null; then
  note_failure "entry without drvPath or outputs listed for pins"
fi
write_internal

# 4. An evaluation error fails the plan and names the attribute.
{
  job guards notBuilt guards
  jq -cn '{attr: "player-test", attrPath: ["player-test"], error: "pubspec.lock.json is stale"}'
} > "$FIXTURES/checks.jsonl"
if err="$("$SCRIPT" 2>&1 >/dev/null)"; then
  note_failure "eval error: exited zero"
fi
grep -q '^::error::.*player-test.*pubspec.lock.json is stale' <<<"$err" || note_failure "eval error: no ::error:: naming the attribute"

# 5. nix-eval-jobs itself failing fails the plan.
{ job guards notBuilt guards; } > "$FIXTURES/checks.jsonl"
if STUB_EXIT=1 "$SCRIPT" >/dev/null 2>&1; then
  note_failure "nix-eval-jobs failure: exited zero"
fi

if [ "$fail" -ne 0 ]; then
  exit 1
fi
echo "ci-plan-test.sh: ok"
