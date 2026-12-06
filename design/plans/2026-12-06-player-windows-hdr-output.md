# Windows HDR Output Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On Windows, play every file through mpv gpu-next on d3d11 in a host
window behind a transparent Flutter window, so HDR files show as HDR on an HDR
display, with the texture path as the fallback.

**Architecture:** A local `media_kit_libs_windows_video` override ships a
current libmpv. A runner plugin (`windows/runner/mpv_surface/`) implements the
existing `mydia/mpv-surface` channels: it owns an input-transparent host window
kept behind the Flutter window, makes the Flutter window transparent while
attached, and writes mpv options on a worker thread. The Dart side reuses
`MpvSurface`, `MpvSurfaceBinding` and `PlayerVideoSurface`, generalized from
"Apple" to "surface platforms".

**Tech Stack:** Flutter/Dart (Riverpod), media_kit, libmpv (gpu-next, d3d11,
libplacebo), Win32 + DWM + DXGI (C++17), GoogleTest, GitHub Actions
`windows-latest`.

**Spec:** `design/specs/2026-12-06-player-windows-hdr-output-design.md`. The
macOS sibling it mirrors: `design/specs/2026-11-17-player-apple-hdr-output-design.md`.

## Global Constraints

- Channel names are unchanged: `mydia/mpv-surface` (methods) and
  `mydia/mpv-surface/display` (events). Methods: `attach`, `awaitVideoOutput`,
  `setOption`, `detach`, same arguments and replies as
  `lib/core/player/mpv_surface_channel.dart`.
- Windows attach options, in order, after `wid` and before `vid=auto`:
  `vo=gpu-next`, `gpu-api=d3d11`, `target-colorspace-hint=no`,
  `hwdec=d3d11va`, then the shared quality options (`scale=lanczos`,
  `dscale=hermite`, `dither=fruit`, `correct-downscaling=yes`,
  `linear-downscaling=yes`, `sigmoid-upscaling=yes`, `hdr-compute-peak=auto`).
  The hint is then driven by `colorspaceHintFor(gamma)`, as on the Mac.
  This supersedes the spec's `target-colorspace-hint=yes` at attach: one
  mechanism for both platforms, and SDR never gets a hinted swapchain.
- The spike is not throwaway: Tasks 1 to 4 build the minimal real pieces it
  needs, and Task 5 is the gate. Nothing after Task 5 starts unless the
  HDR swapchain and the compositing questions pass.
- Detach: `vid=no`, wait up to 3 s for `current-vo` to read empty; on timeout
  log and keep the host window alive for good. Never block the platform thread.
- The Flutter window is transparent only between a successful attach and its
  detach. Every other screen stays opaque.
- Input never reaches the host window (`WS_EX_NOACTIVATE`, `HTTRANSPARENT`,
  not in taskbar or Alt-Tab).
- Claims: Windows surface path `['dolby_vision', ...nativeHdrFormats]`;
  texture path `nativeHdrFormats`.
- The surface failure marker stays per app version (the existing
  `mac_surface_failed_version` storage key, read through renamed methods).
  This is what the Mac does and supersedes the spec's "for the session".
- The legacy hatch's storage key becomes `legacy_video_output`; the old
  `legacy_mac_video_output` value is honored when the new key is absent.
- No em dashes in code comments, docs or copy. No real movie or TV titles in
  fixtures.
- Commits use `git commit -F <msgfile>` inside the devenv environment
  (`direnv exec . git commit -F ...`); verify each with `git show --stat`.

## Review Focus

- **Window dragged to a monitor with another DPI or HDR state:** the host
  window must track the Flutter client rect exactly and the `display` stream
  must report the new monitor. Pinned in Task 2 (geometry at 96/144/192 DPI)
  and Task 3 (display event on `WM_DPICHANGED` / `WM_DISPLAYCHANGE`).
- **Minimize, restore and fullscreen while playing:** the host must hide with
  the owner and come back aligned, never above Flutter. Pinned in Task 2.
- **Player closed while attach is in flight:** detach must still run and the
  Flutter window must end opaque. Pinned in Task 4.
- **App closed while attached:** the runner's `WM_DESTROY` must detach before
  the host window is destroyed, so mpv never renders into a dead `HWND`.
  Pinned in Task 3.
