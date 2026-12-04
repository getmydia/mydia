# Faster PR CI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Take the compilation out of `player-e2e`'s critical path so a backend pull request is green in 15 minutes or less and `player-e2e` takes 6 minutes or less on a player pull request, with no coverage change.

**Architecture:** The CI planner forces `ciInternal.package-default` into the `Nix / Input` wave, so the release package builds in parallel with the test builds. A new cached derivation, `ciInternal.player-e2e-bundle`, compiles the Linux integration-test app in the sandbox. The client VM either runs that binary directly (Path A) or starts from its warm `build/` directory (Path B, the fallback). Task 2's probe decides which.

**Tech Stack:** Nix flake checks, `nix-eval-jobs`, jq, bash, NixOS `testers.nixosTest`, Flutter 3.50 Linux desktop, `integration_test`.

**Spec:** `design/specs/2026-12-03-faster-pr-ci-design.md`

## Global Constraints

- Free `ubuntu-latest` runners only. No paid or self-hosted runners.
- No check removed. `player-e2e` stays in the blocking `Nix / Checks` matrix, and `Test / Player E2E` stays required.
- The integration suite still reports 16 passed and 4 skipped, and `assert-test-count.sh` with `PLAYBACK_MIN_PASSED=7` still gates it.
- `nix build .#checks.x86_64-linux.player-e2e -L` and `./dev player e2e` take the same path as CI.
- Docs in `.github/ci.md`, `nix/ci/README.md` and the header of `nix/tests/player-e2e.nix` change in the same task as the code they describe.
- No em dashes in prose. Commit from the devenv environment (`direnv exec . git commit -F <msgfile>`), one commit per step that says Commit, and check each with `git show --stat`.

## Review Focus

1. **A prebuilt binary that runs zero tests passes.** It must fail through `assert-test-count.sh`, and a failing test must give a non-zero exit. Pinned in Task 2's probe and in Task 6's negative runs.
2. **The relay address baked into the bundle drifts from the VM's.** `RELAY_URL` is a compile-time define of the app (`lib/core/relay/relay_api_client.dart`). The bundle bakes `http://192.168.1.2:4001`, and `player-e2e.nix` must fail at evaluation if `nodes.relay.networking.primaryIPAddress` stops being `192.168.1.2`. Pinned in Task 5.
3. **A claim code that runs out of time.** The code expires 300 s after it is minted. With no build in the VM, nothing slow runs between minting the code and running the tests. Path B must still mint the code after its incremental build. Pinned in Task 5.
4. **Local runs that still pass `--dart-define`.** `player/docs/testing.md` tells developers to pass `--dart-define=MYDIA_E2E_CLIPS`. The environment variable wins, and the define stays as the fallback. Pinned in Task 3's unit test.
5. **The package forced into the Input wave on Dependabot or fork runs.** The `inputs` job is skipped for those, so `player-e2e` builds the package itself, as it does today. The planner's output does not change for them, and nothing new may assume the package input ran. Pinned in Task 1's test case 2c.

---

### Task 1: Force `package-default` into the Input wave

**Files:**
- Modify: `scripts/ci-plan.sh` (header comment for `inputs:` at lines 47-61, and the `$inputs` jq expression at lines 121-127)
- Test: `scripts/tests/ci-plan-test.sh` (new case 2c after case 2b)
- Modify: `.github/ci.md`, "ci.yml: the flake-check graph" (the `Nix / Input` bullet)

**Interfaces:**
- Produces: the planner's `inputs` list now also contains every `ciInternal` attribute named in the jq array `$forced` (`["package-default"]`) whenever an uncached non-nixos check's `neededBuilds` contains its derivation, even with only one consumer. The entry shape is unchanged: `{name, attr: "ciInternal.<name>", group}`.

- [ ] **Step 1: Write the failing test.** In `ci-plan-test.sh`, add `internal package-default mydia-package` to `write_internal`. Then add case 2c, with this comment: "A forced input (package-default) is an input with a single consumer; a NixOS-only need still never forces it."

