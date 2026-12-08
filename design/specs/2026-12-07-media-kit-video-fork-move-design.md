# Move the patched media_kit_video into media_kit_hdr

## Goal

`player/packages/media_kit_video` is the pub.dev archive of `media_kit_video`
2.0.1 with two Linux patches (the Flutter 3.50 EGL display fix and the
software redraw queued past dispose), recorded in its `MYDIA_PATCHES.md` and
wired in through `dependency_overrides`. Move it into
`github.com/getmydia/media_kit_hdr`, the repository that already holds the
player's HDR video surface and libmpv packaging, so Mydia stops carrying
upstream native code in its own tree and takes the fork as a git override
pinned to a tag.

## Why the fork is still needed

Checked on 2026-12-07:

- 2.0.1 (2025-12-02) is still the latest `media_kit_video` on pub.dev.
- Upstream `main`'s `linux/video_output.cc` still picks its path from
  `eglGetCurrentContext()` and has no platform-display fallback. Issue
  media-kit/media-kit#1404 is open; the fix in flight is PR #1466 (isolated
  EGL context), unreviewed. PR #1415 was closed unmerged.
- Upstream `main` still queues software redraws with `gdk_threads_add_idle`
  and a bare `VideoOutput` pointer. No upstream issue or PR covers it.

## Constraints

- **The override keeps the name `media_kit_video`.** That name is media-kit's
  on pub.dev, so a hosted override is impossible; a renamed hosted fork would
  rewrite Mydia's imports in about ten files and collide on the
  `MediaKitVideoPlugin` plugin class. Mydia takes the fork by git.
- **media_kit_hdr never names the app.** Its `no-app-name` CI job greps every
  file outside `.git`, `build` and `.dart_tool`. Commit messages are not
  scanned.
- **The fork stays out of the workspace and out of publishing.** Workspace
  membership would require `resolution: workspace` and an SDK `^3.6`
  constraint in upstream's pubspec and put upstream code under the repo's
  format and analyze gates. `publish.yml` publishes on tags matching
  `*-v[0-9]+.[0-9]+.[0-9]+*` from the directory the tag prefix names.
- **Nix CI resolves offline.** `nix/ci/player.nix` fills the pub cache from
  `player/pubspec.lock.json` with hosted packages only (`gitHashes = { }`)
  and runs `flutter pub get --offline --enforce-lockfile`. It cannot resolve
  a git dependency today.
- Docker (`Dockerfile` player stage) and Flatpak (`--share=network` in
  `dev.mydia.player.yml`) have git and network, so they resolve a git
  dependency unchanged.

## Design

### media_kit_hdr

**Layout.** The fork lives at `forks/media_kit_video/`. Not under
`packages/`, so `dart format … packages` skips it; not a workspace member;
and no publish tag can name it.

**History.** In a scratch clone of Mydia, `git filter-repo --path
player/packages/media_kit_video --path-rename
player/packages/media_kit_video/:forks/media_kit_video/`, then merge the
result into media_kit_hdr with `--allow-unrelated-histories`. The first
commit on the path stays the untouched 2.0.1 archive, so
`git log -p -- forks/media_kit_video` shows every local change, and blame
survives.

**Use.** The root `pubspec.yaml` gains

```yaml
dependency_overrides:
  media_kit_video:
    path: forks/media_kit_video
```

so every workspace member resolves to the fork. The example's texture
fallback (`Video`) gets GPU rendering on Linux under Flutter 3.50, and the
Ubuntu CI job's `flutter build linux` compiles the patched native code on
every PR. The root `analysis_options.yaml` excludes `forks/**`.

**Changes to the fork itself**, beyond the move:

- `pubspec.yaml`: `publish_to: none`, marked as a local patch.
- `MYDIA_PATCHES.md` becomes `PATCHES.md`; every `MYDIA PATCH` marker in
  the source becomes `LOCAL PATCH`.
- `PATCHES.md` is reworded so it names no app: the dispose freeze is
  described as found by an application's playback end-to-end test closing
  the player within a moment of opening it. Its reference to
  `player/pubspec.yaml` becomes the root override.
- The fork's own `analysis_options.yaml` (a local patch excluding `**`)
  stays, with its comment reworded: the directory is upstream code under
  the root override, not resolved on its own.
- `PATCHES.md`'s retire section names upstream issue #1404 and PR #1466 as
  what to watch for the EGL patch, and keeps the separate dispose check
  (queued redraws no longer hold a bare pointer, and
  `VideoOutputManager.Dispose` still frees each render context before it
  returns).

