# The server as a Nix package, for nixosModules.default (nix/module.nix) and
# `nix run`. The published server is the container image (Dockerfile); this
# builds the same pieces from the same sources:
#
#   mydia, default   the server with the SPA embedded, wrapped so the tools it
#                    runs are on its PATH and /player serves the web player
#   mydia-web-player the Flutter web build /player serves, here, in the image and
#                    in every release binary (build-player-web.yml)
#   postgres         the same package as `default`: one binary runs on either
#                    database. Kept because configurations name it.
#
# Linux only: the web player builds from the player's CI codegen, which needs
# the Linux sandbox (nix/ci/player.nix).
#
# `mydia` takes overrides: `mydia.override { webPlayer = null; }` leaves the web
# player out, `ffmpeg` swaps the build used for playback, and `cargoProfile =
# "release"` compiles with full link-time optimization (much slower to build).
{ ... }:

{
  perSystem = { pkgs, lib, ci, ciPlayer, ... }:
    let
      inherit (ci) sources craneLib;
      inherit (pkgs.stdenv.hostPlatform) isLinux;

      # Bare: which commit a flake build came from is not known to the
      # derivation, so that a commit touching no input rebuilds nothing.
      version = "0";

      # The SPA's npm dependencies, one fixed-output store. `lock` is the
      # sha256 of the pnpm-lock.yaml that `hash` was computed for: a fixed-output
      # build whose result is cached would otherwise serve old dependencies for
      # a new lock without a word.
      webDepsPin = lib.importJSON ./web-deps.json;
      webDeps = pkgs.fetchPnpmDeps {
        pname = "mydia-web";
        inherit version;
        src = sources.toSource sources.webDeps;
        sourceRoot = "source/web";
        fetcherVersion = 5;
        inherit (webDepsPin) hash;
      };

      webDist =
        assert lib.assertMsg
          (webDepsPin.lock == builtins.hashFile "sha256" ../../web/pnpm-lock.yaml)
          "nix/packages/web-deps.json is stale for web/pnpm-lock.yaml: run scripts/regenerate-derived.sh and commit the result";
        pkgs.stdenvNoCC.mkDerivation {
          pname = "mydia-web";
          inherit version;
          src = sources.toSource sources.web;
          pnpmRoot = "web";
          pnpmDeps = webDeps;
          nativeBuildInputs = [ pkgs.nodejs_24 pkgs.pnpm pkgs.pnpmConfigHook ];
          buildPhase = ''
            runHook preBuild
            (cd web && node_modules/.bin/vite build)
            runHook postBuild
          '';
          installPhase = ''
            runHook preInstall
            cp -r web/dist $out
            runHook postInstall
          '';
          dontFixup = true;
        };

      # On the player's CI codegen. --pwa-strategy=none: a scope holds exactly one
      # service worker registration, and web/sw.js needs the app's own scope to
      # intercept media requests over p2p. With Flutter's worker on, the two would
      # replace each other on every load and playback cycle.
      #
      # --no-web-resources-cdn: by default the page loads CanvasKit from
      # www.gstatic.com, so the player would not start without internet access.
      webPlayer = (ciPlayer.mkPlayerCheck {
        name = "mydia-web-player";
        script = ''
          flutter build web --release --base-href /player/ \
            --tree-shake-icons \
            --no-web-resources-cdn \
            --pwa-strategy=none
          cp -r build/web/. $out/
          rm $out/log
        '';
      }).overrideAttrs { dontFixup = true; };

      mkServer = { cargoProfile }:
        let
          common = {
            pname = "mydia-server";
            inherit version;
            src = sources.toSource sources.server;
            extraDummyScript = sources.keepPatchedCrate;
            strictDeps = true;
            nativeBuildInputs = [ pkgs.cmake pkgs.perl ];
            dontUseCmakeConfigure = true;
            CARGO_PROFILE = cargoProfile;
            cargoExtraArgs = "--locked -p mydia-server --bin mydia";
            doCheck = false;
          };
        in
        craneLib.buildPackage (common // {
          # Its own `cargo build` alone: crane's default also runs `cargo
          # check`, whose output nothing here uses.
          cargoArtifacts = craneLib.buildDepsOnly (common // {
            buildPhaseCargoCommand = "cargoWithProfile build ${common.cargoExtraArgs}";
          });
          preBuild = ''
            mkdir -p web
            cp -r ${webDist} web/dist
          '';
          installPhaseCommand = ''
            install -D target/${cargoProfile}/mydia $out/bin/mydia
          '';
        });

      # The package itself, from the server binary and what it runs.
      mydia = lib.makeOverridable
        ({ cargoProfile ? "next"
           # Jellyfin's build rather than nixpkgs' default: it carries
           # libplacebo, which tone-maps Dolby Vision, and is smaller.
         , ffmpeg ? pkgs.jellyfin-ffmpeg
         , webPlayer ? null
         }:
          let
            server = mkServer { inherit cargoProfile; };
            tools = lib.makeBinPath [
              ffmpeg
              pkgs.chromaprint # fpcalc, for intro detection
              pkgs.coreutils
              pkgs.libva-utils # vainfo, which the hardware probe parses
              (import ./rqbit.nix { inherit pkgs; })
              pkgs.runtimeShellPackage # sh, for the torrent client's watchdog
            ];
          in
          pkgs.runCommand "mydia-${version}"
            {
              inherit version;
              pname = "mydia";
              nativeBuildInputs = [ pkgs.makeWrapper ];
              # Built and pushed on their own by ci-nixos.yml (server), and by
              # scripts/regenerate-derived.sh for its hash (webDeps).
              passthru = { inherit server webDeps webDist webPlayer; };
              meta = {
                description = "Self-hosted media manager for movies and TV shows";
                homepage = "https://mydia.dev";
                license = lib.licenses.agpl3Plus;
                mainProgram = "mydia";
                platforms = [ "x86_64-linux" "aarch64-linux" ];
              };
            } ''
            for name in mydia mydia-cli; do
              makeWrapper ${server}/bin/mydia $out/bin/$name \
                --prefix PATH : ${tools} \
                --set-default MYDIA_SELF_UPDATE false \
                ${lib.optionalString (webPlayer != null)
                  "--set-default MYDIA_PLAYER_WEB_DIR ${webPlayer}"}
            done
          '')
        { inherit webPlayer; };
    in
    {
      packages = lib.optionalAttrs isLinux {
        default = mydia;
        inherit mydia;
        postgres = mydia;
        mydia-web-player = webPlayer;
      };
    };
}
