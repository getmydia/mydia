{ self, inputs, ... }:

{
  perSystem = { pkgs, lib, ciPlayer, ciRust, ... }: {
    checks = lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
      # Test / Player E2E: the player's integration tests against the server,
      # the relay and Jellyfin in NixOS VMs.
      player-e2e = import ../tests/player-e2e.nix {
        inherit pkgs lib ciPlayer;
        serverPackage = ciRust.e2eBinaries;
      };

      # The NixOS module with the shipped package. Built by ci-nixos.yml, not by
      # ci.yml: the package compiles the server with the shipping profile.
      nixos-module = import ../tests/module.nix {
        inherit pkgs lib;
        mydiaModule = self.nixosModules.default;
        database = "sqlite";
      };
      nixos-module-postgres = import ../tests/module.nix {
        inherit pkgs lib;
        mydiaModule = self.nixosModules.default;
        database = "postgres";
      };
      nixos-examples = import ../tests/examples.nix {
        inherit inputs pkgs lib;
        mydiaModule = self.nixosModules.default;
      };
    };
  };
}
