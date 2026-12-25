# CI mechanics

How the workflows in this directory actually behave, including the parts that let
breakage sit unnoticed. For the catalogue of known flakes and how to read a red
check, see `ci-flakes.md` next to this file.

This file is deliberately **not** called `README.md`. GitHub picks the repository
landing page from `.github/README.md` before the root `README.md`, so a README
here silently replaces the project's front page with this document. It did, from
46cbdfdb0 until it was noticed. Any new doc in this directory needs a name other
than `README.md`.

## The workflows

| Workflow | What it does |
|---|---|
| `ci.yml` | The entry point for every push and pull request, and the only workflow with a required check, `CI`. Decides what a change needs, runs the repository checks and the Nix checks, calls `ci-server.yml`, and on pushes to `master` calls `ci-docker.yml` and then moves `:master`, `:master-pg` and `:next`. |
| `ci-server.yml` | The server workspace and the web UI, with Cargo and pnpm in the devenv shell: format, Clippy, tests on SQLite and PostgreSQL, Playwright, parity. Linux only. |
| `ci-platforms.yml` | Android, Windows (server and player), the Flatpak and the server's release build. Every push to `master`, and pull requests that touch a platform's own inputs. |
| `ci-docker.yml` | Builds the image, runs `scripts/docker-smoke.sh` on it and the VPN network test, then publishes `:master-<commit>`. |
| `build-player-web.yml` | Builds the web player `/player` serves, once, with Nix. Called by `ci-docker.yml`, `release.yml` and `release-server.yml`. |
| `ci-relay.yml` | Builds `Dockerfile.relay` on pull requests. Never deploys. |
| `cardigann-guest.yml` | Builds the Cardigann guest, compiles it for every server platform and tests each file there, on pull requests that touch it (macOS only when dispatched). Dispatched with `publish=true`, it also releases the files. |
| `ci-player.yml` | The player's native tests on macOS, iOS and Windows, by dispatch only. |
| `ci-player-appimage.yml` | The player's AppImage, when its packaging changes. |
| `ci-nixos.yml` | The server's Nix package and the NixOS module's VM tests. Runs only when the packaging changes, or by hand. |
| `ci-security.yml` | Dependency scans. |

The metadata relay in production is still the Elixir one. It deploys from the
`elixir` branch, which keeps `deploy-relay.yml`, as 0.21.x releases of the Elixir
server do with that branch's `release.yml`. `relay-release.yml` here takes over at
the cutover (`docs/relay/cutover.md`).

### What a pull request runs

`Changes` runs `scripts/ci-changes.sh` on the files changed since the merge base,
and the other jobs read its answer:

- **The server jobs are skipped only when every changed file is on a short list**
  (`player/`, `docs/`, `site/`, `infra/` and the like). A new directory gets the
  full server run until someone adds it to the list.
- **`Repo checks` always runs**: contract scripts, pins, generated files. The docs,
  the site, the Fastfiles, the appcast and the packaging metadata are steps of it
  that run when their files changed.
- **The Nix checks need no filter.** `Nix / Plan` asks the cache what is missing and
  puts it in at most four jobs: `player-test`, `player-e2e`, `player` (the other
  player checks) and `rust` (everything else). A failing check does not stop the
  rest of its job, and what passed is pushed to the cache, so a retry builds only
  the failure.
- **CI's own files run everything** in `ci.yml`.

`CI` is the last job and the one the Master ruleset requires.
`scripts/ci-verdict.sh` fails it when a job failed, was canceled, or was skipped
although `Changes` or `Nix / Plan` said it was needed. Adding a job to `ci.yml`
means adding it to `CI`'s `needs` and to that script. A guard in `Changes` fails
when `needs` misses a job, and the script fails on a job it does not know.

### Platform builds run after merge

The Android, Windows, Flatpak and release builds take 10 to 20 minutes each and
rarely fail, and with several pull requests open they kept everything else waiting
for a runner. They run on every push to `master`, and on a pull request only when
it touches what is specific to a platform: its directory, the native crates, the
code gated on Windows, or a lock file. The lists are in `scripts/ci-changes.sh`,
and `ci-changes-test.sh` compares them with the workflow's `paths`.

So a change to shared code can break a platform on `master`. The `CI / Platforms`
run on that commit goes red, and GitHub notifies whoever pushed it. To check a
branch first:

