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

# rbw's --folder falls back to a substring match, so `can-1` can return an
# item from `can-1-old`. apply must refuse it rather than write it.
cat >"$work/rbw" <<'EOF'
#!/usr/bin/env bash
[ "$1" = sync ] && exit 0
jq -n '{name: "auth/oauth2-proxy", folder: "can-1-old", notes: "A=1"}'
EOF
rm -f "$work/kubectl.calls"
if RBW="$work/rbw" KUBECTL="$work/kubectl" "$secrets" apply auth/oauth2-proxy >/dev/null 2>"$work/err"; then
  fail apply_rejects_item_from_other_folder "apply exited 0"
elif [ -e "$work/kubectl.calls" ]; then
  fail apply_rejects_item_from_other_folder "kubectl was called"
elif ! grep -q 'can-1-old' "$work/err"; then
  fail apply_rejects_item_from_other_folder "stderr does not name the folder: $(cat "$work/err")"
else
  pass apply_rejects_item_from_other_folder
fi

# Same for a name that is not the one asked for.
cat >"$work/rbw" <<'EOF'
#!/usr/bin/env bash
[ "$1" = sync ] && exit 0
jq -n '{name: "auth/oauth2-proxy-old", folder: "can-1", notes: "A=1"}'
EOF
rm -f "$work/kubectl.calls"
if RBW="$work/rbw" KUBECTL="$work/kubectl" "$secrets" apply auth/oauth2-proxy >/dev/null 2>&1; then
  fail apply_rejects_item_with_other_name "apply exited 0"
elif [ -e "$work/kubectl.calls" ]; then
  fail apply_rejects_item_with_other_name "kubectl was called"
else
  pass apply_rejects_item_with_other_name
fi

# The guard must still let an exact match through: kubectl applies exactly
# one Secret with the right identity and data, server-side, as infra-secrets.
cat >"$work/rbw" <<'EOF'
#!/usr/bin/env bash
[ "$1" = sync ] && exit 0
jq -n '{name: "auth/oauth2-proxy", folder: "can-1", notes: "client-id=abc"}'
EOF
cat >"$work/kubectl" <<EOF
#!/usr/bin/env bash
echo "\$*" >>"$work/kubectl.calls"
for a in "\$@"; do [ -f "\$a" ] && cp "\$a" "$work/applied.json"; done
exit 0
EOF
chmod +x "$work/rbw" "$work/kubectl"
rm -f "$work/kubectl.calls" "$work/applied.json"
if ! RBW="$work/rbw" KUBECTL="$work/kubectl" "$secrets" apply auth/oauth2-proxy >/dev/null 2>"$work/err"; then
  fail apply_writes_matching_item "apply failed: $(cat "$work/err")"
else
  calls=$(wc -l <"$work/kubectl.calls")
  got=$(jq -c '{ns: .metadata.namespace, name: .metadata.name, data: (.data | map_values(@base64d))}' "$work/applied.json")
  if [ "$calls" -eq 1 ] \
     && grep -q -- '--server-side' "$work/kubectl.calls" \
     && grep -q -- '--field-manager=infra-secrets' "$work/kubectl.calls" \
     && [ "$got" = '{"ns":"auth","name":"oauth2-proxy","data":{"client-id":"abc"}}' ]; then
    pass apply_writes_matching_item
  else
    fail apply_writes_matching_item "calls=$calls applied=$got"
  fi
fi

# seed stubs: rbw lists auth/oauth2-proxy as already seeded; kubectl serves
# every live Secret with one key whose value comes from $LIVE_VALUE; bw
# records each `create item` body.
cat >"$work/rbw" <<'EOF'
#!/usr/bin/env bash
case "$1" in
  sync) exit 0 ;;
  list) jq -n '[{name: "auth/oauth2-proxy", folder: "can-1"}]' ;;
  *) exit 1 ;;
esac
EOF
cat >"$work/kubectl" <<EOF
#!/usr/bin/env bash
jq -n --arg v "\$LIVE_VALUE" '{data: {K: (\$v | @base64)}}'
EOF
cat >"$work/bw" <<EOF
#!/usr/bin/env bash
case "\$1 \$2" in
  "sync "*) exit 0 ;;
  "list folders") echo '[{"name": "can-1", "id": "f1"}]' ;;
  "encode "*) base64 -w0 ;;
  "create item") base64 -d >>"$work/bw.created"; echo >>"$work/bw.created"; echo '{}' ;;
  *) exit 1 ;;
esac
EOF
chmod +x "$work/rbw" "$work/kubectl" "$work/bw"
seed() { BW_SESSION=x RBW="$work/rbw" BW="$work/bw" KUBECTL="$work/kubectl" "$secrets" seed; }

rm -f "$work/bw.created"
if ! LIVE_VALUE='v=1' seed >"$work/out" 2>"$work/err"; then
  fail seed_keeps_existing_and_creates_missing "seed failed: $(cat "$work/err")"
else
  created=$(jq -s 'length' "$work/bw.created")
  kept_auth=$(jq -s 'map(.name) | index("auth/oauth2-proxy")' "$work/bw.created")
  notes=$(jq -rs '.[0].notes' "$work/bw.created")
  folder=$(jq -rs '.[0].folderId' "$work/bw.created")
  if [ "$created" = 11 ] && [ "$kept_auth" = null ] && [ "$notes" = 'K=v=1' ] && [ "$folder" = f1 ] \
     && grep -q '^kept auth/oauth2-proxy' "$work/out"; then
    pass seed_keeps_existing_and_creates_missing
  else
    fail seed_keeps_existing_and_creates_missing "created=$created kept_auth=$kept_auth notes=$notes folder=$folder"
  fi
fi

rm -f "$work/bw.created"
if LIVE_VALUE=$'v\r' seed >/dev/null 2>"$work/err"; then
  fail seed_rejects_trailing_cr_before_creating "seed exited 0"
elif [ -e "$work/bw.created" ]; then
  fail seed_rejects_trailing_cr_before_creating "an item was created before the check"
elif grep -q $'v\r' "$work/err"; then
  fail seed_rejects_trailing_cr_before_creating "stderr leaked the value"
else
  pass seed_rejects_trailing_cr_before_creating
fi

rm -f "$work/bw.created"
if LIVE_VALUE=$'a\nb' seed >/dev/null 2>&1 || [ -e "$work/bw.created" ]; then
  fail seed_rejects_newline_before_creating "seed exited 0 or created an item"
else
  pass seed_rejects_newline_before_creating
fi

if [ "$failures" -gt 0 ]; then
  printf '%d failed\n' "$failures"
  exit 1
fi
echo "all passed"
