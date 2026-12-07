# Player playback session policy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Keep the screen awake while playing and pause on background on every video output, including the mpv surface on iOS 16+, macOS and Windows.

**Architecture:** A per-`Player` `PlaybackSessionPolicy` in `lib/core/player/` owns both rules, backed by a process-wide `ScreenWakelockCounter` over `wakelock_plus`. `PlayerScreen` routes every `_player` write through `_setPlayer`, which swaps the policy, and builds media_kit's `Video` with both of its own rules turned off.

**Tech Stack:** Flutter, media_kit 1.2.6 / media_kit_video 2.0.1 (vendored), wakelock_plus 1.8.2, flutter_test.

**Spec:** `design/specs/2026-12-06-player-playback-session-policy-design.md`

## Global Constraints

- `wakelock_plus` is added to `player/pubspec.yaml` dependencies as `^1.8.2`, the version already in `pubspec.lock`. No other new dependency.
- Pause only on `AppLifecycleState.paused` and `AppLifecycleState.detached`; never on `inactive` or `hidden`; never resume on foreground.
- No native (Swift, Objective-C, C++) changes. `BackgroundSuspension` stays as is.
- No change to `player/packages/media_kit_video`.
- Log tags and text exactly: `[Playback] wakelock on`, `[Playback] wakelock off`, `[Playback] paused for background`, `[PlayerScreen] Video output: <surface|texture> (failedEarlier=<bool>)`. Log with `debugPrint`.
- Commands run from the repo root (`./dev flutter` runs inside `player/`, so test paths are relative to it): tests `./dev flutter test --concurrency=1 <paths>`, analysis `./dev flutter analyze`. Commits run inside the devenv environment: `direnv exec . git commit -F <msgfile>`, then `git show --stat HEAD`.

## Review Focus

1. A superseded load's policy is disposed after its replacement acquired the wakelock: the screen must stay awake. (Task 1, `a disposed policy does not release a newer policy's lock`.)
2. The user pauses, then locks the phone: nothing is called on the player, and it stays paused on return. (Task 1, `paused player is left alone on background`.)
3. Playback reaches the end and `playing` goes false: the wakelock is released even though the screen is still open. (Task 1, `wakelock follows playing both ways`.)
4. `WakelockPlus.toggle` throws (web without user activation, a missing plugin): no crash, the count stays consistent. (Task 1, `toggle failure is swallowed`.)
5. Leaving the player while it plays, on the surface path: the wakelock is released. (Task 2, `surface playback holds the wakelock until the screen closes`.)

---

### Task 1: `ScreenWakelockCounter` and `PlaybackSessionPolicy`

**Files:**
- Modify: `player/pubspec.yaml` (dependencies: `wakelock_plus: ^1.8.2`)
- Create: `player/lib/core/player/screen_wakelock.dart`
- Create: `player/lib/core/player/playback_session_policy.dart`
- Test: `player/test/core/player/playback_session_policy_test.dart`

**Interfaces:**
- Produces:
  - `class ScreenWakelockCounter { ScreenWakelockCounter({Future<void> Function(bool enable)? toggle}); void acquire(); void release(); bool get held; static ScreenWakelockCounter shared; }`. `toggle` defaults to `(enable) => WakelockPlus.toggle(enable: enable)`. `acquire` calls `toggle(true)` only on the 0 to 1 transition, `release` calls `toggle(false)` only on 1 to 0; `release` at 0 is a no-op. A failed toggle is caught and logged, never thrown. `shared` is a plain mutable static, annotated `@visibleForTesting` on the setter path via a doc comment; tests replace it and restore it in `tearDown`.
  - `class PlaybackSessionPolicy { PlaybackSessionPolicy({required Player player, ScreenWakelockCounter? wakelock}); void handleLifecycle(AppLifecycleState state); void dispose(); }`. `wakelock` defaults to `ScreenWakelockCounter.shared`. The constructor reads `player.state.playing`, subscribes to `player.stream.playing`, and creates an `AppLifecycleListener(onStateChange: handleLifecycle)`. A private `_holding` bool makes acquire/release once per policy. `dispose` cancels the subscription, disposes the listener, releases if holding, and makes later calls no-ops.

- [ ] **Step 1: Add the dependency**

Add `wakelock_plus: ^1.8.2` under `dependencies` in `player/pubspec.yaml`, run `./dev flutter pub get`. Expected: `pubspec.lock` lists `wakelock_plus` as `direct main`, version unchanged.

- [ ] **Step 2: Write the failing tests**

Use a `PlatformPlayer` fake in the test file, modelled on `_FakePlayer` in `test/presentation/screens/player/player_screen_mac_surface_test.dart`: a `setPlaying(bool)` helper that updates `state` and adds to `playingController`, and a `pause()` override that records a call and sets playing false. Wrap it with `Player(platformPlayer: fake)`. A recording toggle collects `bool`s.

```dart
test('wakelock follows playing both ways', ...)
  // start not playing: toggles == []
  // setPlaying(true): toggles == [true], counter.held
  // setPlaying(false): toggles == [true, false], !counter.held
test('a policy built while playing acquires at once', ...)
  // fake playing before construction: toggles == [true]
test('dispose releases and ignores later events', ...)
  // playing, dispose: toggles == [true, false]; setPlaying(true) after: unchanged
