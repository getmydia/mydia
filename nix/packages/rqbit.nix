# rqbit, the engine of the built-in torrent client, for the server's package
# and the dev shell (devenv.nix).
#
# nixpkgs' rqbit lists only openssl, so aws-lc-sys finds no AWS-LC and the
# build panics. Drop this once nixpkgs' rqbit carries aws-lc itself.
{ pkgs }:

pkgs.rqbit.overrideAttrs (old: {
  nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ [ pkgs.pkg-config ];
  buildInputs = (old.buildInputs or [ ]) ++ [ pkgs.aws-lc ];
})
