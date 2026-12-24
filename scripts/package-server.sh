#!/usr/bin/env bash
# Pack the server builds into the archives people download from a release.
#
# Usage: scripts/package-server.sh <builds> <out>
#
# <out> must not exist yet. <builds> holds one directory per platform, named
# after its workflow artifact:
#   server-linux-x64/{mydia,player/}   server-linux-arm64/{mydia,player/}
#   server-macos-arm64/mydia           server-windows-x64/mydia.exe
# The two Linux ones are required. The others are skipped when absent:
# release.yml decides whether a release may go out without them.
#
# Each archive unpacks to mydia-server-<platform>/ with the binary, LICENSE and
# player/, the Flutter web build. The server looks for player/ beside its own
# executable (crates/features/streaming/src/player_web.rs), and the build is the
# same for every platform, so all of them get the Linux x64 one. The names carry
# no version, so releases/latest/download/<name> always works. SHA256SUMS lists
# them.
set -euo pipefail

builds="${1:?usage: $0 <builds> <out>}"
out="${2:?usage: $0 <builds> <out>}"
license="$(cd "$(dirname "$0")/.." && pwd)/LICENSE"

player="$builds/server-linux-x64/player"
if [ ! -f "$player/index.html" ]; then
  echo "error: no web player in $player" >&2
  exit 1
fi

mkdir "$out"
out="$(cd "$out" && pwd)"
stage="$(mktemp -d)"
trap 'rm -rf "${stage:?}"' EXIT

archives=()
for platform in linux-x64 linux-arm64 macos-arm64 windows-x64; do
  binary=mydia
  [ "$platform" = windows-x64 ] && binary=mydia.exe
  source="$builds/server-$platform/$binary"
  if [ ! -f "$source" ]; then
    if [[ "$platform" == linux-* ]]; then
      echo "error: $source is missing" >&2
      exit 1
    fi
    echo "skipping $platform: no build"
    continue
  fi

  name="mydia-server-$platform"
  mkdir "$stage/$name"
  # Workflow artifacts lose the executable bit.
  install -m 755 "$source" "$stage/$name/$binary"
  install -m 644 "$license" "$stage/$name/LICENSE"
  cp -R "$player" "$stage/$name/player"
  chmod -R u=rwX,go=rX "$stage/$name/player"

  if [ "$platform" = windows-x64 ]; then
    archive="$name.zip"
    (cd "$stage" && zip -qr "$out/$archive" "$name")
  else
    archive="$name.tar.gz"
    tar -C "$stage" --owner=0 --group=0 --numeric-owner -czf "$out/$archive" "$name"
  fi
  archives+=("$archive")
done

cd "$out"
sha256sum "${archives[@]}" | tee SHA256SUMS
