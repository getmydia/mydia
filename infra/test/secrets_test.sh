#!/usr/bin/env bash
# Tests for infra/secrets. Plain bash, no cluster and no vault needed:
#   bash infra/test/secrets_test.sh
# Every value here is invented.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
secrets="$here/../secrets"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

failures=0
pass() { printf 'ok   %s\n' "$1"; }
fail() { printf 'FAIL %s: %s\n' "$1" "$2"; failures=$((failures + 1)); }

# item NAME NOTES: an `rbw get --raw` document.
item() { jq -n --arg name "$1" --arg notes "$2" '{id: "x", name: $name, folder: "can-1", notes: $notes, data: null, fields: [], history: []}'; }

# render_ok TEST NAME NOTES JQ_EXPR EXPECTED
render_ok() {
  local out
  if ! out=$(item "$2" "$3" | "$secrets" render 2>"$work/err"); then
    fail "$1" "render exited non-zero: $(cat "$work/err")"
    return
  fi
  local got
  got=$(jq -c "$4" <<<"$out")
  if [ "$got" = "$5" ]; then pass "$1"; else fail "$1" "expected $5, got $got"; fi
}

# render_err TEST NAME NOTES STDERR_SUBSTRING
render_err() {
  if item "$2" "$3" | "$secrets" render >/dev/null 2>"$work/err"; then
    fail "$1" "render succeeded, expected an error"
  elif grep -qF -- "$4" "$work/err"; then
    pass "$1"
  else
    fail "$1" "stderr lacks '$4': $(cat "$work/err")"
  fi
}

decoded='.data | map_values(@base64d)'

render_ok render_basic plausible/plausible-secrets $'A=1\nB=two' \
  "{ns: .metadata.namespace, name: .metadata.name, type, kind, data: ($decoded)}" \
  '{"ns":"plausible","name":"plausible-secrets","type":"Opaque","kind":"Secret","data":{"A":"1","B":"two"}}'

render_ok render_value_with_equals_and_hash nix-cache/niks3-db 'URI=postgres://u:p@h/db?x=1#frag' \
  "$decoded | .URI" '"postgres://u:p@h/db?x=1#frag"'

render_ok render_keeps_spaces_and_quotes ns/s 'K= a "b" c ' \
  "$decoded | .K" '" a \"b\" c "'

render_ok render_skips_blank_and_comment_lines ns/s $'\n# note\n  # indented note\nA=1\n' \
  "$decoded" '{"A":"1"}'

render_ok render_strips_crlf ns/s $'A=1\r\nB=2\r\n' "$decoded" '{"A":"1","B":"2"}'

render_ok render_allows_empty_value ns/s 'A=' "$decoded" '{"A":""}'

render_err render_rejects_duplicate_key ns/s $'A=1\nA=2' 'duplicate keys in ns/s: A'
render_err render_rejects_bad_name nonamespace 'A=1' 'bad item name'
render_err render_rejects_three_part_name a/b/c 'A=1' 'bad item name'
render_err render_rejects_empty_notes ns/s '' 'no KEY=value lines'
render_err render_rejects_line_without_equals ns/s $'A=1\nnot-a-pair' 'line 2'
render_err render_rejects_invalid_key ns/s 'BAD KEY=1' 'invalid key'

# A failing line must never echo the line itself: it may hold a value.
if item ns/s $'A=1\nhunter2-secret' | "$secrets" render >/dev/null 2>"$work/err"; then
  fail render_error_hides_values "render succeeded"
elif grep -q hunter2 "$work/err"; then
  fail render_error_hides_values "stderr leaked the line"
else
  pass render_error_hides_values
fi

# apply must fail closed: if rbw cannot produce an item, kubectl never runs.
cat >"$work/rbw" <<'EOF'
#!/usr/bin/env bash
[ "$1" = sync ] && exit 0
exit 1
EOF
cat >"$work/kubectl" <<EOF
#!/usr/bin/env bash
echo called >>"$work/kubectl.calls"
EOF
chmod +x "$work/rbw" "$work/kubectl"
if RBW="$work/rbw" KUBECTL="$work/kubectl" "$secrets" apply plausible/plausible-secrets >/dev/null 2>&1; then
  fail apply_fails_closed_when_rbw_fails "apply exited 0"
elif [ -e "$work/kubectl.calls" ]; then
  fail apply_fails_closed_when_rbw_fails "kubectl was called"
else
  pass apply_fails_closed_when_rbw_fails
fi

# One bad item among good ones aborts before any write.
cat >"$work/rbw" <<EOF
#!/usr/bin/env bash
case "\$*" in
  sync) exit 0 ;;
  *good/one*) jq -n '{name: "good/one", folder: "can-1", notes: "A=1"}' ;;
  *bad/two*)  jq -n '{name: "bad/two", folder: "can-1", notes: ""}' ;;
  *) exit 1 ;;
esac
EOF
rm -f "$work/kubectl.calls"
if RBW="$work/rbw" KUBECTL="$work/kubectl" "$secrets" apply good/one bad/two >/dev/null 2>&1; then
  fail apply_renders_all_before_writing "apply exited 0"
elif [ -e "$work/kubectl.calls" ]; then
  fail apply_renders_all_before_writing "kubectl was called before every item rendered"
else
  pass apply_renders_all_before_writing
fi

if [ "$failures" -gt 0 ]; then
  printf '%d failed\n' "$failures"
  exit 1
fi
echo "all passed"
