# iOS HDR Output Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Enable true Extended Dynamic Range (EDR) HDR playback on iPhone and iPad (iOS/iPadOS 16+) using mpv `vo=gpu-next`, `libplacebo`, and MoltenVK rendering into a `CAMetalLayer` hosted in a `UiKitView`, while keeping iOS 15 on the SDR texture path.

**Architecture:** Extend `getmydia/libmpv-darwin-build`'s `video-hdr` variant to build `ios-universal` xcframeworks with a small `TARGET_OS_IPHONE`-gated `video/out/vulkan/context_moltenvk.m` patch (`gpu-context=moltenvk`, `wid` = `CAMetalLayer *`), override `media_kit_libs_ios_video` via a local package mirroring macOS, add a UIKit `MpvSurfacePlugin` + `MpvHostView` with iOS backgrounding (`vid=no`/`vid=auto` under `beginBackgroundTask`) and iOS 16+ EDR commit/headroom reporting, and generalize the existing Dart surface stack (`chooseVideoOutputPath`, `surfaceAttachOptions`, `PlayerVideoSurface`, `mac_hdr_claims`, Diagnostics, and stats) from macOS-only to Apple (macOS + iOS 16+).

**Tech Stack:** Flutter/Dart (`media_kit`, `flutter_riverpod`), Swift/UIKit/QuartzCore (`CAMetalLayer`, `FlutterPlatformView`), Objective-C/Vulkan/MoltenVK (`VK_EXT_metal_surface`), Nix (`getmydia/libmpv-darwin-build`), XCTest (`RunnerTests`).

**Spec:** `design/specs/2026-11-28-player-ios-hdr-output-design.md`

## Global Constraints

- **Worktree:** All edits and commits happen in `.worktrees/feat-ios-hdr-output` on branch `feat/ios-hdr-output`.
- **iOS deployment target:** Keep `player/ios/Podfile` at `platform :ios, '15.0'`. Guard `wantsExtendedDynamicRangeContent`, `currentEDRHeadroom`, and `potentialEDRHeadroom` with `#available(iOS 16.0, *)`.
- **iOS 15 gate:** iOS 15 devices stay on `VideoOutputPath.texture` and never instantiate `UiKitView('mydia/mpv-surface')`.
- **macOS parity:** Do not modify macOS's `macvk` context, `MpvSurfacePlugin.swift`, or existing persisted preference keys (`legacy_mac_video_output`, `mac_surface_failed_version`).
- **Dolby Vision gate:** `iosDolbyVisionVerified` ships `false` and is independent of `macDolbyVisionVerified`; flip only after manual real-device DV Profile 5 verification AND after live per-playback profile claims replace startup-only caching.
- **Git commits:** Run `git commit` inside `devenv shell -- git commit ...` and verify every commit with `git show --stat` and `git status --porcelain`.

---

## File Structure

### Dart (modified & tested)
- `player/lib/core/player/mac_video_output.dart` — add `parseIosMajorVersion`, generalize `chooseVideoOutputPath` / `resolveVideoOutputChoice` for iOS 16+
- `player/lib/core/player/surface_attach_options.dart` — parameterize `surfaceAttachOptions({TargetPlatform? platform})` (`moltenvk` on iOS, `macvk` on macOS)
- `player/lib/core/player/mpv_surface_channel.dart` — pass `defaultTargetPlatform` into `surfaceAttachOptions`
- `player/lib/presentation/widgets/video_surface/player_video_surface.dart` — build `UiKitView` on iOS, `AppKitView` on macOS; allow iOS 16+ in `resolveMacVideoOutput`
- `player/lib/core/player/mac_hdr_claims.dart` — add `iosDolbyVisionVerified`, `iosHdrFormats`, generalize `nativeProfileHdrFormats`
- `player/lib/core/player/device_profile_native.dart` & `device_profile_provider.dart` — resolve iOS output path for HDR claims
- `player/lib/presentation/screens/settings/diagnostics_screen.dart` — show legacy video output toggle & status on iOS 16+ as well as macOS
- `player/lib/l10n/app_en.arb` — generalize `statsWhyMacSurfaceFallback` copy to "this device"

### Native iOS (created & modified)
- `player/ios/Runner/MpvSurface/MpvApi.swift` — `MpvApi` protocol + `LiveMpvApi` (`dlsym`)
- `player/ios/Runner/MpvSurface/MpvHostView.swift` — `UIView` with `CAMetalLayer`, `drawableSize` layout sync, `#available(iOS 16.0, *)` `commitEdrState()`, `willMove(toWindow: nil)`
- `player/ios/Runner/MpvSurface/MpvSurfacePlugin.swift` — platform view factory, serial queue, method channel, background/foreground Metal teardown/resume, EDR headroom event channel
- `player/ios/Runner/AppDelegate.swift` — register `MpvSurfacePlugin`
- `player/ios/Runner.xcodeproj/project.pbxproj` — add `MpvSurface/*` to `Runner` and `MpvSurfacePluginTests.swift` to `RunnerTests`
- `player/ios/RunnerTests/MpvSurfacePluginTests.swift` — XCTest unit suite with `FakeMpvApi`