```bash
{
  job player-e2e notBuilt player-e2e mydia-package
  job elixir-format notBuilt elixir-format
} > "$FIXTURES/checks.jsonl"
out="$(bash "$SCRIPT")"
expect_json "forced input, one consumer" '{
  "inputs": [{"name":"package-default","attr":"ciInternal.package-default","group":"other"}],
  "checks": [{"name":"elixir-format","attr":"checks.x86_64-linux.elixir-format","group":"lint"},
             {"name":"player-e2e","attr":"checks.x86_64-linux.player-e2e","group":"other"}],
  "nixos": []}' "$(matrices "$out")"

{ job nixos-module notBuilt nixos-module mydia-package; } > "$FIXTURES/checks.jsonl"
out="$(bash "$SCRIPT")"
expect_json "forced input, nixos-only need" '[]' "$(jq -c .inputs <<<"$out")"
```

Match how the existing cases invoke the script and reset fixtures. Copy their shape, not this snippet's literally.

- [ ] **Step 2: Run the test and confirm it fails.** Run `./scripts/tests/ci-plan-test.sh`. Expected: `FAIL: forced input, one consumer` with `inputs` empty. The other cases still pass.

- [ ] **Step 3: Implement.** In `ci-plan.sh`'s jq program, declare `["package-default"] as $forced`. Replace `map(select(length >= 2) | $nameOf[first])` with a selection that keeps a group when `length >= 2` or when `$nameOf[first]` is in `$forced`. The nixos filter stays before the grouping, so a NixOS-only need is still excluded. Extend the `inputs:` header comment: a forced input is one whose consumer sits at the end of the critical path. Name `package-default` and give the reason: `player-e2e` is its only blocking consumer and would otherwise build it after the test builds.

- [ ] **Step 4: Run the test and confirm it passes.** Run `./scripts/tests/ci-plan-test.sh`. Expected: no `FAIL` lines, exit 0.

- [ ] **Step 5: Document.** In `.github/ci.md`, add to the `Nix / Input (<name>)` bullet: forced inputs (`package-default`) are listed in `ci-plan.sh`, and why.

- [ ] **Step 6: Commit.** Message: `ci(plan): build the release package as an input from plan time`.

---

### Task 2: Probe: can the VM run a prebuilt integration-test binary?

No product code. The result is a short "Probe outcome" section added to the spec, which decides Path A or Path B for Tasks 4 and 5.

**Files:**
- Modify: `design/specs/2026-12-03-faster-pr-ci-design.md` (append "## Probe outcome")
- Scratch only: a throwaway failing test under `player/integration_test/`, never committed.

**Interfaces:**
- Produces: a decision, **Path A** or **Path B**, and for Path A the exact command line that runs a prebuilt bundle. Tasks 4 and 5 read it from the spec.

- [ ] **Step 1: Build a debug bundle.** In `player/`, inside the devenv shell: `flutter build linux --debug --target integration_test/simple_test.dart`. Expected: `build/linux/x64/debug/bundle/mydia-player` exists.

- [ ] **Step 2: Try the candidates in order. Stop at the first that passes all three checks below.**
  1. `xvfb-run -a flutter test integration_test/simple_test.dart -d linux --use-application-binary build/linux/x64/debug/bundle/mydia-player --reporter expanded`
  2. `flutter drive --driver <minimal test_driver/integration_test.dart> --target integration_test/simple_test.dart -d linux --use-application-binary <bundle>`
  3. Running `<bundle>/mydia-player` directly under `xvfb-run` and reading `IntegrationTestWidgetsFlutterBinding`'s output.

  The three checks:
  - (a) It prints no "Building Linux application" and compiles no kernel. Time it with `time`: under 30 s for `simple_test.dart`.
  - (b) It reports per-test results that `--file-reporter json:` can capture, or something `assert-test-count.sh` can be adapted to read.
  - (c) After adding a throwaway `expect(1, 2)` test to `simple_test.dart` and rebuilding, it exits non-zero.

- [ ] **Step 3: Measure Path B, the fallback.** Copy the `build/` from Step 1 into a fresh checkout of `player/` (use `cp -a` so mtimes are kept), then time `flutter test integration_test/simple_test.dart -d linux`. Record whether CMake and the native plugins are skipped and how long the incremental build takes.

