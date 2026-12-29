# Reading CI, and the flake catalogue

The rule for any red check: read the actual failing job and test name before
assuming your diff broke something, then check whether master is red on the same
job. This catalogue covers `master`. The flakes of the Elixir suites (ExUnit and
Wallaby) are in the copy of this file on the `elixir` branch.

```bash
gh run list --repo getmydia/mydia --branch master --workflow "<workflow>" --limit 5
```

A red master means the branch inherited the breakage. CI tests the merge of the PR
into master, so a branch behind master pulls master's commits into the tested
tree. The cheapest proof of flakiness is one SHA with both a passing and a failing
run. Re-run with `gh run rerun <id> --failed`, which needs the run to be
`completed` first.

## Before anything else: did CI run at all?

A PR whose `mergeStateStatus` is `DIRTY`, meaning it conflicts with the base
branch, never triggers `pull_request` workflows. GitHub cannot compute the merge
ref those workflows run against, so zero check-runs are created. `gh pr checks <n>`
then prints `no checks reported on the '<branch>' branch`, which reads exactly like
"CI has not started yet". Waiting produces nothing, forever.

`ci.yml` triggers on `pull_request: branches: ["**"]`, and that filter matches the
base branch, so it is not the cause. The conflict is. When a PR shows no checks
after a few minutes, run `gh pr view <n> --json mergeable,mergeStateStatus` before
investigating Actions permissions, workflow triggers or `gh` itself.
`CONFLICTING`/`DIRTY` is the answer; merge or rebase the base branch in, push, and
checks register immediately.

Master moves fast here, 39 commits in under a day during one session, so a branch
cut from `origin/master` can be conflicting by the time its PR opens. Verify
`mergeable` right after `gh pr create`.

A conflicted PR is not silent, which is what makes it hard to spot. On PR #596
(2026-08-28) the CodeQL workflow still ran and reported `Analyze (ruby)`,
`Analyze (rust)` and `CodeQL` as green, and CodeRabbit still reviewed, so
`gh pr checks` showed a page of passes while `Test`, `Test / PostgreSQL`, `Rust`,
`Site build` and E2E were absent entirely. Not pending, not failing, just not
there. Two pushes looked like a slow queue for about 40 minutes.

Never conclude green from "nothing failed". Assert that `CI`, the required check, is
present and passing:

```bash
gh pr checks <n> --repo getmydia/mydia --json name,bucket --jq '
  ["CI"] as $need
  | (map(select(.bucket=="pass") | .name)) as $passing
  | ($need - $passing)'
```

The same trap bites a watch loop built on `all(.bucket != "pending")`, which is
trivially true over a subset that never included the suites.

`gh run list --branch <name>` is unreliable here; it omitted the CodeQL runs that
`gh pr checks` was plainly showing. The authoritative per-commit query is
`gh api repos/getmydia/mydia/commits/<sha>/check-runs`, and
`gh run list --workflow ci.yml --limit N` confirms whether the main CI workflow ran
for a given head SHA at all.

Also note `cancel-in-progress: true` in that workflow's concurrency group: pushing
a new commit cancels the in-flight run, so a `gh pr checks --watch` started on the
old head exits with a truncated view. Re-watch after each push.

## One check is required

The Master ruleset (`gh api repos/getmydia/mydia/rulesets/9740184`) requires one
status check, `CI`, the last job of `ci.yml`. It fails when any other job of that
workflow failed, was canceled, or was skipped although the change needed it
(`scripts/ci-verdict.sh`).

Everything in another workflow is advisory: `CI / Platforms` (Android, Windows, the
Flatpak, the release build), `CI / Docker`, `CI / NixOS`, `CI / Relay` and the
lockfile scanners. A break visible only to those still merges. Of these,
`Flatpak / Build` has a catalogued network-block mode (below), and requiring it
would trade a merge hole for a merge deadlock.

### Why the required name sits on a job of its own

GitHub blocks forever on a required context that never reports. A workflow whose
`paths` filter does not match never starts, so a required name must not live in a
path-filtered workflow. A job-level `if:` concludes the job `skipped`, and whether
a ruleset counts that as satisfied depends on its configuration. So `CI` has
`if: always()` and nothing else, and always concludes success or failure. The
`Guard the required check` step in `ci.yml` keeps it that way.