### Local iOS libmpv HDR package (created & wired)
- `player/packages/media_kit_libs_ios_video_hdr/` — local override package for `media_kit_libs_ios_video` pointing at `getmydia/libmpv-darwin-build` `ios-universal-video-hdr`
- `player/pubspec.yaml` — add `media_kit_libs_ios_video` under `dependency_overrides`

---

### Task 1: Generalize `mac_video_output.dart` for iOS 16+ eligibility

**Files:**
- Modify: `player/lib/core/player/mac_video_output.dart:1-89`
- Test: `player/test/core/player/mac_video_output_test.dart`

**Interfaces:**
- Consumes: `dart:io` `Platform.operatingSystemVersion` (only when `iosOsVersion` is omitted on iOS)
- Produces:
  - `int? parseIosMajorVersion(String osVersion)`
  - `VideoOutputPath chooseVideoOutputPath({required TargetPlatform platform, required bool isWeb, required bool legacyHatch, required String? failedVersion, required String appVersion, int? iosMajorVersion})`
  - `Future<MacVideoOutputChoice> resolveVideoOutputChoice({required Future<bool> Function() readLegacyHatch, required Future<String?> Function() readFailedVersion, required String appVersion, TargetPlatform? platform, bool? isWeb, int? iosMajorVersion})`

- [ ] **Step 1: Read existing `mac_video_output_test.dart` and add failing iOS 15 / iOS 16+ tests**

Add these test cases to `player/test/core/player/mac_video_output_test.dart`:

```dart
group('parseIosMajorVersion', () {
  test('parses standard Apple operatingSystemVersion strings', () {
    expect(parseIosMajorVersion('Version 16.0 (Build 20A362)'), 16);
    expect(parseIosMajorVersion('Version 17.4.1 (Build 21E236)'), 17);
    expect(parseIosMajorVersion('Version 15.8.2 (Build 19H384)'), 15);
    expect(parseIosMajorVersion('18.1'), 18);
  });

  test('returns null for unparseable strings', () {
    expect(parseIosMajorVersion(''), isNull);
    expect(parseIosMajorVersion('unknown'), isNull);
  });
});

group('chooseVideoOutputPath on iOS', () {
  test('uses surface on iOS 16+ with no hatch or failure', () {
    expect(
      chooseVideoOutputPath(
        platform: TargetPlatform.iOS,
        isWeb: false,
        legacyHatch: false,
        failedVersion: null,
        appVersion: '1.0.0+1',
        iosMajorVersion: 16,
      ),
      VideoOutputPath.surface,
    );
  });

  test('stays on texture on iOS 15 or unknown iOS version', () {
    expect(
      chooseVideoOutputPath(
        platform: TargetPlatform.iOS,
        isWeb: false,
        legacyHatch: false,
        failedVersion: null,
        appVersion: '1.0.0+1',
        iosMajorVersion: 15,
      ),
      VideoOutputPath.texture,
    );
    expect(
      chooseVideoOutputPath(
        platform: TargetPlatform.iOS,
        isWeb: false,
        legacyHatch: false,
        failedVersion: null,
        appVersion: '1.0.0+1',
        iosMajorVersion: null,
      ),
      VideoOutputPath.texture,
    );
  });

  test('falls back to texture on iOS 16+ when hatch is on or version failed', () {
    expect(
      chooseVideoOutputPath(
        platform: TargetPlatform.iOS,
        isWeb: false,
        legacyHatch: true,
        failedVersion: null,
        appVersion: '1.0.0+1',
        iosMajorVersion: 17,
      ),
      VideoOutputPath.texture,
    );
    expect(
      chooseVideoOutputPath(
        platform: TargetPlatform.iOS,
        isWeb: false,
        legacyHatch: false,
        failedVersion: '1.0.0+1',
        appVersion: '1.0.0+1',
        iosMajorVersion: 17,
      ),
      VideoOutputPath.texture,
    );
  });
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/core/player/mac_video_output_test.dart`
Expected: FAIL (`parseIosMajorVersion` undefined, `iosMajorVersion` named parameter undefined).

- [ ] **Step 3: Implement `parseIosMajorVersion` and iOS 16+ support in `mac_video_output.dart`**

