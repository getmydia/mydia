# The Rust toolchain of the Nix checks.
{ inputs, system }:

let
  rustPkgs = import inputs.nixpkgs {
    inherit system;
    overlays = [ inputs.rust-overlay.overlays.default ];
  };

  # The version rust-toolchain.toml pins, with fmt and clippy, the plugin
  # guests' target, and wasm32-unknown-unknown for the p2p core's browser
  # build. Never name a Rust version here; the channel is read from the file.
  rustChannel =
    (builtins.fromTOML (builtins.readFile ../rust-toolchain.toml)).toolchain.channel;
in
{
  rustToolchain = rustPkgs.rust-bin.stable.${rustChannel}.minimal.override {
    extensions = [ "clippy" "rustfmt" ];
    targets = [ "wasm32-wasip2" "wasm32-unknown-unknown" ];
  };

  # The web player's toolchain (devShells.web): the same pinned version, with
  # rust-src because flutter_rust_bridge's build-web passes `-Z build-std`.
  rustToolchainWeb = rustPkgs.rust-bin.stable.${rustChannel}.minimal.override {
    extensions = [ "rust-src" ];
    targets = [ "wasm32-unknown-unknown" ];
  };
}
