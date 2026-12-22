{ ... }:

{
  perSystem = { pkgs, lib, ciPlayer, ciRust, ... }: {
    checks = lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
      # Test / Player E2E: the player's integration tests against the server,
      # the relay and Jellyfin in NixOS VMs.
      player-e2e = import ../tests/player-e2e.nix {
        inherit pkgs lib ciPlayer;
        serverPackage = ciRust.e2eBinaries;
      };
    };
  };
}
