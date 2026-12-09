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
#   3. in every version, the one `latest` points at included, rewrites each
#      canonical that names its own version to the same path under /latest/;
#   4. replaces with noindex any canonical whose page no longer exists in
#      latest, whether it named its own version or already named /latest/
#      (versions built with `canonical_version: latest` do).
#
# It edits files in place and commits nothing: review `git diff`, then commit
# and push. Rerun it after every release; a second run changes nothing.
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
  [ -L "${vdir%/}" ] && continue

  while IFS= read -r -d '' file; do
    href="$(grep -o '<link rel="canonical" href="[^"]*">' "$file" | head -n1 | sed 's/.*href="//; s/">$//')" || true
    # 0.7.4 was built while the docs still lived on GitHub Pages' own host.
    already_latest=false
    case "$href" in
      "$origin/$version/"*) rel="${href#"$origin/$version/"}" ;;
      "$old_origin/$version/"*) rel="${href#"$old_origin/$version/"}" ;;
      "$origin/latest/"*) rel="${href#"$origin/latest/"}"; already_latest=true ;;
      *) continue ;;
    esac
    if [ -z "$rel" ] || [ "${rel%/}" != "$rel" ]; then
      latest_file="$dir/$target/${rel}index.html"
    else
      latest_file="$dir/$target/$rel"
    fi

    # Escape the literal href for a sed pattern ('#' is the delimiter).
    pattern="$(printf '%s' "$href" | sed 's/[.[\*^$#]/\\&/g')"
    if [ -f "$latest_file" ] && $already_latest; then
      continue
    elif [ -f "$latest_file" ]; then
      sed -i "s#<link rel=\"canonical\" href=\"$pattern\">#<link rel=\"canonical\" href=\"$origin/latest/$rel\">#" "$file"
      rewritten=$((rewritten + 1))
    else
      sed -i "s#<link rel=\"canonical\" href=\"$pattern\">#<meta name=\"robots\" content=\"noindex\">#" "$file"
      noindexed=$((noindexed + 1))
    fi
  done < <(find "$vdir" -name '*.html' -print0)
done

echo "latest -> $target; canonicals rewritten: $rewritten; pages marked noindex: $noindexed"
