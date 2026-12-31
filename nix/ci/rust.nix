# Rust checks for the crates outside the root Cargo workspace, built with
# crane: the player's crates, mydia_media_names and the plugin guests, with the
# commands and flags of scripts/check-rust.sh, check-plugins.sh and
# test-plugins.sh. The workspace itself is checked by cargo in the devenv shell
# (.github/workflows/ci-server.yml).
#
# Every crate gets three checks, `rust-<name>-fmt`, `-clippy` and `-test`,
# sharing one dependency build (`buildDepsOnly`). They run cargo's default
# profile, as plain `cargo clippy` and `cargo test` do.
#
# The crate list below mirrors the manifest globs in scripts/check-rust.sh; a
# new crate needs an entry here, and the ci-crate-list check
# (nix/ci/guards.nix) fails until it has one.
{ ... }:

{
  perSystem = { pkgs, lib, ci, ... }:
    let
      inherit (ci) sources craneLib;
      fs = lib.fileset;
      root = ../..;

      # A crate's common crane arguments. `src` is the crate's file set, rooted
      # at the repo so path dependencies resolve; the build runs in `dir`.
      crateArgs = { name, dir, set, profile }: {
        pname = "ci-${name}";
        version = "0";
        src = sources.toSource set;
        cargoLock = root + "/${dir}/Cargo.lock";
        # The manifest is not at the source root, where crane looks by default.
        cargoToml = root + "/${dir}/Cargo.toml";
        postUnpack = ''
          cd "$sourceRoot/${dir}"
          sourceRoot=.
        '';
        strictDeps = true;
        # "" runs cargo without --profile (dev for build/clippy, test for
        # test), exactly like the plain cargo commands the old CI ran.
        CARGO_PROFILE = profile;
      };

      # fmt, clippy and test for one crate, as `checks`, and the crate's
      # dependency build they share, as `cargoDeps` (exposed in ciInternal so
      # the CI planner builds and pushes it once instead of once per check).
      # `testArgs` and `clippyArgs` are the flags the old CI passed after
      # `cargo test` / `cargo clippy`.
      mkRustChecks =
        { name
        , dir
        , set
        , testArgs ? ""
        , clippyArgs ? "--all-targets --all-features -- -D warnings"
        , fmtArgs ? "--all"
        , extraArgs ? { }
        , testInputs ? [ ]
        , testEnv ? { }
        }:
        let
          common = crateArgs { inherit name dir set; profile = ""; } // extraArgs;
          cargoArtifacts = craneLib.buildDepsOnly common;
        in
        {
          cargoDeps = cargoArtifacts;
          checks = {
            "rust-${name}-fmt" = craneLib.cargoFmt (common // {
              cargoExtraArgs = fmtArgs;
            });

            "rust-${name}-clippy" = craneLib.cargoClippy (common // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = clippyArgs;
              doInstallCargoArtifacts = false;
            });

            # The test log is the output, so a cached result is still readable.
            # mkCargoDerivation rather than cargoTest, which would override the
            # command below.
            "rust-${name}-test" = craneLib.mkCargoDerivation (common // testEnv // {
              inherit cargoArtifacts;
              pnameSuffix = "-test";
              nativeBuildInputs = (common.nativeBuildInputs or [ ]) ++ testInputs;
              buildPhaseCargoCommand = "";
              doCheck = true;
              checkPhaseCargoCommand = ''
                set -o pipefail
                export HOME="$TMPDIR"
                cargoWithProfile test --locked ${testArgs} 2>&1 | tee "$TMPDIR/test.log"
              '';
              doInstallCargoArtifacts = false;
              installPhaseCommand = ''
                mkdir -p $out
                cp "$TMPDIR/test.log" $out/test.log
              '';
            });
          };
        };

      crates = [
        {
          name = "mydia_media_names";
          dir = "crates/shared/mydia_media_names";
          set = sources.sharedCrate "mydia_media_names";
        }
        {
          # The Samba integration tests need a root smbd
          # (tests/samba/run-samba.sh starts it with sudo), which the sandbox
          # cannot provide. Here, without MYDIA_SMB_TEST_HOST, they report
          # "skipped" and pass, and the unit tests run as before. The
          # integration tests stay in an ordinary ci.yml job that starts the
          # harness and runs with MYDIA_SMB_REQUIRE_HARNESS=1.
          name = "mydia_smb";
          dir = "player/rust/mydia_smb";
          set = sources.playerCrate "mydia_smb";
          testArgs = "--features test-introspection";
        }
        {
          name = "mydia_player_p2p";
          dir = "player/rust/mydia_player_p2p";
          set = sources.playerCrate "mydia_player_p2p";
        }
      ];

      crateBuilds = map (c: { inherit (c) name; } // mkRustChecks c) crates;
      crateChecks = lib.foldl' (acc: b: acc // b.checks) { } crateBuilds;
      crateDeps = lib.listToAttrs (map (b: lib.nameValuePair "cargoDeps-${b.name}" b.cargoDeps) crateBuilds);

      # Every plugin lock, vendored together for the script-driven check.
      pluginLocks =
        map (n: root + "/plugins/${n}/Cargo.lock") bundledPlugins
        ++ map (n: root + "/plugins-extra/${n}/Cargo.lock") extraPlugins;

      cratesIn = dir: builtins.attrNames (lib.filterAttrs
        (n: type: type == "directory" && builtins.pathExists (root + "/${dir}/${n}/Cargo.toml"))
        (builtins.readDir (root + "/${dir}")));
      bundledPlugins = cratesIn "plugins";
      extraPlugins = cratesIn "plugins-extra";

      # scripts/check-plugins.sh (fmt + clippy for wasm32-wasip2) and
      # scripts/test-plugins.sh (host cargo test plus Node tests), run as is
      # over plugins/ and plugins-extra/ with every lock vendored.
      rustPlugins = craneLib.mkCargoDerivation {
        pname = "ci-plugins";
        version = "0";
        src = sources.toSource (fs.unions [
          sources.plugins
          sources.pluginsExtra
          (root + "/scripts/check-plugins.sh")
          (root + "/scripts/test-plugins.sh")
        ]);
        strictDeps = true;
        cargoArtifacts = null;
        cargoVendorDir = craneLib.vendorMultipleCargoDeps { cargoLockList = pluginLocks; };
        nativeBuildInputs = [ pkgs.nodejs ];
        # Each crate builds into its own target/, as it does outside Nix.
        preBuild = ''
          unset CARGO_TARGET_DIR
          export HOME="$TMPDIR"
        '';
        buildPhaseCargoCommand = ''
          bash scripts/check-plugins.sh
          bash scripts/test-plugins.sh
        '';
        doInstallCargoArtifacts = false;
      };

      # The server and the relay for the player-e2e VM test
      # (nix/tests/player-e2e.nix): a dev-profile build, so the server embeds
      # its placeholder SPA (crates/server/build.rs) and nobody ships it. The
      # image is what ships (Dockerfile). The dependencies are their own
      # derivation, which player-e2e's job pushes (scripts/ci-plan.sh, `also`),
      # so a server edit compiles the workspace crates alone.
      e2eCommon = {
        pname = "mydia-e2e-binaries";
        version = "0";
        src = sources.toSource sources.workspace;
        extraDummyScript = sources.keepPatchedCrate;
        strictDeps = true;
        nativeBuildInputs = [ pkgs.cmake pkgs.perl ];
        dontUseCmakeConfigure = true;
        CARGO_PROFILE = "";
        cargoExtraArgs = "--locked -p mydia-server -p mydia-relay --bin mydia --bin mydia-relay";
        doCheck = false;
      };
      # crane's default also runs `cargo check`, whose output only clippy uses.
      e2eDeps = craneLib.buildDepsOnly (e2eCommon // {
        buildPhaseCargoCommand = "cargoWithProfile build ${e2eCommon.cargoExtraArgs}";
      });
      e2eBinaries = craneLib.buildPackage (e2eCommon // {
        cargoArtifacts = e2eDeps;
        installPhaseCommand = ''
          install -D target/debug/mydia $out/bin/mydia
          install -D target/debug/mydia-relay $out/bin/mydia-relay
        '';
      });

      # The player's flutter_rust_bridge library, release profile, at
      # lib/libmydia_player_p2p.so, as cargokit builds it for `flutter build
      # linux --release`. ciPlayer's player-linux hands it to the plugin's
      # CMake glue instead of letting cargokit run cargo.
      #
      # Its dependency build is its own: the crate's cargoDeps above are the
      # dev profile, which a --release build cannot reuse (cargo keeps
      # target/release apart). What is shared with the crate's checks is the
      # vendored registry, which crane keys on the lockfile.
      playerP2pSo =
        let
          common = crateArgs {
            name = "player-p2p-so";
            dir = "player/rust/mydia_player_p2p";
            set = sources.playerCrate "mydia_player_p2p";
            profile = "release";
          } // {
            cargoExtraArgs = "--locked --lib";
            doCheck = false;
          };
        in
        craneLib.buildPackage (common // {
          cargoArtifacts = craneLib.buildDepsOnly common;
          installPhaseCommand = ''
            mkdir -p $out/lib
            cp target/release/libmydia_player_p2p.so $out/lib/
          '';
        });

      rustChecks = crateChecks // {
        rust-plugins = rustPlugins;
      };
    in
    {
      # For ci-crate-list (nix/ci/guards.nix), and the player's p2p library
      # for player-linux (nix/ci/player.nix).
      _module.args.ciRust = {
        crateDirs = map (c: c.dir) crates;
        inherit playerP2pSo e2eBinaries;
      };

      ciChecks = rustChecks;

      ciRustAttrs = builtins.attrNames rustChecks;

      ciInternal = crateDeps // {
        player-p2p-so = playerP2pSo;
        e2e-binaries = e2eBinaries;
        e2e-binaries-deps = e2eDeps;
      };
    };
}