Update `player/lib/core/player/mac_video_output.dart`:
- Add `import 'dart:io' show Platform;` (guarded by `!kIsWeb` before reading `Platform.operatingSystemVersion` — or use a small conditional helper if web compiles this file; check `flutter analyze` and web compilation! Because `player/lib/core/player/mac_video_output.dart` is imported by `player_video_surface.dart` which compiles on web, use a conditional import `ios_os_version_stub.dart` / `ios_os_version_native.dart` so web never imports `dart:io`!).
- Create `player/lib/core/player/ios_os_version_stub.dart`:
  ```dart
  int? currentIosMajorVersion() => null;
  ```
- Create `player/lib/core/player/ios_os_version_native.dart`:
  ```dart
  import 'dart:io' show Platform;

  import 'mac_video_output.dart' show parseIosMajorVersion;

  int? currentIosMajorVersion() =>
      Platform.isIOS ? parseIosMajorVersion(Platform.operatingSystemVersion) : null;
  ```
- In `mac_video_output.dart`:
  ```dart
  import 'ios_os_version_stub.dart'
      if (dart.library.io) 'ios_os_version_native.dart'
      as ios_os;

  /// The minimum iOS major version supporting `CAMetalLayer` EDR and
  /// `UIScreen.currentEDRHeadroom`.
  const int minIosHdrMajorVersion = 16;

  final _iosVersionPattern = RegExp(r'(\d+)(?:\.\d+)*');

  /// Extracts the major OS version from `Platform.operatingSystemVersion`
  /// (e.g. `"Version 17.4.1 (Build 21E236)"` -> `17`), or null if unparseable.
  int? parseIosMajorVersion(String osVersion) {
    final match = _iosVersionPattern.firstMatch(osVersion);
    if (match == null) return null;
    return int.tryParse(match.group(1)!);
  }

  /// Whether [platform] (with [iosMajorVersion] on iOS) supports the native
  /// mpv gpu-next surface.
  bool supportsAppleSurface({
    required TargetPlatform platform,
    required bool isWeb,
    int? iosMajorVersion,
  }) {
    if (isWeb) return false;
    return switch (platform) {
      TargetPlatform.macOS => true,
      TargetPlatform.iOS =>
        (iosMajorVersion ?? ios_os.currentIosMajorVersion() ?? 0) >=
            minIosHdrMajorVersion,
      _ => false,
    };
  }
  ```
  Update `chooseVideoOutputPath` to check `supportsAppleSurface(platform: platform, isWeb: isWeb, iosMajorVersion: iosMajorVersion)` and pass `iosMajorVersion` through `resolveVideoOutputChoice`. (Note: in `chooseVideoOutputPath`, when `platform == TargetPlatform.iOS` and caller explicitly passes `iosMajorVersion: null`, distinguish "not passed" vs "explicitly null" or pass `iosMajorVersion` explicitly from `resolveVideoOutputChoice` using `ios_os.currentIosMajorVersion()` so unit tests passing `iosMajorVersion: null` deterministically test the unparseable/unknown case.)

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/core/player/mac_video_output_test.dart`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output
devenv shell -- git add player/lib/core/player/mac_video_output.dart player/lib/core/player/ios_os_version_stub.dart player/lib/core/player/ios_os_version_native.dart player/test/core/player/mac_video_output_test.dart
devenv shell -- git commit -m "feat(player): gate Apple mpv surface eligibility to macOS and iOS 16+"
```

---

### Task 2: Parameterize `surfaceAttachOptions` & `MpvSurfaceChannel` for iOS (`moltenvk`)

**Files:**
- Modify: `player/lib/core/player/surface_attach_options.dart:1-56`
- Modify: `player/lib/core/player/mpv_surface_channel.dart:78-95`
- Test: `player/test/core/player/surface_attach_options_test.dart`

**Interfaces:**
- Produces:
  - `List<(String, String)> surfaceAttachOptions({TargetPlatform? platform})`

- [ ] **Step 1: Add failing test for iOS `gpu-context=moltenvk`**

In `player/test/core/player/surface_attach_options_test.dart`, add:

```dart
test('uses moltenvk on iOS and macvk on macOS', () {
  expect(
    surfaceAttachOptions(platform: TargetPlatform.iOS),
    contains(('gpu-context', 'moltenvk')),
  );
  expect(
    surfaceAttachOptions(platform: TargetPlatform.macOS),
    contains(('gpu-context', 'macvk')),
  );
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/core/player/surface_attach_options_test.dart`
Expected: FAIL (`platform` parameter not defined).

- [ ] **Step 3: Update `surface_attach_options.dart` and `mpv_surface_channel.dart`**

In `player/lib/core/player/surface_attach_options.dart`:

