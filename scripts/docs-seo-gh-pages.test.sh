#!/usr/bin/env bash
# Tests scripts/docs-seo-gh-pages.sh against a fixture shaped like gh-pages.
# Run: bash scripts/docs-seo-gh-pages.test.sh
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
script="$here/docs-seo-gh-pages.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
site="$tmp/site"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

page() { # page <version> <rel dir, "" for root>
  mkdir -p "$site/$1/$2"
  printf '<html><head><link rel="canonical" href="https://docs.mydia.dev/%s/%s"></head></html>\n' "$1" "$2" \
    > "$site/$1/$2index.html"
}

page 0.20.0 ""
page 0.20.0 "a/"
ln -s 0.20.0 "$site/latest"
page 0.19.0 ""
page 0.19.0 "a/"
page 0.19.0 "gone/"
# The oldest versions were built when the docs lived on GitHub Pages' own host.
mkdir -p "$site/0.7.4/a"
printf '<html><head><link rel="canonical" href="https://getmydia.github.io/mydia/0.7.4/a/"></head></html>\n' \
  > "$site/0.7.4/a/index.html"
# Built after canonical_version: latest, so already on /latest/.
mkdir -p "$site/0.19.5/a" "$site/0.19.5/gone"
for rel in a gone; do
  printf '<html><head><link rel="canonical" href="https://docs.mydia.dev/latest/%s/"></head></html>\n' "$rel" \
    > "$site/0.19.5/$rel/index.html"
done
cp "$site/0.19.5/a/index.html" "$tmp/0.19.5-a-before.html"

canonical() { grep -o 'rel="canonical" href="[^"]*"' "$1" | sed 's/.*href="//; s/"$//'; }

bash "$script" "$site" > /dev/null

grep -qx 'Sitemap: https://docs.mydia.dev/latest/sitemap.xml' "$site/robots.txt" || fail "robots.txt has no latest sitemap"
grep -q 'content="0; url=latest/"' "$site/index.html" || fail "root index.html is not an instant redirect to latest/"
grep -q 'href="https://docs.mydia.dev/latest/"' "$site/index.html" || fail "root index.html has no canonical on latest/"

[ "$(canonical "$site/0.19.0/index.html")" = "https://docs.mydia.dev/latest/" ] || fail "0.19.0/ canonical not rewritten"
[ "$(canonical "$site/0.19.0/a/index.html")" = "https://docs.mydia.dev/latest/a/" ] || fail "0.19.0/a/ canonical not rewritten"

[ "$(canonical "$site/0.7.4/a/index.html")" = "https://docs.mydia.dev/latest/a/" ] || fail "0.7.4/a/ canonical on the old host not rewritten"

grep -q '<meta name="robots" content="noindex">' "$site/0.19.0/gone/index.html" || fail "0.19.0/gone/ has no noindex"
! grep -q 'rel="canonical"' "$site/0.19.0/gone/index.html" || fail "0.19.0/gone/ keeps a canonical next to noindex"

[ "$(canonical "$site/0.20.0/a/index.html")" = "https://docs.mydia.dev/latest/a/" ] || fail "latest target canonical not on /latest/"

cmp -s "$site/0.19.5/a/index.html" "$tmp/0.19.5-a-before.html" || fail "a /latest/ canonical that resolves was modified"
grep -q '<meta name="robots" content="noindex">' "$site/0.19.5/gone/index.html" || fail "0.19.5/gone/ points at a missing /latest/ page"
! grep -q 'rel="canonical"' "$site/0.19.5/gone/index.html" || fail "0.19.5/gone/ keeps a canonical next to noindex"

cp -a "$site" "$tmp/after-first"
bash "$script" "$site" > /dev/null
diff -r "$site" "$tmp/after-first" > /dev/null || fail "a second run changed files"
[ "$(grep -c noindex "$site/0.19.0/gone/index.html")" = 1 ] || fail "noindex duplicated"

echo "docs-seo-gh-pages: all checks passed"
