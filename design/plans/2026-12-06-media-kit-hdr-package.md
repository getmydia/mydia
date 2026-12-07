# media_kit_hdr Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move Mydia's HDR video output (the mpv surface plugins on macOS, iOS, Windows and Linux, their Dart binding, the HDR libmpv packaging and the playback session rules) into a standalone MIT repo `getmydia/media_kit_hdr`, then switch Mydia to consume it.

**Architecture:** One Flutter plugin package (`media_kit_hdr`: Dart API, shared Darwin Swift, Windows C++, Linux C++) plus three native-only libs packages, in a pub workspace with an example app. Phase A builds the new repo from a history-preserving extract of Mydia; phase B is a single clean-break Mydia PR that deletes the moved code and its runner wiring and keeps only Mydia's policy.

**Tech Stack:** Dart/Flutter, media_kit, wakelock_plus, Swift (AppKit/UIKit, Flutter plugin API, CocoaPods + SwiftPM), C++17 (Win32 + Flutter Windows plugin API; GTK3 + flutter_linux, Wayland, EGL, libmpv render API), CMake, GoogleTest, XCTest, GitHub Actions, git filter-repo.

**Spec:** `design/specs/2026-12-06-media-kit-hdr-package-design.md`

## Global Constraints

- Packages: `media_kit_hdr`, `media_kit_hdr_libs_macos`, `media_kit_hdr_libs_ios`, `media_kit_hdr_libs_windows`. No Linux libs package.
- `media_kit_hdr` depends only on `flutter`, `media_kit`, `wakelock_plus`. `media_kit_video` only in `example/`.
- License MIT for every package. First commit after the extract relicenses, citing Mydia (AGPL-3.0) and the sole author's relicense.
- Channels: method `media_kit_hdr/surface`; events `media_kit_hdr/surface/events`; platform view type `media_kit_hdr/surface-view`. Linux style class `media-kit-hdr-video`. Debug env var `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL`. Log prefix `[media_kit_hdr]`.
- The string "mydia" (any case) appears nowhere in the new repo's tracked files, history excepted.
- Platforms v1: macOS 12+, iOS 15+ (EDR from 16), Windows 10+, Linux on Wayland. Android, X11/XWayland and web report ineligible.
- Linux needs libmpv client API 2.7+ whose render API accepts `MPV_RENDER_PARAM_RENDERER` (gpu-next), and `wayland-protocols>=1.41` at build time.
- Timeouts unchanged: platform view or first rect 5 s, attach reply 5 s, output check 2 s (native), native detach wait 3 s, detach reply 7 s.
- `attach`, `awaitVideoOutput`, `detach` and `hdrSurfaceEligibility` never throw.
- No `dart:io` imported at the top level of `package:media_kit_hdr`.
- Mydia side: run git inside the devenv-loaded worktree; plain `git commit -F <file>`; verify each commit with `git show --stat`. No em dashes in prose. No real movie or TV titles in fixtures.
- Creating the GitHub repo is outward-facing: ask the user first. Publishing is approved by the user, to the verified publisher `mydia.dev` (https://pub.dev/publishers/mydia.dev/packages), once Task 13's device checks pass.
- Every package's pubspec sets `repository: https://github.com/getmydia/media_kit_hdr` (with the package's subdirectory as `issue_tracker`/path where pub supports it) and no `publish_to`.
- `git filter-repo` is not installed on this machine: run it as `nix shell nixpkgs#git-filter-repo -c git filter-repo ...`.

## Review Focus

1. **App also depends on the stock libmpv** (`media_kit_libs_video` or `media_kit_libs_macos_video` alongside the HDR libs): the build must fail with a message naming both packages, never link two `Mpv.framework`s. Pinned by Task 10's guard test.
2. **Plugin missing or failing at runtime** (forgotten `pod install`, web, a plugin exception): `hdrSurfaceEligibility()` returns `eligible: false` with a reason and `attach` returns `unavailable`; nothing throws into the app. Pinned in Task 3 and Task 4.
3. **`HdrVideo` re-parented between layouts** (loading to playing, the global key moving it): the native view is not recreated, the output stays attached, and the widget's own `PlaybackSessionPolicy` keeps the wakelock held throughout. Pinned in Task 6.
4. **Linux surface lost while the attach is in flight**: `attach` returns `lost`, `detach` afterwards leaves mpv alone, so a texture fallback keeps its video. Pinned in Task 4.
5. **Linux plugin used before the toplevel is realized** (an app calling `eligibility` early, or registering plugins before realize): the probe defers until the `wl_surface` exists and answers, never crashes. Pinned in Task 9.

---

## Phase 0: Baseline and spike

### Task 0: Re-check the baseline

**Files:**
- Modify: `design/specs/2026-12-06-media-kit-hdr-package-design.md` (Baseline section, only if drift is found)

