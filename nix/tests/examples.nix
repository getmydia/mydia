# examples/nixos/*.nix, each evaluated as a whole NixOS system with the module
# (checks.nixos-examples), so an example cannot name an option that is gone.
# Nothing is built: the output lists the systems' derivations.
{ inputs, pkgs, lib, mydiaModule }:

let
  dir = ../../examples/nixos;

  # What an example expects around it: a machine that evaluates, and agenix's
  # option for the one that uses it.
  machine = { config, ... }: {
    options.age.secrets = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule ({ name, ... }: {
        options = {
          file = lib.mkOption { type = lib.types.raw; };
          path = lib.mkOption { type = lib.types.str; default = "/run/agenix/${name}"; };
        };
      }));
      default = { };
    };
    config = {
      nixpkgs.hostPlatform = pkgs.stdenv.hostPlatform.system;
      system.stateVersion = config.system.nixos.release;
      boot.loader.grub.enable = false;
      fileSystems."/" = { device = "none"; fsType = "tmpfs"; };
    };
  };

  systemOf = file: (inputs.nixpkgs.lib.nixosSystem {
    modules = [ mydiaModule machine (dir + "/${file}") ];
  }).config.system.build.toplevel.drvPath;
in
pkgs.writeText "mydia-nixos-examples" (lib.concatMapStrings
  (file: "${file} ${builtins.unsafeDiscardStringContext (systemOf file)}\n")
  (lib.filter (lib.hasSuffix ".nix") (lib.attrNames (builtins.readDir dir))))