test('a disposed policy does not release a newer policy\'s lock', ...)
  // two players, one counter; both playing; dispose first: toggles == [true], counter.held
test('paused and detached pause a playing player once', ...)
  // handleLifecycle(paused): pauseCalls == 1; handleLifecycle(detached) after: still 1 (already paused)
test('inactive and hidden do nothing', ...)
  // pauseCalls == 0
test('paused player is left alone on background', ...)
  // not playing, handleLifecycle(paused): pauseCalls == 0
test('nothing resumes on foreground', ...)
  // paused via lifecycle, handleLifecycle(resumed): no play call, playing false
test('toggle failure is swallowed', ...)
  // toggle throws: acquire/release complete normally, held reflects the count
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `./dev flutter test --concurrency=1 test/core/player/playback_session_policy_test.dart`
Expected: FAIL to compile, `PlaybackSessionPolicy` and `ScreenWakelockCounter` undefined.

- [ ] **Step 4: Implement both files**

`screen_wakelock.dart` holds `ScreenWakelockCounter`; `playback_session_policy.dart` holds the policy, with a library doc comment naming the spec path and saying why the rules are not on `Video`. The policy logs `[Playback] wakelock on` / `off` on its own acquire and release, and `[Playback] paused for background` when it pauses.

- [ ] **Step 5: Run the tests to verify they pass**

Run the Step 3 command. Expected: all pass. Then `./dev flutter analyze`: no issues.

- [ ] **Step 6: Commit**

```bash
git add player/pubspec.yaml player/pubspec.lock player/lib/core/player/screen_wakelock.dart player/lib/core/player/playback_session_policy.dart player/test/core/player/playback_session_policy_test.dart
direnv exec . git commit -F <msgfile>   # "feat(player): one per-player policy for the wakelock and background pause"
git show --stat HEAD
```

### Task 2: Wire the policy into `PlayerScreen`

**Files:**
- Modify: `player/lib/presentation/screens/player/player_screen.dart` (the `_player` writes at about lines 3134, 3243, 5907, 6341; the `Video(` at about 6577; the output resolution at about 3236)
- Modify: `player/docs/playback.md` (a short section saying where the wakelock and background pause live, and that `Video`'s copies are off)
- Test: `player/test/presentation/screens/player/player_screen_mac_surface_test.dart`

**Interfaces:**
- Consumes: `PlaybackSessionPolicy({required Player player})`, `ScreenWakelockCounter.shared`, `ScreenWakelockCounter({toggle})`, `held` from Task 1.
- Produces: `void _setPlayer(Player? player)` on `_PlayerScreenState`, the only writer of `_player`. It disposes the current policy, assigns `_player`, and creates a policy for a non-null player.

- [ ] **Step 1: Write the failing tests**

In `player_screen_mac_surface_test.dart`, in `setUp` replace `ScreenWakelockCounter.shared` with a counter over a recording toggle, restore it in `tearDown`.

```dart
testWidgets('surface playback holds the wakelock until the screen closes', ...)
  // surface path, fake opens with play: true -> counter.held
  // pump an empty widget to unmount the screen, settle -> !counter.held
testWidgets('the texture Video applies neither of its own playback rules', ...)
  // texture path (existing fallback setup): final video = tester.widget<Video>(find.byType(Video));
  // expect(video.wakelock, isFalse); expect(video.pauseUponEnteringBackgroundMode, isFalse);
testWidgets('a source switch keeps the screen awake', ...)
  // reuse the nextSourceDetachesOldHandleBeforeAttachingNew setup; after the switch settles: counter.held
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `./dev flutter test --concurrency=1 test/presentation/screens/player/player_screen_mac_surface_test.dart`
Expected: the three new tests FAIL (`held` false; `video.wakelock` true).

- [ ] **Step 3: Implement**

Add `PlaybackSessionPolicy? _sessionPolicy` and `_setPlayer`. Replace each `_player = ...` write with `_setPlayer(...)`. Pass `wakelock: false, pauseUponEnteringBackgroundMode: false` to `Video`. After `final videoOutput = ...`, log `[PlayerScreen] Video output: ${videoOutput.name} (failedEarlier=${_videoOutputFellBack})`. Write the `playback.md` section.

- [ ] **Step 4: Run the tests to verify they pass**

Run the Step 2 command, then the whole player screen directory: `./dev flutter test --concurrency=1 test/presentation/screens/player/`, then `./dev flutter analyze`. Expected: all pass, no issues.

- [ ] **Step 5: Commit**

```bash
git add player/lib/presentation/screens/player/player_screen.dart player/docs/playback.md player/test/presentation/screens/player/player_screen_mac_surface_test.dart
direnv exec . git commit -F <msgfile>   # "fix(player): keep the screen awake and pause on background on the mpv surface"
git show --stat HEAD
```

### Task 3: Whole-suite check

- [ ] **Step 1:** `./dev player test`. Expected: green. Any failure that names `Video`'s flags, `WakelockPlus`, or a lifecycle pause is this branch's; fix it in the owning file.
- [ ] **Step 2:** Manual checks from the spec's Testing section are for the person with the devices: iPhone past auto-lock and side-button lock; Windows HDR past the screensaver timeout. List them in the PR body.
