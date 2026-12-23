#!/usr/bin/env bash
#
# Assert scripts/ci-android-stamp.sh: `cached` skips the APK build, so only a
# stamp the cache really holds may say so. No Nix: a stub on PATH.
set -euo pipefail
cd "$(dirname "$0")/../.."

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
cat > "$tmp/bin/nix" <<'STUB'
#!/usr/bin/env bash
case "$1" in
  eval) [ "$EVAL" = ok ] || exit 1; echo /nix/store/x-android-apk-stamp ;;
  path-info)
    [[ "$*" == *"--store https://cache.mydia.dev"*"/nix/store/x-android-apk-stamp"* ]] || exit 3
    [ "$CACHE" = hit ] || exit 1
    echo /nix/store/x-android-apk-stamp
    ;;
esac
STUB
chmod +x "$tmp/bin/nix"
export PATH="$tmp/bin:$PATH"

fail=0
got="$(EVAL=ok CACHE=hit scripts/ci-android-stamp.sh)" || true
[ "$got" = cached ] || { echo "FAIL: a cached stamp gave '$got'" >&2; fail=1; }
got="$(EVAL=ok CACHE=miss scripts/ci-android-stamp.sh)" || true
[ "$got" = needed ] || { echo "FAIL: a missing stamp gave '$got'" >&2; fail=1; }
if EVAL=broken CACHE=hit scripts/ci-android-stamp.sh > /dev/null 2>&1; then
  echo "FAIL: a stamp that does not evaluate exited zero" >&2
  fail=1
fi

[ "$fail" -eq 0 ] && echo "ci-android-stamp-test.sh: ok"
exit "$fail"