```dart
import 'package:flutter/foundation.dart' show TargetPlatform, defaultTargetPlatform;

List<(String, String)> surfaceAttachOptions({TargetPlatform? platform}) {
  final target = platform ?? defaultTargetPlatform;
  final gpuContext = target == TargetPlatform.iOS ? 'moltenvk' : 'macvk';
  return [
    ('vo', 'gpu-next'),
    ('gpu-api', 'vulkan'),
    ('gpu-context', gpuContext),
    ('target-colorspace-hint', 'no'),
    ('hwdec', 'videotoolbox'),
    ('scale', 'lanczos'),
    ('dscale', 'hermite'),
    ('dither', 'fruit'),
    ('correct-downscaling', 'yes'),
    ('linear-downscaling', 'yes'),
    ('sigmoid-upscaling', 'yes'),
    ('hdr-compute-peak', 'auto'),
  ];
}
```

`MpvSurfaceChannel.attach` already calls `surfaceAttachOptions()` which defaults to `defaultTargetPlatform`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/core/player/surface_attach_options_test.dart`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output
devenv shell -- git add player/lib/core/player/surface_attach_options.dart player/test/core/player/surface_attach_options_test.dart
devenv shell -- git commit -m "feat(player): use gpu-context=moltenvk in surfaceAttachOptions on iOS"
```

---

### Task 3: Generalize `PlayerVideoSurface` (`UiKitView` on iOS) & output resolution

**Files:**
- Modify: `player/lib/presentation/widgets/video_surface/player_video_surface.dart:240-315`
- Test: `player/test/presentation/widgets/video_surface/player_video_surface_test.dart`

**Interfaces:**
- Consumes: `supportsAppleSurface`, `resolveVideoOutputChoice` from Task 1
- Produces: `PlayerVideoSurface` building `UiKitView` on `TargetPlatform.iOS` and `AppKitView` on `TargetPlatform.macOS`

- [ ] **Step 1: Add failing widget test for `UiKitView` on iOS**

In `player/test/presentation/widgets/video_surface/player_video_surface_test.dart`, add a test with `debugDefaultTargetPlatformOverride = TargetPlatform.iOS` asserting `find.byType(UiKitView)` finds one widget with `viewType == mpvSurfaceViewType` (and reset `debugDefaultTargetPlatformOverride = null` in `addTearDown`).

- [ ] **Step 2: Run test to verify it fails**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/presentation/widgets/video_surface/player_video_surface_test.dart`
Expected: FAIL (`AppKitView` rendered instead of `UiKitView`).

- [ ] **Step 3: Update `PlayerVideoSurface` and `resolveMacVideoOutput`**

In `player/lib/presentation/widgets/video_surface/player_video_surface.dart`:
- Replace the direct `AppKitView(...)` with:
  ```dart
  child: defaultTargetPlatform == TargetPlatform.iOS
      ? UiKitView(
          key: binding.viewKey,
          viewType: mpvSurfaceViewType,
          creationParamsCodec: const StandardMessageCodec(),
          onPlatformViewCreated: binding._onViewCreated,
        )
      : AppKitView(
          key: binding.viewKey,
          viewType: mpvSurfaceViewType,
          creationParamsCodec: const StandardMessageCodec(),
          onPlatformViewCreated: binding._onViewCreated,
        ),
  ```
- In `resolveMacVideoOutput(WidgetRef ref)`:
  Replace `if (kIsWeb || defaultTargetPlatform != TargetPlatform.macOS)` with:
  ```dart
  if (!supportsAppleSurface(platform: defaultTargetPlatform, isWeb: kIsWeb)) {
    return (path: VideoOutputPath.texture, failedEarlier: false);
  }
  ```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/presentation/widgets/video_surface/player_video_surface_test.dart`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output
