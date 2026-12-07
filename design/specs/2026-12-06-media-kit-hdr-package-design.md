# media_kit_hdr: the HDR surface as a standalone package

Date: 2026-12-06
Status: approved design, pending spec review

## Goal

Move the player's HDR video output out of Mydia into a standalone, MIT-licensed
set of pub.dev packages that depend only on Flutter, `media_kit` and native
platform libraries, so any media_kit app can render HDR through mpv's
`gpu-next`, and Mydia consumes it like any other dependency.

Success means:

- Mydia's player holds no mpv-surface native code, no Runner wiring for it and
  no HDR `dependency_overrides`.
- HDR behaves on macOS, iOS and Windows exactly as it does today.
- The package contains nothing Mydia-specific: no Mydia imports, names, channel
  prefixes, settings or policy.

Prior designs this builds on: `2026-11-17-player-apple-hdr-output-design.md`,
`2026-11-28-player-ios-hdr-output-design.md`,
`2026-12-06-player-shared-mpv-surface-design.md` and
`2026-12-06-player-windows-hdr-output-design.md`.

## Decisions

| Question | Decision |
| --- | --- |
| What "upstreamable" means | A standalone pub.dev package any media_kit app can use, which could later be offered to media-kit as is |
| libmpv | Separate libs packages that bundle the HDR libmpv builds |
| Dart scope | Widget plus controller; fallback policy stays in the app |
| Location | A new repo, `getmydia/media_kit_hdr` |
| Structure | One plugin package plus three libs packages, not federated |
| Platforms (v1) | macOS, iOS, Windows. Android, Linux and web report unsupported |
| License | MIT, matching media_kit |

## Packages

The repo is a pub workspace:

| Package | Contents | Depends on |
| --- | --- | --- |
| `media_kit_hdr` | Dart API; `darwin/` (shared Swift, `sharedDarwinSource: true`); `windows/` (C++) | `flutter`, `media_kit` |
| `media_kit_hdr_libs_macos` | podspec and Makefile fetching the `video-hdr` macOS xcframeworks | none |
| `media_kit_hdr_libs_ios` | the same for iOS | none |
| `media_kit_hdr_libs_windows` | CMake fetching the pinned shinchiro libmpv (mpv 0.42) | none |
| `example/` | a minimal player: `HdrVideo` where supported, media_kit_video's `Video` otherwise | all of the above, plus `media_kit_video` |

The plugin is not federated. A platform interface package would freeze the
channel contract early and serves only third-party implementations, which do
not exist. Split one out if an Android or Linux implementation appears.

Both native plugins already resolve libmpv's symbols at runtime (`dlsym` in
`MpvApi.swift`, `LoadLibraryW`/`GetProcAddress` in `libmpv_writer.cpp`), so the
plugin never links against a libs package. A stock libmpv simply refuses the
attach (`refused`), and the app falls back.

### What moves out of Mydia

- Dart: `MpvSurface`, `MpvSurfaceChannel`, `DisplayInfo`, `VideoOutputStart`
  (`core/player/mpv_surface_channel.dart`); `surfaceAttachOptions`,
  `colorspaceHintFor`, `panscanFor` (`core/player/surface_attach_options.dart`);
  `MpvSurfaceBinding`, `SurfaceAttach` and the platform-view part of
  `PlayerVideoSurface` (`presentation/widgets/video_surface/player_video_surface.dart`);
  `surfaceUsesPlatformView`.
- Native: `player/darwin/MpvSurface/`, `player/{macos,ios}/Runner/MpvSurface/`,
  `player/windows/runner/mpv_surface/`.
- Native tests: `player/darwin/RunnerTests/`, the surface files in
  `player/{macos,ios}/RunnerTests/`, and the surface tests in
  `player/windows/runner/tests/`.
- libmpv packaging: `player/packages/media_kit_libs_{macos,ios,windows}_video_hdr/`.

### What stays in Mydia

- The per-playback path decision (`core/player/mac_video_output.dart`), the
  legacy-output switch, the failure-version marker and
  `surfaceAttachFailureRecords`.
- HDR claims (`hdr_claims.dart`, `mac_hdr_claims.dart`) and the
  `DeviceProfileHolder` sync.
- `MydiaSubtitleView`, `SurfaceSubtitleLift` and the chrome.
- Stats row wording.
- `player/packages/media_kit_video` (the Linux EGL patch), which has nothing to
  do with HDR.

