# Nix-native CI: checks as derivations. See nix/ci/README.md.
#
# These cover the player, the plugin guests and the crates outside the root
# Cargo workspace. The server, the relay and the SPA are checked by cargo and
# pnpm in the devenv shell (.github/workflows/ci-server.yml).
#
# This module owns the shared pieces (source file sets, toolchains, the
# crane lib) and the outputs the per-check files add to:
#
#   legacyPackages.<system>.ciInternal   internal derivations (dependency
#                                        builds, the player's codegen), built
#                                        with `nix build .#ciInternal.<name>`
#   legacyPackages.<system>.ciRustAttrs  list of Rust check attribute names
#   legacyPackages.<system>.ciAndroid    Build / Android's dev shell and
#                                        stamp (nix/ci/android.nix)
#
# The per-check files set the perSystem options `ciChecks`, `ciInternal` and
# `ciRustAttrs`, which merge across modules (legacyPackages itself does not).
#
# All of it is Linux only. The checks copy their build from /build/source,
# the Linux sandbox's build directory, and CI runs on x86_64-linux, so on
# the flake's Darwin systems `checks` holds none of them and the
# legacyPackages entries are absent.
{ inputs, lib, flake-parts-lib, ... }:

{
  imports = [ ./rust.nix ./guards.nix ./player.nix ./android.nix ];

  options.perSystem = flake-parts-lib.mkPerSystemOption {
    options = {
      ciChecks = lib.mkOption {
        type = lib.types.lazyAttrsOf lib.types.package;
        default = { };
        description = "CI checks, exposed as checks on Linux systems.";
      };
      ciInternal = lib.mkOption {
        type = lib.types.lazyAttrsOf lib.types.package;
        default = { };
        description = "Internal CI derivations, exposed as legacyPackages.ciInternal.";
      };
      ciAndroid = lib.mkOption {
        type = lib.types.lazyAttrsOf lib.types.package;
        default = { };
        description = "Build / Android's dev shell and stamp (nix/ci/android.nix), exposed as legacyPackages.ciAndroid.";
      };
      ciRustAttrs = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Names of the Rust checks, exposed as legacyPackages.ciRustAttrs.";
      };
    };
  };

  config.perSystem = { pkgs, system, config, ... }:
    let
      inherit (import ../toolchains.nix { inherit inputs system; }) rustToolchain;

      root = ../..;
      sources = import ./sources.nix { inherit lib root; };

      craneLib = (inputs.crane.mkLib pkgs).overrideToolchain rustToolchain;

      # Directories whose tracked files must belong to a source file set.
      codeDirs = [ "plugins" "plugins-extra" "player" ];

      tracked = lib.fileset.intersection
        (lib.fileset.gitTracked root)
        (lib.fileset.unions (map (d: root + "/${d}") codeDirs));

      uncovered = lib.filter (p: !(lib.hasSuffix ".md" p))
        (map (p: lib.removePrefix "${toString root}/" (toString p))
          (lib.fileset.toList (lib.fileset.difference tracked sources.all)));
    in
    {
      _module.args.ci = { inherit sources rustToolchain craneLib; };

      checks = lib.mkIf pkgs.stdenv.hostPlatform.isLinux config.ciChecks;

      legacyPackages = lib.mkIf pkgs.stdenv.hostPlatform.isLinux {
        inherit (config) ciInternal ciRustAttrs ciAndroid;
      };

      # The shell of `Rust / SMB integration`, which needs a root smbd and so
      # stays outside the sandbox.
      devShells.ci = pkgs.mkShell {
        packages = [ rustToolchain pkgs.git ];
      };

      ciChecks.ci-fileset-coverage = pkgs.runCommand "ci-fileset-coverage"
        {
          uncovered = lib.concatLines uncovered;
          # Too large for the environment when nothing is covered.
          passAsFile = [ "uncovered" ];
        }
        ''
          if [ -s "$uncoveredPath" ]; then
            echo "Tracked files not covered by any set in nix/ci/sources.nix:" >&2
            sed 's/^/  /' "$uncoveredPath" >&2
            echo "Add them to a file set (or to the *.md allowlist rule)." >&2
            exit 1
          fi
          touch $out
        '';
    };
}
