# nixosModules.default: services.mydia (nix/module.nix) with this flake's
# package as its default.
{ self, ... }:

let
  mydia = { lib, pkgs, ... }: {
    imports = [ ../module.nix ];
    services.mydia.package = lib.mkDefault self.packages.${pkgs.stdenv.hostPlatform.system}.default;
  };
in
{
  flake.nixosModules = {
    default = mydia;
    inherit mydia;
  };
}
