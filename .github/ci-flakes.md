# Reading CI, and the flake catalogue

The rule for any red check: read the actual failing job and test name before
assuming your diff broke something, then check whether master is red on the same
job.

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

Never conclude green from "nothing failed". Assert the named jobs are present and
passing:

```bash
gh pr checks <n> --repo getmydia/mydia --json name,bucket --jq '
  ["Test", "Test / PostgreSQL", "Test / E2E Browser", "Site build",
   "Load lanes (ios)", "Load lanes (android)"] as $need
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

## Nine checks are required, and most are still advisory

The Master ruleset (`gh api repos/getmydia/mydia/rulesets/9740184`) requires
nine status checks:

```text
Test, Test / PostgreSQL, Test / E2E Browser, Site build,
Load lanes (ios), Load lanes (android), Build / Web, Test / Player,
Test / Player E2E
```

Everything else is still advisory, including `Build / Android`, `Build / Linux`,
`Build / macOS`, `Build / Windows`, `Flatpak / Build`, `Rust`, every `Check / *`,
and the lockfile scanners. A break visible only to those still merges.

`Build / Web` and `Test / Player` were promoted 2026-08-31, and the two jobs with
catalogued hang and network-block modes -- `Build / Linux` and `Flatpak / Build`
-- were deliberately left out. Requiring either would trade a merge hole for a
merge deadlock.

Under Nix CI that list understates what blocks. `Test` and `Test / PostgreSQL`
gate on `Nix / Checks`, which fails when any leg of the check matrix fails,
because a matrix leg's result is not addressable through `needs`. So every
flake check blocks merge through `Test`, whatever its own context name says:
the Rust checks, `guards`, `player-linux` and `player-icons` included. That is
deliberate. The hang and network-block modes that kept `Build / Linux` out of
the list belonged to the runner job; `player-linux` builds offline in the
sandbox, and a check that passes once is cached. `Build / Linux` and
`Check / Web icons` stay out of the ruleset because `Test` already carries
them. `Build / Android`, `Build / macOS`, `Build / Windows` and
`Flatpak / Build` are not flake checks and remain advisory.

`Test / Player E2E` was promoted 2026-09-16. It had been green on 63 of 63 master
pushes before PR #832 merged it red, and it stayed red for a day because nothing
blocked on it. Since Nix CI phase 2 it is an aggregator in `ci.yml` over the
`player-e2e` VM check, so it reports on every PR like the other aggregators,
and the Docker-compose workflow it used to name is gone.

### Why the list was short, and what changed

GitHub required-status-checks block forever on a context that never reports.
`ci-player.yml` used to filter on paths at the *workflow* level, so on a PR
touching no `player/**` file the workflow never started and `Build / Web` never
registered. The short required list was the workaround.

The filter then moved into a `changes` job inside the workflow, so every job
always reported, concluding in a few seconds with its steps skipped when nothing
relevant changed. That is what made the two contexts requirable. Its gating
conditions were step-level, never job-level: a job-level `if:` concludes the job
`skipped`, and whether a ruleset counts a skipped required check as satisfied is
configuration-dependent.

Since Nix CI phase 2, `Test / Player`, `Test / Player E2E` and `Build / Web`
(and `Build / Linux`, `Check / Web icons`) are aggregators in `ci.yml`, and `Build / Android` is a
plain `ci.yml` job with no `needs` that runs on every PR. `ci.yml`'s build jobs
carry non-required names and conclude `skipped` when every check is already
cached (an empty matrix); the required names sit on aggregator jobs with
`if: always()` that conclude success or failure. The
`Guard the required-check aggregators` step in `ci.yml` is the safety net. What
is left of `ci-player.yml` holds no required context, so it is
`paths:`-filtered at the workflow level again; never move a required name back
into it.

Measured behaviour on real PRs under the `changes` job: on one touching
`native/`, `Build / Web` ran 4m17s and `Test / Player` 12m57s. On one touching
only `site/`, they reported `pass` in 2s and 4s. Under Nix CI, a PR that does
not touch what a player check reads finds it cached.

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
`flutter-builder` stage, key on the ref and cancel in progress.) Re-runs of the same SHA still dedupe. The cost is that a burst of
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

The rollup can read all-green before the two `Test / NixOS Module` checks
register, so double-sample before treating a PR as ready.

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
`headRefOid` matches the commit you pushed, and require the six contexts by name.
Keep this in a script file, since the worktree guard rejects the loop as an inline
Bash command:

```bash
required='["Test","Test / PostgreSQL","Test / E2E Browser","Site build","Load lanes (ios)","Load lanes (android)"]'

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
wobble. The failing asset varies (wasmex NIF, the Tailwind binary, a bare
`source>` derivation), so grepping for `libwasmex` reports zero matches on a job
that failed for exactly this reason. Grep `cannot download|curl: \(` instead. It
hits different jobs on different runs of the same commit, which is the tell.

**crates.io 403.** Nix vendors Rust crates via `fetch-cargo-vendor-util`, and that
step intermittently returns `Status code: 403` on a crate download, ending in
`error: Build failed due to failed dependency`. The Python traceback looks like a
build error but the root line is always an HTTP status.

As of 2026-08-26 this mode is persistent on `Test / NixOS Module` rather than
intermittent. After #584 cleared the `npmDeps.hash` mismatch that had been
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
that single host (`player/flatpak/dev.mydia.player.yml:79`). Tracked in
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
Historical: `Build / Linux` is now an aggregator over the `player-linux` Nix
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

**Test dies building a wasm plugin, with no error text at all.** Seen 2026-08-28
on PR #593, when `Test` was still a single job and its `Test (SQLite) under
devenv` step printed

```text
[plugins] compiling simkl_sync -> priv/plugins/simkl_sync.wasm
[plugins] compiling webhook_notifier -> priv/plugins/webhook_notifier.wasm
##[error]Process completed with exit code 1.
```

and stopped at 2m43s, before a single test ran. There is no `error:`, no
`cannot download`, no crate name, and grepping the log for any failure keyword
returns nothing but unrelated `::error::` strings from the guard steps' own `echo`
lines. The only tell is the runtime: a healthy `Test` job then took about 20
minutes, so a sub-3-minute red meant it died in setup. Since the move to flake
checks the bundled plugins build once, in `ciInternal.pluginWasm`, and the
shards load the prebuilt wasm, so this mode now shows as a red
`Nix / Input (pluginWasm)` or as a test build failing on its `pluginWasm`
input. Re-running cleared it and the
same SHA then compiled both plugins fine. Check the diff for `native/`, `*.rs`,
`Cargo*`, `priv/plugins/` or `*.nix` first; if it touches none of them, it cannot
have affected the wasip2 component build.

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
any `ci-player.yml` job (today the Windows and macOS builds; `Build / Web` was
one until it moved to the `player-web` Nix check). Seen 2026-08-30 on PR #621.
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

## Elixir test flakes

**Recently fixed (2026-11-20):**

- `BuiltIn.Engine`, `FfmpegMp4Transcoder`, `FfmpegHlsTranscoder`, and
  `FfmpegRemuxer` `Port.info(port, :os_pid) == nil` fast-exit race: a child
  that exited right after `Port.open/2` returned `:spawn_failed` or
  `:no_os_pid` instead of letting `{port, {:exit_status, _}}` proceed through
  normal exit handling. Fixed to treat `nil` os_pid safely; `fake_rqbit.sh` and
  `engine_test.exs` also now use atomic file writes and safe PID polling.
- `Cardigann.Wasm.SlotsTest`: added `await_queued(slots, 1)` before
  `refute Task.yield(third, 100)`.
- `Cardigann.AdapterSupportTest`: switched to `async: false` (`setup` calls
  global `Logger.put_module_level/2`) and scoped `"logs nothing"` to `"Copper"`.
- `Cardigann.Wasm.HostHttpTest`: `"honours request_delay_ms"` now measures the
  monotonic interval between request arrivals at the Bypass stub rather than
  timing only the second `exchange/2` call.
- `BuiltIn.VpnTest`: replaced the bare `Agent.start_link/1` in `"a later hash
  match recovers after the timeout"` with supervised `start_state/1` so ExUnit
  stops `Vpn` before tearing down the shared state agent.
- `AdminMediaServersLive.PluginInstancesTest`: awaits `render_async/1` and the
  `TaskSupervisor` sync task before the sandbox owner exits.
- `DownloadServiceTest`: uses `BlockingTranscoder` and drains `JobManager` in
  `describe "prepare/3"` so tests no longer leak background `ffmpeg` processes
  (`Ecto.StaleEntryError` / `DBConnection.OwnershipError` noise).
- `mix local.hex` / `mix local.rebar` transient `builds.hex.pm` failures:
  were wrapped in a retrying `scripts/ci-mix-bootstrap.sh`, deleted once no CI
  job ran Mix outside Nix with a fetched Hex (the checks load Hex from the store).

`Mydia.DataCase` forces `async: false` on SQLite but honours `async: true` on
Postgres, so the Postgres job runs modules concurrently and is where order- and
config-leak-sensitive tests surface. Any change that shifts suite timing, even one
extra query per LiveView mount, can expose a latent one without being its cause.

### Both adapters at once

The green-SQLite / red-Postgres split is the usual shape, so a test failing on
**both** jobs in the same run reads as a real regression. Trust that reading: the
one entry filed here as an exception turned out to be a genuine test bug, and
carrying it as a flake for a day bought nothing but re-runs.

**`Mydia.Library.CandidatePromotionTest`, "separate database connections
serialize competing promotions at ownership"**
(`test/mydia/library/candidate_promotion_test.exs`). **Fixed 2026-09-01. It was
never a flake; it was a bug in the test.** Kept here because it was catalogued
as timing noise for a day and cost re-runs, and because the shape recurs.

The test starts two tasks that each check out a real connection and report it,
then bound the two roles out of the mailbox:

```elixir
assert_receive {:connection_ready, first_pid}
assert_receive {:connection_ready, second_pid}
```

but drove the tasks through the `Task` structs (`send(first.pid, ...)`). Which
task wins the checkout is a coin flip, so roughly half the time `first_pid` was
`second.pid`: the test then started `first.pid` and waited on messages from the
other task, and the next `assert_receive` timed out with a mailbox full of
correctly-delivered messages from the pid it was not looking for. That mailbox
dump is the tell, and it is what distinguishes this from a genuine timeout:

```text
code: assert_receive {:ownership_attempt, ^first_pid}
mailbox:
  value: {:ownership_attempt, #PID<0.40175.0>}
  value: {:ownership_boundary, #PID<0.40175.0>}
```

with `first_pid` bound to a *different* pid than every message in the mailbox.
The fix is to bind the pids from the `Task` structs and pin them in every
`assert_receive`, which is order-independent because `assert_receive` scans the
whole mailbox for a match. The sibling ownership race in `file_ingest_test.exs`
already did this (`winner_pid = winner.pid`); this test did not.

Seen on PR #631 (`Test` 1/9773 and `Test / PostgreSQL` 1/9774 in the same run),
on #634, and on master at `731282dc` on 2026-09-01. Failing on **both** adapters
was read as evidence it could not be a code defect, since the test escapes the
sandbox via `Ecto.Adapters.SQL.Sandbox.unboxed_run/2` and races real
connections. It is the opposite: a coin flip in the test body is exactly what
fails on both adapters at once. Runner load only changes how often the coin
lands the wrong way.

**Generalise from this.** Whenever concurrent processes report themselves to the
test, bind their identities from what spawned them, never from arrival order.
An `assert_receive` timeout whose mailbox dump shows the awaited message present
under a different pid is this bug, not load.

Note its `on_exit` deletes rows through another `unboxed_run`, so a failed run
can leave real rows behind in the shared SQLite test database.

**It still fails, SQLite only, with a different signature, and that one is
not a test bug.** Ten times between 2026-09-02 and 2026-09-19:

```text
** (EXIT from #PID<...>) an exception was raised:
    ** (Exqlite.Error) database is locked
BEGIN IMMEDIATE TRANSACTION
    lib/mydia/library/candidate_promotion.ex:36: ...commit_group/4
```

thirty seconds (`busy_timeout`) after the test starts. The second task's
`BEGIN IMMEDIATE` gives up because the first task, which holds the write lock,
stops making progress, and the log shows the first task finishing its
promotion a few milliseconds *after* the second one fails. That is the
Exqlite statement-destructor stall `patches/exqlite/` fixes: a connection
busy-waiting for the write lock holds its mutex for the whole wait, and any
process that drops one of that connection's statements (a GC, or Ecto's
query cache replacing an entry) blocks on that mutex until the wait gives up.
When the blocked process is the lock holder, nothing moves for thirty seconds.
Reproduced deterministically on one scheduler (`+S 1:1`): a lock holder that
queries and garbage-collects while another connection busy-waits stalls for
the rest of `busy_timeout`, and does not once the patch is applied.

**Fixed 2026-09-21 by building the patched Exqlite in dev and CI too.** Until
then only the Docker image had it. `mix deps.get` now applies
`patches/exqlite/`, and `test/mydia/repo/exqlite_patch_test.exs` fails any run
on the unpatched NIF. If this signature comes back, check that test first.

**`Mydia.Library.FileIngestTest`, "a losing promotion failure cannot resurrect
the winner's deleted candidate"** (`file_ingest_test.exs:178`). **Deleted
2026-09-03 (`198529583`).** The `90_000` budget below did not fix it: it went
on failing with the same `database is locked` from `BEGIN IMMEDIATE` as
`CandidatePromotionTest` above, the destructor stall rather than a budget.
The history, kept because the budget reasoning still holds: fails as
`** (exit) exited in: Task.await(...)` at `assert {:promoted, [_]} =
Task.await(winner, @ownership_await)`, SQLite job only.

The budget was the bug. While the winner holds the writer lock the loser is
parked in `BEGIN IMMEDIATE` retrying, and `config/test.exs` sets
`busy_timeout: 30_000`, so one contended statement may legitimately block for
thirty full seconds. `@ownership_await` was **also** `30_000`. At any value at
or below `busy_timeout`, a single ordinary lock wait exhausts the whole budget
and `Task.await` gives up on a test that was never stuck.

The rate is what proves it. The budget was raised from `2_000` to `30_000`
precisely to stop this, and the failure rate did not move: roughly two runs in
three before, and it still failed twice consecutively afterwards, including a
`gh run rerun --failed`. Ordinary slowness would have improved fifteenfold.
A bounded thirty-second lock wait would not improve at all, which is what was
observed.

Raised to `90_000`, above Ecto's own `timeout: 60_000`, so a genuinely stuck
query raises a `DBConnection` timeout with a stacktrace before the budget
expires, and a `Task.await` timeout here means a hang again.

**Generalise from this too.** A timeout budget must exceed the longest wait the
system is allowed to impose, or it measures the lock manager rather than the
code. Compare any `Task.await`/`assert_receive` budget against `busy_timeout`,
`pool_timeout` and `timeout` in `config/test.exs` before calling it generous. A
budget equal to one of them is not a generous budget, it is a coin flip. And
when raising a budget does not move a failure rate, stop raising it: that is
evidence the wait is bounded by configuration, not by load.

### Postgres job

**`Mydia.Storage.S3.MultipartTest`, "a failed part aborts the upload and
completes nothing"** (`test/mydia/storage/s3/multipart_test.exs`). **Fixed
2026-10-19.** Failed with a bare `** (exit) shutdown` plus a logged
`Bypass.Instance` crash (`GenServer.stop(:normal, ...)`, "no process"). Part 2's
403 halts `Task.async_stream`, which kills every part still uploading. When part
3's request was mid-flight, cowboy shut its Bypass handler down, Bypass stored
that `:shutdown` as the expectation's result, and its `on_exit` verify re-raised
it in the test. Whether part 3 is still in flight is timing, so it only surfaced
on the concurrent Postgres job. The fix makes part 2 answer only after part 3's
handler has sent its response. The general shape: a Bypass expectation whose
client can be killed mid-request fails the test even when every assertion passed.
Seen on master at `576d20b0`.

**`CrashReporter.TowerReporterTest`**, high rate, roughly 3 in 5 runs. Fails
`assert wait_until(fn -> Queue.count() >= 1 end)`, a 2s poll, and a different test
in the module fails each run, which is the tell that it is timing rather than a
regression. The cause is setup mutating process-global state via
`System.put_env("CRASH_REPORTING_ENABLED"/"METADATA_RELAY_URL")`; despite
`async: false` the reporting Task runs in a separate process, so the env has to be
global and leaks across concurrently-scheduled work. Two wrong theories cost real
time before anyone read the setup block, "just a flake" and "my heavy tests starve
it". The real fix is injecting config instead of env vars.

**`MydiaWeb.ChangelogBannerTest`**, "adopts the newest version silently on first
mount" (`changelog_banner_test.exs:48`). Fails as `ExUnit.TimeoutError` after
60000ms on `refute has_element?(view, "#changelog-banner")`, with the stack ending
in `GenServer.call` via `Phoenix.LiveViewTest.call/2`. A hang rather than a wrong
assertion, which is the tell. Same first-mount adoption race as
`Accounts.ChangelogPreferenceTest`, seen from the LiveView side; the module is
`async: false` but other modules run concurrently around it on Postgres. Confirmed
flaky on PR #483, where the identical SHA `7cb9b456` failed then passed on
`gh run rerun --failed`.

At least two tests in this module flake this way, so match on the signature rather
than the test name. The sibling "shows no banner to a user who is current"
(`changelog_banner_test.exs:40`) failed identically on master after PR #505 merged,
in a run whose diff was entirely under `lib/mydia/downloads/`. Post-merge `CI` on
master is where this bites: `CI / Docker`, `CI / Nix` and `CI / Player E2E` all
stay green while `CI` alone goes red on 1 failure out of about 8490.

**`Indexers.Adapter.CardigannTest`**, "search purges an expired FlareSolverr
session and does not crash". Fails the final
`refute Repo.get(CardigannSearchSession, ...)`, reporting the still-present row.
The purge is a side effect of the session lookup inside `Cardigann.search/2`, so
anything making the search short-circuit leaves the row behind, and the log carries
`Req.TransportError connection refused` warnings around it. SQLite green on
identical code.

**`Indexers.CardigannTemplateTest`**, "logging logs info on parse error". **Fixed
2026-09-21.** 18 failures in a month. The code under test logs at `:info`, the
suite runs at `:warning`, so the call never emitted and the test accepted
`log == ""`. The only way to fail was `capture_log` catching another module's
warning, which on the PostgreSQL job it did. It now lives in
`cardigann_template_logging_test.exs`, not async, with the level raised and
the message asserted.

**Capture and subscription pollution in general.** `capture_log`, the
`"events:all"` PubSub topic and `:telemetry` handlers all see every process in
the VM. In an async module on the PostgreSQL job, a bare "this did not happen"
assertion over any of them fails whenever a concurrent module does the same
thing. Scope the assertion to the test's own ids or process. Fixed that way on
2026-09-21: `Jobs.SubtitleResyncTest` (refute only lines naming its own media
file), `Playback.DismissalTest` (match its own actor and resource), and
`Playback.OnDeckQueryCountTest` (count only queries from the test process).

**`Accounts.ChangelogPreferenceTest`**, racing concurrent first-mount insert; exits
on `Task.await_many(tasks, 2_000)` timeout. The assertion budgets 2 seconds for two
racing tasks, not enough on a loaded runner, though the file runs in 0.1s locally.
The proper fix is raising the timeout.

**`Playback.OnDeckTest`**, "the query count does not grow with the number of
engaged shows". **Fixed 2026-09-21** (now `OnDeckQueryCountTest`): moving it to
a sync module was not enough, since a process outliving an earlier test can
still query mid-measurement (7 against 8 on 2026-09-14), so the handler counts
only the test process's own queries. Do not use inverted numbers as the tell. It first appeared as 9 for
3 shows and 6 for 15, which no regression produces, but recurred as 8 for 3 and 12
for 15, which reads exactly like a genuine N+1. Triage by what the diff touches
instead. The counter picks up other modules' queries, so it is Postgres cross-test
pollution; the proper fix is scoping the telemetry counter to the test's own repo
checkouts.

**`Playback.DismissalTest`**, "dismiss_from_on_deck/3 emits no event, where an
unwatch would". **Fixed 2026-09-21**, 13 failures in a month, master included:
`refute_receive` matched any `playback.unwatched` on the global events topic,
including other modules'. First seen 2026-08-23 on PR #541. Sibling of `Playback.OnDeckTest` and
behaves the same way: 1 failure out of 8792, with `Ecto.StaleEntryError` and
`Postgrex.Protocol ... disconnected` noise in the same log. The PR's diff was four
files, all under `player/`, zero Elixir, and the same job had passed on the
immediately preceding commit with an identical Elixir tree.

**`Media.MediaTest`**, "a duplicate match deterministically picks the earliest
inserted row". **FIXED 2026-08-31 in #632.** Kept here because it was the
highest-frequency flake in this file for months and old runs still show it.

`external_id_match/2` (`lib/mydia/media.ex`) ordered only by
`order_by([m], asc: m.inserted_at) |> limit(1)`, while `MediaItem` declares
`timestamps(type: :utc_datetime)`, second precision. Two rows inserted in the same
second were an exact tie, so PostgreSQL could return either while SQLite happened
to be stable. The test created its two rows back to back -- which share a second
-- so it was asserting a determinism the query did not provide, and was itself a
coin flip. Reconfirmed 2026-08-29 on PR #615, a single failure in 9797, on a
collections-only diff.

The fix adds `asc: m.id` as a secondary sort. Note what that buys, because the
obvious reading is wrong: `id` is a random v4 UUID
(`@primary_key {:id, :binary_id, autogenerate: true}`), not a sequence, so among
rows sharing a second the winner is arbitrary but **stable**. Stability is the
property that prevents the production risk -- the daily crawl flipping a stored
mapping between runs. "Oldest wins" holds only at second granularity.

The test was split in two: one backdates the older row so "earliest" is a real
comparison, and one forces three rows onto a single timestamp and asserts the
lowest id wins. The second fails whenever the tie-break is absent; asserting only
that repeated calls agree would pass by luck on an unordered query.

That same test has a second, unrelated mode: a 60s `ExUnit.TimeoutError` whose
stack ends in `Mint.Core.Transport.SSL.recv/3` via Finch, a real outbound HTTPS
call hanging. Do not read one mode as the other. The cause is that the test calls
`Media.create_media_item/2` without `skip_episode_refresh: true`, which its
immediate sibling does pass, so creation triggers an unstubbed metadata fetch
against the network. Any test creating a media item without that flag carries the
same latent dependency. Seen on PR #515.

**Media-detail rail `render_async` timeouts.**
`MediaLive.Show.RecommendationsRailTest` and `MediaLive.Show.FranchiseSectionTest`
fail as `** (RuntimeError) expected async processes to finish within 5000ms`. The
tell is that a different test in the pair fails on each run while the SQLite
shards (`Nix / test-sqlite-N`) pass the whole suite on the same commit. These tests warm some caches but the
detail page still makes un-warmed lookups that escape to the live relay, so a slow
relay round trip under CI load blows the budget. SQLite hides it by serializing
(`max_cases: 1`). Observed on PR #536: Postgres passed, then failed twice on
different tests, then passed again on the third re-run, all at effectively the same
tree. Budget three re-runs before suspecting your diff.

Ruling out a real cause is worth one grep. If your diff widened what reads
`Application.get_env(:mydia, :metadata_relay_url)`, note that
`Subtitles.Client.MetadataRelayTest` sets that key to the non-routable
`http://metadata-app.test`. That is safe only because both it and the rail tests
are `async: false`, and ExUnit never runs two sync modules concurrently. Make
either one async and it becomes a genuine cross-test leak with exactly this
timeout symptom.

**`Events.WriterTest`**, "the mailbox bound is soft under concurrent enqueue/2
callers". Fails as `Assertion with < failed, both sides are exactly equal`:
`len < caller_count` with 300 == 300, meaning all 300 concurrent callers landed and
the soft bound dropped nothing. The test's own comment states it relies on "a few
hundred concurrent callers cannot all be scheduled at once", a scheduling
assumption a fast runner can violate outright. Added 2026-08-19 in `f11043a94`. It
presents as a green-SQLite / red-Postgres split only because the Postgres job runs
tests concurrently; it is not adapter-related. Reconfirmed 2026-08-25 on PR #566, a
player-only Dart diff, where it was the single failure in 9182 tests and the re-run
went straight to clean. Third confirmation 2026-08-28 on PR #593, a two-file Elixir
regex diff, a single failure in 9406. That one took two re-runs to go green, and
the first red was a different flake (the silent wasm-plugin exit 1 above). Two reds
in a row on `Test` are not automatically a real failure; compare the signatures.

**`Streaming.AudioTrackSelectorTest`**, where all five `resolved_languages/2` tests
fail together, each asserting a list and getting `[]`, or `nil` from
`Enum.find_index`. **Fixed 2026-09-21.** `configured()` reads process-global
`Mydia.Config.get()`, and the culprit was `setup_runtime_config/1` in
`media_import_test.exs` and `download_monitor_test.exs`, both async, which
installed a `Mydia.Config.Schema` literal naming only eight sections. Every
other section, `:streaming` included, was `nil` while it was installed, so
`configured()` fell through to its `{[], false}` fallback. The DownloadMonitor
helper now starts from `Mydia.Config.Schema.defaults()` in a sync module, and
`media_import_test.exs` no longer writes the global at all: its only callers
were two placeholder tests that asserted nothing. The same leak explains a one-off
`BadMapError` on `.streaming` in the since-deleted
`MediaItemAudioLanguagesTest`. Confirmed flaky on PR #488, a player-only Dart
diff with zero Elixir.

**`Jobs.DownloadMonitorTest`**, "does NOT mark downloads missing when their
client is unreachable", `assert is_nil(updated.error_message)`. **Fixed
2026-09-21.** Same helper, other half: another async module's
`setup_runtime_config([])` replaced the client list mid-poll, the download
looked orphaned, and the monitor recorded "no longer configured in Mydia".
The module is no longer async, matching the other DownloadMonitor test files.

**`Streaming.DeviceProfileTest`**, "from_map/1 never creates atoms from input
keys", `atom_count` off by one. **Fixed 2026-09-21.** The count is VM-wide, so
any concurrent atom broke it. It now checks the one input key is still not an
atom.

**`Jobs.MetadataRefreshTest`**, the two `run_all/1` pass-isolation tests,
counting 4 attempts for 3 items. **Fixed 2026-09-21** by counting the test's
own items. `run_all/1` walks every monitored item in the table, and one this
test never created was visible; where it came from was not established.

### SQLite job

**`MydiaWeb.AdminIndexersLiveTest`, "Cardigann engine section a running switch
keeps the picker open"** (`test/mydia_web/live/admin_indexers_live_test.exs`).
**Fixed 2026-10-19.** Failed `refute has_element?(view, "#cardigann-engine-toggle")`.
Seed order, not adapter: `engine_switcher_test.exs` set the global
`:fake_wasm_engine_status` to `:ready` and never cleared it, and this describe
block only cleared it on exit. When the switcher module ran first, the switch to
Prowlarr cut over at once, no transition rendered, and the toggle came back. Both
setups now clear the key. Seen on master at `576d20b0` on the SQLite 2/4 shard.

**`Downloads.ClientHealthTest`**, `(Exqlite.Error) Database busy`, with
`Ecto.StaleEntryError` and `DBConnection.ConnectionError: owner exited` noise.
Reproduced locally 2026-08-19 in a wider burst: 10 failures in one run, 7 here
(`INSERT INTO download_client_configs`), 2 in `MydiaWeb.Api.HlsControllerTest`
(`INSERT INTO users`, in setup), and `Mydia.Repo.SQLiteWriteContentionTest`'s
IMMEDIATE arm with "database is locked" seven times. The identical tree then ran
clean, and every one of these passes in isolation. It took four 15-minute full runs
to establish that, so do not conclude a repo or config change caused this from one
red run; get a second run on the same tree first. Merely adding a test file shifts
ExUnit's ordering, which is apparently enough to surface it. The root cause is the
fragility PR #502 flagged as its follow-up 3: Oban queues sum to 31 concurrent
workers against `pool_size: 5`, and `Mydia.DataCase` force-disables async on SQLite
purely to dodge this error class. `SQLiteWriteContentionTest` is extra exposed,
with 8 writers against a tmp database with a deliberately short
`busy_timeout: 2_000`.

Suspect the Exqlite destructor stall (see `CandidatePromotionTest` above) for
any `Database busy` or `database is locked` that arrives a full
`busy_timeout` after the statement started: that shape means the lock holder
stopped, not that the writers were too many. Single occurrences of exactly
that on ordinary sandboxed inserts: `Config.BootstrapTest` (2026-09-10) and
`Settings.QualityProfilesTest` (2026-09-15).

**`Repo.SQLiteWriteContentionTest`**, "IMMEDIATE transactions do not", 22
failures in a month on both jobs, five or six writers at once reporting
`database is locked`. **Fixed 2026-09-21.** Every failing transaction had
waited out the full two seconds, and in the failing rounds a lock holder's
own statements stalled until the waiters gave up. So the IMMEDIATE arm now
asserts what IMMEDIATE actually guarantees, that no failure arrives before
`busy_timeout` has elapsed. Pointing the DEFERRED arm's mode at it fails with
fast `Database busy`, so it still catches a regression. Its schema is now
created over one raw connection before the pool starts, because eight
connections opening a brand-new file under load also failed setup with
`no such table: counter`.

**`Plugins.SingleFlightTest`**, "acquire/release lets a second waiter in", exits in
`GenServer.stop/3` with `(EXIT) no process`.

**`Jobs.DownloadMonitorTest`**, "pre-completion content rejection". Failed 3 of 4
runs, always the same 3 tests, always with the download classified "missing", but
the sub-symptom varied. "Missing" is what the runtime-config clobbering fixed
on 2026-09-21 produces (see the Postgres entry for this module), so this may
be the same leak. Extracting the failing run's ExUnit seed and re-running
locally reproduced it once, then failed to reproduce on an identical second run
with the identical seed, proving genuine timing sensitivity rather than ordering.
Do not repeat that investigation.

### Local-only (`./dev mix precommit`), not CI

**`Indexers.Adapter.ProwlarrTest`**, where
`assert function_exported?(Prowlarr, :search, 3)` returns false when the module is
not yet loaded, so it is purely load-order dependent and passes in isolation every
time. The proper fix is `Code.ensure_loaded?(Prowlarr)` first.

**`Mydia.ReleaseTest`**, "create_backup/0 called twice in the same second", fails
when the two calls straddle a second boundary on a loaded box. The proper fix is
freezing or injecting the clock.

**`render_async` failures are load, and reproducing in isolation does not disprove
that.** `render_async/2` defaults to a 100ms budget.
`ManualSearchQualityGateTest` and `ManualSearchInfoLinkTest` failed and kept
failing when re-run alone, which normally rules out flakiness; the cause was load
average 43 from a concurrent agent plus `./dev mix compile --force`. Check `uptime`
before concluding a `render_async` failure is real, and trust the CI job over a
loaded local box.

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
The `src/lib.rs` test itself timed out on its first dial once (2026-09-13); it
now also waits for the first client before starting the second under the same
key.

## E2E

**`MydiaWeb.Features.AuthTest`** raising `(RuntimeError) invalid session id` from
`Wallaby.HTTPClient`. It hits several unrelated tests in the same run identically,
which is the tell: the ChromeDriver session itself died. Infrastructure, re-run.

**`MydiaWeb.Features.SmokeTest`**, "LiveView JavaScript is loaded", fails alone
(1 of 24) inside `wait_for_liveview()` with `Expected to find 1 visible element
that matched the css '[data-phx-main]', but 0 visible elements were found`. Do not
pattern-match this onto the AuthTest mode; the symptom and the failing test both
differ. Confirmed flaky on PR #488, where the identical SHA failed then passed, and
a master run started eight minutes earlier passed the same job.

**`MydiaWeb.Features.UiHooksTest`**, "PersistedCheckbox a checked box is restored
after navigating away and back", fails alone (1 of 16) with
`(Wallaby.QueryError) Expected to find 1 visible element that matched the css
'#auto-import-toggle', but 0 visible elements were found`. Same shape as the
SmokeTest mode but a different test and selector, on the import-media page
(`lib/mydia_web/live/import_media_live/run_control.ex:73`). The whole
`test/mydia_web/features/ui_hooks_test.exs` file is young and has already needed
one convergence fix (`606737722` added it, `4a653b488` patched it), so treat
selector-not-found failures in it as suspect before blaming a diff.

Confirmed on PR #555 (2026-08-25), again on PR #600 (2026-08-29), and again on PR
PR #615. The #600 run is the useful one, because the diff did touch
`run_control.ex`,
which is exactly when the flake looks causal. Two checks separated it from the
diff: the change to that file was label text only, with the `#auto-import-toggle`
input itself untouched, and the test keys on the CSS id rather than the label. What
decides whether the toggle renders at all is `Settings.list_library_paths/0` plus
`importable?/1` in `import_media_live/index.ex`, neither in the diff. Note
`checkbox_checked?/2` in that test returns `nil` for a missing element instead of
raising, so the first failure surfaces one line later at
`click(Query.css(selector))`; the stacktrace line is not where the element first
went missing.

Three confirmations now, so treat this signature as flake-first. It and the
`Mydia.MediaTest` tie-break can fire in the same run, so two reds on a PR are not
evidence of a real break until you have read both signatures.

**`MydiaWeb.Features.AddConfigFlowTest`**, "submitting the form with a chosen
library adds the title and closes the dialog". **Fixed 2026-09-16 (PR #840).**
Earlier notes here said Wallaby polls a `refute_has`, and so ruled out a slow
runner. It does not. `refute_has` runs the query through the same
retry as `assert_has`, which stops as soon as the element *is* found, so a
dialog still open at the first check raises immediately. The assertion ran
straight after the submit click, and lost whenever the LiveView patch was
slower than one WebDriver round trip. It failed twice in a row on #840.
Delaying `submit_add_config` by 500ms reproduced it every time, and
`assert_has(Query.css(..., count: 0))`, which does retry until the element is
gone, passed under that same delay. `hover_select_test.exs` documents the same
trap. Never follow an action with `refute_has`.

It failed alone (1 of 34) with
`(Wallaby.ExpectationNotMetError) Expected not to find 1 visible element that
matched the css '#add-config-modal[open]', but 1 visible element was found`, at
`test/mydia_web/features/add_config_flow_test.exs:306`.

Seen 2026-09-04 on PR #699, a changelog-only diff. The commit under it,
`18cd5f999`, had passed the same job on master forty minutes earlier
(run 33920124343), which is the cheapest way to separate this one from a real
break: the test file is young (`d73dc07fd` wrote it for the merged dialog,
`4a4b44695` moved it onto `visit_liveview`), so a genuine regression is
plausible enough to be worth one check rather than an assumption.

If the same message comes back with the `count: 0` assertion in place, the
dialog stayed open past Wallaby's whole wait window, which no race explains.
`submit_add_config` keeps it open only when `resolve_add_config_submit` halts
without clearing it, so start from that function, not from a rerun.

Seen again 2026-09-05 on PR #717, a `grid_density_components.ex`/CSS-only diff
nowhere near the config-add dialog. Master's most recent run (`fc4003317`,
27 minutes earlier) passed the same workflow, and `gh run rerun --failed`
cleared it on the first try. Two occurrences on unrelated diffs; treat this
signature as flake-first now.

Seen a third time 2026-09-08, this time on master itself (run 34277779380, the
merge of #751, a transcoding diff). Useful mainly as a warning about reading a
red master: that same run was red twice, and the other job was a genuine break
(`Test / NixOS Module`, a compile error on Elixir 1.18). Read every failing job
in a run before deciding the push broke something, and before deciding it did
not.

**`MydiaWeb.Features.MediaBackdropTest`**, "below the lg breakpoint the backdrop
spans the full width", failing alone (1 of 34) with `(MatchError) no match of
right hand side value: "no backdrop rendered"`. Fixed, not flaky any more, but
the signature is worth recognising because it generalises.

Confirmed on CI run 33868003647, a PR that only renamed a documentation file, so
it was already latent on master. The tell is in the log rather than the message:
the failing test produced one server render and one LiveView mount, where every
passing test in the same job produced two. The media page was never requested.
`login/3` had returned with the browser still on `/auth/local/login`, the
`visit/2` that followed was discarded by the log-in redirect still in flight, and
`wait_for_liveview()` was then satisfied by the dashboard's connected root.

Any E2E failure where a probe reports a missing element on a page you can see
renders it is worth checking this way first: count the server renders for that
test. Fixed by making `login/3` wait for its redirect and by moving the suite
onto `visit_liveview/3`, which fails naming the page the browser is actually on.

## Player E2E (`Test / Player E2E`)

The `player-e2e` VM test is a blocking check, so a flake in it reds every
aggregator, not only its own context. Its build log carries the client's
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

**`flutter test still running after 600s; native stacks of the app`**, then
gdb backtraces and exit 137. The watchdog in `scripts/e2e/run-tests.sh`: the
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

## Player (`Test / Player`)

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

`gh run view --job <id> --log-failed` returns Postgres server log noise, where
`role "root" does not exist` is normal healthcheck chatter rather than the failure.
Pull the full `--log` and grep for `1) test`. On the UiHooksTest mode,
`--log-failed` piped through a grep for
`^\s*[0-9]+\)|tests?, [0-9]+ failure|Wallaby` did surface it directly, so try the
narrow grep before pulling the full log.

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
grep -aE "^\s+[0-9]+\) test|[0-9]+ tests, [0-9]+ failure" /tmp/job.log
```

Use `grep -a`, since the file is then full of control bytes and grep otherwise
treats it as binary and prints only "Binary file matches". Getting the per-error
breakdown out of a multi-failure run is worth one extra pass:

```bash
grep -aoE "\*\* \([A-Za-z.]+Error\)[^\"]{0,80}" /tmp/job.log | sed 's/^[0-9T:.-]*Z *//' | sort | uniq -c | sort -rn
```

On that PR it collapsed 20 failures into 2 real causes plus known cascade noise in
one step.