- [ ] **Step 4: Record the outcome.** Append "## Probe outcome" to the spec: the date, each candidate's result against (a), (b) and (c), the timings, the chosen path, and for Path A the command line. If Path B is chosen, also add one sentence to "Success criteria" adjusting the `player-e2e` target to the measured incremental time plus about 3 minutes.

- [ ] **Step 5: Commit the spec.** Message: `docs(ci): record the prebuilt integration binary probe`.

---

### Task 3: Runtime values reach the integration tests through the environment

Both paths need this, because the claim code is minted after the bundle is built.

**Files:**
- Create: `player/integration_test/helpers/e2e_env.dart`
- Create: `player/test/integration_helpers/e2e_env_test.dart`
- Modify: `player/integration_test/pairing_flow_test.dart:29`, `player/integration_test/helpers/playback_rig.dart:49`
- Modify: `scripts/e2e/run-tests.sh` (`dart_defines` at lines 88-93, `flutter_cmd` at lines 154-162)
- Modify: `player/docs/testing.md` (lines 143 and 198)

**Interfaces:**
- Produces: `String e2eSetting(Map<String, String> env, String name, String defineValue)`. It returns `env[name]` when that is set and non-empty, else `defineValue`. Callers pass `Platform.environment`, and as `defineValue` a `const String.fromEnvironment('<name>')`, which has to stay at the call site because it must be const.
- Produces: `run-tests.sh` exports `E2E_CLAIM_CODE` and `MYDIA_E2E_CLIPS` into the environment of the process that runs the tests, and passes neither as a define. `dart_defines` keeps only `RELAY_URL`, which the app reads at compile time. `MYDIA_URL` and `E2E_MODE` are dropped because nothing reads them as defines (`grep -rn "fromEnvironment('MYDIA_URL'\|E2E_MODE" player/lib player/integration_test` is empty).

- [ ] **Step 1: Write the failing test** `player/test/integration_helpers/e2e_env_test.dart`, with three cases:
  - `env value wins`: `e2eSetting({'E2E_CLAIM_CODE': 'ABC123'}, 'E2E_CLAIM_CODE', 'FROMDEF')` returns `'ABC123'`.
  - `falls back to the define when unset`: `e2eSetting({}, 'E2E_CLAIM_CODE', 'FROMDEF')` returns `'FROMDEF'`.
  - `empty env value falls back`: `e2eSetting({'E2E_CLAIM_CODE': ''}, 'E2E_CLAIM_CODE', 'FROMDEF')` returns `'FROMDEF'`.

- [ ] **Step 2: Run the test and confirm it fails.** Run `cd player && flutter test test/integration_helpers/e2e_env_test.dart`. Expected: a compile error, because `e2e_env.dart` does not exist.

- [ ] **Step 3: Implement `e2eSetting` and switch both callers.** `pairing_flow_test.dart` becomes `final claimCode = e2eSetting(Platform.environment, 'E2E_CLAIM_CODE', const String.fromEnvironment('E2E_CLAIM_CODE'));`, with the same shape for `e2eClipsDir` in `playback_rig.dart`. `e2eClipsDir` is a top-level `const` today, so make it a `final` getter or variable and fix its users.

- [ ] **Step 4: Run the test and analysis.** Run `flutter test test/integration_helpers/e2e_env_test.dart` (expected: 3 passing), then `flutter analyze` (expected: no issues).

- [ ] **Step 5: Update `run-tests.sh` and the docs.** Export `MYDIA_E2E_CLIPS="$CLIPS_DIR"` right after the clips are generated. Export `E2E_CLAIM_CODE` right after it is minted. Remove both from the defines, and drop `MYDIA_URL` and `E2E_MODE` from `dart_defines`. Keep `RELAY_URL`. In `testing.md`, say the clips directory and claim code are environment variables, with `--dart-define` still accepted. Run `bash -n scripts/e2e/run-tests.sh` and `./scripts/ci/assert-test-count-test.sh`. Both are expected to exit 0.

