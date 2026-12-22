# Directories with a committed Cargo.lock that CI or the Nix build consumes.
#
# Sourced by check-generated-freshness.sh, which asserts each lock satisfies
# its manifest, and by regenerate-derived.sh, which repairs them, so the two
# cannot disagree about which locks exist. The Cargo.lock files of the root
# workspace's own members (crates/shared/mydia_p2p_core, ...) are leftovers
# cargo ignores there.
# shellcheck shell=bash
# shellcheck disable=SC2034 # used by the scripts that source this file
cargo_lock_dirs=(
  .
  crates/shared/mydia_media_names
  plugins/plex
  plugins/webhook_notifier
  plugins/simkl_sync
  plugins-extra/assistant_openai
  player/rust/mydia_smb
  player/rust/mydia_player_p2p
)