Until December 2026 nine names were required, eight of them on jobs that only
repeated another job's result. The accounts below use those names.

### The failure that prompted all of this

`gh pr merge --auto` waits on required checks only, with no flag to consider
advisory ones. PR #613 (`flutter_secure_storage` 10.3.1 to 11.0.0) merged
2026-08-29 with seven red checks (Build/Web, Test/Player, Build/Android,
Build/Linux, Build/Windows, Build/macOS, Flatpak/Build) and broke the master
Docker image, because v11 removed `AndroidOptions.encryptedSharedPreferences`.

Do not describe a break like that as "the PR gate missed it". The gate fired
loudly and nothing was listening. When triaging a merged-but-broken commit, check
the PR's full check list rather than whether it merged green.

`--auto` is no longer used for dependabot. See the merge gate in
`.github/ci.md`.

## CI / Docker used to cancel its own master runs

**Fixed 2026-08-31.** `ci-docker.yml` now keys its push runs' concurrency
group to `github.sha`, so every master commit gets its own run and nothing
supersedes anything. (Its pull request runs, which build only the
`server` stage, key on the ref and cancel in progress.) Re-runs of the same SHA still dedupe. The cost is that a burst of
merges runs concurrent image builds instead of serialising them, which is the
point.

The history matters for reading anything older than that, and the mechanism is
worth knowing because it is easy to misdiagnose. The group was keyed to the ref,
and `cancel-in-progress` read `${{ github.event_name == 'pull_request' }}` --
always `false` here, since the workflow is push-only. Setting it to a literal
`false` would have changed nothing; that was never the bug. A concurrency group
holds at most **one pending run** and cancels the previously pending one when a
new run enters, so a burst of merges discarded its own queue. On 2026-08-29 the
runs for #577, #612 and #613 never executed at all, and the first to survive was
#611's, which inherited a break introduced by #613.

Before bisecting a Docker failure on older history, list the runs and note which
SHAs have no completed run at all:

```bash
gh run list --workflow=ci-docker.yml --branch=master --json headSha,conclusion,createdAt
```

The last-green boundary is real, but the first observed red is not necessarily the
culprit.

## Waiting on checks without being fooled

The rollup can read all-green before the slower workflows (`CI / NixOS`,
`CI / Platforms`) register, so double-sample before treating a PR as ready.

The obvious wait loop, `until ! gh pr checks <n> | grep -q pending`, returns
instantly having waited for nothing in three situations, because empty stdout
matches nothing and so satisfies the negation:

1. Right after `gh pr create`, when no checks are registered yet.
2. On a transient `gh` failure that prints only to stderr, seen as
   `net/http: TLS handshake timeout`.
3. Right after pushing a new commit to an existing PR, when the previous run's
   checks are superseded and the new run's have not registered. This is the
   dangerous one, since it fires on a PR that was green moments earlier, so an
   automated merge reads a stale green and lands a commit whose CI never ran.

Waiting for "nothing pending" is not enough, for the reason two paragraphs up: the
rollup can be complete-looking before the slower contexts register. Confirm
`headRefOid` matches the commit you pushed, and require `CI` by name.
Keep this in a script file, since the worktree guard rejects the loop as an inline
Bash command:

```bash
required='["CI"]'

while true; do
  head=$(gh pr view "$pr" --repo "$repo" --json headRefOid --jq .headRefOid 2>/dev/null || true)
  if [ "$head" != "$pushed_sha" ]; then sleep 60; continue; fi

  json=$(gh pr checks "$pr" --repo "$repo" --json name,bucket 2>/dev/null || true)
  if [ -z "$json" ]; then sleep 60; continue; fi

  # every required context present AND passing, and nothing still pending
  if printf '%s' "$json" | jq -e --argjson need "$required" '
       ((map(select(.bucket == "pass") | .name)) as $ok
        | ($need - $ok) | length == 0)
       and (all(.bucket != "pending"))' >/dev/null; then
    break
  fi
  sleep 60
done
```

Three guards, each covering a different way the naive loop lies. The
`headRefOid` comparison rejects a run describing the previous commit. The
`$need - $ok` subtraction catches a required context that has not registered at
all, which "nothing failed" cannot see. The empty-`json` check keeps a transient
`gh` failure from reading as a finished run.

## Infrastructure and network failures