- [ ] **Step 6: Run the E2E locally on today's path** (the in-VM build is still in place): `nix build .#checks.x86_64-linux.player-e2e -L`. Expected: `All tests passed!` with `+16 ~4`.

- [ ] **Step 7: Commit.** Message: `test(player): pass the E2E claim code and clips dir at run time`.

---

### Task 4: `ciInternal.player-e2e-bundle`

**Files:**
- Modify: `nix/ci/player.nix` (new `mkE2eBundle` after `playerLinux`, the `ciPlayer` export and `ciInternal` at the end of the file)
- Modify: `nix/ci/README.md` ("The derivation graph")

**Interfaces:**
- Consumes: `setupPlayerTree`, `linuxBuildInputs`, `p2pPrebuilt` and `flutterLinuxArch` from the same file, and Task 2's chosen path.
- Produces: `ciPlayer.e2eBundle` (a derivation) and `ciPlayer.e2eRelayUrl = "http://192.168.1.2:4001"`, plus `ciInternal.player-e2e-bundle = e2eBundle`. Its output:
  - `$out/build`: a copy of `player/build/linux` after `flutter build linux --debug --target integration_test/all_tests.dart --dart-define=RELAY_URL=${e2eRelayUrl}`, so the bundle is at `$out/build/${flutterLinuxArch}/debug/bundle/mydia-player`.
  - `$out/log`.

- [ ] **Step 1: Confirm the attribute is missing.** Run `nix eval .#legacyPackages.x86_64-linux.ciInternal.player-e2e-bundle.drvPath`. Expected: an evaluation error, attribute missing.

- [ ] **Step 2: Implement `e2eBundle`** with `mkPlayerCheck`, the way `playerLinux` is built (`nativeBuildInputs = linuxBuildInputs`, `MYDIA_PLAYER_P2P_PREBUILT=${p2pPrebuilt}`, `dontFixup = true`). After the build:
  - Assert that `bundle/mydia-player` and `bundle/lib/libmydia_player_p2p.so` exist.
  - Copy `build/linux` to `$out/build` with `cp -a`, so Path B's mtimes survive.

  The source fileset is player-codegen's, which already holds `player/lib` and `player/integration_test` (`nix/ci/sources.nix`, `playerApp`). That is the coverage guarantee, so add no extra fileset. Say so in a comment, and replace the spec's "guard test" line with this reasoning in the same commit.

- [ ] **Step 3: Build it.** Run `nix build .#legacyPackages.x86_64-linux.ciInternal.player-e2e-bundle -L`. Expected: success, and `result/build/x64/debug/bundle/mydia-player` runs `--help` or starts under `xvfb-run -a` without a missing-library error.

- [ ] **Step 4: Run the planner test.** Run `./scripts/tests/ci-plan-test.sh`. Expected: it passes. The planner treats the new `ciInternal` entry like any other.

- [ ] **Step 5: Document.** Add `player-e2e-bundle` to the derivation graph in `nix/ci/README.md`: what it reads, and that `player-e2e` consumes it.

- [ ] **Step 6: Commit.** Message: `ci(player): build the E2E integration bundle as a cached derivation`.

---

### Task 5: The client VM uses the bundle

