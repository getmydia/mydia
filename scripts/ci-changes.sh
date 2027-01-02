#!/usr/bin/env bash
# shellcheck disable=SC2034 # the area arrays are read through namerefs
#
# Decide which parts of CI a change needs.
#
# Usage: scripts/ci-changes.sh diff <base-sha> <head-sha>
#        scripts/ci-changes.sh files <file holding one path per line>
#        scripts/ci-changes.sh all
#        scripts/ci-changes.sh platform-globs
#
# The first three print one `<area>=true|false` line per area, in the form
# $GITHUB_OUTPUT takes. ci.yml reads the repository areas and ci-platforms.yml
# the platforms.
#
# `server` works the other way around from the rest: it is false only when every
# file is on the `unrelated` list, so a new directory gets the full server run
# until someone lists it. When the changed files are unknown, everything is true.
#
# `platform-globs` prints every pattern that starts a platform. GitHub decides
# from the `paths` of ci-platforms.yml whether to start that workflow at all, so
# the two lists must be equal; ci-changes-test.sh compares them. The patterns are
# `dir/**` or a literal path, which mean the same to GitHub and to `[[ == ]]`.
set -euo pipefail

# No server or web code reads these, except the parity report (below).
unrelated=(
  'player/**' 'docs/**' 'site/**' 'infra/**' 'design/**' 'screenshots/**' 'mkdocs.yml'
)

inventory=('parity/**')
dev_env=(
  'devenv.nix' 'devenv.yaml' 'devenv.lock' '.envrc' 'rust-toolchain.toml' '.claude/**'
  'scripts/agent-env' 'scripts/devenv-exports' 'scripts/seed-target'
  'scripts/test-postgres-url' 'scripts/test-dev-env.sh'
)
smb=(
  'player/rust/mydia_smb/**' 'flake.lock' 'rust-toolchain.toml' 'nix/devShells/flake-module.nix'
)
docs=('docs/**' 'mkdocs.yml')
site=('site/**')
fastlane_ios=(
  'player/ios/Gemfile' 'player/ios/Gemfile.lock' 'player/ios/.ruby-version' 'player/ios/fastlane/**'
)
fastlane_android=(
  'player/android/Gemfile' 'player/android/Gemfile.lock' 'player/android/.ruby-version'
  'player/android/fastlane/**'
)
appcast=('scripts/appcast/**' 'scripts/dev-builds/**')
flatpak_meta=(
  'player/flatpak/**' 'player/appimage/**' 'player/tool/**' 'screenshots/**'
  '.github/actions/flatpak-tools/**'
)

# The platforms. A lock file is an input of every platform it feeds: Dependabot's
# pull requests merge unread, and a bump is what breaks one platform only.
player_native=(
  'player/rust/**' 'player/rust_builder/**'
  'crates/shared/mydia_p2p_core/**' 'crates/shared/mydia_media_names/**'
  'player/pubspec.lock' 'player/.fvmrc' 'rust-toolchain.toml'
)
# The dev shells file holds the Android SDK, NDK and build tools versions.
android=(
  "${player_native[@]}" 'player/android/**' 'flake.lock'
  'nix/devShells/flake-module.nix' 'nix/ci/android.nix' '.github/actions/nix-ci/**'
  'scripts/ci-android-stamp.sh' 'scripts/ci-android-shell-push.sh' 'scripts/check-apk-abis.sh'
)
windows_app=("${player_native[@]}" 'player/windows/**')
flatpak=(
  'player/flatpak/**' 'player/linux/**' 'player/pubspec.lock' 'player/.fvmrc'
  '.github/actions/flatpak-tools/**'
)
# The code gated on Windows, or that handles its paths. ci-changes-test.sh fails
# when a source file or manifest with a Windows `cfg` is missing.
windows_server=(
  'Cargo.lock' 'rust-toolchain.toml'
  'crates/kernel/core/src/paths.rs' 'crates/kernel/config/src/data_root.rs'
  'crates/kernel/media/src/tools.rs' 'crates/features/system/src/self_update/**'
  'crates/features/system/src/tools/**'
  'crates/features/library/src/fs_identity.rs' 'crates/features/library/src/posix.rs'
  'crates/features/library/src/trash/**' 'crates/server/src/service.rs'
  'crates/server/src/admin_channel.rs' 'crates/server/src/main.rs' 'crates/server/src/cli.rs'
  'crates/features/downloads/src/built_in/config.rs'
  'crates/features/downloads/src/built_in/process.rs'
  'crates/features/downloads/src/built_in/watchdog.rs'
  'crates/features/downloads/src/path_mapping.rs'
  'crates/features/indexers/src/cardigann/prowlarr/delivery.rs'
  'crates/features/library/src/entities/media_files.rs' 'crates/features/library/src/files.rs'
  'crates/features/remote_access/src/certificates.rs' 'crates/features/streaming/src/hls/args.rs'
  'crates/features/streaming/src/hls/session.rs'
  'crates/features/vpn/src/gate.rs' 'crates/features/vpn/src/settings_file.rs'
  'crates/server/Cargo.toml' 'crates/features/library/Cargo.toml'
  'crates/kernel/config/src/database.rs' 'crates/kernel/config/src/env_names.rs'
  'crates/shared/cardigann_engine/src/lib.rs'
)
release_build=('Cargo.toml' 'Cargo.lock' 'rust-toolchain.toml')