```bash
gh workflow run ci-platforms.yml -R getmydia/mydia --ref <branch>
```

Pushes to `master` do not cancel each other's platform runs. One finishes while the
newest push waits, and the pushes in between are covered by it.

`Build / Android` looks for `ciAndroid.stamp` in the cache first
(`nix/ci/android.nix`) and stops there when an APK already built from the same
inputs, except in a run started by hand, which always builds and uploads one.

### From a push to `master` to the `:master` tag

Nothing waits for anything it does not need: lint, the test build, the web job,
the Nix checks and the image all start at once. Only `Publish :master` waits, for
the Nix checks, `Server`, `Rust / SMB integration` and `Docker`, and then points `:master` at the digest `Docker` already published.

- **`:master` is verified, `:master-<commit>` is not.** The commit tag appears as soon
  as the image is built and smoke-tested, whatever the checks of that commit say
  later. To know whether they passed, look at the commit's `CI` run.
- **`:master-pg` and `:next` move with it.** `:next` is the same digest. `:master-pg`
  is that image, for both architectures, with `DATABASE_TYPE=postgres` as its
  default, because the Elixir `-pg` images had the adapter compiled in and needed no variable.
- **The platform builds and `Repo checks` do not hold the image back.** Nothing
  they test is in the image.
- **No macOS runner starts on a push or a pull request.** GitHub is short on them.
  The server's macOS tests run in `release-server.yml` and the macOS player builds
  in the release (`player-macos.yml`). Dispatch `release-server.yml`, or
  `player-ondemand.yml` with `build_macos`, to check a branch.
- **The image is not a release build.** It uses the `next` Cargo profile
  (`SERVER_PROFILE` in the `Dockerfile`): release without LTO and with 16 codegen
  units, because the last compile of the release profile alone takes over 20
  minutes. `release-build` keeps the release profile compiling.
- **Pull requests build neither profile.** When one runs `release-build` or the
  Docker server stage, they use the `pr` profile: release without optimization, which still
  catches what only a release build compiles, embeds or links. A failure specific
  to LTO or optimization shows up in the push to `master`.
- **A newer push cancels the runs before it, except the oldest that can still
  publish** (`scripts/ci-supersede.sh`). Canceling them all would leave `:master`
  where it is for as long as pushes arrive faster than a run finishes. A run that
  has published, or whose Linux checks failed, is canceled. `Publish :master` itself is never canceled (its condition
  starts with `always()`), and never moves the tag back to an older commit.
- **Tests compile once.** `test-build` makes a `cargo nextest archive` and the
  `test (n)` jobs each run a slice of it, so another shard costs a runner but no
  compile time. Each uploads its own JUnit report, and `parity check` reads them
  all.

### The pinned Cardigann engine

`Server / test (n)`, `Server / test-windows-latest` and the `macOS tests` job of
`release-server.yml` download the compiled Cardigann engine that
`crates/shared/cardigann_guest/ARTIFACT.toml` pins (`scripts/fetch-cwasm.sh` in
that directory) and set `MYDIA_REQUIRE_CARDIGANN=1`, so its tests cannot pass by
being skipped. A pull request that moves wasmtime or the engine configuration
fails `the_pin_matches_this_workspace` until it carries a new pin.

The release is made from the branch, before the merge, so nothing has to run on a
push to `master`. `crates/shared/cardigann_guest/README.md`, "Publishing a new
version", has the steps.

### The Actions cache budget

The Actions cache is limited to 10 GB for the whole repository
and evicts the least recently used entries first. Keep large things out
of it:

- The Nix store comes from cache.nixos.org, cache.mydia.dev and devenv's cache.
- Docker layers are `buildcache*` tags on the GHCR packages (`type=registry`).
- No workflow caches the Flutter SDK (about 2 GB per platform).
- The Rust caches (one per compiling server job, Windows included) are
  written by `master` only, hold third-party crates only, and are saved once per
  `Cargo.lock`.

Check it with `gh api repos/getmydia/mydia/actions/cache/usage`.

### Nix and Cargo side by side