devenv shell -- git add player/lib/presentation/widgets/video_surface/player_video_surface.dart player/test/presentation/widgets/video_surface/player_video_surface_test.dart
devenv shell -- git commit -m "feat(player): render UiKitView in PlayerVideoSurface on iOS 16+"
```

---

### Task 4: Generalize HDR claims (`iosDolbyVisionVerified`), Diagnostics escape hatch, and Stats copy

**Files:**
- Modify: `player/lib/core/player/mac_hdr_claims.dart:1-64`
- Modify: `player/lib/core/player/device_profile_native.dart:101-125`
- Modify: `player/lib/core/player/device_profile_provider.dart:59-77`
- Modify: `player/lib/presentation/screens/settings/diagnostics_screen.dart:220-299`
- Modify: `player/lib/l10n/app_en.arb:2242-2243` (and regenerate l10n)
- Test: `player/test/core/player/mac_hdr_claims_test.dart`, `player/test/presentation/screens/settings/diagnostics_screen_test.dart`

**Interfaces:**
- Consumes: `supportsAppleSurface`, `resolveVideoOutputChoice` from Task 1
- Produces:
  - `const bool iosDolbyVisionVerified = false;`
  - `List<String> iosHdrFormats(VideoOutputPath path, {bool dolbyVisionVerified = iosDolbyVisionVerified})`
  - `Future<List<String>> nativeProfileHdrFormats({required bool isMacOS, bool isIOS = false, Future<VideoOutputPath> Function()? resolvePath})`

- [ ] **Step 1: Add failing tests for `iosHdrFormats`, `nativeProfileHdrFormats(isIOS: true)`, and Diagnostics on iOS 16+**

In `player/test/core/player/mac_hdr_claims_test.dart`:
```dart
group('iosHdrFormats', () {
  test('matches nativeHdrFormats when iosDolbyVisionVerified is false', () {
    expect(iosDolbyVisionVerified, isFalse);
    expect(iosHdrFormats(VideoOutputPath.surface), nativeHdrFormats);
    expect(iosHdrFormats(VideoOutputPath.texture), nativeHdrFormats);
  });

  test('adds dolby_vision on surface only when verified', () {
    expect(
      iosHdrFormats(VideoOutputPath.surface, dolbyVisionVerified: true),
      ['dolby_vision', ...nativeHdrFormats],
    );
    expect(
      iosHdrFormats(VideoOutputPath.texture, dolbyVisionVerified: true),
      nativeHdrFormats,
    );
  });
});

test('nativeProfileHdrFormats resolves path on iOS', () async {
  var called = false;
  final result = await nativeProfileHdrFormats(
    isMacOS: false,
    isIOS: true,
    resolvePath: () async {
      called = true;
      return VideoOutputPath.surface;
    },
  );
  expect(called, isTrue);
  expect(result, iosHdrFormats(VideoOutputPath.surface));
});
```

In `player/test/presentation/screens/settings/diagnostics_screen_test.dart`, add a widget test verifying the legacy video output toggle appears on iOS 16+ (and does NOT appear on iOS 15).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/core/player/mac_hdr_claims_test.dart test/presentation/screens/settings/diagnostics_screen_test.dart`
Expected: FAIL.

- [ ] **Step 3: Implement changes in `mac_hdr_claims.dart`, `device_profile_native.dart`, `device_profile_provider.dart`, `diagnostics_screen.dart`, and `app_en.arb`**

- In `mac_hdr_claims.dart`: add `iosDolbyVisionVerified = false`, `iosHdrFormats(...)`, and extend `nativeProfileHdrFormats` with `bool isIOS = false`.
- In `device_profile_native.dart`:
  ```dart
  if (Platform.isMacOS || Platform.isIOS) {
    profile = profile.copyWith(
      hdrFormats: await nativeProfileHdrFormats(
        isMacOS: Platform.isMacOS,
        isIOS: Platform.isIOS,
        resolvePath: resolveMacOutputPath,
      ),
    );
  }
  ```
- In `diagnostics_screen.dart`: replace `final onMac = defaultTargetPlatform == TargetPlatform.macOS && !kIsWeb;` with `final showAppleSurface = supportsAppleSurface(platform: defaultTargetPlatform, isWeb: kIsWeb);` (with an optional `@visibleForTesting` `iosMajorVersion` override if needed for the iOS 15 vs 16+ widget test).
- In `player/lib/l10n/app_en.arb`: update `statsWhyMacSurfaceFallback` to `"Using the standard video output: the HDR renderer could not start on this device"` and run `flutter gen-l10n`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player && flutter test --concurrency=1 test/core/player/mac_hdr_claims_test.dart test/presentation/screens/settings/diagnostics_screen_test.dart test/presentation/screens/player/stats_context_builder_test.dart`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output
devenv shell -- git add player/lib/core/player/mac_hdr_claims.dart player/lib/core/player/device_profile_native.dart player/lib/core/player/device_profile_provider.dart player/lib/presentation/screens/settings/diagnostics_screen.dart player/lib/l10n/ player/test/core/player/mac_hdr_claims_test.dart player/test/presentation/screens/settings/diagnostics_screen_test.dart
devenv shell -- git commit -m "feat(player): wire iOS HDR claims, Diagnostics escape hatch, and fallback copy"
```

---

### Task 5: Native iOS `MpvSurfacePlugin`, `MpvHostView`, `MpvApi` & `RunnerTests`

**Files:**
- Create: `player/ios/Runner/MpvSurface/MpvApi.swift`
- Create: `player/ios/Runner/MpvSurface/MpvHostView.swift`
- Create: `player/ios/Runner/MpvSurface/MpvSurfacePlugin.swift`
- Create: `player/ios/RunnerTests/MpvSurfacePluginTests.swift`
- Modify: `player/ios/Runner/AppDelegate.swift:36-86`
- Modify: `player/ios/Runner.xcodeproj/project.pbxproj`

