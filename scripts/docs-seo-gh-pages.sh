#!/usr/bin/env bash
# Points the docs versions already published on gh-pages at /latest/.
#
# mike never rebuilds an old version, so pages built before
# `canonical_version: latest` keep a canonical naming their own version and
# search engines index every version as a separate copy. This script, run on
# a checkout of gh-pages:
#
#   1. writes robots.txt at the root, naming the /latest/ sitemap;
#   2. rewrites the root index.html from docs/overrides/mike-redirect.html;
#   3. in every version other than the one `latest` points at, rewrites each
#      page's canonical to the same path under /latest/, or, when that page
#      no longer exists in latest, replaces the canonical with noindex.
#
# It edits files in place and commits nothing: review `git diff`, then commit
# and push. Rerunning it changes nothing, because only canonicals naming
# their own version are touched.
# See design/specs/2026-12-09-site-seo-design.md.
#
# Usage: scripts/docs-seo-gh-pages.sh <gh-pages checkout>
set -euo pipefail

origin="https://docs.mydia.dev"
old_origin="https://getmydia.github.io/mydia"
template="$(cd "$(dirname "$0")/.." && pwd)/docs/overrides/mike-redirect.html"

if [ $# -ne 1 ] || [ ! -d "$1" ]; then
  echo "usage: $0 <gh-pages checkout>" >&2
  exit 2
fi
dir="$(cd "$1" && pwd)"

if [ ! -L "$dir/latest" ]; then
  echo "$dir/latest is not a symlink; is this a gh-pages checkout?" >&2
  exit 1
fi
target="$(basename "$(readlink "$dir/latest")")"

printf 'User-agent: *\nAllow: /\n\nSitemap: %s/latest/sitemap.xml\n' "$origin" > "$dir/robots.txt"
sed 's#{{href}}#latest/#g' "$template" > "$dir/index.html"

rewritten=0
noindexed=0
for vdir in "$dir"/*/; do
  version="$(basename "$vdir")"
  [ "$version" = latest ] || [ "$version" = "$target" ] && continue
  [ -L "${vdir%/}" ] && continue

  while IFS= read -r -d '' file; do
    href="$(grep -o '<link rel="canonical" href="[^"]*">' "$file" | head -n1 | sed 's/.*href="//; s/">$//')" || true
    # 0.7.4 was built while the docs still lived on GitHub Pages' own host.
    case "$href" in
      "$origin/$version/"*) rel="${href#"$origin/$version/"}" ;;
      "$old_origin/$version/"*) rel="${href#"$old_origin/$version/"}" ;;
      *) continue ;;
    esac
    if [ -z "$rel" ] || [ "${rel%/}" != "$rel" ]; then
      latest_file="$dir/$target/${rel}index.html"
    else
      latest_file="$dir/$target/$rel"
    fi

    # Escape the literal href for a sed pattern ('#' is the delimiter).
    pattern="$(printf '%s' "$href" | sed 's/[.[\*^$#]/\\&/g')"
    if [ -f "$latest_file" ]; then
      sed -i "s#<link rel=\"canonical\" href=\"$pattern\">#<link rel=\"canonical\" href=\"$origin/latest/$rel\">#" "$file"
      rewritten=$((rewritten + 1))
    else
      sed -i "s#<link rel=\"canonical\" href=\"$pattern\">#<meta name=\"robots\" content=\"noindex\">#" "$file"
      noindexed=$((noindexed + 1))
    fi
  done < <(find "$vdir" -name '*.html' -print0)
done

echo "latest -> $target; canonicals rewritten: $rewritten; pages marked noindex: $noindexed"