repo_areas=(
  server inventory dev_env smb docs site fastlane_ios fastlane_android appcast flatpak_meta
)
platforms=(android windows_app flatpak windows_server release_build)

# CI's own files run every area; the platform workflow runs every platform.
ci_files=(
  '.github/workflows/ci.yml' '.github/workflows/ci-server.yml'
  '.github/actions/nix-shell/**' '.github/actions/nix-ci/**'
  'scripts/ci-changes.sh' 'scripts/ci-plan.sh' 'scripts/ci-nix-build.sh' 'scripts/ci-verdict.sh'
)
platform_files=('.github/workflows/ci-platforms.yml')

# matches <file> <glob>...
matches() {
  local file="$1" glob
  shift
  for glob in "$@"; do
    # shellcheck disable=SC2053 # the right side is a pattern
    [[ $file == $glob ]] && return 0
  done
  return 1
}

declare -A touched

run_everything() {
  local area
  for area in "${repo_areas[@]}" "${platforms[@]}"; do touched[$area]=true; done
}

# classify <file>
classify() {
  local file="$1" area
  if [ "$file" = docs/plan/parity.md ] ||
    { ! matches "$file" "${unrelated[@]}" && ! [[ $file == *.md && $file != */* ]]; }; then
    touched[server]=true
  fi
  for area in "${repo_areas[@]:1}" "${platforms[@]}"; do
    local -n globs="$area"
    if matches "$file" "${globs[@]}"; then touched[$area]=true; fi
  done
  if matches "$file" "${ci_files[@]}"; then
    for area in "${repo_areas[@]}"; do touched[$area]=true; done
  fi
  if matches "$file" "${platform_files[@]}"; then
    for area in "${platforms[@]}"; do touched[$area]=true; done
  fi
}

usage() {
  echo "usage: $0 diff <base> <head> | files <list> | all | platform-globs" >&2
  exit 2
}

files=""
case "${1:-}" in
  all) run_everything ;;
  platform-globs)
    for area in "${platforms[@]}"; do
      declare -n globs="$area"
      printf '%s\n' "${globs[@]}"
    done | cat - <(printf '%s\n' "${platform_files[@]}") | sort -u
    exit 0
    ;;
  diff)
    [ $# -eq 3 ] || usage
    # Three dots: from the merge base, so what landed on the base since does not
    # count. --no-renames lists a moved file under both of its names, and
    # quotePath would wrap a name with an accent in quotes.
    files="$(git -c core.quotePath=false diff --no-renames --name-only "$2...$3" || true)"
    ;;
  files)
    [ $# -eq 2 ] || usage
    files="$(cat "$2")"
    ;;
  *) usage ;;
esac

if [ "$1" != all ]; then
  if [ -z "$files" ]; then
    echo "::warning::the changed files are unknown; running everything" >&2
    run_everything
  else
    while IFS= read -r file; do classify "$file"; done <<<"$files"
  fi
fi

for area in "${repo_areas[@]}" "${platforms[@]}"; do
  echo "$area=${touched[$area]:-false}"
done