**Interfaces:**
- Consumes: Flutter platform channels `mydia/mpv-surface` (method) and `mydia/mpv-surface/display` (event), view type `mydia/mpv-surface`
- Produces: iOS `FlutterPlatformView` (`MpvHostView` backed by `CAMetalLayer`) + `MpvSurfacePlugin` registered in `AppDelegate`

- [ ] **Step 1: Create `MpvApi.swift`**

Copy the `MpvApi` protocol and `LiveMpvApi` (`dlsym(RTLD_DEFAULT, ...)`) pattern from `player/macos/Runner/MpvSurface/MpvApi.swift` into `player/ios/Runner/MpvSurface/MpvApi.swift`.

- [ ] **Step 2: Create `MpvHostView.swift`**

Implement `MpvHostView: UIView` (and a thin `FlutterPlatformView` wrapper `MpvPlatformView` returning `MpvHostView` from `view()`):
- `override class var layerClass: AnyClass { CAMetalLayer.self }`
- `var metalLayer: CAMetalLayer { layer as! CAMetalLayer }`
- `isUserInteractionEnabled = false`, `backgroundColor = .black`, `metalLayer.isOpaque = true`, `metalLayer.backgroundColor = UIColor.black.cgColor`
- `var attachedHandle: Int?` and `var onLeaveWindow: ((Int) -> Void)?`
- `layoutSubviews()` and `didMoveToWindow()` call `updateDrawableSize()`:
  ```swift
  func updateDrawableSize() {
    let scale = window?.windowScene?.screen.nativeScale ?? UIScreen.main.nativeScale
    if metalLayer.contentsScale != scale {
      metalLayer.contentsScale = scale
    }
    let width = max(1, (bounds.width * scale).rounded())
    let height = max(1, (bounds.height * scale).rounded())
    guard bounds.width > 0, bounds.height > 0 else { return }
    let size = CGSize(width: width, height: height)
    if metalLayer.drawableSize != size {
      metalLayer.drawableSize = size
    }
  }
  ```
- `commitEdrState()` guarded by `if #available(iOS 16.0, *)`: tracks last committed `(wantsExtendedDynamicRangeContent, colorspace, edrMetadata)` string for `metalLayer` and toggles `wantsExtendedDynamicRangeContent` false -> commit -> true -> commit when it changes.
- `willMove(toWindow newWindow: UIWindow?)`: when `newWindow == nil`, clears `attachedHandle` and invokes `onLeaveWindow?(handle)`.

- [ ] **Step 3: Create `MpvSurfacePlugin.swift`**

Implement `MpvSurfacePlugin: NSObject, FlutterPlatformViewFactory, FlutterStreamHandler`:
- Same method-channel contract (`attach`, `setOption`, `awaitVideoOutput`, `detach`), serial `DispatchQueue(label: "dev.mydia.mpv-surface")`, weak `views` map, `pendingDetach` retention, `VirtualClock`-injectable `now`/`sleep`/`pollInterval`/`scheduleTimer`/`displayInfoOverride`.
- In `attach`: read `wid` from `Unmanaged.passUnretained(view.metalLayer).toOpaque()` on the main thread before hopping to `queue`.
- **Backgrounding & foregrounding**:
  - Observe `UIApplication.didEnterBackgroundNotification` and `UIApplication.willEnterForegroundNotification` (injectable background task begin/end closures for tests).
  - Track `backgroundSuspendedHandles: Set<Int>` on main thread.
  - On `handleDidEnterBackground()`: collect currently attached handles, record them in `backgroundSuspendedHandles`, begin a background task, and on `queue` run `detach` (`vid=no` + wait for `current-vo` clear up to `detachTimeout`) for each handle, ending the background task on completion (or expiration).
  - On `handleWillEnterForeground()`: take handles from `backgroundSuspendedHandles` that are still attached to a live `MpvHostView` with `view.window != nil`, clear `backgroundSuspendedHandles`, and on `queue` set `vid=auto` for each.
  - Explicit `detach` clears `handleValue` from `backgroundSuspendedHandles` so a player closed in the background is never resumed on foreground.
- **Display reporting (`mydia/mpv-surface/display`)**:
  - `currentDisplayInfo()`: on `#available(iOS 16.0, *)`, read `screen.currentEDRHeadroom` and `screen.potentialEDRHeadroom` from the attached view's `window?.windowScene?.screen ?? UIScreen.main`; below iOS 16 return `1.0` / `1.0`. `screenName` is `"Built-in Display"` if `screen === UIScreen.main` else `"External Display"`.
  - Observe `UIScreen.brightnessDidChangeNotification`, `UIScreen.didConnectNotification`, `UIScreen.didDisconnectNotification`, plus the 1-second refresh timer while attached (which calls `view.commitEdrState()` and `reportDisplay(onlyIfChanged: true)`).