### Names

The method channel becomes `media_kit_hdr/surface`, the display event channel
`media_kit_hdr/surface/display`, and the platform view type
`media_kit_hdr/surface-view`. Log lines use the `[media_kit_hdr]` prefix. The
word "Mydia" appears nowhere in the package.

## Public API

```dart
/// Whether this platform and OS can host the surface: macOS 12+, iOS 15+,
/// Windows 10+. False on web, Android and Linux, where apps use
/// media_kit_video's Video.
bool get hdrSurfaceSupported;

/// Today's surfaceAttachOptions: vo=gpu-next, the platform's gpu-api,
/// gpu-context and hwdec, target-colorspace-hint=no, and the quality options
/// media_kit lowers for its texture.
List<(String, String)> defaultHdrAttachOptions({TargetPlatform? platform});

enum HdrAttachResult { attached, refused, unavailable, cancelled }
enum HdrOutputStart { started, failed, timedOut }
enum HdrVideoFit { contain, cover }

class HdrDisplayInfo {
  final double edrHeadroom;
  final double potentialHeadroom;
  final String screenName;
}

/// One per Player. Today's MpvSurfaceBinding.
class HdrVideoController {
  HdrVideoController(Player player, {List<(String, String)>? attachOptions});

  final Player player;

  /// Waits for the platform view (none on Windows) and the player's handle,
  /// then writes wid, the attach options, and vid=auto last. Never throws.
  Future<HdrAttachResult> attach();

  /// Call once the source's tracks are known. Polls for up to 2 seconds.
  Future<HdrOutputStart> awaitVideoOutput();

  /// Sent as panscan now, or on attach.
  void setFit(HdrVideoFit fit);

  /// Escape hatch for any other mpv property. A refusal is logged.
  Future<void> setOption(String name, String value);

  /// Idempotent, bounded at 7 seconds, never throws. Must complete before
  /// player.dispose().
  Future<void> detach();

  Stream<HdrDisplayInfo> get display;
}

/// The bare surface: a black platform view on macOS and iOS, a transparent
/// box on Windows (mpv draws behind the Flutter window). No subtitles, no
/// chrome; apps stack their own over it.
class HdrVideo extends StatefulWidget {
  const HdrVideo({
    super.key,
    required HdrVideoController controller,
    HdrVideoFit fit = HdrVideoFit.contain,
  });
}
```

Behavior carried over unchanged:

- Attach is explicit. The app decides what a `failed` start means for it, and
  the example shows the pattern: attach, wait for tracks, `awaitVideoOutput`,
  fall back to `Video` on `failed` or `timedOut`.
- The controller switches `target-colorspace-hint` on for PQ and HLG sources
  and off for SDR as `videoParams.gamma` changes. This is a correctness rule
  (SDR renders too dark with it on, see the Apple HDR design), not policy, so
  it is not optional.
- The view keeps a global key owned by the controller, so moving the widget
  between layouts does not recreate the native view and detach the output.
- Timeouts: 5 seconds for the platform view, 5 seconds for the attach reply,
  2 seconds for the output check (native side), 3 seconds for the native
  detach wait, 7 seconds for the detach reply.
- Error codes: `attach-failed` maps to `refused`; `host-failed`, a missing
  plugin, a missing view and a reply timeout map to `unavailable`.
- With `libass: true`, mpv draws subtitles into the surface itself.
- On Windows the app's route must clear to `Colors.transparent` while the
  surface shows. This is documented in the README; the plugin cannot do it.

The `attachOptions` override replaces Mydia's `@visibleForTesting`
`MpvSurfaceChannel.withAttachOptions`, and lets apps tune quality options.

## Native changes needed to become a plugin

Today each Runner wires the plugin by hand. As a plugin, registration happens
in `RegisterGeneratedPlugins`, so:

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
- The plugin ships both a podspec and a `Package.swift`. The libs packages stay
  CocoaPods-only in v1, because their Makefile download runs when CocoaPods
  evaluates the podspec. A SwiftPM `binaryTarget(url:checksum:)` variant is a
  later option.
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
symlinks Flutter generates, and the CMake file checks for the stock package's
target. The spike confirms both checks are reachable at build time.

