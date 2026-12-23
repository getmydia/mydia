#!/usr/bin/env bash
#
# Assert when scripts/ci-verdict.sh passes a run. It is the one required check,
# so a result it wrongly accepts can merge.
set -euo pipefail
cd "$(dirname "$0")/../.."

fail=0

# needs [<jq edit>]: a run where everything ran and passed, then edited.
needs() {
  jq -c "${1:-.}" <<'JSON'
{
  "changes": {"result": "success", "outputs": {"server": "true", "smb": "true"}},
  "repo-checks": {"result": "success", "outputs": {}},
  "plan": {"result": "success", "outputs": {"checks": "[{\"name\":\"rust\"}]"}},
  "inputs": {"result": "success", "outputs": {}},
  "checks": {"result": "success", "outputs": {}},
  "server": {"result": "success", "outputs": {}},
  "smb": {"result": "success", "outputs": {}}
}
JSON
}

# check <pass|fail> <label> <needs json> [<text the output must hold>]
check() {
  local got=pass out
  out="$(NEEDS="$3" scripts/ci-verdict.sh 2>&1)" || got=fail
  [ "$got" = "$1" ] || { echo "FAIL: $2: ${got}ed, wanted $1" >&2; fail=1; }
  grep -qF -- "${4:-}" <<<"$out" || { echo "FAIL: $2: the output does not name '$4'" >&2; fail=1; }
}

check pass "everything passed" "$(needs)" "server: success"
check pass "the server was not needed" "$(needs '.server.result = "skipped" | .changes.outputs.server = "false"')"
check pass "nor was SMB" "$(needs '.smb.result = "skipped" | .changes.outputs.smb = "false"')"
check pass "every Nix check was cached" "$(needs '.checks.result = "skipped" | .inputs.result = "skipped" | .plan.outputs.checks = "[]"')"
check pass "a fork, whose inputs are never built apart" "$(needs '.inputs.result = "skipped"')"

check fail "the server was needed but skipped" "$(needs '.server.result = "skipped"')" "::error::server"
check fail "SMB was needed but skipped" "$(needs '.smb.result = "skipped"')" "::error::smb"
check fail "planned checks were skipped" "$(needs '.checks.result = "skipped"')" "::error::checks"
check fail "changes broke and the rest was skipped" \
  "$(needs '.[].result = "skipped" | .changes = {result: "failure", outputs: {}}')" "::error::changes"
check fail "the plan broke" "$(needs '.plan = {result: "failure", outputs: {}} | .checks.result = "skipped"')" "::error::plan"
check fail "an unneeded job failed anyway" "$(needs '.server.result = "failure" | .changes.outputs.server = "false"')" "::error::server"
check fail "an input failed" "$(needs '.inputs.result = "failure"')" "::error::inputs"
check fail "a job was canceled" "$(needs '.server.result = "cancelled"')" "::error::server"
check fail "repo checks were skipped" "$(needs '."repo-checks".result = "skipped"')" "::error::repo-checks"
check fail "a job is missing" "$(needs 'del(.smb)')" "::error::smb"
check fail "a job the script does not know" "$(needs '.extra = {result: "success", outputs: {}}')" "::error::extra"
check fail "not JSON" "nonsense"
check fail "nothing at all" ""

[ "$fail" -eq 0 ] && echo "ci-verdict-test.sh: ok"
exit "$fail"
