#!/usr/bin/env bash
# Downloads the compiled Cardigann guest that ARTIFACT.toml pins for this
# machine into target/cardigann, where the Rust tests look for it. Does nothing
# when a valid copy is already there.
#
# Runs on Linux, macOS (bash 3.2, no sha256sum) and Windows (Git Bash).
#
# For testing this script only: CARDIGANN_CWASM_BASE_URL replaces the release
# download URL. The checksum still has to match the pin.
set -euo pipefail

guest="$(cd "$(dirname "$0")/.." && pwd)"
pin="$guest/ARTIFACT.toml"
out="$guest/../../../target/cardigann"
base_url="${CARDIGANN_CWASM_BASE_URL:-https://github.com/getmydia/mydia/releases/download}"

fail() {
  echo "fetch-cwasm.sh: $*" >&2
  exit 1
}

[ -f "$pin" ] || fail "no Cardigann engine is pinned: $pin is missing." \
  "Publish one and commit its ARTIFACT.toml (see crates/shared/cardigann_guest/README.md)."

# The pin is written by the precompile tool: one `key = value` per line.
pinned() {
  sed -n "s/^$1 = \"\{0,1\}\([^\"]*\)\"\{0,1\}\$/\1/p" "$pin"
}

sha256() {
  if command -v sha256sum > /dev/null; then
    sha256sum < "$1" | cut -c1-64
  else
    shasum -a 256 < "$1" | cut -c1-64
  fi
}

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  MINGW* | MSYS*) os=windows ;;
  *) fail "no Cardigann engine is published for $(uname -s)" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  arm64 | aarch64) arch=aarch64 ;;
  *) arch="$(uname -m)" ;;
esac

expected="$(pinned "$os-$arch")"
[ -n "$expected" ] || fail "$pin has no Cardigann engine for $os-$arch"

version="$(pinned guest)-wasmtime$(pinned wasmtime)-cfg$(pinned config)"
name="cardigann-$version-$os-$arch.cwasm"
file="$out/$name"

if [ -f "$file" ] && [ "$(sha256 "$file")" = "$expected" ]; then
  echo "$name is up to date"
  exit 0
fi

mkdir -p "$out"
partial="$(mktemp -d "$out/fetch.XXXXXX")"
trap 'rm -rf "$partial"' EXIT

url="$base_url/cardigann-cwasm-$version/$name.gz"
# The speed limit gives up on a stalled transfer, which has no timeout of its own.
curl --fail --location --silent --show-error --retry 3 --retry-all-errors \
  --connect-timeout 30 --speed-limit 1024 --speed-time 60 \
  --output "$partial/$name.gz" "$url" || fail "could not download $url"
gzip -d "$partial/$name.gz" || fail "$url is not a valid gzip file"
actual="$(sha256 "$partial/$name")"
[ "$actual" = "$expected" ] || fail "$url has SHA-256 $actual, the pin says $expected"
# A rename, because a running test may have the old file mapped into memory.
mv -f "$partial/$name" "$file"
echo "Downloaded $name"