- [ ] **Step 1: Confirm #1590 and #1592 merged.** Run: `gh pr view 1590 --repo getmydia/mydia --json state,mergeCommit` and the same for 1592. Expected: both `MERGED`. If either is open, stop and tell the user; nothing below starts before both merge.
- [ ] **Step 2: Update the Mydia worktree.** `git fetch origin && git rebase origin/master` on the plan branch.
- [ ] **Step 3: Diff the reconciled surface code against the spec.** Read on `origin/master`: `player/lib/core/player/{mpv_surface_channel,surface_attach_options,playback_session_policy,screen_wakelock}.dart`, `player/lib/presentation/widgets/video_surface/player_video_surface.dart`, `player/linux/runner/mpv_surface/mpv_surface_plugin.h`, `player/windows/runner/mpv_surface/mpv_surface_plugin.h`. Check every method and type in the spec's "Public API" maps to one there (Windows and Linux reconciled into one `MpvSurface`). Record any drift as edits to the spec, committed as `docs(design): rebase the media_kit_hdr spec on master`.
- [ ] **Step 4: Run `get_risk`** (Repowise) with `targets` set to the files in Step 3; note any `bug_magnet` file in the spec's Baseline section.

### Task 1: Spike the plugin-shape risks (throwaway)

Answers the spec's six "Risks, checked first". Code here is thrown away; only the findings are kept.

**Files:**
- Create (throwaway): `~/scratch/media_kit_hdr_spike/` (a `flutter create --template=plugin --platforms=macos,ios,windows,linux` package plus its example)
- Modify: `design/specs/2026-12-06-media-kit-hdr-package-design.md` (new "Spike findings" section)

- [ ] **Step 1: macOS/iOS registration.** Copy `darwin/MpvSurface/*` and the `+macOS`/`+iOS` files into the spike plugin with `sharedDarwinSource: true`; register through `register(with:)`. Check: the host view's `window` is non-nil by the first `attach`; iOS background notifications arrive without `AppDelegate` holding the plugin. Expected: the spike example attaches and plays an HDR clip on a Mac.
- [ ] **Step 2: Darwin podspec and `Package.swift` side by side.** Build the spike example with SwiftPM enabled (`flutter config --enable-swift-package-manager`) and disabled. Expected: both build.
- [ ] **Step 3: Windows window-proc delegate.** Port `HandleTopLevelMessage`/`Shutdown` into the spike plugin through `RegisterTopLevelWindowProcDelegate`, top-level HWND via `GetAncestor(view, GA_ROOT)`. Expected: the host window follows move, resize, minimize and topmost changes, and closing the window mid-playback exits cleanly.
- [ ] **Step 4: Linux realize order and CSS.** Port the Linux plugin; register through `fl_register_plugins`; take the view from `fl_plugin_registrar_get_view`. Install a `GtkCssProvider` for `window.media-kit-hdr-video { background-color: transparent; }` at `GTK_STYLE_PROVIDER_PRIORITY_APPLICATION + 1`, and in the spike example also install Mydia's `kFrameCss` (copy from `player/linux/runner/my_application.cc`). Expected: with the class on, the window background reads transparent and the video shows under the UI on a colour-managed Wayland desktop.
- [ ] **Step 5: wayland-protocols on CI.** In a scratch GitHub Actions run on `ubuntu-24.04`, try installing wayland-protocols 1.48 from source (meson, prefix `/usr/local`) and `pkg-config --modversion wayland-protocols`. Expected: `1.48`. Record the exact install commands.
- [ ] **Step 6: Duplicate-libmpv guard reachability.** In the spike example, add both `media_kit_libs_macos_video` and a stub `media_kit_hdr_libs_macos`. Check the stub's podspec can see `macos/Flutter/ephemeral/.symlinks/plugins/media_kit_libs_macos_video` at evaluation. Same on Windows with the stock target name in CMake. Record the paths that worked.
- [ ] **Step 7: Mydia web build.** In the Mydia worktree, add `wakelock_plus` and the spike plugin (path dep) to `player/pubspec.yaml`, run `./dev flutter build web`. Expected: success. Revert.
- [ ] **Step 8: Write findings** into a "Spike findings" section of the spec, one paragraph per step, and commit `docs(design): media_kit_hdr spike findings`. Any finding that contradicts the spec gets the spec edited and the user told before Phase A.

---

## Phase A: the new repo `getmydia/media_kit_hdr`

### Task 2: Extract history, relicense, scaffold the workspace

**Files:**
- Create: repo root `pubspec.yaml` (workspace), `LICENSE` (MIT), `README.md`, `analysis_options.yaml`, `.gitignore`
- Create: `packages/media_kit_hdr/{pubspec.yaml,lib/media_kit_hdr.dart,CHANGELOG.md,LICENSE}`
- Create: `example/` (`flutter create --platforms=macos,ios,windows,linux,android,web`)