- [ ] **Step 4: Register in `AppDelegate.swift` and wire Xcode project**

In `player/ios/Runner/AppDelegate.swift`:
- Hold `private(set) var mpvSurfacePlugin: MpvSurfacePlugin?` on `AppDelegate`.
- Inside `didInitializeImplicitFlutterEngine`, register:
  ```swift
  if let surfaceRegistrar = registry.registrar(forPlugin: "MpvSurfacePlugin") {
    mpvSurfacePlugin = MpvSurfacePlugin.register(with: surfaceRegistrar)
  }
  ```
- Add `MpvApi.swift`, `MpvHostView.swift`, and `MpvSurfacePlugin.swift` to the `Runner` target and `MpvSurfacePluginTests.swift` to the `RunnerTests` target in `player/ios/Runner.xcodeproj/project.pbxproj`.

- [ ] **Step 5: Write `player/ios/RunnerTests/MpvSurfacePluginTests.swift`**

Mirror `player/macos/RunnerTests/MpvSurfacePluginTests.swift` with `FakeMpvApi` and `VirtualClock`, testing:
1. `attach` writes `wid` (`CAMetalLayer *`), options in order, then `vid=auto`, all off the main thread.
2. `detach` writes `vid=no` and polls until `current-vo` clears.
3. `willMove(toWindow: nil)` triggers detach and retains `MpvHostView` until `current-vo` clears.
4. `handleDidEnterBackground` writes `vid=no` for attached handles and `handleWillEnterForeground` restores `vid=auto` for still-attached handles (and does NOT resume handles detached while backgrounded).
5. `layoutSubviews` updates `metalLayer.drawableSize` using screen scale.
6. `awaitVideoOutput` reports `started`, `failed`, and `timedOut` accurately.

- [ ] **Step 6: Run iOS `RunnerTests` (on macOS with Xcode) and commit**

Run (on Mac):
```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player/ios
xcodebuild test -workspace Runner.xcworkspace -scheme Runner -destination 'platform=iOS Simulator,name=iPhone 16' -only-testing:RunnerTests/MpvSurfacePluginTests
```
Expected: All tests in `MpvSurfacePluginTests` PASS.

```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output
devenv shell -- git add player/ios/Runner/MpvSurface/ player/ios/Runner/AppDelegate.swift player/ios/Runner.xcodeproj/project.pbxproj player/ios/RunnerTests/MpvSurfacePluginTests.swift
devenv shell -- git commit -m "feat(player/ios): add MpvSurfacePlugin, MpvHostView, and RunnerTests"
```

---

### Task 6: `getmydia/libmpv-darwin-build` iOS `video-hdr` build & `media_kit_libs_ios_video_hdr`

**Files:**
- External repo `getmydia/libmpv-darwin-build`: add `patches/mpv-ios-moltenvk.patch` (`video/out/vulkan/context_moltenvk.m` + `video/out/gpu/context.c` + `meson.build`) and enable `ios-universal` for `video-hdr` variant; publish release tag (e.g. `v0.7.3-mydia.4`).
- Create: `player/packages/media_kit_libs_ios_video_hdr/pubspec.yaml`
- Create: `player/packages/media_kit_libs_ios_video_hdr/README.md`
- Create: `player/packages/media_kit_libs_ios_video_hdr/LICENSE`
- Create: `player/packages/media_kit_libs_ios_video_hdr/ios/Makefile`
- Create: `player/packages/media_kit_libs_ios_video_hdr/ios/media_kit_libs_ios_video.podspec`
- Create: `player/packages/media_kit_libs_ios_video_hdr/ios/create_framework_symlinks.sh`
- Create: `player/packages/media_kit_libs_ios_video_hdr/ios/Classes/MediaKitLibsIosVideoPlugin.swift` (matching upstream stub)
- Modify: `player/pubspec.yaml` (`dependency_overrides`)

**Interfaces:**
- Produces: `media_kit_libs_ios_video` override supplying `Mpv.xcframework` (`ios-arm64` + `ios-arm64_x86_64-simulator`) with `gpu-context=moltenvk`, `libplacebo`, static `shaderc`, and directly linked `MoltenVK`.

- [ ] **Step 1: Add `context_moltenvk.m` patch and `ios-universal` `video-hdr` target in `getmydia/libmpv-darwin-build`**