The player, the plugins, the crates outside the server workspace and the sites
are flake checks under `nix/ci/`, planned by `scripts/ci-plan.sh`: a check whose
result is in the binary cache is not built again. `nix/ci/README.md` describes
them. Reproduce one with `nix build .#checks.x86_64-linux.<name> -L`.

The server workspace is not a flake check, except as an input of `player-e2e` and
of the `nixos-*` checks, which only `ci-nixos.yml` builds.
Its jobs run `cargo` in the devenv shell, with the compiled dependencies in the
Actions cache (`cargo-cache` in `.github/actions/nix-shell`). They used kache
until its cache turned out never to hit: every job shared one key, the smallest
job saved first, and Actions cache entries cannot be replaced.

### The Docker image

Each part has its own stage, so a change to one leaves the others cached: the
web UI, the server, rqbit, gluetun, passt and vpn-exec. The Flutter web player is
not built here: `build-player-web.yml` builds `.#mydia-web-player` with Nix once per
run, and both architectures take it as the `player-web` build context. The macOS
and Windows release binaries embed the same files. The build is kept in the
Actions cache under its Nix store path, so a commit that changes nothing the
player reads does not build it again. It does not use cache.mydia.dev, which
pull requests can write to.
The server compiles its dependencies first (`cargo chef cook`), and the build
identity (`BUILD_VERSION`, `BUILD_COMMIT`) enters after that step. The `guards`
check fails if it moves before it, because every commit would then rebuild all
dependencies.

`ci-docker.yml` builds the `layer-cache` stage first. It holds every layer that
does not depend on the commit, and its build is what writes the registry cache
(`buildcache-next`, and `buildcache-next-arm64` for arm64), so a server that does
not compile, a failing smoke test or a canceled run cannot lose the compiled dependencies. A new stage that takes long
belongs in it.

The image is multi-arch. amd64 and arm64 are each built and smoke-tested on a
native runner, then `Publish :master-<sha>` joins the two digests into one index,
and that index is what `:master` points at. Either architecture failing holds
`:master` back for both. Pull requests build amd64 stages only, so a failure
specific to arm64 shows up in the push to `master`.

## A caller granting too few permissions kills the whole run

A job calling a reusable workflow must grant every permission the callee's own job
declares. GitHub validates that subset while building the run graph, before any
`if:` is evaluated, so a caller job that would have been skipped still fails the
whole workflow run with `startup_failure`.

This bit `ci-security.yml`, fixed in PR #590. `scan-fork` granted only
`actions: read` and `contents: read`, while the callee
`google/osv-scanner-action/.github/workflows/osv-scanner-reusable.yml` hard-codes
`security-events: write` on its `osv-scan` job. Every run of `CI / Security`
startup-failed for two days, including same-repo PRs where `scan-fork` was
skipped. Declaring the permission anyway is safe on fork PRs, since GitHub caps
the `GITHUB_TOKEN` to read-only there regardless of the `permissions:` block.

Diagnosing `startup_failure` is awkward: it produces no jobs, no logs and no check
runs, so `gh run view`, `gh api .../jobs` and `.../logs` all come back empty or
404, and `actionlint` does not catch it. Use `gh run list --workflow=<id>` to find
the last run that was not a startup_failure, then
`git diff <last-good-commit> <first-bad-commit> -- <workflow-file>` to isolate the
change. Reaching `queued` instead of dying within a second is the signal the graph
validates.

## Dependabot merges through a gate, not GitHub's auto-merge

Weblate's translation PRs (author `app/hosted-weblate`, branch
`weblate-mydia-default`) go through the same gate and merge the same way, with
one extra condition: every changed file must be an ARB under
`player/lib/l10n/` or a `web/i18n/<locale>/LC_MESSAGES/{default,errors}.po`.
Translations come from a public platform and merge unreviewed, which is accepted
because they are display text whose placeholders CI checks. A Weblate PR that also carries code
(a maintainer's locale wiring, say) waits for a human. The file check fails
closed: head, `changedFiles` and paths come from one query, the head must be
the SHA that woke the gate, and the list must be complete (`files` caps at
100). Renovate's can-1 pull requests (`renovate/**` branches, opened by
`infra-renovate.yml`) go through it too, only when they carry the `automerge` label
Renovate puts on patch and digest bumps and touch nothing but `infra/` and
`.github/renovate.json`. Every merge passes `--match-head-commit` with that same SHA, so the
commit whose files were checked is the commit that merges, and a push landing
while the gate polls is refused rather than merged unchecked.

