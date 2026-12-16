#!/usr/bin/env bash
# Rebuild the relay dashboards' CSS from the askama templates.
#
#   scripts/relay-css.sh
#
# Writes crates/relay/assets/app.css (embedded by `mydia-relay`, served at
# /assets/css/app.css). The committed file is the pinned Elixir relay's own
# build (`mix assets.deploy`: Tailwind 4.3.3, daisyUI 5.8.3, minified), so the
# ported markup renders as before; run this only when a template gains classes
# that CSS lacks, and check the pages afterwards.
#
# Input: crates/relay/assets/app.input.css (Elixir's assets/css/app.css with
# the templates as its only source). Needs pnpm and network access; the tools
# are installed into a temporary directory at the versions Elixir used.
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
