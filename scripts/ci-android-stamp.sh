#!/usr/bin/env bash
#
# Say whether an APK already built from these Android inputs.
#
# Prints `cached` when cache.mydia.dev holds ciAndroid.stamp, the marker
# Build / Android pushes after an APK built and passed its ABI check
# (nix/ci/android.nix), and `needed` otherwise. A cache that cannot be asked
# counts as `needed`; a stamp that does not evaluate is an error.
set -euo pipefail

stamp="$(nix eval --raw .#ciAndroid.stamp.outPath)"
if nix path-info --store https://cache.mydia.dev "$stamp" > /dev/null; then
  echo cached
else
  echo needed
fi