**Nix asset downloads**, on any Nix job. Fails with `cannot download ... from any
mirror` or `curl: (22) ... 503`, then cascades into a wall of
`Reason: 1 dependency failed` that looks alarming and means nothing. The root
enabler is visible earlier in the same log:
`ERROR magic_nix_cache: FlakeHub: cache initialized failed: Unauthenticated`. With
no binary cache every job re-fetches from the release CDN and is exposed to any
wobble. The failing asset varies from run to run, so grepping for one package
name misses it. Grep `cannot download|curl: \(` instead. It
hits different jobs on different runs of the same commit, which is the tell.

**crates.io 403.** Nix vendors Rust crates via `fetch-cargo-vendor-util`, and that
step intermittently returns `Status code: 403` on a crate download, ending in
`error: Build failed due to failed dependency`. The Python traceback looks like a
build error but the root line is always an HTTP status.

In August 2026 this mode was persistent on `Test / NixOS Module` (now
`NixOS / Module` in `ci-nixos.yml`) rather than intermittent. After #584 cleared the `npmDeps.hash` mismatch that had been
aborting the build earlier, master's two NixOS Module jobs failed three re-runs in
a row at `e5fd485f0`, each in 90s to 2min, each on a different crate:
`crate-data-encoding-macro-0.1.20`, then `crate-noq-1.1.1` /
`crate-objc2-core-wlan-0.3.2` / `crate-noq-proto-1.1.1`, then `crate-netdev-0.45.0`.
The surface error is `crate-<name>> error: cannot download crate-<name>-<ver>.tar.gz
from any mirror`, and the real line is a few lines above it,
`curl: (22) The requested URL returned error: 403`. The varying crate name is the
tell that it is not a specific bad dependency.

Check the root enabler first: `##[error]Unable to authenticate to FlakeHub` plus
GitHub's own cache returning `HTTP error 418` or
`TwirpErrorResponse { code: ResourceExhausted, msg: "rate limit exceeded" }` on
every narinfo lookup. With no binary cache at either layer, every job re-fetches
every crate from crates.io and gets rate-limited. Do not budget more than one
re-run on this until the FlakeHub auth is fixed; that is the actual repair.

**Flatpak / Build and code.videolan.org.** The manifest fetches libplacebo
straight from VideoLAN's GitLab, which has timed out from Actions runners
(`Failed to connect to code.videolan.org port 443`). Re-running does not clear that
mode.

This recovered as of 2026-08-22, verified on PR #533, and #507 passed it in 11m58s
on 2026-08-19, so do not assume the check is red. Treat a red `Flatpak / Build` as
a real signal and read the log; only the
`Failed to connect to code.videolan.org port 443` signature is this mode. The
underlying fragility is untouched, since the manifest still pulls libplacebo from
that single host (`player/flatpak/dev.mydia.player.yml:85`). Tracked in
getmydia/mydia#534.

The same job has a second, genuinely transient mode further along.
`player/flatpak/smoke-test.sh` runs the built Flatpak under Xvfb and asserts it
survives 10 seconds. It can report `::error::Player exited within 10 seconds` with
only environmental noise (`libEGL warning: DRI3 error`,
`libsecret_error: KeyringLocked`) and no Dart exception. That script exists to
catch unresolvable shared libraries, `libmpv` above all, so if the log has no
`error while loading shared libraries` or `cannot open shared object`, it did not
catch what it is there to catch. The two modes are sequential, so clearing the
first can expose the second; be willing to re-run twice.

**Build / Linux could hang indefinitely on "Install Linux dependencies".**
Historical: the Linux build is now the `player-linux` Nix
check, which installs nothing with apt, so this mode is gone from it. It still
applies to any job that runs `apt-get install`, such as the Flatpak jobs. Seen
2026-08-19 on PR #507, where the job sat in that step for 90+ minutes while
Windows (11m), macOS (13m) and Android (17m) all finished. Master's `Build / Linux`
completes in about 6.5 minutes, which is the comparison that identifies it. It
never fails on its own, so it will not trip a wait-for-failure loop and will sit
until the 6-hour job timeout. Recovery is `gh run cancel <id>`, poll until
`status=completed`, then `gh run rerun <id> --failed`; the rerun passed in 9m4s.
Check the in-progress step name before assuming a long job is doing work:

