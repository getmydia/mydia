# Move the media_kit_video fork into media_kit_hdr: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move `player/packages/media_kit_video` (with its history) into `getmydia/media_kit_hdr` at `forks/media_kit_video/`, use it there, and switch Mydia to a git override pinned to a tag.

**Architecture:** Phase A works in `~/Code/media_kit_hdr` on a branch: history-preserving extract, root `dependency_overrides` onto the fork, app-name scrub, docs, PR, tag. Phase B works in this Mydia worktree: git override, Nix CI support for git pub packages (proved first), deletion of `player/packages/` and its wiring.

**Tech Stack:** git-filter-repo (run through `nix shell nixpkgs#git-filter-repo`), Flutter/pub workspaces, Nix (`pkgs.pub2nix`, `fetchgit`), GitHub Actions.

**Spec:** `design/specs/2026-12-07-media-kit-video-fork-move-design.md`

## Global Constraints

- Fork path in media_kit_hdr: `forks/media_kit_video/`. Not a workspace member, not under `packages/`.
- First fork tag: `forks/media_kit_video/2.0.1+1`. Never a tag matching `*-v[0-9]+.[0-9]+.[0-9]+*`.
- Mydia override: `git: {url: https://github.com/getmydia/media_kit_hdr, path: forks/media_kit_video, ref: forks/media_kit_video/2.0.1+1}`.
- No file in media_kit_hdr may contain the app's name (case-insensitive) except in `github.com/getmydia` URLs. Commit messages are exempt.
- Source markers: `MYDIA PATCH` becomes `LOCAL PATCH`; `MYDIA_PATCHES.md` becomes `PATCHES.md`. No other source change except `publish_to: none` in the fork's pubspec.
- Nix keeps `flutter pub get --offline --enforce-lockfile`. If that cannot work with a git package, stop and report; do not weaken either flag.
- Mydia commits: `git commit -F <msgfile>` with direnv loaded; verify each with `git show --stat`. No em dashes in docs.

## Review Focus

- **A git package with no `gitHashes` entry** (someone bumps the ref): Nix evaluation must fail naming the package and `nix/ci/player.nix`, not fail later inside pub. Pinned in Task 5, Step 6.
- **The ref moved but the hash did not:** the fixed-output fetch must fail with a hash mismatch rather than build stale code. Pinned in Task 5, Step 6.
- **media_kit_hdr's own example on Linux still resolving pub.dev's 2.0.1** (override placed in the wrong pubspec): `example/` must resolve `media_kit_video` from `path`. Pinned in Task 2, Step 4.
- **A tag that triggers `publish.yml`:** the tag name must not match its pattern. Pinned in Task 4, Step 3.
- **Stale references to the old path** (docs, hooks, Dockerfile) that pass CI silently: `git grep` must be empty. Pinned in Task 6, Step 3.

---

## Phase A: media_kit_hdr

Work in a worktree of `~/Code/media_kit_hdr`: `git -C ~/Code/media_kit_hdr worktree add ../media_kit_hdr-fork -b fork-media-kit-video origin/main`. Call it `$HDR`.

### Task 1: Extract the fork with its history

**Files:**
- Create (by merge): `$HDR/forks/media_kit_video/**`

**Interfaces:**
- Produces: branch `fork-media-kit-video` holding the untouched 2.0.1 archive commit followed by every Mydia commit that touched the directory, rewritten to `forks/media_kit_video/`.

