# Faster PR feedback in ci.yml

Status: approved design, 2026-12-03. Prompted by Moab's "sub-minute CI" write-up
(https://engineering.moab.com/posts/subminute-ci/). Of its four themes
(parallelism, caching, hardware, elimination), Mydia already has the caching and
skip-unaffected-work parts through the Nix derivation graph and
`cache.mydia.dev`. Hardware is out: this design stays on free `ubuntu-latest`
runners. What is left is elimination: compilation that sits on the critical path
for no reason.

## Goal

Cut time-to-green on a typical pull request without removing coverage. Every
check that blocks today still blocks, runs the same tests, and tests the same
package.

## Where CI stands (measured 2026-12-03)

Whole `ci.yml` runs: 4-6 minutes on master pushes where most checks are cached,
20-36 minutes on ordinary pull requests, up to 68 minutes on Dependabot bumps.
Per-job setup (checkout, Nix install, cache push) is about 15 seconds; the time
is inside the builds.

Backend pull request, run 46624972117 (a backend Dependabot bump):

    Plan 1m -> Input mix deps ~3m -> Input test builds ~5m -> checks
      Nix / player-e2e    26.3m   <- critical path
      Nix / dialyzer       7.2m
      Nix / e2e-browser    7.0m
      shards               2.5-3.7m each

Inside `player-e2e` (job 142573469948):

| Phase | Time |
| --- | --- |
| Elixir prod deps for `packages.default`, built in the job | 9.5m |
| `mydia-0.0.0-dev` (the release package) | 6m |
| Boot relay, server and client VMs, seed | 1m |
| `flutter build linux` in the client VM ("Pre-building the Linux debug app") | 4.3m |
| `flutter test` compiling again before the first test | ~4m |
| The 16 integration tests themselves (`01:43 +16 ~4`) | 1.7m |

About 25 of its 26 minutes are compilation. The package is built inside the
check job because `scripts/ci-plan.sh` promotes a `ciInternal` derivation to a
shared `Nix / Input` only when two or more uncached checks need it
(`select(length >= 2)`), and on human pull requests the NixOS module tests are
skipped, so `player-e2e` is the package's only consumer. The Flutter app is
compiled inside nested QEMU on every run, cached nowhere, and compiled twice.
The comment in `nix/tests/player-e2e.nix` measured the same subtest at 250
seconds locally (85 s build, 165 s `flutter test`); on a 4-vCPU hosted runner
it takes 612 seconds.

Player pull requests (runs 46967138628, 46815764053) pay the same in-VM
compilation: `player-e2e` 10-11 minutes, `player-test` 8-9 minutes,
`Build / Android` 19-25 minutes (not required).

Dialyzer's PLT is already cached (`ciInternal.dialyzer-plt`), so its 7 minutes
is analysis of the app's own beams, and this design leaves it alone.

## Design

### A. `packages.default` is built as an Input from plan time

`scripts/ci-plan.sh` gets an explicit list of `ciInternal` attributes that
become a `Nix / Input` whenever any uncached check needs them, regardless of
the two-consumer rule. `packages.default` (exposed in `ciInternal` as
`package-default`, the name the NixOS tests already use) is the first entry.
It then builds in parallel with the test builds instead of after them. On a
`lib/` pull request its prod dependencies are cached and the package itself
takes about 6 minutes, so it is ready no later than the test builds.

The list is a short named array in the script with a comment per entry saying
why it is there, so a reader of the plan summary can tell a forced input from
a shared one.

### B. A prebuilt integration-test bundle

A new derivation, `ciInternal.player-e2e-bundle` in `nix/ci/player.nix`,
builds the Linux debug app with the integration test as its entrypoint, in the
sandbox, on the same inputs as `player-linux` (Flutter, the codegen output,
the crane-built p2p library, `linuxBuildInputs`). Its `src` fileset covers
`player/lib`, `player/integration_test`, `pubspec.yaml`, `pubspec.lock` and
whatever else the build reads, so an edit to an integration test invalidates
it.

The client VM receives the bundle from the store and `scripts/e2e/run-tests.sh`
runs it without building (as shipped, Path B: it lays the bundle over the tree
and runs an incremental build that reuses it; see "Probe outcome" and
"Deviations as shipped"). On a player pull request the app compiles once, on
the runner itself rather than in nested QEMU. On a backend pull request the
bundle is a cache hit.

Because the client no longer compiles, `player-e2e-client-env` (the captured
stdenv environment that exists only so the VM can run `flutter build`) is
replaced by the bundle's runtime closure plus `xvfb-run`, `openbox`, `ffmpeg`,
`curl`, `jq` and `gdb`.

### C. Feasibility probe, before B

Flutter's `integration_test` normally compiles its own entrypoint. The first
task of the plan establishes which of these runs a prebuilt Linux binary and
still reports per-test results and a correct exit status:

1. `flutter test integration_test/all_tests.dart -d linux --use-application-binary <bundle>/mydia-player`
2. `flutter drive --use-application-binary` with a driver script.
3. Running the bundle directly, with the integration test entrypoint reporting
   through `IntegrationTestWidgetsFlutterBinding` to stdout.

The probe's outcome goes into this spec. If none works without compiling, B
narrows to caching only what can be cached (the native and Rust build products
the Linux build consumes) and A ships alone. A by itself takes about 10 minutes
off backend pull requests.

## What must survive

- `run-tests.sh` keeps its watchdog, the gdb stack dump on a hang, and
  `assert-test-count.sh` with `PLAYBACK_MIN_PASSED=7`. A binary that runs zero
  tests must still fail the check.
- `nix build .#checks.x86_64-linux.player-e2e -L` and `./dev player e2e` run
  the same path as CI.
- `player-e2e` stays in the blocking `Nix / Checks` matrix and `Test / Player
  E2E` stays a required context.
- The integration subtest timeout drops from 1200 to 600 seconds, so a hang
  costs 10 minutes instead of 20. (Not shipped: it stays at 1200. See
  "Deviations as shipped".)

## Failure modes

- A compile error in the player now fails the `player-e2e-bundle` input with a
  plain build log, instead of surfacing inside the VM log.
- A fileset that misses a file the bundle reads would let a stale bundle pass.
  The bundle builds from the same codegen tree (`player-codegen`) as every
  other player check, which holds `player/lib/**` and
  `player/integration_test/**`, so no separate guard test was added; and the
  VM's own incremental build compiles any file the bundle missed.

## Verification

- Dispatch `ci.yml` on the branch with three edits, one at a time: a `lib/`
  file, a `player/lib` file and an `integration_test/` file. Record
  time-to-green and `player-e2e`'s subtest timings for each.
- Break one integration test on purpose: `player-e2e` must go red with a
  readable failure. Make the suite run zero tests: the count guard must fail it.
- Build the check locally and compare its subtest timings with CI's.

## Success criteria

- A backend `lib/` pull request is green in 15 minutes or less (today about
  30-35).
- `player-e2e` takes 6 minutes or less on a player pull request (today 10-20).
- No check removed, no new non-blocking context, and the integration suite
  still reports 16 passed and 4 skipped.

## Docs to update

- `.github/ci.md`: "The player E2E is a blocking VM test" and "ci.yml: the
  flake-check graph" (the forced-input list).
- `nix/ci/README.md`: the derivation graph.
- The header comment of `nix/tests/player-e2e.nix`.

## Out of scope

Revisit with the new numbers:

- Timing-based sharding of the integration suite and `e2e-browser` across more
  runners.
- Dialyzer's 7-minute floor.
- `Build / Android`, which is not required.
- Paid or self-hosted runners.

## Probe outcome (2026-12-04)

Path B. Read from Flutter 3.50.1's `flutter_tools` and `integration_test`:

1. `flutter test` has no `--use-application-binary` option. Ruled out.
2. `flutter drive --use-application-binary` does accept a Linux executable
   (`LinuxApp.fromPrebuiltApp` returns a `PrebuiltLinuxApp`), so check (a)
   would likely pass. But `integrationDriver` reports only `allTestsPassed`
   and the failure details, and exits 0 or 1. It writes no per-test events,
   so `assert-test-count.sh` (the playback floor and the skipped-test report)
   would have nothing to read. Check (b) fails, and keeping the guard would
   mean re-implementing the reporter inside the app.
3. Running the bundle directly reports through the same binding, with the
   same gap, and the app does not exit on its own when the suite ends.

Path B keeps `flutter test -d linux` and its JSON reporter, and starts it from
a warm build. The bundle derivation builds in the sandbox at
`/build/source/player`, the same absolute path the client VM uses, with the
same dart-defines (only `RELAY_URL`, once the claim code and clips directory
are runtime environment variables), and ships `build/linux` plus
`.dart_tool/flutter_build`. The VM copies both into its tree before
`flutter build linux --debug`, which should then rebuild nothing or only the
kernel. Today `flutter test` also recompiled for about 4 minutes, because its
claim-code define differed from the prebuild's. With the define gone, it
should reuse the same build.

The local timing measurement was not taken: neither the default devenv shell
nor `.#android` finds `libsecret-1` through pkg-config, so a local Linux
debug build fails at CMake configure. The VM run in the implementation task
measures it instead. The `player-e2e` target stays at 6 minutes or less, and
the results section records the measured incremental build time.

## Results (2026-12-04)

Measured on `ci.yml` dispatches of throwaway branches cut from this branch.

Backend `lib/` edit, run 47376504014: 14.5 minutes from dispatch to the last
required job (target 15, was 30-35). `Nix / Input (package-default)` took 5.9
minutes, building only the app; `e2e-browser` (7.2 minutes, after the inputs
wave) is now the critical path, and `player-e2e` took 4.4 minutes on the cached
bundle. The run before the dependency fix, 47371005044, took 22.6 minutes: the
package input spent 8 of its 13.5 minutes recompiling every production Mix
dependency, because `mixRelease` builds each as its own derivation and only the
package itself was ever pushed. Design A assumed those were cached. They are
now: `packages.default.mixDeps` links them all, `ciInternal.package-mix-deps`
exposes it, and the planner's `also` field has the `package-default` input
build and push it alongside the package.

`player-e2e` with the bundle cached: 5.4 minutes (run 47369396127) and 4.4
minutes (run 47376504014), against 26.3 on the baseline backend run. The
integration subtest itself went from 245 seconds on the in-VM build path to
108 seconds locally.

`integration_test/` edit, run 47371011112: `player-e2e` took 7.3 minutes,
including the cold bundle build (the two negative probes below, which also
rebuild it, took 7.9 and 9.3). That misses the 6-minute target, but on a
player pull request the critical path is `player-test` (11.1 minutes in the
same run), so `player-e2e` gates nothing. Forcing the bundle into the inputs
wave would bring the job under 6 minutes by making every other check wait for
it, so it stays where it is. A `player/lib` edit was not dispatched
separately: it invalidates the same `player-codegen` -> bundle chain as the
`integration_test/` edit.

Negative checks: an `expect(1, 2)` in `simple_test.dart` (run 47376618727)
turned `player-e2e` red with `Expected: <2> Actual: <1>`. Removing the
`playback` group from `all_tests.dart` (run 47376625137) left `flutter test`
at "All tests passed!" (`+9 ~4`), and `assert-test-count.sh` failed the job:
"0 tests named 'playback *' passed, fewer than the pinned minimum of 7". The
full suite still reports `+16 ~4`.

No check was removed and no non-blocking context was added. `Build / Android`
failed on two of these runs on a Gradle plugin-portal network error, unrelated
and not required.

## Deviations as shipped

- Path B replaced "runs without building": the VM lays `player-e2e-bundle`
  (all of `player/build` and `player/.dart_tool`, plus a warmed `flutter test`
  entrypoint) over the tree and runs `flutter build linux`, which reuses it.
  `player-e2e-client-env` stays, since that build still needs the toolchain.
  `run-tests.sh` warns when that build takes over a minute, the sign it was
  not reused.
- The integration subtest limit stays at 1200 seconds, not 600. The suite's
  own watchdog fires at 600 seconds of `flutter test` and prints the app's
  native stacks; the VM limit must outlast that, and also a full native build
  in the VM when the prebuilt tree is not reused.
- The guard test on the bundle's file set was not written: the bundle reads
  the shared `player-codegen` tree, as the Failure modes section now says.
- The release package's compiled Mix dependencies are pushed with the forced
  `package-default` input (the planner's `also`), which Design A assumed were
  already cached.