- **Windows HDR toggled mid-play:** playback continues and stats update with
  no restart. Pinned in Task 5's manual checklist and Task 3's display event.

---

### Task 1: libmpv override package

**Files:**
- Create: `player/packages/media_kit_libs_windows_video_hdr/` (copy
  `~/.pub-cache/hosted/pub.dev/media_kit_libs_windows_video-1.0.11/` as the
  base: `pubspec.yaml`, `windows/CMakeLists.txt`, `windows/include/`, `lib/`,
  `LICENSE`), plus `README.md`
- Modify: `player/pubspec.yaml` (`dependency_overrides`), `player/pubspec.lock`
  (and `pubspec.lock.json` if the repo regenerates it, see commit `217c0c4cc`)
- Create: `player/integration_test/windows_libmpv_test.dart`

**Interfaces:**
- Produces: a Windows build whose `libmpv-2.dll` is mpv >= 0.39 with
  `gpu-next` and `d3d11`.

- [ ] **Step 1: Write the failing test** `windows_libmpv_test.dart`, skipped
  off Windows: opens a `Player`, reads `mpv-version` through
  `(player.platform as NativePlayer).getProperty('mpv-version')`, and asserts
  the parsed version is `>= 0.39`. A second case sets `vo` to `gpu-next` with
  `setProperty` and asserts no exception.
- [ ] **Step 2: Run it on a Windows runner** (Task 5 adds the CI job; until
  then a `workflow_dispatch` run of `ci-player.yml` or the raider VM).
  Run: `flutter test integration_test/windows_libmpv_test.dart -d windows`
  Expected: FAIL, version `0.36` (the 2023-09-24 build).
- [ ] **Step 3: Point the package at a current build.** In
  `windows/CMakeLists.txt` set `LIBMPV` to a pinned
  `mpv-dev-x86_64-<date>-git-<sha>.7z` release asset from
  shinchiro/mpv-winbuild-cmake, `LIBMPV_URL` to its release URL and
  `LIBMPV_MD5` to its hash. Keep the archive-unpack logic; if the archive's
  layout differs (DLL name, `include/mpv/`), adjust the copy steps and note
  it in the README. Check the build's license (LGPL vs GPL) and record it in
  the README's NOTICE section. Add the override to `pubspec.yaml` with a
  comment beside the macOS and iOS entries.
- [ ] **Step 4: Run the test again.** Expected: PASS.
- [ ] **Step 5: Commit** `build(player/windows): override media_kit_libs_windows_video with a current libmpv`.

### Task 2: Host window and its geometry

**Files:**
- Create: `player/windows/runner/mpv_surface/host_window.h`,
  `host_window.cpp`, `host_geometry.h`, `host_geometry.cpp`
- Create: `player/windows/runner/tests/host_geometry_test.cpp`, and a
  `mydia_runner_tests` GoogleTest target in `player/windows/CMakeLists.txt`
  (`FetchContent` googletest, built only when `MYDIA_RUNNER_TESTS=ON`)
- Modify: `player/windows/runner/CMakeLists.txt` (add sources)

**Interfaces:**
- Produces:
  - `RECT HostRectFor(HWND owner)`: owner's client area in screen
    coordinates; built on the pure
    `RECT HostRectFromClient(RECT client, POINT client_origin_screen)`.
  - `class HostWindow { static std::unique_ptr<HostWindow> Create(HWND owner); HWND hwnd() const; void SyncTo(HWND owner); void Show(bool visible); ~HostWindow(); }`
  - `bool HandleOwnerMessage(HostWindow*, HWND owner, UINT msg)`: called from
    `FlutterWindow::MessageHandler` for `WM_MOVE`, `WM_SIZE`,
    `WM_WINDOWPOSCHANGED`, `WM_DPICHANGED`, `WM_SHOWWINDOW`, `SIZE_MINIMIZED`.

- [ ] **Step 1: Write the failing tests** in `host_geometry_test.cpp`:
  `HostRectFromClient` maps `{0,0,1280,720}` at origin `{100,50}` to
  `{100,50,1380,770}`; the same at 144 and 192 DPI client sizes
  (`{0,0,1920,1080}`, `{0,0,2560,1440}`) keeps width and height unchanged; an
  empty client rect (minimized) yields an empty rect.