**Files:**
- Modify: `nix/tests/player-e2e.nix` (header comment, `clientEnv`, `mkClientRun`, the `nodes.client` disk size, `testScript`'s integration subtest timeout)
- Modify: `scripts/e2e/run-tests.sh` (the "Pre-building the Linux debug app" block at lines 95-101, and `flutter_cmd`)
- Modify: `.github/ci.md` ("The player E2E is a blocking VM test")

**Interfaces:**
- Consumes: `ciPlayer.e2eBundle` and `ciPlayer.e2eRelayUrl` (Task 4), the env-based settings (Task 3), and the path and command from the spec's "Probe outcome" (Task 2).
- Produces: `run-tests.sh` honours `E2E_PREBUILT_BUILD_DIR`. When it is set:
  - Path A runs the probe's command against `$E2E_PREBUILT_BUILD_DIR/x64/debug/bundle/mydia-player` and skips `flutter build linux`.
  - Path B copies `$E2E_PREBUILT_BUILD_DIR` to `player/build/linux` with `cp -a`, `chmod -R u+w`, then runs the existing `flutter build linux --debug` (now incremental) before minting the claim code.

  When `E2E_PREBUILT_BUILD_DIR` is unset, behaviour is today's, so local runs outside the VM are unchanged.

- [ ] **Step 1: Add the address assertion.** In `player-e2e.nix`'s `testScript` `let`, assert `"http://${nodes.relay.networking.primaryIPAddress}:4001" == ciPlayer.e2eRelayUrl`, with a message naming both values. Check it trips: temporarily change `e2eRelayUrl` to `.9` and run `nix eval .#checks.x86_64-linux.player-e2e.drvPath`. Expected: an evaluation error naming both addresses. Revert.

- [ ] **Step 2: Wire the bundle.** In `mkClientRun`, export `E2E_PREBUILT_BUILD_DIR=${ciPlayer.e2eBundle}/build`. For Path A, replace `clientEnv` with an environment holding only the runtime pieces: `XDG_DATA_DIRS` from gtk3's `GSETTINGS_SCHEMAS_PATH`, and `PATH` with `flutter`, `xvfb-run`, `openbox`, `ffmpeg`, `curl`, `jq` and `gdb`. Drop `setupPlayerTree` only if the probe's command needs no project tree, and lower `virtualisation.diskSize` if the tree goes. For Path B, keep `clientEnv` and the tree. Either way, lower the integration subtest's `timeout=1200` to `600`, and rewrite the subtest's timing comment and the file header for the new flow.

- [ ] **Step 3: Implement the `run-tests.sh` branch** described under Interfaces. Keep the watchdog, the gdb dump, `--file-reporter json:` and the call to `assert-test-count.sh` on both paths. On Path A, if the probe's reporter differs, adapt only how the report file is produced, not the count rules. Run `bash -n` and `./scripts/ci/assert-test-count-test.sh`. Both are expected to exit 0.

- [ ] **Step 4: Run the E2E locally.** Run `nix build .#checks.x86_64-linux.player-e2e -L 2>&1 | tee <scratchpad>/pe2e.log`. Expected: `All tests passed!` with `+16 ~4`. On Path A the log has no `Building Linux application`. The "player integration tests" subtest duration is under 200 s.

- [ ] **Step 5: Document.** Rewrite "The player E2E is a blocking VM test" in `.github/ci.md` for the bundle flow. Cover where the app is built now, how to rebuild only the bundle, and the relay-address assertion.

- [ ] **Step 6: Commit.** Message: `ci(player): run the E2E suite from the prebuilt bundle`.

---

### Task 6: Verify on CI and record results

**Files:**
- Modify: `design/specs/2026-12-03-faster-pr-ci-design.md` (append "## Results")

- [ ] **Step 1: Push the branch** with `git push -u origin HEAD:<branch>`, then check that the remote head matches the local one.

- [ ] **Step 2: Dispatch three runs**, one change at a time, each a throwaway commit reverted after its run:
  - a comment in a `lib/` file,
  - a comment in a `player/lib` file,
  - a comment in `player/integration_test/simple_test.dart`.

  Dispatch each with `gh workflow run ci.yml --ref <branch>`. For each, record time-to-green (`createdAt` to `updatedAt`), `player-e2e`'s job time, and whether `Nix / Input (package-default)` ran. Watch with Monitor, not foreground polling.

- [ ] **Step 3: Run the negative checks**, with throwaway commits:
  - Add `expect(1, 2)` to an integration test. `Nix / player-e2e` must fail, with the failing test's name in the log.
  - Make `all_tests.dart` register no tests. `assert-test-count.sh` must fail the run.

  Revert both.

- [ ] **Step 4: Check against the success criteria.** The backend run must be green in 15 minutes or less, and `player-e2e` must take 6 minutes or less on the player run (or the target the probe outcome adjusted). The suite must report `+16 ~4`. If a criterion is missed, record the measured number and the slowest remaining phase rather than tuning in this plan.

- [ ] **Step 5: Record and commit.** Append "## Results" to the spec, with each run's ID and numbers. Message: `docs(ci): record faster PR CI results`.