- [ ] **Step 1: Scratch extract.** `git clone --no-local /home/arosenfeld/Code/mydia $SCRATCH/mydia-extract && git -C $SCRATCH/mydia-extract checkout -B extract 3c5740959` (this worktree's base); in it run `nix shell nixpkgs#git-filter-repo -c git filter-repo --path player/packages/media_kit_video/ --path-rename player/packages/media_kit_video/:forks/media_kit_video/ --force`.
- [ ] **Step 2: Check the extract.** `git log --reverse --format='%h %s' | head -1` names the commit that added the untouched archive; `git log --oneline | wc -l` equals `git -C <mydia worktree> log --oneline -- player/packages/media_kit_video | wc -l`.
- [ ] **Step 3: Merge.** In `$HDR`: `git fetch $SCRATCH/mydia-extract HEAD:extract && git merge --allow-unrelated-histories --no-ff extract -m "Import the patched media_kit_video 2.0.1 with its history"`.
- [ ] **Step 4: Verify content parity.** `diff -r <mydia worktree>/player/packages/media_kit_video $HDR/forks/media_kit_video` prints nothing.

### Task 2: Use the fork and scrub the app name

**Files:**
- Modify: `$HDR/pubspec.yaml` (root), `$HDR/pubspec.lock`, `$HDR/analysis_options.yaml`
- Modify: `$HDR/forks/media_kit_video/pubspec.yaml`, `analysis_options.yaml`, `linux/video_output.cc` (9 markers), `linux/video_output_manager.cc` (1 marker)
- Rename: `$HDR/forks/media_kit_video/MYDIA_PATCHES.md` to `PATCHES.md`

**Interfaces:**
- Consumes: Task 1's tree.
- Produces: every workspace member resolves `media_kit_video` from `forks/media_kit_video`.

- [ ] **Step 1: Failing guard.** Run the `no-app-name` command from `.github/workflows/ci.yml` locally (`name="my""dia"; grep -rniI "$name" --exclude-dir=.git --exclude-dir=build --exclude-dir=.dart_tool . | grep -v "github.com/get$name"`). Expected: hits in `forks/media_kit_video`.
- [ ] **Step 2: Scrub.** `git mv` the doc to `PATCHES.md`; replace every `MYDIA PATCH` with `LOCAL PATCH`. Reword `PATCHES.md` per the spec's "Changes to the fork itself": opening paragraph says it is wired in by the root `dependency_overrides` of this repository; the dispose section says "an application's playback end-to-end test" found the freeze; the analysis paragraph keeps the fork's own `analysis_options.yaml` and adds that the root one excludes `forks/**`; the retire section names media-kit issue #1404 and PR #1466 for the EGL patch and keeps the dispose check as written. Reword the fork's `analysis_options.yaml` comment: upstream code used through the root override, not resolved on its own. Add `publish_to: none` to the fork's pubspec with a `# LOCAL PATCH: never published from this repository.` comment.
- [ ] **Step 3: Override and exclude.** Root `pubspec.yaml`: add `dependency_overrides: media_kit_video: path: forks/media_kit_video` with a one-line comment pointing at `forks/media_kit_video/PATCHES.md`. Root `analysis_options.yaml`: `analyzer: exclude: [forks/**]`. Run `flutter pub get` at the root.
- [ ] **Step 4: Verify resolution.** `grep -A4 '^  media_kit_video:' pubspec.lock` shows `source: path` and `path: "forks/media_kit_video"`. Guard command from Step 1 prints nothing.
- [ ] **Step 5: Verify CI's local steps.** `dart format --output=none --set-exit-if-changed packages example/lib` and the `dart analyze --fatal-infos …` line from `ci.yml` pass; `(cd example && flutter build linux --debug)` succeeds and its build log compiles `media_kit_video`'s `video_output.cc` from `forks/`.
- [ ] **Step 6: Commit** `build: use the patched media_kit_video across the workspace`.

### Task 3: Document the fork

**Files:**
- Modify: `$HDR/README.md`, `$HDR/RELEASING.md`

- [ ] **Step 1: README section "Patched media_kit_video".** What it fixes (Linux hardware rendering under Flutter 3.50 and later; a software redraw queued past dispose), that the workspace uses it through the root override, and the override an app adds (the git block from Global Constraints, with `ref` set to the latest `forks/media_kit_video/*` tag). Link `forks/media_kit_video/PATCHES.md`.
- [ ] **Step 2: RELEASING.md section "Releasing the media_kit_video fork".** Tag form `forks/media_kit_video/<upstream version>+<n>`, and why it must not match `publish.yml`. Manual Linux check: run the example under the pinned Flutter, play a clip that takes the texture path, see `H/W rendering with isolated EGL context.` on stdout. Retiring: drop the root override and `forks/` once a release passes `PATCHES.md`'s retire checks.
- [ ] **Step 3: Verify and commit.** Guard command prints nothing. Commit `docs: the patched media_kit_video fork`.

### Task 4: Land and tag

- [ ] **Step 1:** Push the branch and open a PR. Body: what moved, why it is still needed (the spec's "Why the fork is still needed"), and the manual Linux check result from Task 3 Step 2 run on this machine.
- [ ] **Step 2:** Wait for CI green (all jobs, including `no-app-name` and the Linux example build). Merge by hand (no auto-merge).
- [ ] **Step 3: Tag.** `git tag forks/media_kit_video/2.0.1+1 <merge commit> && git push origin forks/media_kit_video/2.0.1+1`. Then confirm no `publish.yml` run started: `gh run list --repo getmydia/media_kit_hdr --workflow publish.yml --limit 1` shows no run for this tag.

## Phase B: Mydia (this worktree)

### Task 5: Git override and Nix git packages (prove first)

**Files:**
- Modify: `player/pubspec.yaml:125-130`, `player/pubspec.lock`, `player/pubspec.lock.json`
- Modify: `nix/ci/player.nix` (the `lockData`/`pubCache`/`flutterEnv` block, about lines 37-91), `nix/ci/README.md`

**Interfaces:**
- Consumes: tag `forks/media_kit_video/2.0.1+1` from Task 4.
- Produces: `gitHashes` attrset in `nix/ci/player.nix` keyed by pub package name; pub cache gains `git/` alongside `hosted/` and `hosted-hashes/`.

- [ ] **Step 1: Override.** Replace the `path:` override with the git block from Global Constraints; reword its comment to point at `forks/media_kit_video/PATCHES.md` in getmydia/media_kit_hdr. `./dev flutter pub get`; `scripts/regenerate-derived.sh`. `pubspec.lock` shows `source: git` with a `resolved-ref` equal to `git rev-parse forks/media_kit_video/2.0.1+1^{commit}` in `$HDR`.
- [ ] **Step 2: Failing build.** `nix build .#ciInternal.player-codegen -L`. Expected: FAIL (evaluation or offline pub get cannot find `media_kit_video`). Record the message.
- [ ] **Step 3: Learn pub's offline git layout.** With network, in a throwaway `PUB_CACHE`, run `flutter pub get` in `player/`, then list `$PUB_CACHE/git` (expect `cache/media_kit_video-<sha1>` bare repo and `media_kit_video-<resolved-ref>` checkout). Then rerun `flutter pub get --offline --enforce-lockfile` with network blocked (`unshare -rn`) and confirm it succeeds from that cache alone. If it does not, stop and report (spec's stop condition).
- [ ] **Step 4: Implement.** In `player.nix`: `gitHashes = { media_kit_video = "<sri>"; };` passed to `readPubspecLock`; `git = lib.filterAttrs (_: d: d.source == "git") pubspecLock.packages`; an assertion that every name in `git` has a `gitHashes` entry, failing with `"<name> is a git package in player/pubspec.lock; add its hash to gitHashes in nix/ci/player.nix"`. For each, a `fetchgit { url = d.description.url; rev = d.description."resolved-ref"; leaveDotGit = true; hash = gitHashes.${name}; }`; `pubCache` builds from it exactly the layout Step 3 recorded (bare clone for `git/cache/…`, checkout for `git/<name>-<rev>`). `flutterEnv` links `$PUB_CACHE/git` the way it links `hosted` (copy instead of link if Step 3 showed pub writes into it). Get the hash from the first failing build's `got:` line.
- [ ] **Step 5: Passing build.** `nix build .#ciInternal.player-codegen -L` succeeds.
- [ ] **Step 6: Failure modes.** (a) Remove the `media_kit_video` entry: `nix eval .#ciInternal.player-codegen.drvPath` fails with the assertion message. (b) Change one character of the hash: the build fails with a hash mismatch. Restore both.
- [ ] **Step 7: Docs and commit.** `nix/ci/README.md`: one paragraph under the pub-cache entry: git packages come from `gitHashes`, and changing a git ref means updating its hash (take it from the mismatch). Update the header comment of `player.nix` ("every hosted package") accordingly. Commit `build(player): take media_kit_video from media_kit_hdr by git`.

### Task 6: Remove the vendored copy and its wiring

**Files:**
- Delete: `player/packages/`
- Modify: `Dockerfile:62-64`, `.github/workflows/ci-docker.yml:30`, `devenv.nix:577-591`, `player/lib/core/playback/health_sample.dart:93`, `player/integration_test/playback_test.dart:92`, `.github/ci-flakes.md:950`

- [ ] **Step 1: Delete** `git rm -r player/packages`; remove the Dockerfile `COPY player/packages ./packages` line and its two-line comment; remove `'player/packages/**'` from `ci-docker.yml`; remove both `"^player/packages/media_kit_video/"` excludes and the comment above them in `devenv.nix`.
- [ ] **Step 2: Repoint.** The three remaining references name `forks/media_kit_video/PATCHES.md` in getmydia/media_kit_hdr.
- [ ] **Step 3: Verify no stale references.** `git grep -n 'player/packages\|packages/media_kit_video\|MYDIA_PATCHES' -- ':!design/'` prints nothing.
- [ ] **Step 4: Verify builds.** `./dev flutter analyze` clean; `docker build --target flutter-builder .` succeeds; `nix build .#ciInternal.player-codegen -L` still succeeds.
- [ ] **Step 5: Verify on device.** Linux debug run of the player prints `H/W rendering with isolated EGL context.` when a video plays; `MYDIA_E2E_CLIPS=<dir> flutter test integration_test/playback_test.dart -d linux` passes (see `player/docs/testing.md`, "The playback E2E").
- [ ] **Step 6: Commit** `refactor(player): drop the vendored media_kit_video`. (The plan itself was committed with the spec.)