- [ ] **Step 2: Run** `cmake -DMYDIA_RUNNER_TESTS=ON` build of
  `mydia_runner_tests` and `ctest`. Expected: FAIL (undefined symbols).
- [ ] **Step 3: Implement** `host_geometry.cpp` and `HostWindow`: a
  registered class with a black brush; `WS_POPUP`,
  `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`, created without an owner (an owned
  popup would be forced above its owner), kept behind via `SetWindowPos(host, owner)`;
  `WM_NCHITTEST` returns `HTTRANSPARENT`; `WM_MOUSEACTIVATE` returns
  `MA_NOACTIVATE`. `SyncTo` uses `SetWindowPos(host, owner, rect...,
  SWP_NOACTIVATE)` so the host sits directly below the owner in z-order, and
  hides it while the owner is minimized.
- [ ] **Step 4: Run the tests.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(player/windows): add the mpv host window behind the Flutter window`.

### Task 3: MpvSurfacePlugin for Windows

**Files:**
- Create: `player/windows/runner/mpv_surface/mpv_surface_plugin.h`,
  `mpv_surface_plugin.cpp`, `display_info.h`, `display_info.cpp`,
  `mpv_writer.h` (the worker thread and the `mpv_set_option_string` /
  `mpv_get_property_string` calls, behind an interface the test fakes)
- Create: `player/windows/runner/tests/attach_order_test.cpp`
- Modify: `player/windows/runner/flutter_window.cpp`, `flutter_window.h`
  (register the plugin, forward owner messages, detach on `WM_DESTROY`),
  `player/windows/runner/CMakeLists.txt` (sources, link `dxgi.lib`, the
  libmpv import library from Task 1's package)

**Interfaces:**
- Consumes: `HostWindow` and `HandleOwnerMessage` (Task 2).
- Produces: the `mydia/mpv-surface` method channel and
  `mydia/mpv-surface/display` event channel on Windows, with the macOS
  semantics:
  - `attach {handle, viewId, options}`: creates the host window, sets
    transparency (`DwmEnableBlurBehindWindow` with an empty region,
    `CreateRectRgn(0,0,-1,-1)`, on the top-level window; the spike found that
    `DwmExtendFrameIntoClientArea` shows the caption color instead), then on the worker thread writes `wid` (host `HWND`
    as `int64`), each `options` pair in order, then `vid=auto`. A refused
    write replies `PlatformException('attach-failed', ...)`.
  - `awaitVideoOutput {handle}`: polls `current-vo`, `vid` and `track-list`
    for up to 2 s; replies `{started: bool, failed: bool}` like the Mac.
  - `setOption {handle, name, value}`.
  - `detach {handle}`: `vid=no`, waits up to 3 s for empty `current-vo`, then
    destroys the host window and disables the blur-behind transparency. Timeout:
    log, keep the host, reply success.
  - display events `{edrHeadroom, potentialHeadroom, screenName}`:
    `IDXGIOutput6::GetDesc1` on the monitor holding the owner window;
    `edrHeadroom = potentialHeadroom = MaxLuminance / sdrWhiteNits` when its
    `ColorSpace` is `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`, else 1;
    `sdrWhiteNits` from `DisplayConfigGetDeviceInfo`
    (`DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL`, value / 1000 * 80);
    `screenName` is the monitor's friendly name. Sent on listen and on
    `WM_DISPLAYCHANGE`, `WM_DPICHANGED` and a monitor change in `WM_MOVE`.

- [ ] **Step 1: Write the failing test** `attach_order_test.cpp`: with a fake
  `MpvWriter` recording calls, `Attach(handle, host, options)` records `wid`
  first, the options in the given order, and `vid=auto` last; a fake that
  refuses `vo` stops the sequence and returns an error naming `vo`.
- [ ] **Step 2: Run** `ctest`. Expected: FAIL.
- [ ] **Step 3: Implement** the plugin. All mpv calls run on one worker
  thread (a `std::thread` with a task queue); replies post back through the
  channel's result object, which is thread-safe in the Windows embedder only
  when invoked on the platform thread, so marshal replies with
  `PostMessage` to the owner window and a registered message id. On
  `WM_DESTROY`, run detach synchronously with the 3 s bound before
  `flutter_controller_` is reset.
- [ ] **Step 4: Run** `ctest`. Expected: PASS. Run `flutter build windows`
  on the runner. Expected: builds.
- [ ] **Step 5: Commit** `feat(player/windows): serve the mpv surface channels from the runner`.

### Task 4: Dart surface path on Windows

**Files:**
- Modify: `player/lib/core/player/mac_video_output.dart` (rename
  `supportsAppleSurface` to `supportsMpvSurface`, add `TargetPlatform.windows
  => true`; `MacVideoOutputChoice` to `VideoOutputChoice`),
  `player/lib/core/player/surface_attach_options.dart` (Windows options),
  `player/lib/presentation/widgets/video_surface/player_video_surface.dart`,
  `player/lib/presentation/screens/player/player_screen.dart` (Scaffold
  background), every caller of the renamed symbols
- Test: `player/test/core/player/mac_video_output_test.dart`,
  `player/test/core/player/surface_attach_options_test.dart`,
  `player/test/presentation/widgets/video_surface/player_video_surface_test.dart`
  (extend the existing files; create any that do not exist)

**Interfaces:**
- Produces:
  - `bool supportsMpvSurface({required TargetPlatform platform, required bool isWeb, int? iosMajorVersion})`
  - `typedef VideoOutputChoice = ({VideoOutputPath path, bool failedEarlier});`
  - `List<(String, String)> surfaceAttachOptions({TargetPlatform? platform})`
    returns the Global Constraints list on Windows.
  - `Future<VideoOutputChoice> resolveSurfaceVideoOutput(WidgetRef ref)` and
    `Future<void> recordSurfaceFailure(WidgetRef ref)` (renamed from the
    `Mac` names).
  - `bool surfaceUsesPlatformView(TargetPlatform)`: false on Windows.

- [ ] **Step 1: Write the failing tests:**
  - `supportsMpvSurface(platform: TargetPlatform.windows, isWeb: false)` is
    true; with `isWeb: true` false; Linux and Android stay false.
  - `chooseVideoOutputPath(platform: windows, legacyHatch: false, failedVersion: null, appVersion: '1.0.0', isWeb: false)`
    is `VideoOutputPath.surface`; with `legacyHatch: true` it is `texture`.
  - `surfaceAttachOptions(platform: TargetPlatform.windows)` equals the
    Global Constraints list exactly, and contains no `gpu-context`.
  - Widget test: on `debugDefaultTargetPlatformOverride = windows`,
    `PlayerVideoSurface` builds no `AppKitView`/`UiKitView`, its backdrop is
    `Colors.transparent`, and `binding.attach()` calls the fake
    `MpvSurface.attach(handle, 0)` without waiting for a view.
  - Widget test: a binding whose `detach()` is called while the fake
    `attach` is still pending ends with the fake recording `attach` then
    `detach` (the Review Focus attach race).
- [ ] **Step 2: Run** `./dev flutter test --concurrency=1 <those files>`.
  Expected: FAIL.
- [ ] **Step 3: Implement.** In `PlayerVideoSurface`, when
  `!surfaceUsesPlatformView(defaultTargetPlatform)`, the bottom layer is
  `const ColoredBox(color: Colors.transparent)` and `initState` calls
  `binding._onViewCreated(0)`. The player screen's Scaffold background is
  `Colors.transparent` when the playback's path is `surface` on Windows, and
  black otherwise. Rename the `Mac`-prefixed symbols with the IDE's rename so
  every caller moves.
- [ ] **Step 4: Run the tests and** `./dev flutter analyze`. Expected: PASS,
  no issues.
- [ ] **Step 5: Commit** `feat(player): route Windows playback through the mpv surface`.

### Task 5: Gate: Windows surface integration test and spike findings

**Files:**
- Create: `player/integration_test/windows_surface_test.dart`
- Modify: `.github/workflows/ci-player.yml` (a `test-windows-native` job on
  `windows-latest`, path-filtered like the macOS native job),
  `design/specs/2026-12-06-player-windows-hdr-output-design.md` (add a
  "Spike findings" section)

**Interfaces:**
- Consumes: Tasks 1 to 4.

- [ ] **Step 1: Write the test**, modeled on `mac_surface_test.dart` (real
  `PlayerScreen`, real `Player`, real plugin), skipped off Windows, with
  fixtures from `scripts/generate-hdr-fixtures.sh` via
  `MYDIA_HDR_FIXTURES`:
  - SDR clip: after start, `current-vo` reads `gpu-next`, and the playback
    path is `VideoOutputPath.surface`.
  - HDR10 clip (`levels_hdr10.mp4`): `target-colorspace-hint` reads `yes`
    once gamma is known; when the `display` stream reports
    `edrHeadroom > 1`, `video-target-params/gamma` is `pq`, otherwise it is
    not `pq`.
  - Close the player: the plugin's detach completes and `current-vo` is
    empty before dispose.
  - A forced `vo` refusal (a fake option `gpu-api=nonexistent` through a
    test-only override) falls back to the texture path and records the
    failure.
- [ ] **Step 2: Add the CI job:** install ffmpeg (`choco install ffmpeg -y`),
  generate fixtures with Git Bash, build, run
  `flutter test integration_test/windows_libmpv_test.dart integration_test/windows_surface_test.dart -d windows`,
  and upload mpv's log (`--log-file` set by a `MYDIA_MPV_LOG` dart-define)
  as an artifact.
- [ ] **Step 3: Run it.** Expected: PASS. If the runner's WARP device cannot
  start gpu-next, record that and run on the raider VM instead; the job then
  keeps only the build and `windows_libmpv_test.dart`.
- [ ] **Step 4: Answer the spec's five spike questions** from the mpv log
  (swapchain format and `G2084_P2020` colorspace, #10628 and
  `target-colorspace-hint-mode`), a screenshot of the transparent window
  over the video (no black rectangle), input reaching Flutter, and teardown.
  Run the HDR10 case on the raider VM with an HDR-capable virtual display
  driver if one works. Write the answers into the spec's "Spike findings".
- [ ] **Step 5: Gate.** If question 2 (HDR swapchain) or 3 (compositing)
  failed, stop here and report to the maintainer with the findings; Tasks 6
  to 8 do not start.
- [ ] **Step 6: Commit** `test(player/windows): add the surface integration test and record spike findings`.

### Task 6: HDR claims follow the Windows output path

**Files:**
- Modify: `player/lib/core/player/mac_hdr_claims.dart` (add
  `windowsHdrFormats`; extend `nativeProfileHdrFormats` with
  `bool isWindows = false`), `player/lib/core/player/device_profile_native.dart`
  (`Platform.isWindows` joins the Apple branch),
  `player/lib/core/player/device_profile_provider.dart` (rename
  `syncAppleProfileHdrFormats` to `syncSurfaceProfileHdrFormats`,
  `pendingAppleOutputPath` to `pendingSurfaceOutputPath`, add the Windows
  arm to both switches; `resolveMacOutputPath` to `resolveSurfaceOutputPath`)
- Test: `player/test/core/player/mac_hdr_claims_test.dart`,
  `player/test/core/player/device_profile_provider_test.dart`

**Interfaces:**
- Consumes: `resolveSurfaceVideoOutput` / `VideoOutputChoice` (Task 4).
- Produces: `List<String> windowsHdrFormats(VideoOutputPath path)`;
  `Future<void> syncSurfaceProfileHdrFormats(DeviceProfileHolder, VideoOutputPath, FetchLog, {TargetPlatform? platform, bool? isWeb})`.

- [ ] **Step 1: Write the failing tests:**
  `windowsHdrFormats(VideoOutputPath.surface)` equals
  `['dolby_vision', 'hdr10+', 'hdr10', 'hlg']`; `texture` equals
  `nativeHdrFormats`. `syncSurfaceProfileHdrFormats(..., VideoOutputPath.texture, platform: TargetPlatform.windows)`
  on a holder claiming the surface list replaces it with `nativeHdrFormats`
  and clears the fetch log once; on Linux it is a no-op.
  `nativeProfileHdrFormats(isMacOS: false, isWindows: true, resolvePath: () async => VideoOutputPath.surface)`
  returns the surface list, and a throwing resolver returns
  `nativeHdrFormats`.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement** with the same shape as `macHdrFormats`.
- [ ] **Step 4: Run them and the existing claim and profile tests.**
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(player): claim Dolby Vision on the Windows surface path`.