```bash
gh api repos/getmydia/mydia/actions/jobs/<job-id> --jq '.steps[] | select(.status=="in_progress") | .name'
```

The same hang hit `Flatpak / Validate metadata` on "Install validators" for two
hours on PR #509 while the other 14 checks passed. `updated_at` on the job stayed
frozen at one minute after `started_at`, which is the cheapest tell that nothing is
running, and master's copy of the same job succeeded an hour into the hang. Treat
any "Install <deps>" step as the suspect when a job outlives its siblings.

**macOS signing: "A timestamp was expected but was not found".** Seen 2026-11-24
on `Player / On-Demand Build` run 45326548235, in `Player / macOS / Build macOS`
at "Sign app bundle", naming a subcomponent such as
`Contents/Frameworks/mydia_player_p2p.framework`. `codesign --options runtime`
fetches a secure timestamp from Apple's server for every nested bundle, and one
unanswered request fails the whole sign. The four runs before it on master were
green with no code change between them. The step now retries codesign up to four
times with backoff (`.github/workflows/player-macos.yml`). A red here shows three
`::warning::codesign attempt` lines and then `::error::codesign failed after 4
attempts`. Those annotations say only that signing failed, not why: read the
codesign output above each one. Re-run later only when it is the timestamp
message again; any other signing error is a real failure with its own cause.

**Setup Flutter fails in about 25s with `Process completed with exit code 35`**, on
any job that sets Flutter up that way (`Build / Windows`, `ci-player.yml`). Seen 2026-08-30 on PR #621.
`subosito/flutter-action@v2` shells out to curl to fetch the SDK, and exit 35 is
`CURLE_SSL_CONNECT_ERROR`, a TLS handshake failure against the download host. The
job dies before `flutter pub get`, so every later step shows `skipped` and the
surface reading is "the whole build was skipped" rather than "one download
failed". The tell is the runtime, since a real build takes minutes.
Get the per-step breakdown before reading logs, which works while the run is still
going:

```bash
gh api repos/getmydia/mydia/actions/jobs/<job-id> --jq '.steps[] | "\(.conclusion // .status)\t\(.name)"'
```

## Rust (`crates/shared/mydia_p2p_core`)

**`an_unreachable_dial_does_not_block_other_commands`**
(`tests/on_demand_dial.rs`), `a black-holed peer should not connect`.
**Fixed 2026-09-21**, twice that day on a docs diff and a fastlane bump. The
"unreachable" node ID came from the fixed key `[7u8; 32]`, and
`a_stale_connection_closing_does_not_report_a_live_peer_as_gone` in
`src/lib.rs`, which `cargo test` runs seconds earlier, gave a live `Host` those
same bytes. These hosts use the public relay and discovery, so the dial found
it and connected. Test keys that touch the network are now random per run: a
fixed one is shared with every CI job and local run online at that moment.
Since 2026-12-28 the test hosts use neither the relay nor discovery when the
`test-introspection` feature is on, as in CI (`Host::new_offline`). A plain
`cargo test` of the crate still starts real ones.
The `src/lib.rs` test itself timed out on its first dial once (2026-09-13); it
now also waits for the first client before starting the second under the same
key.

## Server tests on Windows (`Server / test-windows-latest`)