`dependabot-auto-merge.yml` no longer calls `gh pr merge --auto`. That waited on
**required** checks only, with no flag to widen it, so PR #613 merged 2026-08-29
with seven red advisory checks and broke the master Docker image. Supplementing it
would not have helped either: `--auto` fires the moment the required checks go
green and beats any custom gate.

The workflow now runs `scripts/dependabot-gate.sh`, which reads a PR's whole
`statusCheckRollup` and prints one line:

- `MERGE` -- every context concluded `SUCCESS`, `SKIPPED` or `NEUTRAL`. Merges,
  but only when `mergeStateStatus` is `CLEAN` or `HAS_HOOKS`. `UNSTABLE` means
  "mergeable with non-required checks failing", which is literally the state #613
  merged in, and never merges.
- `WAIT` -- something is still running, or no checks are registered yet. No
  action, no comment.
- `BLOCKED` -- everything concluded and something failed. Upserts one comment
  naming the blocking contexts, rewritten in place rather than appended.

Three details the data forces, each with a test fixture in
`scripts/tests/fixtures/`: a rollup mixes `CheckRun` entries (`name`/`status`/
`conclusion`) with `StatusContext` entries (`context`/`state`, no `status` field
at all -- CodeRabbit posts one of these, and reading only `.status` waits
forever); `SKIPPED` and `NEUTRAL` are normal and must count as passing; and an
empty or null rollup means `WAIT`, never `MERGE`.

### It cannot merge PRs that touch `.github/workflows/`

This is structural, not a bug. `GITHUB_TOKEN` is a GitHub App token, and GitHub
refuses to let an App land workflow-file changes without `workflows` permission:

```text
GraphQL: refusing to allow a GitHub App to create or update workflow
`.github/workflows/<file>.yml` without `workflows` permission (mergePullRequest)
```

In practice that is dependabot's **actions group**. Confirmed 2026-08-31 on #627:
the gate logged `PR #627: MERGE`, the merge failed, and the run continued. Merge
that class by hand.

There is no workflow-level escape hatch: `workflows` is not a valid key in a
`permissions:` block, so this cannot be fixed by widening the job's permissions.
It would take a GitHub App installation token or PAT carrying the repository's
Workflows permission, wired in as a secret in place of `GITHUB_TOKEN`.

That is deliberately not done. It would hand an auto-merging bot a credential
that can land changes to CI configuration itself, which is a materially larger
privilege than merging dependency bumps, and it would sit in a workflow that
merges without human review. Merging that class by hand is the cheaper trade.

### The trigger, and why not `check_suite`

`workflow_run` over the workflows that run on pull requests, including `Dependabot fixup`. `check_suite`
was tried first and reverted. GitHub documents that it "does not trigger workflows
if the check suite was created by GitHub Actions", which reads as though it never
fires here -- but it does, for suites created by *other* apps. That is worse than
not firing: those suites conclude on their own schedule, typically well before CI,
so the gate would evaluate early, log `WAIT`, and never be woken when the last
Actions workflow finished.

Missing a workflow from the list cannot cause a wrong merge -- the gate re-reads
the full rollup rather than trusting the event, so an unlisted workflow still
counts toward the verdict. What it can cause is a stuck PR. If the omitted
workflow is the last to finish, every listed one has already fired, the gate has
already logged `WAIT`, and nothing wakes it again. The PR sits green and open
until someone re-runs a listed workflow. Keep the list complete, and when a
green Dependabot, Weblate or Renovate PR is not merging, check whether a workflow it runs
is absent from it.

The trigger also filters on the triggering run's head branch:
`branches: ['dependabot/**', 'weblate-mydia-default', 'renovate/**']`. Unfiltered, every listed
workflow on every branch woke the gate, nearly half of all Actions runs, only for
it to find no pull request it handles. The fixup's push and the gate's
own re-runs land on those same branches, so they still wake it. Dropping the
Weblate entry would leave a retried Weblate PR open with no comment.

### It is edge-triggered, so a green backlog sits

The gate only evaluates a PR when one of those workflows *completes*. A PR that
was already green before the gate existed has no event to fire for it and stays
open indefinitely. Re-running any one of its workflows is enough to trigger a
verdict. New dependabot and Weblate PRs are unaffected.