### Task 7: Platform-neutral legacy output hatch and Diagnostics

**Files:**
- Modify: `player/lib/core/settings/settings_service.dart`,
  `player/lib/core/settings/legacy_mac_video_output_setting.dart` (rename to
  `legacy_video_output_setting.dart`, provider `legacyVideoOutputProvider`,
  then `build_runner`),
  `player/lib/presentation/screens/settings/diagnostics_screen.dart`
  (`_macVideoOutputRows` shown when `supportsMpvSurface(...)`, renamed
  `_videoOutputRows`), ARB copy if it names macOS
- Test: `player/test/core/settings/settings_service_mac_video_output_test.dart`
  (rename to `settings_service_video_output_test.dart`),
  `player/test/core/settings/legacy_mac_video_output_setting_test.dart`
  (rename likewise), `player/test/presentation/screens/settings/diagnostics_screen_test.dart`

**Interfaces:**
- Produces: `Future<bool> getLegacyVideoOutput()`,
  `Future<void> setLegacyVideoOutput(bool)`,
  `Future<String?> getSurfaceFailedVersion()`,
  `Future<void> setSurfaceFailedVersion(String)` on `SettingsService`.

- [ ] **Step 1: Write the failing tests:** with only
  `legacy_mac_video_output = 'true'` stored, `getLegacyVideoOutput()` is
  true; `setLegacyVideoOutput(false)` writes `legacy_video_output = 'false'`
  and a later get returns false even though the old key still says true.
  The new key is included in the cloud backup's key list (the same list
  `_write` feeds). Diagnostics on `TargetPlatform.windows` shows the legacy
  output switch; on Linux it does not.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement**, then run
  `./dev flutter pub run build_runner build`.
