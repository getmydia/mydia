# The mydia-rs dev shell. flake.nix imports this; see AGENTS.md "Dev environment".
#
# No Rust version appears here: `rustToolchain` comes from rust-toolchain.toml.
{ pkgs, rustToolchain }:

let
  inherit (pkgs) lib stdenv;
  rustTarget = stdenv.hostPlatform.rust.rustcTarget;
  targetEnv = lib.toUpper (builtins.replaceStrings [ "-" ] [ "_" ] rustTarget);
in
pkgs.mkShell (
  {
    packages = [
      rustToolchain
      pkgs.cargo-nextest
      pkgs.pkg-config

      pkgs.nodejs_24
      pkgs.pnpm

      pkgs.postgresql_17
      pkgs.redis

      # ffmpeg and ffprobe on PATH, as Elixir's transcoder expects.
      pkgs.ffmpeg-headless

      pkgs.iproute2
      pkgs.util-linux
    ]
    ++ lib.optionals stdenv.hostPlatform.isLinux [ pkgs.mold ];

    # Playwright uses nixpkgs' browsers; @playwright/test in web/package.json
    # is pinned to this exact version (scripts/dev-env checks it).
    PLAYWRIGHT_BROWSERS_PATH = "${pkgs.playwright-driver.browsers}";
    PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "1";
    MYDIA_NIX_PLAYWRIGHT_VERSION = pkgs.playwright-driver.version;

    shellHook = ''
      __mydia_root="$(git rev-parse --show-toplevel 2>/dev/null)"
      if [ -n "$__mydia_root" ] && [ -f "$__mydia_root/scripts/dev-env" ]; then
        source "$__mydia_root/scripts/dev-env"
      fi
      unset __mydia_root
    '';
  }
  // lib.optionalAttrs stdenv.hostPlatform.isLinux {
    "CARGO_TARGET_${targetEnv}_RUSTFLAGS" = "-C link-arg=-fuse-ld=mold";
  }
)