### Every fallible call in the loop is guarded

The gate script call, `gh pr merge`, and the comment API calls all use
`cmd || status=$?`, log to stderr, and continue. Under `set -euo pipefail` an
unguarded failure -- a 409 because someone merged by hand, or the workflow-file
refusal above -- would abort the step and leave every later dependabot PR in that
run unevaluated. Do not remove those guards.

### A failed job is re-run once before BLOCKED

When the verdict is `BLOCKED`, the gate asks `dependabot-gate.sh reruns` for
the Actions runs behind the failing contexts, reads each run's `run_attempt`,
and re-runs the failed jobs of any run still on attempt 1. It logs `Retrying
once before reporting PR #<n> as blocked.` instead of commenting, and the
re-run's completion wakes the gate again. Only
when every failing run is on attempt 2 or later, or the failure is not from
Actions at all (CodeRabbit, CodeQL, osv-scanner), does the BLOCKED comment
appear. With the App token it says the checks already failed twice; without it
the comment keeps the old advice to re-run by hand.

The re-run goes through a GitHub App token, not `GITHUB_TOKEN`, because the
completion has to fire `workflow_run` and events caused by `GITHUB_TOKEN`
mostly start nothing. The token is minted with `continue-on-error`, so a gate
without the App's secrets still works; it just never retries.

## Dependabot: cadence, groups and the fixup

`.github/dependabot.yml` runs monthly (`infra` weekly), in multi-ecosystem groups
plus the server workspace, nix, infra and actions:

| Group | Covers |
|---|---|
| `player` | pub, the player's Rust crate, both fastlane Gemfiles |
| `server` | the root Cargo workspace |
| `wasmtime` | wasmtime in that workspace, alone because it needs a new Cardigann engine release and pin (above) before its checks pass |
| `rust` | `/web`, `crates/shared/mydia_media_names`, `plugins/*`, `plugins-extra/assistant` |
| `tooling` | `/site`, `/scripts/appcast`, `/docs` |
| `nix` | `flake.lock`, and `devenv.lock` through the fixup (below) |
| `infra` | the image tags in can-1's Kubernetes manifests; merging one deploys it |
| `actions` | github-actions, alone because the gate cannot merge it (above) |

Majors are ignored everywhere except actions, and every entry has a seven-day
`cooldown`. Both settings apply to version updates only, so security updates
still open immediately, majors included. Take a major deliberately: bump it on
a branch of your own.

Some dependencies have their version updates ignored by name because their bumps
need work nothing automates, such as `flutter_rust_bridge` on both sides (needs a
codegen run). The comments in `dependabot.yml` say what each one moves. Their
security updates still open, and the freshness check then fails until a person
moves the pin.

### The fixup regenerates derived files

`dependabot-fixup.yml` runs `scripts/regenerate-derived.sh` on every Dependabot
pull request except github-actions bumps, which touch no manifest it regenerates from. The script
refreshes every Cargo.lock listed in `scripts/lib/cargo-lock-dirs.sh`,
`player/pubspec.lock.json` and the dependency hash in `nix/packages/web-deps.json`,
copies flake.lock's nixpkgs node into `devenv.lock`
(`scripts/sync-devenv-nixpkgs.sh`), then runs `check-generated-freshness.sh`. Run it locally the same way.

### nixpkgs bumps carry devenv with them

Dependabot's `nix` ecosystem reads `flake.lock` only and has no security
updates. `devenv.lock` is invisible to it, yet `devenv.yaml` requires its
nixpkgs on flake.lock's revision, and the freshness check fails any tree where
they differ. So when the fixup sees flake.lock's nixpkgs ahead of devenv.lock's,
it first runs `devenv update`, moving devenv, git-hooks and rust-overlay, and the
regenerate step then pins devenv.lock's nixpkgs back to flake.lock's revision.
The devenv CLI in CI comes from that same nixpkgs (`--inputs-from .`), so it
moves too.

Every check a nix bump needs runs on its pull request, because the gate's
merge starts no workflows on master (the trap that once left the Cardigann
guest, then published on master pushes, unpublished). `flake.lock` moving
changes the toolchain under every flake check, so the whole `ci.yml` check matrix
reruns; and the fixup touches nothing under `.github/workflows/`, which the gate
could not merge. `nixpkgs-android` is ignored: it moves by hand, with Flutter.