`getmydia/libmpv-darwin-build` (branch `mydia/video-hdr`) stays the source of
the Apple frameworks. Its manual EDR smoke step moves into the new repo's
`RELEASING.md`. The READMEs keep their Apache-2.0 and LGPL/GPL notices.

## Repo bootstrap

1. Extract the paths listed under "What moves out of Mydia" with
   `git filter-repo` into `getmydia/media_kit_hdr`, so blame and the reasoning
   in commit messages survive.
2. In the first commit on top, relicense to MIT, noting that the code came from
   Mydia (AGPL-3.0) under its sole author's relicense.
3. Restructure into the workspace layout, rename channels, types and packages,
   and drop the Mydia-only lines (claims, settings, version reads) in normal
   commits. History is not rewritten to remove them.
4. Add the example app, README, CHANGELOGs and `RELEASING.md`.

## CI for the new repo

- Dart analyze and unit tests for the controller against a fake surface (the
  current binding tests move over).
- macOS: build the example and run the shared Swift core tests and the macOS
  tests through the example's `RunnerTests`.
- iOS: build the example for the simulator and run the iOS tests.
- Windows: build the example and run the C++ GoogleTest suite.
- No GPU or HDR assertions: hosted runners have no usable Metal device or HDR
  display. That stays a manual release step.

## Mydia migration

One PR, a clean break with no dual path:

- `player/pubspec.yaml`: drop `media_kit_libs_video` and the three `*_video_hdr`
  overrides. Add `media_kit_libs_android_video`, `media_kit_libs_linux`,
  `media_kit_hdr` and the three `media_kit_hdr_libs_*`. Pin to a git ref while
  iterating and switch to pub.dev versions before merge.
- Delete the moved native sources and tests, the Runner wiring in
  `MainFlutterWindow.swift`, `AppDelegate.swift` and `flutter_window.cpp`/`.h`,
  the pbxproj entries, and the surface targets in
  `windows/runner/CMakeLists.txt` and `windows/runner/tests/`.
- `PlayerVideoSurface` becomes a thin wrapper: `HdrVideo`, then
  `MydiaSubtitleView`, then the chrome. The player screen holds an
  `HdrVideoController`. `surfaceAttachFailureRecords`, the failure marker, the
  legacy switch and the claims sync stay, keyed on the package's enums.
- `player/docs/playback.md`: the surface sections shrink to Mydia's policy and
  a pointer to the package README. The native mechanics (the EDR commit tick,
  `hitTest`, blur-behind, z-order, the libmpv build) move into the package's
  docs. `player/docs/packaging.md` loses the Windows libmpv section in favor of
  the libs package README.
- Policy tests under `player/test/` stay; tests of plugin mechanics move.
- Nix CI (`nix/ci/player.nix`) needs the new packages in `pubspec.lock.json`;
  the Linux and web checks must keep passing with the HDR packages present but
  unused.

## Errors

The semantics stay as they are, under the package's names. `attach` never
throws and reports `refused` or `unavailable`. `awaitVideoOutput` maps a
`PlatformException` to `timedOut`. `detach` never throws, and the native side
keeps host views alive when the output does not clear. The package persists
nothing: whether a refusal is remembered across launches is the app's
decision.

## Risks, checked first

The implementation plan starts with a spike on:

1. Registration timing as a generated plugin on macOS and iOS (window lookup,
   lifecycle notifications).
2. Windows teardown and z-order through the window-proc delegate instead of
   the runner.
3. The podspec and `Package.swift` side by side, with the libs packages on
   CocoaPods.
4. Mydia's web build with the package in its dependencies.

## Verification

- New repo: CI as above. Before the first publish, run the example by hand on
  an EDR Mac (headroom rises above 1.2 on a PQ clip), an iOS 16+ device and a
  Windows HDR display, as `RELEASING.md` records.
- Mydia PR: `./dev player test`, the player CI checks (analyze, Linux and web
  builds), the macOS and Windows builds, `integration_test/windows_libmpv_test.dart`,
  and the same three device checks against real Mydia playback, including the
  texture fallback through the legacy switch and the stats HDR and Display
  rows.

## Out of scope

- Android and Linux surfaces. Android's `hwdec=mediacodec` texture path is
  unchanged.
- Dolby Vision claims, which remain Mydia policy.
- Proposing the package to media-kit upstream. The design keeps that open; it
  is not a deliverable.