- [ ] **Step 4: Run the tests and** `./dev flutter analyze`. Expected: PASS.
- [ ] **Step 5: Commit** `refactor(player): make the legacy video output hatch platform-neutral`.

### Task 8: Stats wording and docs

**Files:**
- Modify: `player/lib/l10n/formatters.dart` (`HdrTonemapper.edr` arm),
  `player/lib/l10n/app_en.arb` and the other ARB files per
  `player/docs/l10n.md`, `player/docs/playback.md` (the surface path section
  now covers Windows; the integration test section names
  `windows_surface_test.dart`), `player/docs/packaging.md` (the libmpv
  override and its license), root `CLAUDE.md` only if it lists the overrides
- Test: `player/test/l10n/formatters_test.dart` (or the existing stats
  wording test)

**Interfaces:**
- Consumes: `DisplayInfo` from the Windows display stream (Task 3).

- [ ] **Step 1: Write the failing test:** on `TargetPlatform.windows`, a
  `StatsHdr(by: HdrTonemapper.edr, transfer: 'pq', headroom: 3.0, ...)`
  renders with the new `statsHdrOutputWindows` message ("HDR display, pq,
  3.0x"); macOS output is unchanged.
- [ ] **Step 2: Run it.** Expected: FAIL.
- [ ] **Step 3: Implement** the message and the platform branch; update the
  docs.
- [ ] **Step 4: Run the test, the l10n catalog checks, and the full suite**
  (`./dev player test`). Expected: PASS.
- [ ] **Step 5: Commit** `docs(player): document the Windows HDR surface path`.

### Manual checklist (maintainer, HDR hardware)

Run after Task 8 with the spec's reference-white clips: HDR10, HLG, DV 8.1,
DV 5 show highlights above UI white with the 203-nit patch matching Flutter's
white; resize, fullscreen, minimize and restore keep the video aligned; drag
to a second (SDR) monitor tonemaps without a restart; toggle Windows HDR
mid-play; subtitles sit at SDR white; the legacy switch restores the texture
path on the next playback; clicks and keys over the video reach Flutter, never
the host window; moving the app to another virtual desktop (Task View, "Move
to") takes the video with the window; Win+D (show desktop) hides the video
with the window. The host is an unowned `WS_EX_TOOLWINDOW` window, which
Windows may not move with the app in the last two.