- [ ] **Step 1: Ask the user** to confirm creating `getmydia/media_kit_hdr` (public). Wait.
- [ ] **Step 2: Extract.** Fresh clone of Mydia at the Task 0 commit; `git filter-repo` keeping exactly: `player/darwin/`, `player/macos/Runner/MpvSurface/`, `player/ios/Runner/MpvSurface/`, `player/macos/RunnerTests/MpvSurfacePluginMacOSTests.swift`, `player/ios/RunnerTests/MpvSurfacePluginIOSTests.swift`, `player/windows/runner/mpv_surface/`, `player/windows/runner/tests/`, `player/linux/runner/mpv_surface/`, `player/lib/core/player/{mpv_surface_channel,surface_attach_options,playback_session_policy,screen_wakelock}.dart`, `player/lib/presentation/widgets/video_surface/player_video_surface.dart`, `player/test/core/player/{mpv_surface_channel,surface_attach_options,playback_session_policy}_test.dart`, `player/test/presentation/widgets/video_surface/{mpv_surface_binding,player_video_surface}_test.dart`, `player/packages/media_kit_libs_{macos,ios,windows}_video_hdr/`. Expected: `git log --oneline | wc -l` well above 40, every commit touching only those paths.
- [ ] **Step 3: Relicense commit.** Add MIT `LICENSE` (copyright Alexandre Rosenfeld). Commit message body: "This code was written for Mydia (AGPL-3.0) by its sole author, who relicenses it here under MIT."
- [ ] **Step 4: Scaffold.** `git mv` files into the workspace layout (Dart into `packages/media_kit_hdr/lib/src/`, tests into `packages/media_kit_hdr/test/`, libs packages into `packages/media_kit_hdr_libs_*`; native moves happen in Tasks 7 to 9). Root `pubspec.yaml`: `workspace: [packages/media_kit_hdr, packages/media_kit_hdr_libs_macos, packages/media_kit_hdr_libs_ios, packages/media_kit_hdr_libs_windows, example]`. `packages/media_kit_hdr/pubspec.yaml`: `flutter.plugin.platforms` with `macos` and `ios` (`pluginClass: MediaKitHdrPlugin`, `sharedDarwinSource: true`), `windows` (`pluginClass: MediaKitHdrPluginCApi`), `linux` (`pluginClass: MediaKitHdrPlugin`); dependencies `media_kit: ^1.2.6`, `wakelock_plus: ^1.8.2`.
- [ ] **Step 5: Push** `main` with the extract history. Commit the scaffold as `chore: workspace layout`.

### Task 3: Channel, types, attach options, eligibility

**Files:**
- Create: `packages/media_kit_hdr/lib/src/surface_platform.dart` (from `mpv_surface_channel.dart`)
- Create: `packages/media_kit_hdr/lib/src/attach_options.dart` (from `surface_attach_options.dart`)
- Create: `packages/media_kit_hdr/lib/src/eligibility.dart`
- Modify: `packages/media_kit_hdr/lib/media_kit_hdr.dart` (exports)
- Test: `packages/media_kit_hdr/test/surface_platform_test.dart`, `attach_options_test.dart`, `eligibility_test.dart`

**Interfaces:**
- Produces:
  - `abstract interface class HdrSurfacePlatform` with `attach(int handle, int viewId, {Rect? rect, double? devicePixelRatio})`, `setRect(int handle, Rect rect, double devicePixelRatio)`, `Future<HdrOutputStart> awaitVideoOutput(int handle)`, `setOption(int handle, String name, String value)`, `detach(int handle)`, `Future<HdrEligibility> eligibility()`, `Future<HdrAppliedTarget?> appliedTarget(int handle)`, `Stream<HdrDisplayInfo> get display`, `Stream<int> get surfaceLost`. Internal (`lib/src`, not exported); `HdrSurfaceChannel implements HdrSurfacePlatform`.
  - Exported: `HdrDisplayInfo`, `HdrAppliedTarget`, `HdrEligibility`, `HdrIneligibleReason`, `HdrOutputStart`, `HdrVideoFit`, `defaultHdrAttachOptions({TargetPlatform? platform})`, `Future<HdrEligibility> hdrSurfaceEligibility()`; internal helpers `colorspaceHintFor(String? gamma)`, `panscanFor(HdrVideoFit)`, `const hdrSurfaceViewType = 'media_kit_hdr/surface-view'`, `bool surfaceUsesPlatformView(TargetPlatform)`.
  - Error code constants: `attachRefusedCode = 'attach-failed'`, `hostFailedCode = 'host-failed'`, `windowGoneCode = 'window-gone'`.
- Every platform answers the `eligibility` method natively (Tasks 7 to 9): reply `{eligible: bool, reason: String?}`; reason strings are the `HdrIneligibleReason` names. `osTooOld` only for iOS below 16; macOS and Windows always answer eligible.

- [ ] **Step 1: Port the moved tests** to the new names and channel strings. Add:
  - `test('eligibility is ineligible, not a throw, when the plugin is missing')`: mock no handler on `media_kit_hdr/surface`; expect `HdrEligibility(eligible: false, reason: HdrIneligibleReason.unsupportedPlatform)`.
  - `test('eligibility on web and android is unsupportedPlatform without a channel call')` with `debugDefaultTargetPlatformOverride = TargetPlatform.android`.
  - `test('eligibility maps each reason name')` for `notWayland`, `noColorManagement`, `no10BitEgl`, `rendererUnavailable`, `osTooOld`.
  - `test('display and surfaceLost share one event subscription')` (carried from the Linux channel test).
- [ ] **Step 2: Run** `flutter test packages/media_kit_hdr/test`. Expected: FAIL (missing symbols).
- [ ] **Step 3: Implement** by renaming the moved code; `hdrSurfaceEligibility()` caches its first answer per process and catches every exception into `eligible: false`. Remove the Riverpod provider and every Mydia import.
- [ ] **Step 4: Run** the tests and `dart analyze packages/media_kit_hdr`. Expected: PASS, no issues. `grep -ri mydia packages/media_kit_hdr/lib` prints nothing.
- [ ] **Step 5: Commit** `feat: surface channel, attach options and eligibility`.