Implement `video/out/vulkan/context_moltenvk.m` (~130 lines, gated on `TARGET_OS_IPHONE`):
- `moltenvk_init`: casts `(void *)(intptr_t)ctx->vo->opts->WinID` to `(__bridge CAMetalLayer *)`, initializes `mpvk_init` with `VK_EXT_METAL_SURFACE_EXTENSION_NAME`, calls `vkCreateMetalSurfaceEXT` with `VkMetalSurfaceCreateInfoEXT { .pLayer = layer }`, and calls `ra_vk_ctx_init`.
- `moltenvk_reconfig`: reads `layer.drawableSize` (clamped to `>= 1x1`) and calls `ra_vk_ctx_resize(ctx, w, h)`.
- `moltenvk_uninit`: calls `ra_vk_ctx_uninit(ctx)`.
- Register `ra_ctx_vulkan_moltenvk` (`name = "moltenvk"`) in `video/out/gpu/context.c` and `meson.build`.
- Build & publish `libmpv-xcframeworks_<tag>_ios-universal-video-hdr.tar.gz` via the fork's CI and verify symbols (`nm` / `otool`) confirm `moltenvk`, `libplacebo`, `shaderc`, and `MoltenVK`.

- [ ] **Step 2: Create `player/packages/media_kit_libs_ios_video_hdr/`**

Mirror `player/packages/media_kit_libs_macos_video_hdr/`:
- `ios/Makefile` downloads `libmpv-xcframeworks_${MPV_XCFRAMEWORKS_VERSION}_ios-universal-video-hdr.tar.gz` with pinned `MPV_XCFRAMEWORKS_SHA256SUM`.
- `ios/media_kit_libs_ios_video.podspec` runs `system("make")`, sets `s.platform = :ios, '15.0'`, `s.dependency 'Flutter'`, `s.vendored_frameworks = 'Frameworks/*.xcframework'`.
- `pubspec.yaml` keeps `name: media_kit_libs_ios_video`.

- [ ] **Step 3: Wire `dependency_overrides` in `player/pubspec.yaml`**

Add under `dependency_overrides:` in `player/pubspec.yaml`:
```yaml
  media_kit_libs_ios_video:
    path: packages/media_kit_libs_ios_video_hdr
```

- [ ] **Step 4: Verify `flutter pub get`, `pod install`, and iOS build**

Run (on Mac):
```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player
flutter pub get
cd ios && pod install
cd .. && flutter build ios --debug --no-codesign
```
Expected: Clean resolve, sha256 verification succeeds, and iOS build links without missing symbols.

- [ ] **Step 5: Commit**

```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output
devenv shell -- git add player/packages/media_kit_libs_ios_video_hdr/ player/pubspec.yaml player/pubspec.lock player/ios/Podfile.lock
devenv shell -- git commit -m "build(player/ios): override media_kit_libs_ios_video with video-hdr libmpv"
```

---

### Task 7: Full Automated Suite & Physical iOS Hardware Verification

**Files:**
- Verify only (no new production files unless a hardware finding requires a targeted fix)

- [ ] **Step 1: Run full Dart analyzer and unit test suite**

Run:
```bash
cd /home/arosenfeld/Code/mydia/.worktrees/feat-ios-hdr-output/player
flutter analyze
flutter test --concurrency=1 test/core/player/ test/presentation/widgets/video_surface/ test/presentation/screens/settings/diagnostics_screen_test.dart test/presentation/screens/player/stats_context_builder_test.dart
```
Expected: 0 analyzer issues, all tests PASS.

- [ ] **Step 2: Run physical HDR iPhone & XDR iPad verification checklist**

Generate fixtures via `scripts/generate-hdr-fixtures.sh` (`levels_hdr10`, `levels_hlg`, `levels_dv81`, `sdr_testsrc`) and verify on real hardware:
1. VideoToolbox zero-copy decode (`hwdec=videotoolbox`) works with `vo=gpu-next` + `gpu-context=moltenvk` (check stats decoder row & 4K60 dropped frames).
2. `levels_hdr10` 203 / 1,000 / 4,000-nit patches step up in brightness on OLED iPhone and XDR iPad; 203-nit patch matches Flutter UI white.
3. Stats HDR row shows `HDR output, PQ, headroom X.Xx` (> 1.0x) on HDR displays and `tonemapped by player (libplacebo)` on SDR displays.
4. `levels_hlg`, `levels_dv81`, and `sdr_testsrc` render accurately (SDR is not darkened).
5. Rotation (portrait ↔ landscape), iPad Split View / Slide Over resize, backgrounding / app-switcher / screen-lock + resume (zero `0xdead10cc` Metal crashes), 10 consecutive open/close cycles, text & bitmap subtitles, and fit/fill (`panscan`).
6. Diagnostics escape hatch cleanly switches playback to the texture path.
7. Play a real Dolby Vision Profile 5 file locally and verify correct colors + `RPU applied` in stats (only flip `iosDolbyVisionVerified = true` in a follow-up once live per-playback profile claims are in place).
8. Record the `.ipa` / `.app` size delta before and after `media_kit_libs_ios_video_hdr`.