**Docs.** The README gets a short section on the patched `media_kit_video`:
what it fixes, that the workspace uses it, and how an app takes it (the git
override below). `RELEASING.md` gains a "Releasing the media_kit_video fork"
section (tag naming, below) and a manual Linux check: under the pinned
Flutter, play a clip in the example and see
`H/W rendering with isolated EGL context.` on stdout. CI cannot assert this;
headless weston has no GPU EGL.

**Tags.** Fork releases are tagged `forks/media_kit_video/<upstream
version>+<n>`, starting at `forks/media_kit_video/2.0.1+1`. The form does
not match `publish.yml`'s trigger.

### Mydia

`player/pubspec.yaml`:

```yaml
dependency_overrides:
  media_kit_video:
    git:
      url: https://github.com/getmydia/media_kit_hdr
      path: forks/media_kit_video
      ref: forks/media_kit_video/2.0.1+1
```

with its comment pointing at `forks/media_kit_video/PATCHES.md` in that
repository. Re-resolve `pubspec.lock`; regenerate `pubspec.lock.json` with
`scripts/regenerate-derived.sh`.

Delete `player/packages/` and what exists only for it:

- `Dockerfile`: the `COPY player/packages ./packages` line and its comment.
- `.github/workflows/ci-docker.yml`: the `player/packages/**` path filter.
- `devenv.nix`: the two `^player/packages/media_kit_video/` hook excludes
  and their comment.

Repoint references at the new location: `player/lib/core/playback/health_sample.dart`,
`player/integration_test/playback_test.dart`, `.github/ci-flakes.md`, and
any player doc that names `packages/media_kit_video` or `MYDIA_PATCHES.md`
(`git grep` both before finishing).

### Nix git dependencies

`nix/ci/player.nix` learns git packages alongside hosted ones:

- Filter `pubspecLock.packages` for `source == "git"`. Fetch each with a
  fixed-output `fetchgit { url; rev = description.resolved-ref;
  leaveDotGit = true; hash; }`, the hash read from a `gitHashes` attrset in
  `player.nix` keyed by package name. A git package without an entry fails
  evaluation with a message naming the package and the file to edit.
- The pub cache derivation lays out what pub reads for a locked git
  dependency: a bare mirror at `git/cache/<name>-<sha1 of url>` and a
  checkout at `git/<name>-<resolved-ref>`. `flutter pub get --offline
  --enforce-lockfile` stays unchanged, so Nix checks the same lockfile every
  other build uses.
- `nix/ci/README.md` says that changing a git ref means updating
  `gitHashes`.

The exact layout pub needs offline is unverified. It is the first thing the
Mydia work proves: build `ciInternal.player-codegen` against the git
override before any other Mydia change. If pub needs something a Nix build
cannot provide (for example, network access to verify the ref), stop and
revisit this section rather than drop `--enforce-lockfile` or `--offline`.

## Ordering

1. media_kit_hdr PR: extract, override, rename and scrub, docs. Merge on
   green CI (Linux example build, `no-app-name`, the rest unchanged). Push
   tag `forks/media_kit_video/2.0.1+1` on the merge commit.
2. Mydia PR: git override, Nix git support, deletion of `player/packages/`
   and its wiring, repointed references, this spec and its plan.

## Verification

- media_kit_hdr: CI green. `git log --reverse -p -- forks/media_kit_video`
  starts with the unmodified 2.0.1 archive and then carries each patch
  commit.
- Content parity: `diff -r` of Mydia's `player/packages/media_kit_video` at
  the base commit against the tag's `forks/media_kit_video` shows only the
  `PATCHES.md` rename and rewording, the marker rename, and `publish_to`.
- Mydia: `nix build .#ciInternal.player-codegen -L` succeeds; Nix CI and the
  Docker player build pass; `./dev player` on Linux prints
  `H/W rendering with isolated EGL context.`; the Linux playback E2E passes
  (it is the test that found the dispose freeze).

## Retiring the fork

Unchanged in substance from `MYDIA_PATCHES.md`: once a `media_kit_video`
release finds an EGL display without a current context and passes the
dispose checks, Mydia drops the override, and media_kit_hdr drops the root
override and `forks/media_kit_video/`.

## Out of scope

- Upstreaming either patch.
- Changing the patches' behaviour, or fixing the `TextureSW` hazard
  `MYDIA_PATCHES.md` records.
- Publishing the fork anywhere.
