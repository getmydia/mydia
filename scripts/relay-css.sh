#!/usr/bin/env bash
# Rebuild the relay dashboards' CSS from the askama templates.
#
#   scripts/relay-css.sh
#
# Writes crates/relay/assets/app.css (embedded by `mydia-relay`, served at
# /assets/css/app.css). Run it after changing a template's classes or the input,
# crates/relay/assets/app.input.css, and commit the result.
#
# Needs pnpm and network access; the tools are installed into a temporary
# directory at the versions pinned here.
set -euo pipefail

TAILWIND_VERSION=4.3.3
DAISYUI_VERSION=5.8.3

root=$(cd "$(dirname "$0")/.." && pwd)
relay="$root/crates/relay"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cd "$work"
echo '{"private": true}' >package.json
pnpm add --silent --config.strict-dep-builds=false \
  "tailwindcss@$TAILWIND_VERSION" \
  "@tailwindcss/cli@$TAILWIND_VERSION" \
  "daisyui@$DAISYUI_VERSION" >/dev/null

{
  cat "$relay/assets/app.input.css"
  printf '\n@source "%s";\n' "$relay/templates"
} >input.css

pnpm exec tailwindcss --input=input.css --output="$relay/assets/app.css" --minify
echo "wrote $relay/assets/app.css"