**`hls_session::stream_route_hls_strategy_redirects_to_playlist`** failed with
`assertion failed: !env.base.path().join(sid).exists()`. **Fixed 2026-12-24
(PR #1732).** Chocolatey's `ffmpeg.exe` is a launcher, and killing it left the real
ffmpeg holding the session's files for a moment, so Windows refused to remove the
folder. The removal is now retried, and CI puts the real binaries first on `PATH`.

## Server tests (`Server / test (n)`)

**A test that expects a refused connection gets an answer**, such as
`prowlarr_adapter::download_returns_bytes_or_a_magnet` or
`prowlarr_delivery::a_failure_is_told_in_plain_words`. **Fixed 2026-12-28.** Those
tests bound port 0, dropped the listener and used its port as one nothing answers
on, while the tests running beside them were handed ports from the same range. Use
`mydia_core::test_support::refused_addr()` (feature `test-support`), which keeps the
port for the whole test without listening on it. The same mistake made
`cache::redis_foreign_values_are_misses` in `mydia-relay` fail: two tests could start
their Redis on one port.

## Shell checks

**A `grep -q` check that fails although the text is there.** **Fixed 2026-12-28** in
`scripts/tests/ci-changes-test.sh` (`has code for Windows: add it to ...`, naming
different files on each run) and `scripts/docker-smoke.sh`. `grep -q` exits at the
first match; a program still writing to the pipe then dies of SIGPIPE, and
`pipefail` turns that into a failure. In a script with `pipefail`, read to the end:
`grep ... >/dev/null`.

**`screenshot-image-not-found ... Unexpected status code: 503`** in `Repo checks`.
**Fixed 2026-12-28.** `appstreamcli validate` downloaded the player's screenshots
from `raw.githubusercontent.com`. It now runs with `--no-net`; the step before it
checks that the files are in the repository.

## Player E2E (`Nix / player-e2e`)

The `player-e2e` VM test is a blocking check, so a flake in it fails `CI`. Its build log carries the client's
output as it runs, and on failure the relay, server and seed journals.

**`Failed host lookup: 'server' (OS Error: ... errno = -11)`** from the app
under test, inside the client VM. errno -11 is `EAI_AGAIN`, a temporary
resolver failure: Dart's lookup goes through glibc to the guest's nscd, and
a name in `/etc/hosts` should never need a retry. Seen twice in one local
run on 2026-11-21 (the test retried and passed), never in the runs after.
Mitigated rather than explained: the client's `MYDIA_URL` and `RELAY_URL`,
and the server's `METADATA_RELAY_URL`, now use the nodes' VLAN addresses
(`nodes.<name>.networking.primaryIPAddress` in `nix/tests/player-e2e.nix`),
so nothing in the test resolves a host name. If a lookup failure comes back,
something new is resolving a name: find it in the client log before
rerunning.

**`Timed out after 0:00:30.000000 waiting for the player screen`** in
`p2p_streaming ... Player can navigate to video and start playback`. Seen
once on a hosted runner on 2026-11-28, and reproduced locally with the client
VM on one core: after the movie page's `MovieDetail` query the log has
nothing from the player at all (no `StreamingCandidates`, no `LocalProxy`).
The test tapped Play while it was still disabled: `SmartPlayButton` picks its
file asynchronously and gives the button its `onPressed` a frame later. The
test now waits for the enabled button. If it comes back, check first whether
the tap reached a disabled control again.

**`no frame within 0:00:10.000000 for ...`** failing a `playback` or
`p2p_streaming` test. Thrown by `pumpBounded` in
`player/integration_test/helpers/playback_rig.dart`, which every pump in the
playback tests, and in `p2p_streaming_test.dart`'s waits, goes through: the pump it wraps did not
complete within 10 s. It guards a flutter_test race. When test code lands a
pump between the engine's `beginFrame` and `drawFrame`, the live test binding
skips the frame but leaves the scheduler believing one is still scheduled,
so every later `scheduleFrame()` is a no-op and the pump would wait forever.
`pumpBounded` starts each pump from a timer turn, which cannot run inside that
gap, so a hit means something else stopped frames. The message names the step
and carries the scheduler's lifecycle, `framesEnabled`, `hasScheduledFrame`
and phase, then the last 20 mpv log lines: read those before rerunning. Not
seen in CI yet; written down so there is something to look up.

**The subtitle test sees the session change to a transcode.** **Fixed 2026-12-28.** A
slow runner dropped enough frames for the player to fall back from direct play,
which is what it should do for a person. The playback tests now set a drop limit no
runner reaches (`adaptationThresholds` in `playback_rig.dart`).

**`flutter test still running after <n>s, <m>s after its last report; native stacks
of the app`**, then gdb backtraces and exit 137. The watchdog in
`scripts/e2e/run-tests.sh`, which waits for 300 s without a new line in the test
report. Until 2026-12-28 it stopped every run at 600 s, including slow ones that
were still passing tests. When `<m>` is under 300, the run reached the 1500 s limit
while still reporting: read it as a slow runner, not a freeze. Otherwise the
app froze in a way no Dart timeout can catch (a blocked GTK thread stops Dart
timers too), so it printed every thread of `bundle/mydia-player` and killed
it. When no stacks are printed and the next line is `flutter test did not
exit without its app; killing the run`, there was no app to look at: the
flutter tool itself hung, in the build or launch before the first test, and
its own output above is the place to read. Otherwise, look first at the main
thread's stack. A `g_mutex_lock` inside
`video_output.cc`'s software redraw is the use-after-free that
`PATCHES.md` (in getmydia/media_kit_hdr, `forks/media_kit_video/`) says is fixed,
come back. For a native crash or freeze during a playback teardown, the first
suspect is the `TextureSW` bare-pointer hazard that same file documents: the
raster thread can copy pixels from a buffer dispose has already freed. Not
seen in CI yet; written down so there is something to look up.

## Player (`Nix / player-test`)

### A Hive test times out after 30 seconds, and only in CI

CI runs the whole player suite as one very_good-style bundle in one isolate
(the `player-test` check), so Hive's
global state carries over from file to file. Hive keeps a table of boxes
being opened, keyed by name and not by path, and any later `openBox` of
that name waits on the pending entry. A `testWidgets` case that starts an
`openBox` without overriding its provider starts it in the fake async zone.
If an earlier file left Hive initialised on a real directory, the open waits
for file IO that the fake zone never resumes, the entry never clears, and
the next test to open that box hangs until its timeout. It passes locally,
both alone and under `./dev player test`, because neither run has the earlier
`Hive.init`.

On 2026-11-20 that was `open_files_library_boxes_test.dart`, stuck on
`playback_progress`, which the real `AppShell` opens through
`sourceProgressFlushProvider` as soon as it mounts. It failed on master too.
The fix is `noProgressFlushOverride` (`test/test_utils/no_downloads.dart`)
in every test that mounts the real shell, the router tests and the `MyApp`
ones alike. `sourceProgressFlushProvider` also skips its startup flush when
`thirdPartySourcesProvider` is empty, avoiding unnecessary startup disk box opens.

The same race produced an intermittent 10-minute hang, then a cascade of
10-minute hangs: `player_screen_mac_surface_test.dart` opens `video_scaling`
inside `tester.runAsync`, and an earlier PlayerScreen test had left that
open pending through `VideoScalingPrefs`, which used to open its box lazily.
A `runAsync` that never returns wedges the test binding, because every later
test waits for it. It was intermittent because whether the earlier open's IO
finishes before that test stops pumping is a real-time race.
`VideoScalingPrefs` and `SubtitleLanguagePrefs` now use their box only once
startup has opened it. To find which box is stuck, open
each candidate name with `.timeout(const Duration(seconds: 3))` from the
failing test and print the ones that time out. To see the run order, build
the check locally (`nix build .#checks.x86_64-linux.player-test -L`): it
bundles the files sorted by path, so the order is the same on every machine.

### `source_detail_controllers_test.dart`: "next up lands after the header"

Throwing `Bad state: No element`. **Fixed 2026-11-20.** The test waited a fixed
20ms `_settle()` instead of awaiting the `nextUpEpisodeId` state transition via
a `Completer`.

## Getting the real output

`gh run view --job <id> --log-failed` prints the whole failed step, thousands of
lines for a test job. Grep it for the runner's own failure line. The text is
colored, so an escape code can sit between any two words:

```bash
gh run view --job <id> --repo getmydia/mydia --log-failed |
  grep -aE "FAIL|\.\.\. FAILED|[0-9]+\) \[|\[E\]"
```

`FAIL` and `... FAILED` are nextest's, `1) [app]` Playwright's and `[E]` Flutter's.

**When both `--log` and `--log-failed` return nothing, it is escape sequences, not
a missing log.** Seen 2026-08-25 on PR #565's `Test / E2E Browser`, where
`gh run view --job <id> --log-failed`, `gh run view --job <id> --log` and
`gh api .../logs` all produced zero bytes, which reads as "no failure detail
available" and invites the wrong conclusion that the job died before logging. `gh
api` alone explains itself, on stderr: `the response contains terminal escape
sequences, pass --allow-escape-sequences to output it anyway`. The two
`gh run view` forms print nothing at all. What works:

```bash
gh api repos/getmydia/mydia/actions/jobs/<job-id>/logs --allow-escape-sequences > /tmp/job.log
grep -aE "FAIL|[0-9]+\) \[|\[E\]" /tmp/job.log
```

Use `grep -a`, since the file is then full of control bytes and grep otherwise
treats it as binary and prints only "Binary file matches".