If anything changed, the workflow pushes one commit,
`chore(deps): regenerate derived files`, with the App token. A push made with
`GITHUB_TOKEN` would start no CI, so the gate would never see the fixed
commit. The App credentials are Dependabot secrets, the only secrets a
Dependabot-triggered workflow can read, which keeps this on `pull_request`.

After that push Dependabot no longer rebases the pull request. If it goes
stale or conflicts, comment `@dependabot recreate`: Dependabot rebuilds it
from scratch and the fixup runs again on the new commit.

### The GitHub App

One App, installed on this repository only, with repository permissions
**Contents: read and write** (the fixup's push) and **Actions: read and write**
(the gate's re-run), no webhook. Its client ID and private key are stored
twice, as Actions secrets for the gate and as Dependabot secrets for the
fixup:

```
gh secret set DEPENDABOT_APP_CLIENT_ID --repo getmydia/mydia --body <client id>
gh secret set DEPENDABOT_APP_PRIVATE_KEY --repo getmydia/mydia < key.pem
gh secret set DEPENDABOT_APP_CLIENT_ID --repo getmydia/mydia --app dependabot --body <client id>
gh secret set DEPENDABOT_APP_PRIVATE_KEY --repo getmydia/mydia --app dependabot < key.pem
```

Rotating the key means generating a new one on the App's settings page and
re-running the two `PRIVATE_KEY` lines.

## Dependabot: a stale base blocks a green PR forever

The Master ruleset requires one context, `CI` (nine before the workflows were
consolidated). A PR whose last run predates a change to that list never reported
the new name. It shows every check green and sits at `mergeStateStatus: BLOCKED`
with nothing red to explain it. Seen on #582, which was all-green and unmergeable
for three days after a required workflow lost its path filter.

Diagnose by comparing the required contexts against what actually reported:

```
gh api repos/getmydia/mydia/rulesets/9740184 --jq '.rules[]|select(.type=="required_status_checks").parameters.required_status_checks[].context'
gh pr view <n> --json statusCheckRollup --jq '[.statusCheckRollup[]|(.name//.context)]|sort|.[]'
```

A context in the first list and absent from the second is the blocker. The
fix is a new run on an updated merge with `master` (push, update the branch, or
close and reopen), not a re-run, which repeats the old workflow files.

## @dependabot rebase on a group PR usually supersedes it

Dependabot recomputes the group during the rebase. If the member set changed at
all, it closes the PR with "Looks like these dependencies are updatable in another
way, so this is no longer needed" and opens a replacement under a new number.
Confirmed 2026-08-29: #578 (rust, 10 updates) became #612 (12 updates), and #580
(player, 11) became #613 (8). #577 rebased in place because its group was
unchanged.

"Rebase but keep it open" is therefore not something you can promise for a group
PR. Check `gh pr list --author app/dependabot --state open` afterwards rather than
assuming the numbers survived, and never cite the old number in follow-up work.

A coupled upgrade can also land split across two group PRs. After the 2026-08-29
regrouping, the `flutter_rust_bridge` 2.12.0 to 2.13.0 upgrade sat in two: the
Rust crate in #612 (`player/rust/mydia_player_p2p/Cargo.toml`) and the Dart
package in #613 (`player/pubspec.yaml`). `frb_generated.rs` asserts codegen and
runtime versions match and aborts the app at startup when they do not, so merging
either alone reproduces the panic. They have to land together with a codegen
regen. Dependabot's grouping does not know about cross-language version coupling
and will keep splitting this.

Once `dependabot-fixup.yml` has pushed to a pull request, `@dependabot rebase`
is refused, because the branch has commits Dependabot did not make. Use
`@dependabot recreate`.

## Dependabot resolves pubspec.lock with its own Flutter

Dependabot never reads `player/.fvmrc`. Its pub updater installs the newest
stable Flutter release that `environment.sdk` and `environment.flutter` in
`player/pubspec.yaml` allow, and resolves `pubspec.lock` on that. Each Flutter
release pins `meta`, `matcher`, `test_api`, `vector_math` and `intl` to its own
versions through `flutter_test` and its siblings, so a lock resolved on a newer
minor cannot resolve on the pinned SDK.

With no `environment.flutter` range, #613 and #740 were resolved on the next
minor. CI ran plain `flutter pub get`, which quietly re-resolved those packages
down on the `.fvmrc` SDK and passed, so the gate merged both. Every local
`pub get` then wrote the lock back, and it showed as modified in every checkout.
Restoring it did not help: the devenv `mydia:flutter` task reruns `pub get` on
shell entry whenever the lock changes, so the restore was itself the trigger.

Two checks now hold the line:

- `environment.flutter` must read `>=MAJOR.MINOR.0 <MAJOR.NEXT_MINOR.0` for the
  `.fvmrc` minor, enforced by `Repo checks`. Pub enforces only the lower
  bound of that range (flutter/flutter#95472), so the upper bound constrains
  Dependabot alone, and only that check notices when a `.fvmrc` bump leaves it
  behind. The floor is `.0` rather than the `.fvmrc` patch because patches of one
  minor pin the same packages.
- Every CI and release `flutter pub get` passes `--enforce-lockfile`. A lock
  that does not resolve on the pinned SDK fails the player checks, and the gate
  reports `BLOCKED`. The player E2E runs no `pub get` of its own: its client
  works on a copy of `player-codegen`, like the other player checks.

## The player suite runs as one bundle

The `player-test` check runs the suite as one bundle, not file by file.
Measured on 2026-10-15, 760 of the per-file run's 988 seconds were compiling
666 test files one at a time; the bundle compiles once. CI does not run
`very_good` itself: `nix/ci/player.nix` reimplements, in bash, the part of
very_good_cli 1.5.0's test optimizer the suite relies on (the generated
`test/.test_optimizer.dart` and the separate run of files tagged
`skip_very_good_optimization`), while developers run the real
`very_good test` locally. Bumping very_good means re-reading that generator.
Leak rules and the local repro command are in `player/docs/workflow.md`. The
browser (`player-test-web`) and television-tier runs still use plain
`flutter test` on enumerated files.

## The player E2E is a blocking VM test

`Nix / player-e2e` runs the `player-e2e` check
(`nix/tests/player-e2e.nix`): a `nixosTest` with a relay VM and a
server VM, both running the Rust binaries (`ciInternal.e2e-binaries`), and a client VM
that runs `integration_test/all_tests.dart` under Xvfb through
`scripts/e2e/run-tests.sh`. Its job enables KVM for it, and a red
run fails `CI`. It has no retry: as with every check, a pass is cached
and a failure reruns on the next push. Run it locally with
`nix build .#checks.x86_64-linux.player-e2e -L` (or `./dev player e2e`); it
needs KVM. `nix/ci/README.md` covers the client's environment.

The client does not compile the app. `ciInternal.player-e2e-bundle`
(`nix/ci/player.nix`) runs `flutter build linux --debug` of
`integration_test/all_tests.dart` in the sandbox, at the client's path
(`/build/source/player`) and with the client's dart-defines, and
`run-tests.sh` lays its `build/` and `.dart_tool/` over the client's tree
(`E2E_PREBUILT`) before its own `flutter build linux`, which then has next to
nothing to do. The bundle also runs `flutter test -d linux` once under
`xvfb-run` (the app cannot start without a server, which is expected),
because `flutter test` builds a generated entrypoint,
`build/test/listener_0.dart`, not the test file, and only it writes that
cache entry. Flutter's build cache compares content hashes, so the client's
identical listener hits it. Inside nested QEMU on a hosted runner that build, plus a second
compile in `flutter test` for the claim-code define, took about 8 minutes. The
claim code and the clips directory are environment variables for the same
reason (`integration_test/helpers/e2e_env.dart`): a define the bundle could
not know would force a recompile. `nix build
.#legacyPackages.x86_64-linux.ciInternal.player-e2e-bundle -L` rebuilds the
bundle alone.

`RELAY_URL` is the one define left, and the bundle bakes it in, so
`ciPlayer.e2eRelayUrl` must be the address `nixosTest` gives the relay node.
The test fails to evaluate, naming both addresses, when they differ (adding a
node that sorts before `relay` would shift it). Running `flutter drive
--use-application-binary` on the bundle instead was ruled out: only
`flutter test` writes the per-test JSON report `assert-test-count.sh` reads.

The job also pushes the server's compiled dependencies
(`ciInternal.e2e-binaries-deps`) and the player bundle, which only this check
needs (`also` in `ci-plan.sh`). Without that, each server edit compiled both
again.

The VM test boots the Nix package, not the release image, so it cannot catch
a `Dockerfile` that fails to build. On a pull request that touches the
`Dockerfile`, the workflow itself or the server's manifests, `Docker / server (PR)`
in `ci-docker.yml` builds the server stage with a stand-in for the web player,
with `push: false` and the registry cache read-only (no login, so fork PRs build
too, and no cache export). It is not required. The web player needs no such
guard: the image takes the Nix build, whose sources the `player-web` check
compiles on every player change.
Push runs build and publish the full image as before.

## Releases are draft-first

Cutting a release is two steps, documented in the `release.yml` header: create a
draft, then dispatch the workflow. Two things the header does not say.

A draft release has no git tag. Its URL is `releases/tag/untagged-<hash>` and
`git ls-remote --tags origin` shows nothing. `release.yml`'s last step is
`gh release edit "$TAG" --draft=false`, and that is what creates the tag.

`--target` must be a full commit SHA.
`gh release create vX.Y.Z --target "$(git rev-parse origin/master)" --draft`
works, and `release.yml`'s `prepare` job rejects a draft whose target is a branch
("Draft targets 'master', which is a branch, not a commit"). A branch target is
resolved once at build time and again at publish time, so the tag could land on
code that was never built. Pinning to a SHA makes the notes, the images and the
tag describe one commit. If master moves past the pinned commit mid-preparation,
the run refuses until you re-pin or pass `-f accept_drift=true`.

The release workflow is independent of branch CI. `release.yml` runs its own
Docker and player builds, so do not gate the dispatch on master's `CI`
or `CI / Platforms` runs finishing. They are a separate signal and
waiting on them just stalls the release.

Prerelease versus stable is inferred from the tag (`-beta`, `-rc`, `-alpha`).
Prereleases skip three things: the bundled `crates/features/system/priv/changelog/<version>.md` check is
stable-only, so a beta needs no changelog commit and `testflight-notes.sh` falls
back to player commit subjects; `Deploy Docs` and `Deploy Web Player` are both
skipped, the latter because web.mydia.dev has no staging copy; and Docker gets
`:beta` instead of `:latest`, `:MAJOR` and `:MAJOR.MINOR`.

Draft-first exists because Immutable Releases is on for this repo, so assets can
only be uploaded while the release is a draft. The workflow also cannot use the
`release` event, because GitHub silently drops `release: created` for drafts.

Version convention is `vMAJOR.MINOR.PATCH` with dot-suffixed prereleases
(`v0.13.0-beta.1`). The older no-dot form (`v0.10.0-beta2`) is legacy.

## devenv task caching is unsound for external state

Two devenv 2.1.2 semantics that are invisible from `devenv.nix`, verified against
devenv's own `src/modules/processes.nix` and `devenv-tasks/src/types.rs`.

`execIfModified` hashes inputs, so it is only sound when the task's output is a
pure function of those inputs. A task that creates or migrates a database
produces external mutable state the watched paths do not describe, so once it has
succeeded, deleting the database does not make it re-run. `devenv tasks run` has
no `--force`, so there is no escape hatch at the call site. A failed run records
no hash, which is why a broken task retries forever while a succeeded-then-invalidated
one never does.

`(Skipped, Succeeded) => Satisfied` in `types.rs`, so a cache-skipped task
satisfies a `processes.<name>.after = [ "task@succeeded" ]` dependency and the
dependent process starts anyway. `(Failed, Succeeded) => NeverSatisfiable`, so
failures do correctly hold the process down.

Together these turn a safety dependency into a silent no-op. The symptom seen, in the
Elixir server's dev environment, was a database setup task printing `{}` and leaving a
0-byte database while exiting 0.

Also, a devenv task dependency on `devenv:processes:postgres@ready` makes devenv
start Postgres whenever the task runs, colliding with the postmaster `./dev up -d`
already owns (`FATAL: lock file "postmaster.pid" already exists`). Poll with
`pg_isready` instead. Polling observes; dependencies start things.
