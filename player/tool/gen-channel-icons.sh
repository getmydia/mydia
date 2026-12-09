#!/usr/bin/env bash
#
# Rasterise the launcher icon sources (stable, beta and dev) to the 1024 px
# PNGs flutter_launcher_icons reads. Local only: CI uses the committed PNGs,
# so runners need no rsvg.
#
#   tool/gen-channel-icons.sh
set -euo pipefail
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/.."

render() { rsvg-convert -w 1024 -h 1024 "$1" -o "${1%.svg}.png"; }

render assets/icon-monochrome.svg
for suffix in "" -beta -dev; do
  render "assets/icon$suffix.svg"
  render "assets/icon_ios$suffix.svg"
  render "assets/icon_macos$suffix.svg"
  render "assets/icon-foreground$suffix.svg"
done
echo "gen-channel-icons: wrote assets/icon{,_ios,_macos,-foreground}{,-beta,-dev}.png and icon-monochrome.png"
