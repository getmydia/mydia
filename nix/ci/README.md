# Nix-native CI

CI checks are flake derivations, built with `nix build` and cached in the
niks3 binary cache.

These cover the player, the plugins, the crates outside the server workspace,
the scripts and `player-e2e`. The server workspace and the web UI run with Cargo
and pnpm in `ci-server.yml` (`.github/ci.md`, "Nix and Cargo side by side").

## Layout

- `flake-module.nix`: the flake-parts module. It exposes
  `legacyPackages.<system>.ciInternal` (internal derivations such as compiled
  dependencies, built with `nix build .#ciInternal.<name>`) and
  `legacyPackages.<system>.ciRustAttrs` (the Rust check names), fed by the
  mergeable perSystem options `ciInternal` and `ciRustAttrs` that the other
  `nix/ci/*.nix` modules set. Those modules put their checks in `ciChecks`, which
  this module exposes as `checks` on Linux only: the checks rely on the Linux
  sandbox's `/build/source`. It also defines `devShells.ci`.
- `sources.nix`: the `lib.fileset` source sets and the `toSource` helper.
- `check-lib.nix`: helpers the check modules share.
- `rust.nix`: `rust-<crate>-{fmt,clippy,test}` for the crates outside the server
  workspace, `rust-plugins`, `cargoDeps-<crate>`, `player-p2p-so`, and
  `e2e-binaries`, the server and relay that `player-e2e` boots. Its crate list
  mirrors `scripts/check-rust.sh`.
- `player.nix`: the Flutter player (below).
- `../tests/player-e2e.nix`: relay, server and Flutter client VMs running the
  player's integration tests.
- `guards.nix`: `guards`, the repository guards that only read files (toolchain
  pin, lint tables, build-identity placement in the Dockerfile, no Elixir outside
  `parity/`), `ci-crate-list`, which fails when `scripts/check-rust.sh --list` and
  the crate list in `rust.nix` differ, and `ci-fileset-coverage`.
- `../toolchains.nix`: the Rust toolchains.

## What reruns

A check runs again only when one of its inputs changes. A player edit rebuilds
`player-codegen` and every player check. An edit to the server workspace
rebuilds `e2e-binaries` and `player-e2e`, and leaves the others cached.

## The player checks