### Task 4: `HdrVideoController`

**Files:**
- Create: `packages/media_kit_hdr/lib/src/controller.dart` (from `MpvSurfaceBinding` in `player_video_surface.dart`)
- Test: `packages/media_kit_hdr/test/controller_test.dart` (from `mpv_surface_binding_test.dart`)

**Interfaces:**
- Consumes: Task 3's `HdrSurfacePlatform` and helpers.
- Produces: `HdrVideoController(Player player, {List<(String, String)>? attachOptions, @visibleForTesting HdrSurfacePlatform? platform})`; members exactly as the spec's Public API (`attach`, `awaitVideoOutput`, `lost`, `isLost`, `setFit`, `setOption`, `appliedTarget`, `detach`, `display`); `enum HdrAttachResult { attached, refused, unavailable, lost, cancelled }`. Package-private for the widget: `GlobalKey get viewKey`, `void onViewCreated(int id)`, `void onRect(Rect rect, double devicePixelRatio)`.

- [ ] **Step 1: Port the binding tests**, then add:
  - `test('attach returns lost when surfaceLost for the handle arrives before the attach reply')`: fake holds the attach future, emits `surfaceLost(handle)`, then completes; expect `HdrAttachResult.lost`.
  - `test('detach after lost sends no detach to the platform')`: expect the fake recorded zero `detach` calls.
  - `test('attach returns unavailable on MissingPluginException and on window-gone')`.
  - `test('colorspace hint follows gamma: pq -> yes, bt.1886 -> no, auto ignored')`, asserting the `setOption('target-colorspace-hint', ...)` sequence.
  - `test('attachOptions override is sent verbatim')`.
- [ ] **Step 2: Run** `flutter test packages/media_kit_hdr/test/controller_test.dart`. Expected: FAIL.
- [ ] **Step 3: Implement** by moving `MpvSurfaceBinding` with its Linux rect and lost-surface handling; it no longer owns a subtitle controller.
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat: HdrVideoController`.

### Task 5: Playback session rules

**Files:**
- Create: `packages/media_kit_hdr/lib/src/playback_session_policy.dart`, `lib/src/screen_wakelock.dart` (from Mydia)
- Test: `packages/media_kit_hdr/test/playback_session_policy_test.dart` (from Mydia)

**Interfaces:**
- Produces (exported): `PlaybackSessionPolicy({required Player player, bool holdWakelock = true, bool pauseOnBackground = true, ScreenWakelockCounter? wakelock})` with `handleLifecycle(AppLifecycleState)` and `dispose()`; `ScreenWakelockCounter({Future<void> Function(bool enable)? toggle})` with `static ScreenWakelockCounter shared`, `acquire()`, `release()`, `bool get held`.

- [ ] **Step 1: Port the tests**, then add `test('holdWakelock false never acquires')` and `test('pauseOnBackground false never pauses on paused or detached')`.
- [ ] **Step 2: Run.** Expected: the two new tests FAIL.
- [ ] **Step 3: Implement** the two flags; log prefix `[media_kit_hdr]`.
- [ ] **Step 4: Run.** Expected: PASS.
- [ ] **Step 5: Commit** `feat: playback session policy`.

### Task 6: `HdrVideo` widget

**Files:**
- Create: `packages/media_kit_hdr/lib/src/hdr_video.dart`
- Test: `packages/media_kit_hdr/test/hdr_video_test.dart` (surface parts of `player_video_surface_test.dart`)

**Interfaces:**
- Consumes: Task 4's controller (`viewKey`, `onViewCreated`, `onRect`, `setFit`), Task 5's policy.
- Produces: `HdrVideo({Key? key, required HdrVideoController controller, HdrVideoFit fit = HdrVideoFit.contain, bool wakelock = true, bool pauseUponEnteringBackgroundMode = true})`.

- [ ] **Step 1: Write tests:**
  - `testWidgets('macOS builds an AppKitView of media_kit_hdr/surface-view, iOS a UiKitView, on black')`.
  - `testWidgets('Windows and Linux build a transparent box with no platform view')`.
  - `testWidgets('Linux reports the global rect and dpr after layout, and again only when it moves')`.
  - `testWidgets('fit change calls setFit')`.
  - `testWidgets('wakelock and pause flags false create no policy')` (inject a `ScreenWakelockCounter` with a recording toggle via a `@visibleForTesting` static).
  - `testWidgets('re-parenting via the controller key keeps one view and keeps the wakelock held')`: move the widget between two parents in one pump; assert `onViewCreated` fired once and the counter's `held` stayed true with no `false` toggle recorded. (Review Focus 3.)
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.** The policy is created in `initState` (when either flag is on) and disposed in `dispose`; a `GlobalKey` re-parent keeps the `State`, so it survives the move.
- [ ] **Step 4: Run** all package tests and `dart analyze`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: HdrVideo widget`.

### Task 7: Darwin plugin

