# Source file sets for the CI derivations.
#
# Every CI derivation takes its `src` from one of these (through `toSource`),
# never from `../..`, so a change outside a derivation's inputs does not
# invalidate it. The `ci-fileset-coverage` check fails when a tracked file
# under a code directory belongs to none of them.
{ lib, root }:

let
  fs = lib.fileset;
  at = path: root + "/${path}";
  # Tolerates paths absent from a dirty checkout (build output, empty dirs).
  maybe = path: fs.maybeMissing (at path);

  # clippy.toml is read by clippy for every crate (it walks up from the
  # manifest), so a crate's set needs it for the lint run to match.
  toolchainFiles = fs.unions [
    (at "rust-toolchain.toml")
    (at "rust-lints.toml")
    (at "clippy.toml")
  ];

  # Crate directories each crate path-depends on (its Cargo.toml `path =`
  # entries), so a crate's set holds everything cargo resolves.
  cratePathDeps = {
    "player/rust/mydia_player_p2p" = [
      "crates/shared/mydia_media_names"
      "crates/shared/mydia_p2p_core"
      "player/rust/mydia_smb"
    ];
  };

  crateAt = dir: fs.unions ([
    (at dir)
    toolchainFiles
  ] ++ map at (cratePathDeps.${dir} or [ ]));

  # A crate under crates/shared/.
  sharedCrate = name: crateAt "crates/shared/${name}";

  # A player crate under player/rust/.
  playerCrate = name: crateAt "player/rust/${name}";

  # Plugin guests path-depend on the plugin SDK and its proc-macro crate.
  plugins = fs.unions [
    (at "plugins")
    (at "crates/shared/mydia_plugin_sdk")
    (at "crates/shared/mydia_plugin_macros")
    toolchainFiles
  ];

  # The out-of-tree plugins scripts/check-plugins.sh and scripts/test-plugins.sh
  # also cover. Not bundled, so not part of `plugins`.
  pluginsExtra = at "plugins-extra";

  # Third-party code the workspace builds a patched copy of
  # (`[patch.crates-io]` in Cargo.toml).
  patchedCrate = at "vendor/ts_tunnel";

  # crane's dependency builds replace every crate in the source with an empty
  # one. Crates from crates.io use the patched copy, so it has to stay whole:
  # pass this as `extraDummyScript`.
  keepPatchedCrate = ''
    rm -rf $out/vendor/ts_tunnel
    cp -r --no-preserve=mode ${patchedCrate} $out/vendor/ts_tunnel
  '';

  # The root Cargo workspace as `cargo build` reads it, for the server and
  # relay binaries the player-e2e VM test boots (nix/ci/rust.nix). Its own
  # checks run outside Nix, so tests and fixtures are left out: an edit to one
  # does not rebuild the binaries.
  workspace = fs.difference
    (fs.unions [
      (at "Cargo.toml")
      (at "Cargo.lock")
      (at "crates")
      (at "parity/Cargo.toml")
      (at "parity/src")
      (at "parity/graphql")
      (at "bench/cardigann/Cargo.toml")
      (at "bench/cardigann/src")
      patchedCrate
      # The relay compiles in the web app's fonts
      # (crates/relay/src/dashboard/assets.rs).
      (at "web/public/fonts/inter-latin-wght-normal.woff2")
      (at "web/public/fonts/outfit-latin-wght-normal.woff2")
      toolchainFiles
    ])
    (fs.unions [
      (at "crates/features/plugins/tests/fixture-crates")
      # Built apart from the server, which compiles in only its interface and
      # the pin of its published build.
      (fs.difference (at "crates/shared/cardigann_guest") (fs.unions [
        (at "crates/shared/cardigann_guest/wit")
        (maybe "crates/shared/cardigann_guest/ARTIFACT.toml")
      ]))
      (fs.fileFilter (file: file.hasExt "md" || file.name == "PARITY.toml") (at "crates"))
    ]);

  # What the shipped server (nix/packages) compiles: the workspace plus the
  # release notes the system slice's build script bundles, which are Markdown
  # and so not in `workspace`.
  server = fs.unions [
    workspace
    (at "crates/features/system/priv/changelog")
  ];

  # The two files pnpm resolves the SPA's dependencies from.
  webDeps = fs.unions [
    (at "web/package.json")
    (at "web/pnpm-lock.yaml")
  ];

  # The SPA as `vite build` reads it. Its tests and its type check run in the
  # devenv shell (ci-server.yml).
  web = fs.unions [
    webDeps
    (at "web/index.html")
    (at "web/tsconfig.json")
    (at "web/vite.config.ts")
    (at "web/public")
    (fs.difference (at "web/src")
      (fs.fileFilter (file: lib.hasInfix ".test." file.name) (at "web/src")))
    (fs.fileFilter (file: !(file.hasExt "md")) (at "web/i18n"))
  ];

  # The Flutter player's platform directories, which the Linux and web
  # checks never read. Android has its own set (its build is a separate
  # check); the rest are built outside Nix (ci-platforms.yml's Windows
  # build, the packaging workflows) and are listed only so coverage
  # holds.
  playerAndroid = at "player/android";

  playerOtherPlatforms = fs.unions (map (d: at "player/${d}") [
    "windows"
    "macos"
    "ios"
    "flatpak"
    "appimage"
    "windows-vm-scripts"
  ]);

  # The player as the Linux and web checks see it: pub inputs (pubspec.*,
  # the JSON form of the lock, the rust_builder path dep),
  # the Dart sources and their codegen config, linux/ and web/. Leaves out
  # build output, the Rust crates under player/rust (playerCrate), the
  # other platforms, and generated Dart, which is gitignored and produced
  # by ciInternal.player-codegen.
  playerApp = fs.difference (at "player") (fs.unions [
    (maybe "player/build")
    (maybe "player/.dart_tool")
    (at "player/rust")
    playerAndroid
    playerOtherPlatforms
    (fs.fileFilter
      (file: lib.hasSuffix ".g.dart" file.name || lib.hasSuffix ".freezed.dart" file.name)
      (at "player"))
  ]);

  # What ciInternal.player-codegen unpacks: playerApp plus the GraphQL
  # schema that player/lib/graphql/schema.graphql symlinks to, which
  # graphql_codegen reads through the symlink.
  playerCodegen = fs.unions [
    playerApp
    (at "parity/graphql/schema.graphql")
  ];

  # The platform files player tests read from disk (the Android manifest,
  # the iOS and macOS plists, the Xcode project), laid over playerCodegen by
  # the player-test check. Apart from playerCodegen so that the files the
  # other checks never read do not invalidate player-codegen.
  playerTestReads = fs.unions (map at [
    "player/android/app/src/main/AndroidManifest.xml"
    "player/ios/Runner/Info.plist"
    "player/ios/Runner.xcodeproj/project.pbxproj"
    "player/macos/Runner/Info.plist"
  ]);

  # Every crate directory under player/rust/, for the coverage union.
  playerCrateNames = builtins.attrNames
    (lib.filterAttrs (_: type: type == "directory") (builtins.readDir (at "player/rust")));

  toSource = set: fs.toSource { inherit root; fileset = set; };

in
{
  inherit sharedCrate playerCrate plugins pluginsExtra workspace keepPatchedCrate server web webDeps
    playerApp playerAndroid
    playerOtherPlatforms playerCodegen playerTestReads toSource playerCrateNames;

  # Union of the sets that cover codeDirs (flake-module.nix), for the coverage
  # check.
  all = fs.unions ([
    plugins
    pluginsExtra
    playerApp
    playerAndroid
    playerOtherPlatforms
  ] ++ map playerCrate playerCrateNames);
}
