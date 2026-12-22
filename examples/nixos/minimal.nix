# Minimal NixOS configuration for Mydia
#
# Usage in your flake.nix:
#   inputs.mydia.url = "github:getmydia/mydia";
#   modules = [ mydia.nixosModules.default ./mydia.nix ];
#
# Generate secret: openssl rand -base64 48 > /run/secrets/mydia/secret_key_base

{ ... }:

{
  services.mydia = {
    enable = true;

    # Web interface
    host = "localhost";
    port = 4000;

    # Required: path to file containing SECRET_KEY_BASE
    secretKeyBaseFile = "/run/secrets/mydia/secret_key_base";

    # The folder that holds your libraries and downloads
    mediaLibraries = [ "/mnt/media" ];
  };
}