`nix/ci/player.nix` builds the player's Linux, web and VM checks in the
sandbox. Android is not one of them (`.github/ci.md`, "Platform builds
run after merge"), nor is Windows (`ci-platforms.yml`), and macOS builds
only in the release and in `player-ondemand.yml`.

- **Pub cache.** `player-pub-cache` is a `PUB_CACHE` holding every hosted
  package in `player/pubspec.lock`, read from `player/pubspec.lock.json`
  (Nix reads no YAML; `scripts/regenerate-derived.sh` writes the JSON and
  `check-generated-freshness.sh` keeps it current). Each archive is fetched
  by nixpkgs' `pub2nix`, fixed-output on the lock's sha256.
- **Git packages.** A `git:` dependency or override (today only
  `media_kit_video`, from getmydia/media_kit_hdr) is fetched at the lock's
  `resolved-ref`, fixed-output on its entry in `gitHashes` in
  `nix/ci/player.nix`. The hash covers the files and the commit object, not
  `.git`: GitHub packs the same commit differently over time, and a hash of
  that stops matching. Changing the ref changes the hash: build once and
  copy the `got:` hash from the mismatch. A git package with no entry fails
  evaluation and says so. The cache lays each one out as pub does offline:
  a bare mirror under `git/cache/` and a checkout under `git/`, both named
  after the repository, with a `.git` made from the two and checked against
  the locked commit, plus the checkout's `.git/pub-packages`, which pub
  would otherwise try to write into the store.
- **Patched sources.** `pub2nix` applies nixpkgs' own package-source
  builders, the ones `buildFlutterApplication` uses, so a few plugins come
  in with nixpkgs' Linux patches rather than byte for byte from pub.dev:
  `media_kit`, `media_kit_libs_linux`, `xdg_directories` and
  `flutter_secure_storage_linux`. When one of those is bumped in
  `pubspec.lock`, check that nixpkgs' builder still applies to the new
  version (and still does what the player needs), or the checks build a
  tree that differs from what developers and the release run.
- **Writable `/build/pub-cache`.** Pub writes bookkeeping (`active_roots/`)
  into `PUB_CACHE` even offline, so the cache every check sees is a writable
  `/build/pub-cache` whose `hosted/`, `hosted-hashes/` and `git/` link into the
  store. The path is fixed in `player-codegen` and every check, because pub
  writes it into `.dart_tool/package_config.json`.
- **Codegen once.** `player-codegen` runs `flutter pub get --offline
  --enforce-lockfile`, `flutter gen-l10n` and `flutter pub run build_runner
  build` at `/build/source/player`, and every check copies that tree back to
  `/build/source` (`mkPlayerCheck`), where the absolute paths build_runner
  recorded under `.dart_tool` still hold.
- **The `flutter` shim.** Each check's `flutter` is a PATH shim that adds
  `--no-pub` to `test`, `analyze` and `build` (their implicit `pub get` is
  not offline and hangs in the sandbox) and `--test-randomize-ordering-seed
  0` to any `flutter test` that sets no seed. It matches only the first
  argument: the subcommand must come first (`flutter test ...`, never
  `flutter --suppress-analytics test ...`), or the call passes through
  unchanged.
- **The p2p library.** `player-linux` never runs cargokit: crane builds
  `libmydia_player_p2p.so` as `ciInternal.player-p2p-so` (`rust.nix`), and
  the check exports `MYDIA_PLAYER_P2P_PREBUILT` with its path.
  `player/rust_builder/linux/CMakeLists.txt` bundles the file that variable
  names and skips `apply_cargokit`. `cargo` and `rustup` on the check's PATH
  refuse, so a fallback to cargokit fails loudly. The bundle's runpath points
  into `/nix/store`, so CI does not upload it.
- **very_good.** `player-test` does not run very_good_cli. It reproduces, in
  bash, very_good_cli 1.5.0's test optimizer template and the `flutter test`
  call very_good makes with it; developers run the real `very_good test`.
  Bumping very_good_cli means re-reading its template and pre_gen hook.

## Outside the sandbox

`Build / Android` runs in `devShells.android`, gated by `ciAndroid.stamp`
(`nix/ci/android.nix`; `.github/ci.md`, "Platform builds run after
merge"). `Rust / SMB integration` runs `mydia_smb`'s Samba tests, which need a
root smbd; `rust-mydia_smb-test` skips them.

The `nixos-*` checks test the server's package (`nix/packages`) and the NixOS
module (`nix/module.nix`): `nixos-module` and `nixos-module-postgres` boot it in
VMs, and `nixos-examples` evaluates `examples/nixos/`. `ci-plan.sh` leaves them
out, unevaluated, because each evaluates whole NixOS systems and the package
compiles the server with the shipping profile. `.github/workflows/ci-nixos.yml`
builds them when the packaging changes. A server change can break them without
starting it, so dispatch it (or run `scripts/test-nix.sh module`, which needs
KVM) after changing an environment variable the module sets, a default path or a
tool the server runs.

The package fetches the web UI's npm dependencies against a hash in
`nix/packages/web-deps.json`, which `scripts/regenerate-derived.sh` updates when
`web/pnpm-lock.yaml` changes.

`player-e2e` is a VM test, and blocking (`CI` needs
it), so it is not `nixos-`-prefixed and has a job of its own in `ci.yml`, which
enables KVM for it. Its client runs the Linux build
outside the sandbox, so it sources an environment captured from a
derivation with `player-linux`'s inputs plus `curl`, `jq`, `xvfb-run`,
`ffmpeg` (the playback clips), `openbox` (the window manager the fullscreen
test needs) and `gdb` (the watchdog's native stacks) (`clientEnv`), and recreates
`/build/source` and `/build/pub-cache` through `ciPlayer.setupPlayerTree`,
the helper `mkPlayerCheck` uses. It replaced the Docker-compose player E2E
workflow outright. Run it locally with
`nix build .#checks.x86_64-linux.player-e2e -L` (or `./dev player e2e`); it
needs KVM. Once its inputs are built, the player integration tests subtest
takes about four minutes locally (250 s on 2026-11-28: about 85 s of app
build, then about 165 s of `flutter test`) and nearly six on a hosted runner
(335 s on 2026-11-28: 116 s of app build, then 212 s of `flutter test`, in a
run that included one 30 s test timeout). On failure
the build log carries the relay, server and seed journals; on success they
and the client's log are in `$out` (`./dev player e2e` links it as
`result-player-e2e`).

## ciInternal and the CI planner

`scripts/ci-plan.sh` (run by the `Nix / Plan` job in `.github/workflows/ci.yml`) builds
a `ciInternal` derivation in its own job, before the checks, when the uncached
checks of two or more jobs still need it. It puts the checks in at most four jobs:
`player-test`, `player-e2e`, `player` (the other player checks) and `rust`
(everything else). Anything else a check needs is built
inside that check's job and is never pushed unless it is in the check's
output closure, which build-time inputs are not. So an expensive build-time
input that several checks share belongs in `ciInternal`; exposing an
existing derivation there does not change any check's derivation path.

A single check with expensive build-time inputs of its own lists them under
`also` in `ci-plan.sh`, and its job then pushes them too. `player-e2e` does this
for `e2e-binaries-deps`, the server's compiled dependencies, and
`player-e2e-bundle`: a server edit recompiles only the workspace crates.

## Pins

niks3 garbage-collects unpinned paths after 14 days. A PR's run pushes its
outputs before it merges, so the run on master usually finds everything
cached, skips both build jobs and would pin nothing. The `Nix / Pins` job
(pushes only, after the build jobs, whatever their result) therefore takes
ci-plan.sh's `all` list (every check and `ciInternal` attribute with its
output path), fetches those outputs with one `nix-store --realise
--keep-going` and pushes each with the pin `master-<name>`
(`scripts/ci-nix-pin.sh`). niks3 skips NARs it already has, so this mostly
records the pins. It only warns, never fails the run, and `CI` does not wait
for it. PR runs never pin.

## Who can write to the cache

A deliberate trust decision. niks3 signs whatever it is handed, and CI
skips any check whose output path is already in the cache, so an uploaded
path counts as a passed check on master. Uploads come from:

- any workflow run in `getmydia/mydia` that obtains an OIDC token for the
  niks3 audience, including a pull request from a branch of this repository
  that edits a workflow in the same PR;
- any holder of the niks3 admin token (`scripts/nix-cache-push.sh`).

This is accepted because write access to the repository is a small,
trusted set of maintainers. Pull requests from forks get no OIDC token and
cannot write. The server side, and what to revisit before widening write
access: `infra/kubernetes/apps/nix-cache/README.md`, "Who can write, and why
that is accepted".

## The file-set rule

Every derivation `src` is built from these sets with `sources.toSource`.
Never use `src = ../..`: one edit anywhere would rebuild every check.

`checks.ci-fileset-coverage` enforces this for the directories it lists: it
fails when a tracked file there belongs to none of the sets (Markdown files are
exempt). `ci-crate-list` catches a new crate.

## Building a check locally

    nix build .#checks.x86_64-linux.ci-fileset-coverage -L
    nix build .#checks.x86_64-linux.player-test -L

New files must be visible to git (`git add -N <path>`) before Nix sees them.
