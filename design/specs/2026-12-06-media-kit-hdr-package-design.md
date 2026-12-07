# media_kit_hdr: the HDR surface as a standalone package

Date: 2026-12-06
Status: approved design, pending spec review

## Goal

Move the player's HDR video output out of Mydia into a standalone, MIT-licensed
set of pub.dev packages that depend only on Flutter, `media_kit` and native
platform libraries, so any media_kit app can render HDR through mpv's
`gpu-next`, and Mydia consumes it like any other dependency.

Success means:

- Mydia's player holds no mpv-surface native code, no runner wiring for it and
  no HDR `dependency_overrides`.
- HDR behaves on macOS, iOS, Windows and Linux (Wayland) exactly as it does
  before the move.
- The package contains nothing Mydia-specific: no Mydia imports, names, channel
  prefixes, environment variables, style classes, settings or policy.

Prior designs this builds on: `2026-11-17-player-apple-hdr-output-design.md`,
`2026-11-28-player-ios-hdr-output-design.md`,
`2026-12-06-player-shared-mpv-surface-design.md`,
`2026-12-06-player-windows-hdr-output-design.md`,
`2026-12-06-player-linux-hdr-output-design.md` and
`2026-12-06-player-playback-session-policy-design.md`.

### Baseline

This spec describes the code as of `origin/master` at `15a142477`, which
carries Windows HDR output (#1589), Linux HDR output on Wayland (#1590) and
the screen wakelock and background pause on every video output (#1592). #1590
and #1592 are merged and reconciled with #1589: one `MpvSurface` interface
covers Windows (no platform view, `host-failed`) and Linux (`rect`/`setRect`,
`eligibility`, `appliedTarget`, `surfaceLost`, `window-gone`). The plan re-checks
this baseline before the extraction starts.

## Decisions

| Question | Decision |
| --- | --- |
| What "upstreamable" means | A standalone pub.dev package any media_kit app can use, which could later be offered to media-kit as is |
| libmpv | Separate libs packages that bundle the HDR libmpv builds on macOS, iOS and Windows. Linux uses the libmpv the app's packaging provides (below) |
| Dart scope | Widget plus controller; fallback policy stays in the app |
| Location | A new repo, `getmydia/media_kit_hdr` |
| Structure | One plugin package plus three libs packages, not federated |
| Platforms (v1) | macOS, iOS, Windows, Linux on Wayland. Android, X11 and web report unsupported |
| License | MIT, matching media_kit |

## How each platform gets mpv's output on screen

The four platforms share one Dart contract but reach the screen three ways:

| Platform | Mechanism | Host |
| --- | --- | --- |
| macOS, iOS | `vo=gpu-next` with `wid`; libplacebo over MoltenVK into a `CAMetalLayer` composited with EDR | A platform view (`MpvHostView`) |
| Windows | `vo=gpu-next` with `wid` on d3d11 | A borderless host window behind the transparent Flutter window |
| Linux (Wayland) | `vo=libmpv`: the render API with `MPV_RENDER_PARAM_RENDERER` = gpu-next into a 10-bit EGL window the plugin owns, tagged through `wp_color_management_v1` | A desync `wl_subsurface` below the Flutter view, placed at the widget's rect |

mpv's `wid` does not work on Wayland, so Linux is the only render-API path. The
Linux plugin picks mpv's colour target (`target-prim`, `target-trc`,
`target-peak`) from the output's image description and tags the surface to
match, retagging when the output changes mode.

## Packages

The repo is a pub workspace:

| Package | Contents | Depends on |
| --- | --- | --- |
| `media_kit_hdr` | Dart API; `darwin/` (shared Swift, `sharedDarwinSource: true`); `windows/` (C++); `linux/` (C++, GTK, Wayland, EGL) | `flutter`, `media_kit`, `wakelock_plus` |
| `media_kit_hdr_libs_macos` | podspec and Makefile fetching the `video-hdr` macOS xcframeworks | none |
| `media_kit_hdr_libs_ios` | the same for iOS | none |
| `media_kit_hdr_libs_windows` | CMake fetching the pinned shinchiro libmpv (mpv 0.42) | none |
| `example/` | a minimal player: `HdrVideo` where eligible, media_kit_video's `Video` otherwise | all of the above, plus `media_kit_video` |

The plugin is not federated. A platform interface package would freeze the
channel contract early and serves only third-party implementations, which do
not exist. Split one out if an Android implementation appears.

On macOS, iOS and Windows the native plugins resolve libmpv's symbols at
runtime (`dlsym` in `MpvApi.swift`, `LoadLibraryW`/`GetProcAddress` in
`libmpv_writer.cpp`), so the plugin never links against a libs package, and a
stock libmpv simply refuses the attach. The Linux plugin links libmpv through
pkg-config (`mpv`), the same library media_kit_video's Linux build already
links, and probes the render API at runtime instead (below).

### No Linux libs package

Linux apps get libmpv from their packaging, not from pub: media_kit's own
`media_kit_libs_linux` links the system library. Mydia builds its own mpv in
the Flatpak, the AppImage and the tarball workflow, pinned to mpv master
`2a106158f` with libplacebo 7.387.0, because the gpu-next renderer of the
render API is in no release yet. The package does not take that over. Its
README states the requirement (libmpv client API 2.7 or newer, built with
libplacebo, whose render API accepts `MPV_RENDER_PARAM_RENDERER`), and the
eligibility probe reports a libmpv that falls short. When an mpv release
carries the renderer, the README points at it instead of a commit.

### What moves out of Mydia

- Dart: `MpvSurface`, `MpvSurfaceChannel`, `DisplayInfo` (with the Linux
  output fields), `AppliedTarget`, `SurfaceEligibility`,
  `SurfaceIneligibleReason`, `VideoOutputStart`
  (`core/player/mpv_surface_channel.dart`; the `surfaceEligibilityProvider` at
  the bottom of that file stays, see below); `surfaceAttachOptions`,
  `colorspaceHintFor`, `panscanFor` (`core/player/surface_attach_options.dart`);
  `MpvSurfaceBinding`, `SurfaceAttach`, the Linux rect tracking and lost-surface
  handling, and the platform-view part of `PlayerVideoSurface`
  (`presentation/widgets/video_surface/player_video_surface.dart`);
  `surfaceUsesPlatformView`. The same file also holds
  `resolveSurfaceVideoOutput`, `syncSurfaceProfileOutput` and
  `recordSurfaceFailure`, which are Mydia policy and move to a Mydia file
  instead (see below).
- Dart tests of the moved code: `test/core/player/mpv_surface_channel_test.dart`,
  `test/core/player/surface_attach_options_test.dart`,
  `test/presentation/widgets/video_surface/mpv_surface_binding_test.dart` and
  the surface cases of `player_video_surface_test.dart` and
  `player_video_surface_linux_test.dart`.
- Dart, from #1592: `PlaybackSessionPolicy`
  (`core/player/playback_session_policy.dart`) and `ScreenWakelockCounter`
  (`core/player/screen_wakelock.dart`), with
  `test/core/player/playback_session_policy_test.dart`. See "Playback session
  rules" below for why they belong to the package.
- Native: `player/darwin/MpvSurface/`, `player/{macos,ios}/Runner/MpvSurface/`,
  `player/windows/runner/mpv_surface/`, `player/linux/runner/mpv_surface/`
  (with the color-management-v1 protocol generation from
  `player/linux/runner/CMakeLists.txt`).
- Native tests: `player/darwin/RunnerTests/`, the surface files in
  `player/{macos,ios}/RunnerTests/`, the surface tests in
  `player/windows/runner/tests/`, and `player/linux/runner/mpv_surface/test/`
  (`color_target_test`, `output_description_test`).
- libmpv packaging: `player/packages/media_kit_libs_{macos,ios,windows}_video_hdr/`.

### What stays in Mydia

- The per-playback path decision (`core/player/video_output.dart`, renamed
  from `mac_video_output.dart` by #1590), including `supportsMpvSurface` and
  its iOS 16 gate, the legacy-output switch, the failure-version marker,
  `surfaceAttachFailureRecords`, and the `surfaceEligibilityProvider` Riverpod
  provider (built on the package's eligibility call). The three Mydia helpers
  in `player_video_surface.dart` (`resolveSurfaceVideoOutput`,
  `syncSurfaceProfileOutput`, `recordSurfaceFailure`) stay too, and move to a
  Mydia file when the rest of that file leaves.
- HDR claims (`hdr_claims.dart`, `surface_hdr_claims.dart`, renamed from
  `mac_hdr_claims.dart` by #1590), Dolby Vision claimed only on the
  surface path, and the `DeviceProfileHolder` sync.
- The Linux texture path's own settings (gpu-next on the texture,
  `sdrTonemapMpvOptions`): media_kit configuration, not the surface.
- `MydiaSubtitleView`, `SurfaceSubtitleLift` and the chrome.
- Stats row wording, including the Linux HDR, Color and Display rows.
- Mydia's Linux packaging of libmpv (Flatpak manifest, `player/appimage/`,
  `.github/workflows/player-linux.yml`, the Nix `player-linux` check's build
  inputs).
- `player/packages/media_kit_video` (the Linux EGL patch on the texture
  path), which has nothing to do with the surface.
- The end-to-end integration tests `integration_test/mac_surface_test.dart`,
  `integration_test/linux_surface_test.dart`,
  `integration_test/windows_surface_test.dart` and
  `integration_test/windows_libmpv_test.dart`, which check Mydia playback and
  its fallback, not the plugin alone.
- Where `PlayerScreen` creates and disposes the policy (`_setPlayer`), the
  `Video` widget's own copies of both rules turned off, and the log lines that
  record which output a playback took.

### Names

The method channel becomes `media_kit_hdr/surface`, the event channel
`media_kit_hdr/surface/events` (display changes and `surfaceLost` share it, as
on Linux today), and the platform view type `media_kit_hdr/surface-view`. The
Linux style class `mydia-video` becomes `media-kit-hdr-video`, and the
debug-only `MYDIA_FORCE_SURFACE_FAIL` becomes `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL`.
Log lines use the `[media_kit_hdr]` prefix. The word "Mydia" appears nowhere
in the package.

## Public API

```dart
enum HdrIneligibleReason {
  unsupportedPlatform, // web, Android
  osTooOld,            // below iOS 16 (Mydia's gate today, `minIosHdrMajorVersion`);
                       // macOS 12 and Windows 10 are new floors, master has none
  notWayland,          // Linux on X11 or XWayland
  noColorManagement,   // compositor without wp_color_management_v1 PQ/BT.2020
  no10BitEgl,
  rendererUnavailable, // Linux libmpv without the gpu-next render API
}

class HdrEligibility {
  final bool eligible;
  final HdrIneligibleReason? reason;
}

/// Whether this machine can host the surface. On macOS, iOS and Windows it
/// answers from the platform and OS version alone. On Linux the plugin probes
/// once (Wayland, colour management, 10-bit EGL, and a throwaway render
/// context with the gpu-next renderer) and caches the answer. Never throws;
/// a missing or failing plugin reads as not eligible.
Future<HdrEligibility> hdrSurfaceEligibility();

/// Today's surfaceAttachOptions for the platform: gpu-next with its gpu-api,
/// gpu-context and hwdec on macOS, iOS and Windows; vo=libmpv on Linux; and
/// target-colorspace-hint=no plus the quality options media_kit lowers for
/// its texture, everywhere.
List<(String, String)> defaultHdrAttachOptions({TargetPlatform? platform});

enum HdrAttachResult { attached, refused, unavailable, lost, cancelled }
enum HdrOutputStart { started, failed, timedOut, lost }
enum HdrVideoFit { contain, cover }

class HdrDisplayInfo {
  final double edrHeadroom;          // macOS, iOS, Windows; 1 on Linux
  final double potentialHeadroom;
  final String screenName;
  final bool hdr;                    // Linux: the output is in PQ mode
  final String? transfer;            // Linux: pq, hlg, srgb, ...
  final String? primaries;           // Linux: bt2020, srgb, ...
  final double? maxLuminance;        // Linux, nits
  final double? referenceLuminance;  // Linux, nits
}

/// Linux: the colour target the plugin applied, since the render API has no
/// video-target-params.
class HdrAppliedTarget {
  final String primaries;
  final String transfer;
  final double? peak;
  final bool tagged;
}

/// One per Player. Today's MpvSurfaceBinding.
class HdrVideoController {
  HdrVideoController(Player player, {List<(String, String)>? attachOptions});

  final Player player;

  /// Waits for the platform view (macOS, iOS), or the widget's first laid-out
  /// rect (Linux), or nothing (Windows), and for the player's handle, then
  /// writes the attach options and turns the output on (vid=auto last).
  /// Never throws.
  Future<HdrAttachResult> attach();

  /// Call once the source's tracks are known. Polls for up to 2 seconds.
  /// On Linux `started` also needs one presented frame.
  Future<HdrOutputStart> awaitVideoOutput();

  /// Completes when the plugin loses the surface mid-playback (Linux: a failed
  /// swap or a lost EGL context) and has already torn it down. Never
  /// completes on the other platforms.
  Future<void> get lost;
  bool get isLost;

  /// Sent as panscan now, or on attach.
  void setFit(HdrVideoFit fit);

  /// Escape hatch for any other mpv property. A refusal is logged. On Linux,
  /// with no live surface, it leaves mpv alone.
  Future<void> setOption(String name, String value);

  /// Linux: what the plugin last applied. Null elsewhere or on failure.
  Future<HdrAppliedTarget?> appliedTarget();

  /// Idempotent, bounded at 7 seconds, never throws. Must complete before
  /// player.dispose(). On Linux, with no live surface (never attached, or
  /// lost), it leaves mpv alone, so a texture fallback keeps its video.
  Future<void> detach();

  Stream<HdrDisplayInfo> get display;
}

/// The bare surface: a black platform view on macOS and iOS; a transparent
/// box on Windows and Linux, where mpv draws behind or below the Flutter
/// view. On Linux it reports its global rect and device pixel ratio to the
/// plugin after each layout that moves it. No subtitles, no chrome; apps
/// stack their own over it.
class HdrVideo extends StatefulWidget {
  const HdrVideo({
    super.key,
    required HdrVideoController controller,
    HdrVideoFit fit = HdrVideoFit.contain,
  });
}
```

Behavior carried over unchanged:

- Attach is explicit. The app decides what a `failed`, `timedOut` or `lost`
  outcome means for it, and the example shows the pattern: check
  eligibility, attach, wait for tracks, `awaitVideoOutput`, fall back to
  `Video` (resuming from the current position) on anything but `started` or
  on `lost`.
- The controller switches `target-colorspace-hint` on for PQ and HLG sources
  and off for SDR as `videoParams.gamma` changes. On macOS, iOS and Windows
  mpv reads it; on Linux the plugin turns it into a colour target and a
  surface tag. This is a correctness rule (SDR renders too dark with it on,
  see the Apple HDR design), not policy, so it is not optional.
- The view keeps a global key owned by the controller, so moving the widget
  between layouts does not recreate the native view and detach the output.
- Timeouts: 5 seconds for the platform view or the first rect, 5 seconds for
  the attach reply, 2 seconds for the output check (native side), 3 seconds
  for the native detach wait, 7 seconds for the detach reply.
- Error codes: `attach-failed` maps to `refused`; `host-failed` (Windows),
  `window-gone` (Linux), a missing plugin, a missing view and a reply timeout
  map to `unavailable`; a `surfaceLost` for the handle maps to `lost`.
- The Linux surface presents opaque black before mpv's first frame, so the
  transparent window never shows the desktop through the video box.
- With `libass: true`, mpv draws subtitles into the surface itself.
- On Windows and Linux the app's route must clear to `Colors.transparent`
  while the surface shows. This is documented in the README; the plugin
  cannot do it.

`HdrAttachResult.lost` covers a surface lost between the attach writes and
their reply. The `attachOptions` override replaces Mydia's
`@visibleForTesting` `MpvSurfaceChannel.withAttachOptions`, and lets apps tune
quality options.

## Playback session rules

media_kit_video's `Video` keeps the screen awake while playing and pauses on
backgrounding (`wakelock`, `pauseUponEnteringBackgroundMode`). `HdrVideo`
replaces `Video`, so an app that switches loses both: on iOS the screen
auto-locks mid-video and the episode keeps playing as audio (#1592). The
package therefore carries the rules, in the form #1592 gave them:

```dart
/// One per Player, for any video output (surface or texture). Holds the
/// shared wakelock while the player plays; pauses it when the app goes to
/// `paused` or `detached`, and when playback starts while the app is already
/// there. Nothing resumes on return.
class PlaybackSessionPolicy {
  PlaybackSessionPolicy({
    required Player player,
    bool holdWakelock = true,       // new: #1592 always does both
    bool pauseOnBackground = true,  // new
    ScreenWakelockCounter? wakelock,
    bool Function()? deferPause,    // as on master: true while a source switch
                                    // is in flight; a background start then
                                    // pauses on the first position event after
  });
  void handleLifecycle(AppLifecycleState state); // visible for tests
  void dispose();
}

/// Process-wide reference count over wakelock_plus, so a superseded player
/// releasing cannot turn the screen off under the one that replaced it.
class ScreenWakelockCounter {
  static ScreenWakelockCounter shared;
  void acquire();
  void release();
  bool get held;
}
```

`HdrVideo` takes `Video`'s two flags with `Video`'s defaults:

```dart
const HdrVideo({
  ...,
  bool wakelock = true,
  bool pauseUponEnteringBackgroundMode = true,
});
```

With either on, the widget owns a `PlaybackSessionPolicy` for its
controller's player for as long as it is mounted, passing the two flags as
`holdWakelock` and `pauseOnBackground`. Those two constructor flags are the
only change to the class on master, which already carries the `deferPause`
callback (a source switch that waits for the position to advance must not be
paused on its first value; `PlayerScreen` passes `() => _switchingSource`). An app that keeps one player across several widgets or outputs (as
Mydia does) turns both off and owns a `PlaybackSessionPolicy` per `Player`
itself, with `Video`'s flags off too, so each rule has one implementation.
The README says so, and that every other wakelock user in the app should go
through `ScreenWakelockCounter.shared` rather than call wakelock_plus
directly. iOS still stops the GPU output natively on backgrounding
(`BackgroundSuspension`); the policy does not replace that.

The policy's `debugPrint` lines move to the `[media_kit_hdr]` prefix.
`wakelock_plus` supports every platform the package does, web included.

## Native changes needed to become a plugin

Today each runner wires the plugin by hand. As a plugin, registration happens
in the generated registrant, so:

- macOS: `MainFlutterWindow` passes `window: self` today. The plugin reads the
  window from `MpvHostView.window` instead, which is also the window whose
  screen matters, and watches screen changes from the host view.
- iOS: `AppDelegate` holds `mpvSurfacePlugin` today. The plugin keeps itself
  alive through its registrar, and `BackgroundSuspension` subscribes to the
  `UIApplication` lifecycle notifications itself.
- Windows: `FlutterWindow` forwards top-level messages
  (`HandleTopLevelMessage`) and calls `Shutdown()` from `OnDestroy` today. The
  plugin registers a top-level window-proc delegate
  (`RegisterTopLevelWindowProcDelegate`) for z-order and `WM_DESTROY`, finds the
  top-level HWND with `GetAncestor(view, GA_ROOT)` for blur-behind
  transparency, and keeps a timed-out host window alive until exit, as today.
  The template registers plugins before `SetChildContent`, while the view
  HWND still sits under `HWND_MESSAGE`, so the top-level window is resolved
  lazily on first use, never at registration. The reply queue posts its
  wake-ups to a message-only window the plugin owns, so replies never wait
  on that resolution. As one delegate among others, the plugin no longer sees
  top-level messages before Flutter and every other plugin, as the runner
  hook did: a windowing plugin whose delegate runs first and consumes
  `WM_WINDOWPOSCHANGED`, `WM_SIZE` or `WM_MOVE` leaves the host misaligned.
- Linux: `my_application.cc` calls `MpvSurfacePluginRegister(window, view)`
  after realizing the view and frees it in `dispose`, and its `kFrameCss`
  carries the `mydia-video` rule that makes the window background
  transparent. As a plugin:
  - Registration comes from `fl_register_plugins`, which the Flutter template
    calls after `gtk_widget_realize`. The plugin takes the `FlView` from
    `fl_plugin_registrar_get_view` and finds the `GtkWindow` with
    `gtk_widget_get_toplevel`, but defers anything that needs the realized
    toplevel's `wl_surface` until the first `eligibility` or `attach`, so an
    app that registers earlier still works.
  - It tears its attachments down on the window's `destroy` signal and frees
    itself through a weak reference on the `FlView`, instead of the app's
    `dispose`. The generated registrant releases the `FlPluginRegistrar` as
    soon as registration returns, so the registrar cannot own the plugin.
  - It installs its own `GtkCssProvider` on the screen with
    `window.media-kit-hdr-video { background-color: transparent; }` at a
    priority above `GTK_STYLE_PROVIDER_PRIORITY_APPLICATION`, and toggles that
    class while a video is attached. An app's own window CSS then no longer
    needs a rule for it.
  - Its `CMakeLists.txt` takes over the pkg-config dependencies
    (`wayland-client`, `wayland-egl`, `egl`, `mpv`, `wayland-protocols>=1.41`),
    the `wayland-scanner` generation of color-management-v1, C++17, and the
    `BUILD_TESTING` ctests.
- The Darwin plugin ships both a podspec and a `Package.swift`. The libs
  packages stay CocoaPods-only in v1, because their Makefile download runs
  when CocoaPods evaluates the podspec. A SwiftPM `binaryTarget(url:checksum:)`
  variant is a later option.
- No `dart:io` at the top level of the Dart library, so a web build that
  depends on it still compiles.

## The libs packages

Each keeps its current mechanics (download, checksum, unpack, framework
symlinks) but takes its own name: `media_kit_hdr_libs_macos` with podspec
`media_kit_hdr_libs_macos.podspec`, and likewise for iOS and Windows. No
`dependency_overrides` are involved.

An app must not also depend on `media_kit_libs_video` or the stock
per-platform libs package for the same platform: both ship an `Mpv.framework`
or `libmpv-2.dll`. The README says so, and each libs package fails the build
when it finds the other: the podspec looks for the stock plugin
(`media_kit_libs_macos_video` / `media_kit_libs_ios_video`) among the plugin
symlinks Flutter generates (reading `.flutter-plugins-dependencies` first),
and the CMake file checks `media_kit_libs_windows_video IN_LIST
FLUTTER_PLUGIN_LIST`. A check for the stock package's CMake target cannot
work: plugins configure in alphabetical order, so the HDR libs package runs
before the stock target exists. On Linux
the app keeps `media_kit_libs_linux`, since the HDR surface uses the same
system libmpv.

`getmydia/libmpv-darwin-build` (branch `mydia/video-hdr`) stays the source of
the Apple frameworks. Its manual EDR smoke step moves into the new repo's
`RELEASING.md`. The READMEs keep their Apache-2.0 and LGPL/GPL notices.

## Repo bootstrap

1. Once #1590 has merged, extract the paths listed under "What moves out of
   Mydia" with `git filter-repo` into `getmydia/media_kit_hdr`, so blame and
   the reasoning in commit messages survive.
2. In the first commit on top, relicense to MIT, noting that the code came from
   Mydia (AGPL-3.0) under its sole author's relicense.
3. Restructure into the workspace layout, rename channels, types, packages,
   the style class and the environment variable, and drop the Mydia-only lines
   (claims, settings, version reads, Riverpod) in normal commits. History is
   not rewritten to remove them.
4. Add the example app, README, CHANGELOGs and `RELEASING.md`.

## CI for the new repo

- Dart analyze and unit tests for the controller against a fake surface (the
  current binding and channel tests move over).
- macOS: build the example and run the shared Swift core tests and the macOS
  tests through the example's `RunnerTests`.
- iOS: build the example for the simulator and run the iOS tests.
- Windows: build the example and run the C++ GoogleTest suite.
- Linux: build the example and run the ctests on `ubuntu-24.04`, whose
  packaged wayland-protocols (1.45, noble-updates) already carries
  color-management-v1, so `apt-get install wayland-protocols` is enough.
  22.04 (1.25) would need the from-source install Mydia's AppImage uses. The build links whatever libmpv the runner has;
  the eligibility probe is what reports a libmpv without the gpu-next
  renderer, so CI needs no mpv master build.
- No GPU or HDR assertions: hosted runners have no usable Metal device, HDR
  display or colour-managed Wayland compositor. That stays a manual release
  step.

## Mydia migration

One PR, after #1590 has merged, as a clean break with no dual path:

- `player/pubspec.yaml`: drop `media_kit_libs_video` and the three `*_video_hdr`
  overrides. Add `media_kit_libs_android_video`, `media_kit_libs_linux`,
  `media_kit_hdr` and the three `media_kit_hdr_libs_*`. Pin to a git ref while
  iterating and switch to pub.dev versions before merge.
- Delete the moved native sources and tests, and the runner wiring:
  `MainFlutterWindow.swift`, `AppDelegate.swift`, `flutter_window.cpp`/`.h`,
  the pbxproj entries, the surface targets in `windows/runner/CMakeLists.txt`
  and `windows/runner/tests/`, the plugin calls and the `mydia-video` CSS rule
  in `linux/runner/my_application.cc`, and the surface sources, protocol
  generation, link line and ctests in `linux/runner/CMakeLists.txt` (with the
  `enable_testing` hook in `linux/CMakeLists.txt` if nothing else uses it).
- `PlayerVideoSurface` becomes a thin wrapper: `HdrVideo`, then
  `MydiaSubtitleView`, then the chrome. The player screen holds an
  `HdrVideoController` and follows its `lost` future into the texture
  fallback. `surfaceAttachFailureRecords`, the failure marker, the legacy
  switch, `surfaceEligibilityProvider` and the claims sync stay, keyed on the
  package's types.
- `PlayerScreen._setPlayer` creates the package's `PlaybackSessionPolicy`
  (still passing `deferPause: () => _switchingSource`);
  `HdrVideo` and `Video` both get `wakelock: false` and
  `pauseUponEnteringBackgroundMode: false`. Mydia's
  `playback_session_policy.dart`, `screen_wakelock.dart` and their test are
  deleted, and its direct `wakelock_plus` dependency goes unless something
  else uses it.
- `player/docs/playback.md`: the surface sections shrink to Mydia's policy and
  a pointer to the package README. The native mechanics (the EDR commit tick,
  `hitTest`, blur-behind, z-order, the Wayland subsurface, colour targets and
  retagging, the Apple libmpv build) move into the package's docs.
  `player/docs/packaging.md` loses the Windows libmpv section in favor of the
  libs package README and keeps the Linux mpv pin, which is Mydia packaging.
- `integration_test/linux_surface_test.dart` sets the renamed
  `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL`.
- Policy tests under `player/test/` stay; tests of plugin mechanics move.
- Nix CI (`nix/ci/player.nix`) needs the new packages in `pubspec.lock.json`,
  and the `player-linux` check keeps the Wayland, EGL and wayland-protocols
  build inputs, now consumed by the plugin's CMake. The web check must keep
  passing with the package present but unused.

## Errors

The semantics stay as they are, under the package's names. `attach` never
throws and reports `refused`, `unavailable` or `lost`. `awaitVideoOutput`
maps a `PlatformException` to `timedOut`, and reads `lost` once the plugin
has reported the surface lost. `hdrSurfaceEligibility` never throws. `detach`
never throws, and the native side keeps host views alive when the output does
not clear. The package persists nothing: whether a refusal is remembered
across launches is the app's decision. A surface lost mid-playback is not a
refusal, and the docs say so.

## Risks, checked first

The implementation plan starts with a spike on:

1. Registration timing as a generated plugin on macOS and iOS (window lookup,
   lifecycle notifications) and on Linux (realize order, finding the
   toplevel's `wl_surface`, tearing down on `destroy`).
2. Windows teardown and z-order through the window-proc delegate instead of
   the runner.
3. The Linux plugin's own CSS provider overriding an app's window background
   (Mydia's `window.mydia-frame` rules included).
4. The Darwin podspec and `Package.swift` side by side, with the libs packages
   on CocoaPods.
5. wayland-protocols 1.41 or newer on the new repo's Linux CI runner.
6. Mydia's web build with the package (and `wakelock_plus`) in its
   dependencies.

## Spike findings

The spike ran on 2026-12-06 on a Linux host with no graphical session and no
Mac or Windows machine, against Flutter 3.50.1. What needed a Mac, Windows or
an HDR Wayland desktop was settled by reading the engine headers, the
flutter_tools templates and `podhelper.rb` of that Flutter, and is marked
unverified on hardware with what to check first.

**Step 1, macOS and iOS registration (unverified on hardware).** Both
registrars retain a registered platform-view factory, so the plugin, which is
its own factory, stays alive without `AppDelegate` or `MainFlutterWindow`
holding it; `registrar.publish(plugin)` makes that explicit. The iOS plugin
already subscribes to `UIApplication` background and foreground notifications
itself on master, so moving it into a generated registrant changes only who
holds it. On macOS the registrar exposes `view` and `viewController`, but
neither promises a window at registration, so the plugin should read the
window from `MpvHostView.window` and move its `NSWindow.didChangeScreenNotification`
observer to the host view's `viewDidMoveToWindow`, and take `focusFallback`
from `registrar.view`. The public `register(with:)` must return `Void` and the
class must conform to `FlutterPlugin`, unlike today's `register(with:window:flutterView:)`.
Check first in Task 7: the screen-change report after dragging the window to
a second display, and on an iPhone that locking still pauses playback with
`AppDelegate` no longer referencing the plugin.

**Step 2, podspec and `Package.swift` side by side (unverified on hardware).**
`flutter create --template=plugin --platforms=darwin` generates exactly this
layout: `darwin/<name>.podspec` whose `source_files` points into
`darwin/<name>/Sources/<name>/`, next to `darwin/<name>/Package.swift` with
iOS 15 and macOS 12 platforms and a `FlutterFramework` package dependency.
`podhelper.rb` symlinks every plugin before deciding which to install as pods,
and skips only plugins that have a `Package.swift` while SwiftPM is enabled,
so CocoaPods-only libs packages still install as pods in that mixed mode. One
consequence for the port: SwiftPM compiles every file in the target for both
platforms, so the `+macOS`, `+iOS`, `MpvHostView` and `BackgroundSuspension`
files need whole-file `#if os(...)` guards (or `s.osx`/`s.ios` source lists on
the CocoaPods side and per-platform conditions on the SwiftPM side). Check
first in Task 8: `flutter build macos` and `flutter build ios --simulator`
with SwiftPM on and off.

**Step 3, Windows window-proc delegate (unverified on hardware; refines the
spec).** `RegisterTopLevelWindowProcDelegate` works only because the template
runner forwards every top-level message through
`HandleTopLevelWindowProc`, and the engine's own delegates (display and
lifecycle) never consume `WM_MOVE`, `WM_WINDOWPOSCHANGED`, `WM_DISPLAYCHANGE`
or `WM_DESTROY`. The plugin sees `WM_DESTROY` before `Win32Window` handles it,
so the engine is still alive when `Shutdown` drains its replies, as it is
today from `OnDestroy`. Plugin delegates run in registration order, which is
alphabetical, so `media_kit_hdr` runs ahead of `window_manager` in Mydia.
What the spec does not say: the template calls `RegisterPlugins` before
`SetChildContent`, and the engine creates the view HWND as a child of
`HWND_MESSAGE`, so `GetAncestor(view, GA_ROOT)` at registration does not
return the top-level window. The plugin must resolve the owner lazily, from
the `hwnd` the delegate receives or at the first `attach`, and the
`ReplyQueue` wake-up must post to that resolved window (or to a message-only
window the plugin owns) rather than to an HWND captured in the constructor.
Check first in Task 9: move, resize, minimize and topmost with a video
attached, then close mid-playback.

**Step 4, Linux realize order and CSS (verified headless).** The Flutter
3.50.1 template calls `fl_register_plugins` after `gtk_container_add` and
`gtk_widget_realize`. A spike plugin built from the #1590 sources with its own
`CMakeLists.txt` (pkg-config deps, color-management-v1 generation, C++17)
compiled and linked under `flutter build linux`, and on a headless Weston
Wayland compositor its registration saw a realized `GtkApplicationWindow`
toplevel from `fl_plugin_registrar_get_view` with a non-null `wl_surface`.
With Mydia's `kFrameCss` installed at `GTK_STYLE_PROVIDER_PRIORITY_APPLICATION`
(its `mydia-video` rule removed, and a more specific
`window.mydia-frame.background:not(.nope)` black rule added), the plugin's
`window.media-kit-hdr-video` rule at `APPLICATION + 1` read
`rgba(0,0,0,0)` with the class on and `rgb(0,0,0)` with it off: GTK3 resolves
a property from the highest-priority provider first, whatever the selector
specificity in lower ones. Destroying the window fired the plugin's `destroy`
teardown. This contradicts one line of the spec: the plugin cannot free
itself "through the registrar's lifetime", because the generated registrant
holds the `FlPluginRegistrar` in a `g_autoptr` and it was finalized as soon as
registration returned. A weak reference on the `FlView` freed the plugin
correctly in the spike. Not checked: pixels on a colour-managed desktop (Task
10).

**Step 5, wayland-protocols on CI (verified; contradicts the spec).** In
`ubuntu:24.04`, the packaged wayland-protocols is 1.45
(`1.45-1~ubuntu0.24.04.2` from noble-updates; the release pocket has 1.34)
and ships `staging/color-management/color-management-v1.xml`. The ported
protocol code, `wayland_display.cc`, `mpv_wayland_surface.cc` and both ctests
compiled against it with Ubuntu's libmpv, and both ctests passed. So the CI
line "Ubuntu's packaged wayland-protocols is older than 1.41" holds only for
22.04 (1.25); on `ubuntu-24.04` `apt-get install wayland-protocols` is enough.
A from-source pin also works there:
`apt-get install meson ninja-build libwayland-dev curl xz-utils`, download
`https://gitlab.freedesktop.org/wayland/wayland-protocols/-/releases/1.48/downloads/wayland-protocols-1.48.tar.xz`,
`meson setup build --prefix=/usr/local -Dtests=false`,
`meson install -C build`, after which `pkg-config --modversion
wayland-protocols` prints 1.48. The code binds `wp_color_manager_v1` at
version 1, which 1.45 (version 1) and 1.48 (version 2) both offer.

**Step 6, duplicate-libmpv guard reachability (partly verified; contradicts
the spec on Windows).** Flutter's `generated_plugins.cmake` (the same loop on
Linux and Windows) adds plugin subdirectories in alphabetical order, so
`media_kit_hdr_libs_windows` configures before `media_kit_libs_windows_video`
and `if(TARGET media_kit_libs_windows_video_plugin)` is false when the guard
runs. Two stub plugins under `flutter build linux` showed that
`media_kit_libs_windows_video IN_LIST FLUTTER_PLUGIN_LIST` and the
`${CMAKE_SOURCE_DIR}/flutter/ephemeral/.plugin_symlinks/media_kit_libs_windows_video`
symlink are both visible at that point; the guard should use the list. On
Apple, `podhelper.rb` creates every plugin's symlink while the Podfile is
evaluated, before CocoaPods evaluates any path podspec. Evaluated with
CocoaPods 1.17 (`pod ipc spec` through the symlink), `__dir__` kept the
`.symlinks/plugins/media_kit_hdr_libs_macos/macos` path, and
`File.expand_path('../../media_kit_libs_macos_video', __dir__)` detected the
stock plugin exactly when its symlink existed. `File.join(__dir__, '..', '..',
...)` gave a false positive, because the kernel resolves `..` through the
symlink into the pub cache, where the stock package may well be present.
Prefer reading `.flutter-plugins-dependencies` next to the app (one level
above `Pod::Config.instance.installation_root` under `pod install`), with the
lexical symlink check as the fallback. Check first in Task 8: the same podspec
under a real `pod install` on a Mac.

**Step 7, Mydia web build (verified).** With `wakelock_plus` and the spike
package (a Dart library importing `media_kit`, `wakelock_plus` and
`flutter/services.dart`, with no `dart:io`) added to `player/pubspec.yaml` and
referenced from `main.dart`, `flutter build web --release --base-href /player/
--tree-shake-icons --pwa-strategy=none` succeeded after the usual
`build_runner` codegen. The package's platform list omits web, which pub and
the web build accept. The changes were reverted.

## Verification

- New repo: CI as above. Before the first publish, run the example by hand on
  an EDR Mac (headroom rises above 1.2 on a PQ clip), an iOS 16+ device, a
  Windows HDR display and a colour-managed Wayland desktop in HDR mode
  (surface tagged bt.2020/PQ, retagged when HDR is toggled mid-playback), as
  `RELEASING.md` records.
- Mydia PR: `./dev player test`, the player CI checks (analyze, Linux and web
  builds), the macOS and Windows builds, the Flatpak build and smoke, the
  AppImage build, `integration_test/windows_libmpv_test.dart`,
  `integration_test/linux_surface_test.dart` (with and without the forced
  attach failure), and the same device checks against real Mydia playback,
  including the texture fallback through the legacy switch and the stats HDR,
  Color and Display rows on every platform. #1592's device checks repeat: on
  an iPhone the screen stays on past auto-lock, locking pauses playback, and
  locking before the first frame plays no audio; on Windows with HDR output
  the screensaver does not start mid-playback.

## Out of scope

- An Android surface. Android's `hwdec=mediacodec` texture path is unchanged.
- An X11 surface. X11 and XWayland sessions stay on the texture path.
- Shipping libmpv for Linux.
- Dolby Vision claims, which remain Mydia policy.
- Proposing the package to media-kit upstream. The design keeps that open; it
  is not a deliverable.
