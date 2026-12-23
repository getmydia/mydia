#!/usr/bin/env bash
# Give the startup files of a built web bundle URLs that change with their
# contents. Usage: version_web_assets.sh <build/web>
#
# web.mydia.dev lets browsers reuse scripts for four hours without asking (the
# Cloudflare zone's Browser Cache TTL, which overrides a shorter lifetime set in
# web/_headers), while index.html and .wasm files are always revalidated. With
# fixed names, anyone who visited shortly before a deploy runs old scripts
# against new files. index.html is never stale, so every script it leads to is
# named by content from there down:
#
#   index.html -> flutter_bootstrap.js?v= -> main.dart.js?v=
#                                         -> canvaskit/<version>/
#
# main.dart.js names the p2p module's directory itself (build_web.sh).
set -euo pipefail

cd "${1:?usage: version_web_assets.sh <build/web>}"

digest() { cat "$@" | sha256sum | cut -c1-16; }

# Replaces the one occurrence of $2 in file $1 with $3. Flutter generates these
# files, so a changed format has to fail the build, not skip the versioning.
replace_once() {
  local file="$1" from="$2" to="$3" content rest
  content="$(cat "$file")"
  rest="${content#*"$from"}"
  if [ "$rest" = "$content" ] || [[ "$rest" == *"$from"* ]]; then
    echo "ERROR: expected exactly one '$from' in $file." >&2
    exit 1
  fi
  printf '%s\n' "${content%%"$from"*}$to$rest" >"$file"
}

mapfile -d '' canvaskit_files < <(find canvaskit -type f -print0 | LC_ALL=C sort -z)
canvaskit="$(digest "${canvaskit_files[@]}")"
mv canvaskit "$canvaskit"
mkdir canvaskit
mv "$canvaskit" canvaskit/

main="$(digest main.dart.js)"
replace_once flutter_bootstrap.js '"mainJsPath":"main.dart.js"' \
  "\"mainJsPath\":\"main.dart.js?v=$main\""
replace_once flutter_bootstrap.js '_flutter.loader.load();' \
  "_flutter.loader.load({config: {canvasKitBaseUrl: \"canvaskit/$canvaskit/\"}});"

bootstrap="$(digest flutter_bootstrap.js)"
replace_once index.html 'src="flutter_bootstrap.js"' \
  "src=\"flutter_bootstrap.js?v=$bootstrap\""