**Files:**
- Move: `player/darwin/MpvSurface/*`, `player/{macos,ios}/Runner/MpvSurface/*` into `packages/media_kit_hdr/darwin/media_kit_hdr/Sources/media_kit_hdr/` (SwiftPM layout; podspec points at the same sources)
- Create: `packages/media_kit_hdr/darwin/media_kit_hdr.podspec`, `darwin/media_kit_hdr/Package.swift`, `Sources/media_kit_hdr/MediaKitHdrPlugin.swift`
- Move tests: `player/darwin/RunnerTests/*`, `MpvSurfacePluginMacOSTests.swift`, `MpvSurfacePluginIOSTests.swift` into `example/macos/RunnerTests/` and `example/ios/RunnerTests/` (shared files referenced from both)

**Interfaces:**
- Consumes: channel names and method contract from Task 3 (adds `eligibility`: macOS `#available(macOS 12, *)`, iOS `#available(iOS 16, *)` (the package's iOS 15 floor still builds, but answers `osTooOld`), else `osTooOld`).
- Produces: `MediaKitHdrPlugin: NSObject, FlutterPlugin` whose `register(with:)` creates the existing core with the platform extension; no app code needed.

- [ ] **Step 1: Port the XCTests** to the new names; add `testEligibilityAnswersEligibleOnSupportedOS` and, on macOS, `testDisplayEventsUseHostViewWindow` (a host view in a test window emits that window's screen).
- [ ] **Step 2: Run** `xcodebuild test` for `example/macos` and `example/ios` (simulator). Expected: FAIL to compile.
- [ ] **Step 3: Implement** per the Task 1 findings: window from `MpvHostView.window`, `BackgroundSuspension` subscribing to `UIApplication` notifications, channel and view-type renames, `[media_kit_hdr]` log prefix.
- [ ] **Step 4: Run** both `xcodebuild test`s, and build the example with SwiftPM on and off. Expected: PASS, both builds succeed.
- [ ] **Step 5: Commit** `feat(darwin): surface plugin`.

### Task 8: Windows plugin

**Files:**
- Move: `player/windows/runner/mpv_surface/*` into `packages/media_kit_hdr/windows/src/`; tests into `packages/media_kit_hdr/windows/test/`
- Create: `packages/media_kit_hdr/windows/{CMakeLists.txt,media_kit_hdr_plugin_c_api.cpp,include/media_kit_hdr/media_kit_hdr_plugin_c_api.h}`

**Interfaces:**
- Produces: `MediaKitHdrPluginCApiRegisterWithRegistrar(FlutterDesktopPluginRegistrarRef)`; the plugin registers a top-level window-proc delegate, handles `WM_WINDOWPOSCHANGED` (z-order, topmost) and `WM_DESTROY` (the old `Shutdown()`), and resolves the top-level HWND with `GetAncestor(view_hwnd, GA_ROOT)` lazily on first use (at registration the view is still under `HWND_MESSAGE`); the reply queue posts to the resolved window. `eligibility` answers eligible on Windows 10+ (`IsWindows10OrGreater`), else `osTooOld`. CMake option `MEDIA_KIT_HDR_BUILD_TESTS` (default OFF) builds the GoogleTest suite, which still configures standalone (`cmake -S windows/test`).

- [ ] **Step 1: Port the five GoogleTest files**; add `TEST(Teardown, DestroyKeepsTimedOutHostAlive)` on the teardown helper extracted from `Shutdown()`.
- [ ] **Step 2: Run** `cmake -S packages/media_kit_hdr/windows/test -B build && cmake --build build && ctest --test-dir build`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** per the Task 1 findings; rename channels and logs.
- [ ] **Step 4: Run** the ctests and `flutter build windows` in `example/`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(windows): surface plugin`.

### Task 9: Linux plugin

**Files:**
- Move: `player/linux/runner/mpv_surface/*` into `packages/media_kit_hdr/linux/src/`; `test/` into `packages/media_kit_hdr/linux/test/`
- Create: `packages/media_kit_hdr/linux/{CMakeLists.txt,media_kit_hdr_plugin.cc,include/media_kit_hdr/media_kit_hdr_plugin.h}`

**Interfaces:**
- Produces: `media_kit_hdr_plugin_register_with_registrar(FlPluginRegistrar*)`. View via `fl_plugin_registrar_get_view`; toplevel via `gtk_widget_get_toplevel`; the `wl_surface`, display probe and subsurface parent are resolved lazily on the first `eligibility` or `attach` (waiting for the toplevel's `realize` signal if needed); teardown on the toplevel's `destroy`; plugin lifetime tied to a weak reference on the `FlView` (the registrar is released right after registration). Own `GtkCssProvider` at `GTK_STYLE_PROVIDER_PRIORITY_APPLICATION + 1` (or whatever Task 1 Step 4 found), class `media-kit-hdr-video`. `eligibility` reply adds `rendererUnavailable` when the gpu-next probe fails. Env var `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL` (debug builds only). CMake: pkg-config `wayland-client wayland-egl egl mpv`, `wayland-protocols>=1.41`, `wayland-scanner` generation of color-management-v1, `cxx_std_17`, ctests under `BUILD_TESTING`.

- [ ] **Step 1: Port `color_target_test` and `output_description_test`.** Add an example integration test `example/integration_test/linux_early_eligibility_test.dart`: `testWidgets('eligibility called before the first frame answers')` calling `hdrSurfaceEligibility()` in `main()` before `runApp`; expect a non-throwing answer within 5 s. (Review Focus 5.)
- [ ] **Step 2: Run** `cmake -S packages/media_kit_hdr/linux -B build -DBUILD_TESTING=ON && cmake --build build && ctest --test-dir build`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** per the Task 1 findings.
- [ ] **Step 4: Run** the ctests, `flutter build linux` in `example/`, and on a colour-managed Wayland desktop `flutter test integration_test -d linux`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(linux): surface plugin`.

### Task 10: Libs packages with the duplicate guard

**Files:**
- Move: `player/packages/media_kit_libs_{macos,ios,windows}_video_hdr/` into `packages/media_kit_hdr_libs_{macos,ios,windows}/`
- Modify: each `pubspec.yaml` (new name, MIT, no `media_kit_libs_*` name), podspecs renamed `media_kit_hdr_libs_macos.podspec` / `media_kit_hdr_libs_ios.podspec`, `windows/CMakeLists.txt`
- Test: `.github/scripts/duplicate_libmpv_guard.sh`

- [ ] **Step 1: Write the guard test script**: builds a throwaway copy of `example/` with `media_kit_libs_video` added, on the current OS; asserts a non-zero exit and that the output contains `media_kit_hdr_libs_` and `media_kit_libs_`. (Review Focus 1.)
- [ ] **Step 2: Run it.** Expected: FAIL (the build succeeds or fails at link time without the message).
- [ ] **Step 3: Implement** the guards per the spec's Spike findings: Apple podspecs read `.flutter-plugins-dependencies` (fallback `File.expand_path('../../media_kit_libs_<platform>_video', __dir__)`); Windows CMake checks `media_kit_libs_windows_video IN_LIST FLUTTER_PLUGIN_LIST`. Confirm the Apple guard under a real `pod install` on a Mac. Message: `media_kit_hdr_libs_<platform> and media_kit_libs_<platform>_video both ship libmpv; depend on only one (see the media_kit_hdr README).`
- [ ] **Step 4: Run** the guard script, then the normal example builds. Expected: guard PASS, example builds PASS.
- [ ] **Step 5: Commit** `feat: HDR libmpv packages with a duplicate guard`.

### Task 11: Example app and docs

**Files:**
- Modify: `example/lib/main.dart`, `example/pubspec.yaml`
- Create: `packages/media_kit_hdr/README.md`, `packages/media_kit_hdr/doc/{darwin,windows,linux}.md`, `RELEASING.md`, each libs package `README.md`

- [ ] **Step 1: Example.** Opens a file picked by path argument or a field; `hdrSurfaceEligibility()` then `HdrVideo` + controller, with the fallback pattern from the spec (fall back to `Video` on anything but `started`, or on `lost`); shows `display` headroom and, on Linux, `appliedTarget()`. Example depends on `media_kit_libs_android_video`, `media_kit_libs_linux` and the three HDR libs packages, not `media_kit_libs_video`.
- [ ] **Step 2: Docs.** README: install per platform, the duplicate-libmpv rule, Linux libmpv requirement (client API 2.7, gpu-next render API), transparent route on Windows and Linux, the attach/await/fallback/detach-before-dispose lifecycle, the playback session rules and when to turn the widget's flags off, `ScreenWakelockCounter.shared`. Platform docs: the native mechanics moved from Mydia's `player/docs/playback.md` sections "The surface path", "The Windows surface", the Linux surface section and "The libmpv build" (EDR commit tick, `hitTest`, blur-behind, z-order, subsurface, colour targets and retagging). `RELEASING.md`: the libmpv bump steps, the Apple EDR smoke step, and the four manual device checks from the spec's Verification.
- [ ] **Step 3: Check.** `grep -rniI mydia --exclude-dir=.git .` finds only `github.com/get…` URLs. `flutter build` of the example on the current host succeeds.
- [ ] **Step 4: Commit** `docs: README, platform docs, example, releasing`.

### Task 12: CI

**Files:**
- Create: `.github/workflows/ci.yml`

- [ ] **Step 1: Jobs:** `dart` (ubuntu: `dart analyze`, `flutter test packages/media_kit_hdr`), `macos` (example build + `xcodebuild test`, SwiftPM on and off), `ios` (simulator build + `xcodebuild test`), `windows` (GoogleTest + example build), `linux` on `ubuntu-24.04` (`apt-get install wayland-protocols`, 1.45; ctests, example build), `guard` (Task 10 script on macOS and Windows), `no-mydia` (no case-insensitive match for the app's name outside `.git` and build output, except `github.com/get…` URLs; the job spells the name in two parts so it does not match itself).
- [ ] **Step 2: Push a branch, open a PR.** Expected: all jobs green. Fix and re-push until they are.
- [ ] **Step 3: Merge** to `main`.

### Task 13: Device checks and first publish to `mydia.dev`

pub.dev creates a new package under the uploading user's account; only an
existing package can be transferred to a publisher, and automated publishing
from GitHub Actions can only be enabled on an existing package. So 0.1.0 goes
out by hand, then every later release goes out from CI.

**Files:**
- Create: `.github/workflows/publish.yml`

- [ ] **Step 1: Manual checks** from `RELEASING.md` with the example: EDR Mac (headroom above 1.2 on a PQ clip), iOS 16+ device, Windows HDR display, colour-managed Wayland desktop in HDR mode (tagged bt.2020/PQ; retags when HDR is toggled mid-playback). Record results in the release PR. Any failure stops the publish.
- [ ] **Step 2: Dry run.** `dart pub publish --dry-run` in each of the four package directories. Expected: `Package has 0 warnings.` for each.
- [ ] **Step 3: Log in.** No pub credentials exist on this machine (`~/.config/dart/pub-credentials.json` is absent). Run `dart pub login`; it prints a Google OAuth URL that the user (an admin of `mydia.dev`) must open and approve. Wait for them.
- [ ] **Step 4: Publish 0.1.0** in dependency order: `media_kit_hdr_libs_macos`, `media_kit_hdr_libs_ios`, `media_kit_hdr_libs_windows`, then `media_kit_hdr`, each with `dart pub publish --force`. Tag `v0.1.0`.
- [ ] **Step 5: Transfer to the publisher.** pub.dev has no CLI for this: the user opens `https://pub.dev/packages/<name>/admin` for each of the four packages and chooses "Transfer to publisher" `mydia.dev`. Verify with `curl -s https://pub.dev/api/packages/<name>/publisher` returning `{"publisherId":"mydia.dev"}` for all four.
- [ ] **Step 6: Automated publishing.** On each package's admin page the user enables "Automated publishing" from GitHub Actions: repository `getmydia/media_kit_hdr`, tag pattern `<name>-v{{version}}`, environment `pub.dev`. Add `.github/workflows/publish.yml`: on tag push matching `*-v[0-9]+.[0-9]+.[0-9]+*`, in environment `pub.dev`, `permissions: id-token: write`, run `dart pub publish --force` in the directory named by the tag prefix, using `dart-lang/setup-dart`'s reusable publish workflow. Document the release flow in `RELEASING.md`. Commit `ci: publish from tags`.
- [ ] **Step 7: Check the listing.** `https://pub.dev/publishers/mydia.dev/packages` lists all four; each package page shows the verified publisher badge, MIT, and the platforms macOS, iOS, Windows, Linux for `media_kit_hdr`.

---

## Phase B: Mydia migration (one PR)

Branch `feat/player-media-kit-hdr` from `origin/master` in a Mydia worktree.

### Task 14: Swap dependencies

**Files:**
- Modify: `player/pubspec.yaml`, `player/pubspec.lock`, `player/pubspec.lock.json`
- Delete: `player/packages/media_kit_libs_{macos,ios,windows}_video_hdr/`

- [ ] **Step 1:** Remove `media_kit_libs_video` and the three `dependency_overrides`; add `media_kit_libs_android_video`, `media_kit_libs_linux`, `media_kit_hdr`, `media_kit_hdr_libs_macos`, `media_kit_hdr_libs_ios`, `media_kit_hdr_libs_windows` (git ref to `main` of `getmydia/media_kit_hdr` until Task 18). Keep the `media_kit_video` override (Linux EGL patch). Drop the direct `wakelock_plus` dependency if nothing in `player/lib` imports it after Task 15.
- [ ] **Step 2:** `./dev flutter pub get`; regenerate `pubspec.lock.json` the way `nix/ci/player.nix` expects (see `player/docs/workflow.md`).
- [ ] **Step 3:** Commit with Task 15 (the tree does not compile between them).

### Task 15: Dart migration

**Files:**
- Delete: `player/lib/core/player/{mpv_surface_channel,surface_attach_options,playback_session_policy,screen_wakelock}.dart`, `player/test/core/player/{mpv_surface_channel,surface_attach_options,playback_session_policy}_test.dart`, `player/test/presentation/widgets/video_surface/mpv_surface_binding_test.dart`
- Modify: `player/lib/presentation/widgets/video_surface/player_video_surface.dart` (thin wrapper), `player/lib/presentation/screens/player/player_screen.dart`, `player/lib/core/player/{video_output,video_output_config,surface_hdr_claims,hdr_tonemap_native}.dart`, `player/lib/presentation/screens/settings/diagnostics_screen.dart`, `player/lib/presentation/screens/player/stats_context_builder.dart`
- Test: `player/test/presentation/widgets/video_surface/player_video_surface_test.dart`, `player/test/presentation/screens/player/player_screen_mac_surface_test.dart`, other tests that referenced the moved types

**Interfaces:**
- Consumes: the package's public API (Tasks 3 to 6).
- Mydia keeps: `bool surfaceAttachFailureRecords(HdrAttachResult outcome, TargetPlatform platform)` (records on `refused` on Windows and Linux, and on `awaitVideoOutput` `failed`, as today), `surfaceEligibilityProvider` as `FutureProvider<HdrEligibility>` over `hdrSurfaceEligibility()`; `PlayerVideoSurface({required HdrVideoController controller, required VideoScaling scaling, required SubtitleSize subtitleSize, chrome, overlay})` stacking `HdrVideo(wakelock: false, pauseUponEnteringBackgroundMode: false)`, `MydiaSubtitleView`, chrome. `VideoScaling` maps to `HdrVideoFit` (`fit -> contain`, `fill -> cover`).

- [ ] **Step 1: Update tests first**: `player_screen_mac_surface_test.dart` asserts the screen holds one package `PlaybackSessionPolicy` per player (wakelock held until close; re-acquired on source switch) and that both `HdrVideo` and `Video` get both flags false; `lost` triggers the texture fallback without recording; existing fallback and failure-marker tests compile against `HdrAttachResult`/`HdrOutputStart`.
- [ ] **Step 2: Run** `./dev flutter test --concurrency=1 test/presentation/screens/player test/presentation/widgets/video_surface test/core/player`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the migration; `PlayerScreen._setPlayer` constructs `PlaybackSessionPolicy(player: player)` from the package.
- [ ] **Step 4: Run** the same tests, then `./dev player test` and `./dev flutter analyze`. Expected: PASS, no issues.
- [ ] **Step 5: Commit** Tasks 14 and 15 together: `refactor(player): consume media_kit_hdr`. Verify with `git show --stat`.

### Task 16: Delete native code and runner wiring

**Files:**
- Delete: `player/darwin/`, `player/{macos,ios}/Runner/MpvSurface/`, `player/macos/RunnerTests/MpvSurfacePluginMacOSTests.swift`, `player/ios/RunnerTests/MpvSurfacePluginIOSTests.swift`, `player/windows/runner/mpv_surface/`, `player/windows/runner/tests/`, `player/linux/runner/mpv_surface/`
- Modify: `player/macos/Runner/MainFlutterWindow.swift`, `player/ios/Runner/AppDelegate.swift`, both `project.pbxproj`, `player/windows/runner/{flutter_window.cpp,flutter_window.h,CMakeLists.txt}`, `player/windows/CMakeLists.txt` (drop `MYDIA_RUNNER_TESTS`), `player/linux/runner/{my_application.cc,CMakeLists.txt}`, `player/linux/CMakeLists.txt` (drop `enable_testing` if unused), `.github/workflows/ci-player.yml` (remove `test-windows-native`; `test-macos-native`/`test-ios-native` keep running the remaining RunnerTests), `player/integration_test/linux_surface_test.dart` (env var `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL`), `nix/ci/player.nix` (keep Wayland/EGL/wayland-protocols inputs for `player-linux`)

- [ ] **Step 1: Delete and unwire.** Remove the `mpvSurface`/`mpvSurfacePlugin` members and registration, `HandleTopLevelMessage`/`Shutdown` forwarding, `MpvSurfacePluginRegister`/`Free`, the `mydia-video` CSS rule, the surface sources, protocol generation, `PkgConfig::MPV_SURFACE_DEPS` and ctests.
- [ ] **Step 2: Check nothing references them.** `git grep -n "MpvSurface\|mpv_surface\|mydia-video\|MYDIA_FORCE_SURFACE_FAIL\|MYDIA_RUNNER_TESTS" player .github nix` prints only docs handled in Task 17.
- [ ] **Step 3: Build** `./dev player macos build`, the Windows build via CI, `nix build .#checks.x86_64-linux.player-linux`, `./dev player flatpak build`. Expected: all succeed; the generated registrants list `media_kit_hdr`.
- [ ] **Step 4: Commit** `refactor(player): drop the in-tree mpv surface plugins`. Verify with `git show --stat`.

### Task 17: Docs

**Files:**
- Modify: `player/docs/playback.md`, `player/docs/packaging.md`, `player/CLAUDE.md` if it names moved files

- [ ] **Step 1:** In `playback.md`, cut the native mechanics from the macOS, Windows and Linux surface sections and "The libmpv build" down to Mydia's policy (path choice, legacy switch, failure marker, fallback, claims, stats rows, session policy ownership) plus a link to the package README. In `packaging.md`, replace the Windows libmpv section with a link to `media_kit_hdr_libs_windows`; keep the Linux mpv pin.
- [ ] **Step 2:** `git grep -n "darwin/MpvSurface\|runner/mpv_surface\|media_kit_libs_.*_video_hdr" player/docs player/CLAUDE.md CLAUDE.md` prints nothing.
- [ ] **Step 3: Commit** `docs(player): point the HDR surface docs at media_kit_hdr`.

### Task 18: Verify, pin to pub.dev, open the PR

- [ ] **Step 1:** Switch the git-ref deps to `^0.1.0`; `./dev flutter pub get`; regenerate `pubspec.lock.json`; commit `build(player): media_kit_hdr 0.1.0 from pub.dev`.
- [ ] **Step 2:** `get_risk` (Repowise) with `changed_files` from `git diff --name-only origin/master...`; address `missing_cochanges` or note why they do not apply.
- [ ] **Step 3:** `./dev mix precommit` (in chunks if it outruns the Bash timeout) and `./dev player test`. Expected: PASS.
- [ ] **Step 4: Device checks** against real Mydia playback, per the spec's Verification: EDR Mac, iOS 16+ device, Windows HDR display, colour-managed Wayland desktop; `integration_test/windows_libmpv_test.dart` and `integration_test/linux_surface_test.dart` (with and without `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL=1`); texture fallback through the legacy switch; stats HDR, Color and Display rows; #1592's checks (iPhone stays awake past auto-lock, locking pauses, locking before the first frame plays no audio; Windows screensaver does not start mid-playback).
- [ ] **Step 5:** Push and open the PR (not draft) with the device-check table; babysit CI and CodeRabbit to merge.
