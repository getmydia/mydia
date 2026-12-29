#!/usr/bin/env bash
# shellcheck disable=SC2086 # the area lists are split on purpose
#
# Assert which areas scripts/ci-changes.sh says a change touches. An area it
# misses is never tested on the pull request, and nothing else notices.
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$PWD"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fail=0
note_failure() { echo "FAIL: $*" >&2; fail=1; }

readonly REPO_AREAS="appcast dev_env docs fastlane_android fastlane_ios flatpak_meta inventory server site smb"
readonly PLATFORMS="android flatpak release_build windows_app windows_server"
all="$(printf '%s\n' $REPO_AREAS $PLATFORMS | sort | paste -sd' ')"

# The areas printed as true, sorted. Every key must be there, once: otherwise
# the answer is one no caller expects (a flag set here would die in the subshell).
areas() {
  local keys
  keys="$(cut -d= -f1 <<<"$1" | sort | paste -sd' ')"
  [ "$keys" = "$all" ] || { echo "the wrong keys: $keys"; return; }
  sed -n 's/=true$//p' <<<"$1" | sort | paste -sd' '
}

# expect <label> <areas, sorted> <file>...
expect() {
  label="$1"
  local want="$2" got
  shift 2
  printf '%s\n' "$@" > "$tmp/files"
  got="$(areas "$(scripts/ci-changes.sh files "$tmp/files")")"
  [ "$got" = "$want" ] || note_failure "$label: got '$got', wanted '$want'"
}

expect "docs only" "docs" docs/index.md
expect "the parity report is server" "docs server" docs/plan/parity.md
expect "player Dart only" "" player/lib/main.dart
expect "root markdown" "" README.md
expect "nested markdown outside the list" "server" crates/relay/AGENTS.md
expect "a new directory" "server" brand-new/thing.txt
expect "server only" "server" crates/features/library/src/lib.rs
expect "mixed" "server site" site/src/a.astro web/src/b.tsx
expect "pub bump" "android flatpak windows_app" player/pubspec.lock
expect "cargo bump" "release_build server windows_server" Cargo.lock
expect "smb" "android smb windows_app" player/rust/mydia_smb/src/lib.rs
expect "the dev shells hold the Android SDK and smb's tools" "android server smb" nix/devShells/flake-module.nix
expect "toolchain" "android dev_env release_build server smb windows_app windows_server" rust-toolchain.toml
expect "fastlane is per platform" "android fastlane_android" player/android/fastlane/Fastfile
expect "ledger" "inventory server" parity/slices.toml
expect "platform workflow" "$(printf '%s\n' server $PLATFORMS | sort | paste -sd' ')" .github/workflows/ci-platforms.yml
expect "CI's own workflow" "$REPO_AREAS" .github/workflows/ci.yml
expect "the Nix action" "android $REPO_AREAS" .github/actions/nix-ci/push.sh

# all, and every way of not knowing what changed.
label="all"
[ "$(areas "$(scripts/ci-changes.sh all)")" = "$all" ] || note_failure "all: not everything is true"
: > "$tmp/files"
label="empty list"
[ "$(areas "$(scripts/ci-changes.sh files "$tmp/files" 2>/dev/null)")" = "$all" ] || note_failure "an empty list does not run everything"
label="unknown sha"
[ "$(areas "$(scripts/ci-changes.sh diff "$(printf '0%.0s' {1..40})" HEAD 2>"$tmp/err")")" = "$all" ] ||
  note_failure "an unreadable diff does not run everything"
grep -q '^::warning::' "$tmp/err" || note_failure "an unreadable diff gives no warning"

# diff: a rename counts under both names, and the base's own later commits do not
# count.
git init -q -b master "$tmp/repo"
(
  cd "$tmp/repo"
  git config user.email t@example.com
  git config user.name t
  git config commit.gpgsign false
  mkdir crates docs site
  seq 50 > crates/notes.md
  git add . && git commit -qm base
  git switch -qc feature
  git mv crates/notes.md docs/notes.md
  git commit -qm move
  git switch -q master
  echo x > site/later && git add . && git commit -qm later
) > /dev/null
label="rename out of crates/"
got="$(cd "$tmp/repo" && areas "$("$root/scripts/ci-changes.sh" diff master feature)")"
[ "$got" = "docs server" ] || note_failure "$label: got '$got', wanted 'docs server'"

label="a name git would quote"
got="$(
  cd "$tmp/repo"
  git switch -qc accents master
  mkdir -p docs
  echo x > docs/é.md
  git add . && git commit -qm accents
  areas "$("$root/scripts/ci-changes.sh" diff master accents)"
)"
[ "$got" = "docs" ] || note_failure "$label: got '$got', wanted 'docs'"

# GitHub starts ci-platforms.yml from its own `paths`; one this script knows and
# the workflow does not would never run.
paths="$(sed -n '/^    paths:$/,/^  [a-z]/p' .github/workflows/ci-platforms.yml | sed -n "s/^      - '\(.*\)'$/\1/p" | sort)"
[ "$paths" = "$(scripts/ci-changes.sh platform-globs | sort)" ] ||
  note_failure "the paths of ci-platforms.yml differ from 'ci-changes.sh platform-globs'"

# A pull request that edits Windows-only code must run the Windows jobs. Tests are
# left out: they run on Linux too, and a skip there breaks nothing.
windows="$(git ls-files 'crates/**/src/**.rs' 'crates/**/Cargo.toml' ':!crates/relay' |
  xargs grep -lPz 'cfg(_attr)?!?\([^\]{;]*(\bwindows\b|not\(unix\))' || true)"
[ -n "$windows" ] || note_failure "the scan for Windows code found no file"
while IFS= read -r file; do
  printf '%s\n' "$file" > "$tmp/files"
  # Not grep -q: it stops reading at the match, and pipefail then fails the pipe
  # when the script is still writing.
  scripts/ci-changes.sh files "$tmp/files" | grep -x 'windows_server=true' >/dev/null ||
    note_failure "$file has code for Windows: add it to windows_server in scripts/ci-changes.sh and to the paths of ci-platforms.yml"
done <<<"$windows"

[ "$fail" -eq 0 ] && echo "ci-changes-test.sh: ok"
exit "$fail"
