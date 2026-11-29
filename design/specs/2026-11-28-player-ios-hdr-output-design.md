# iOS HDR output: mpv gpu-next on a CAMetalLayer with EDR

Follow-up to `design/specs/2026-11-17-player-hdr-foundation-design.md` (spec 1)
and `design/specs/2026-11-17-player-apple-hdr-output-design.md` (spec 2,
macOS). Spec 1 makes HDR color correct everywhere by tonemapping; spec 2 brings
true EDR HDR output to macOS via `vo=gpu-next`, libplacebo and MoltenVK. This
spec brings the same pipeline to iPhone and iPad on iOS/iPadOS 16+.

## Why

On iOS today, the player renders mpv into an 8-bit SDR Flutter texture through
media_kit's `VideoController`. HDR10 and HLG files are tonemapped down to SDR,
and Dolby Vision RPU reshaping is unavailable because `vo=gpu` ignores the RPU.

mpv's `vo=gpu-next` renders through libplacebo, applies Dolby Vision RPU
reshaping, and with `target-colorspace-hint=yes` configures the `CAMetalLayer`
for PQ or HLG with EDR metadata. On iOS 16+, UIKit composites that layer with
Extended Dynamic Range so highlights rise above UI white up to the display's
headroom. Staying on mpv rather than introducing AVPlayer keeps one playback
engine across platforms, preserves subtitle/track/HLS/p2p behavior, and reuses
the Dart surface stack and `getmydia/libmpv-darwin-build` pipeline built for
macOS.

## Goal

- On iPhone and iPad running iOS/iPadOS 16+, every file plays through
  `vo=gpu-next` on a `CAMetalLayer` hosted in a `UiKitView`. HDR files render
  in EDR on displays with headroom (OLED iPhones, XDR iPads, HDR external
  displays) and are tonemapped by libplacebo on SDR displays.
- Dolby Vision, including profile 5 once verified on hardware, plays with its
  RPU applied.
- iOS 15 devices remain supported and stay on the existing SDR texture path
  (`vo=gpu` + tonemapping), because `CAMetalLayer.wantsExtendedDynamicRangeContent`
  and `UIScreen.currentEDRHeadroom` require iOS 16.0+.
- Tracks, subtitles, chrome, touch gestures, AirPlay, stats, casting, and HLS /
  p2p plumbing stay unchanged for the viewer.
- Any iOS 16+ device where `gpu-next` cannot start falls back automatically to
  the texture path, and a Diagnostics escape hatch lets a viewer force the
  texture path manually.

## Non-goals

- tvOS (separate platform target; `context_moltenvk.m` is compatible, but tvOS
  integration is out of scope here).
- Bumping the iOS deployment target above 15.0.
- AVFoundation / `AVSampleBufferDisplayLayer` playback or iOS Picture-in-Picture.
- Replacing macOS's working `macvk` + `mac_common.swift` path.
- Picture tuning beyond mpv's defaults (such as the `high-quality` profile).
- Contributing the mpv patch upstream.

## 1. The iOS libmpv build

### The fork (`getmydia/libmpv-darwin-build`)

Extend the existing `video-hdr` variant in `getmydia/libmpv-darwin-build` to
also publish `ios-universal` xcframeworks (covering `ios-arm64` device and
`ios-arm64_x86_64-simulator` so Xcode and Flutter simulator builds keep
working):

- Same component set as macOS `video-hdr`: mpv 0.42 + FFmpeg 8 + `libplacebo`
  + static `shaderc` + `MoltenVK` linked directly (no Vulkan loader and no
  runtime ICD manifest lookup).
- Same licensing envelope as macOS (`libplacebo` LGPL; `MoltenVK`, `shaderc`,
  `SPIRV-Tools`, `SPIRV-Cross` Apache-2.0, already registered in the player's
  license page in `player/lib/main.dart`).
- Built with an iOS 15.0 deployment target so the xcframeworks link cleanly
  into the app without raising `player/ios/Podfile`'s `platform :ios, '15.0'`.

### The mpv patch (`video/out/vulkan/context_moltenvk.m`)

Upstream mpv's `macvk` context is AppKit-only (`NSView`/`NSWindow`) and has no
iOS Vulkan context. Add a self-contained Objective-C Vulkan context
`context_moltenvk.m` (~120–150 lines) gated to `TARGET_OS_IPHONE`, leaving
macOS's `macvk` untouched:

- Reads `vo->opts->WinID` (`wid`) as a `CAMetalLayer *`.
- Creates the Vulkan surface through `VK_EXT_metal_surface`
  (`VkMetalSurfaceCreateInfoEXT` with `pLayer = layer`).
- Reads `layer.drawableSize` (in backing pixels) for initial swapchain creation
  and on `reconfig` / swapchain out-of-date events.
- Does not create UIKit views or call `DispatchQueue.main.sync` on resize:
  Swift updates `layer.drawableSize` on the main thread during UIKit layout,
  and mpv's swapchain picks up the updated dimensions.
- Registers `gpu-context=moltenvk` in `video/out/gpu/context.c` and
  `meson.build` when building for iOS with Vulkan enabled.
- Targets zero-copy `hwdec=videotoolbox` through mpv's VideoToolbox/Vulkan
  interop (`hwdec_vt_pl`). The first on-device integration task confirms
  zero-copy decode on real iOS hardware before proceeding to UI/release checks.

### Consuming it

Add `player/packages/media_kit_libs_ios_video_hdr`, mirroring
`player/packages/media_kit_libs_macos_video_hdr`:

- Keeps package name `media_kit_libs_ios_video` and podspec name
  `media_kit_libs_ios_video.podspec` so Flutter and CocoaPods resolve the
  override transparently.
- `ios/Makefile` downloads
  `libmpv-xcframeworks_<tag>_ios-universal-video-hdr.tar.gz` from
  `getmydia/libmpv-darwin-build`, verifies its pinned sha256, and unpacks the
  xcframeworks.
- Wired in `player/pubspec.yaml` under `dependency_overrides`:
  `media_kit_libs_ios_video: { path: packages/media_kit_libs_ios_video_hdr }`.
- Android, Windows, Linux, and web remain untouched.

## 2. Native iOS surface plugin (`player/ios/Runner/MpvSurface/`)

Mirror `player/macos/Runner/MpvSurface/` with three files:

- `MpvApi.swift` — thin protocol + `LiveMpvApi` wrapping libmpv's C API
  (`mpv_set_option_string`, `mpv_get_property_string`, `mpv_free`) so
  `RunnerTests` can inject a fake.
- `MpvHostView.swift` — `UIView` subclass whose `layerClass` is
  `CAMetalLayer.self`.
- `MpvSurfacePlugin.swift` — `FlutterPlatformViewFactory` and
  `FlutterStreamHandler`, registered in `AppDelegate.didInitializeImplicitFlutterEngine`
  on the same channel names as macOS:
  - Platform view type: `mydia/mpv-surface`
  - Method channel: `mydia/mpv-surface`
  - Event channel: `mydia/mpv-surface/display`

### `MpvHostView`

- Overrides `class var layerClass: AnyClass { CAMetalLayer.self }` so the view's
  backing layer is the `CAMetalLayer` passed to mpv via `wid`.
- Sets `isUserInteractionEnabled = false`, `backgroundColor = .black`, and
  `metalLayer.isOpaque = true`, so all taps, drags, double-taps, and OSD
  gestures pass directly to Flutter.
- In `layoutSubviews()` and `didMoveToWindow()`, syncs
  `metalLayer.contentsScale` to the window's screen `nativeScale` (falling back
  to `UIScreen.main.nativeScale`) and updates `metalLayer.drawableSize` in
  backing pixels whenever bounds are non-zero. Orientation changes, iPad Split
  View, and Slide Over resize smoothly through this path.
- **EDR state commit (`commitEdrState()`)**: guarded with
  `if #available(iOS 16.0, *)`. Mirrors macOS's workaround for MoltenVK setting
  `wantsExtendedDynamicRangeContent`, `colorspace`, and `edrMetadata` on mpv's
  VO thread (which has no run loop): whenever the layer's EDR state changes,
  toggles `wantsExtendedDynamicRangeContent` off and on in two main-thread
  `CATransaction`s so Core Animation commits the state to the compositor and
  raises `currentEDRHeadroom`.
- **View teardown safety**: `willMove(toWindow: nil)` triggers a detach if
  still attached, and the plugin holds the `MpvHostView` strongly in
  `pendingDetach` until `current-vo` clears (or for the life of the app if
  detach times out), preventing mpv from touching a deallocated `CAMetalLayer *`.

### Serial queue and method channel

All mpv writes (`attach`, `setOption`, `awaitVideoOutput`, background
suspend/resume, and `detach`) execute on one serial background `DispatchQueue`
and reply on the main thread, keeping the exact method-channel contract macOS
uses:

- `attach({handle, viewId, options})`: reads the `CAMetalLayer *` pointer on
  the main thread, then on the serial queue writes `wid`, each `[name, value]`
  option in order, and `vid=auto`.
- `setOption({handle, name, value})`: writes one option on the serial queue.
- `awaitVideoOutput({handle})`: polls up to 2 s for `current-vo` (`started`) or
  video track deselection (`failed`), or returns `timedOut`.
- `detach({handle})`: writes `vid=no` and waits up to 3 s for `current-vo` to
  clear while retaining the host view(s).

### iOS backgrounding and foregrounding

iOS terminates any app that submits Metal GPU work while backgrounded
(`0xdead10cc` / `kIOGPUCommandBufferCallbackErrorBackgroundExecutionNotPermitted`).

- Observe `UIApplication.didEnterBackgroundNotification` and
  `UIApplication.willEnterForegroundNotification`:
  - **On background**: request a `UIApplication.beginBackgroundTask` (with an
    expiration handler that ends the task cleanly) and, for every attached
    handle, enqueue `vid=no` on the serial queue and wait up to the 3 s detach
    timeout for `current-vo` to clear so the Metal swapchain is torn down
    before suspension. Record those handles as background-suspended and end the
    background task.
  - **On foreground**: for every background-suspended handle that is still
    attached to a live `MpvHostView` in a window (not explicitly detached while
    backgrounded), enqueue `vid=auto` on the serial queue so video resumes into
    the existing `CAMetalLayer` without losing playback state or position.
- Because `attach`, `detach`, and background suspend/resume share the same
  serial queue, rapid app-switcher / lock-screen transitions stay strictly
  ordered.

### Display and EDR headroom reporting

`mydia/mpv-surface/display` emits `{edrHeadroom, potentialHeadroom, screenName}`:

- On iOS 16+, reads `screen.currentEDRHeadroom` and
  `screen.potentialEDRHeadroom` from the host view's
  `window?.windowScene?.screen ?? UIScreen.main` (and `1.0` on iOS 15).
- Reports `screenName` as `"Built-in Display"` for `UIScreen.main` or
  `"External Display"` for a connected secondary screen (such as an iPad
  external USB-C HDR monitor).
- Emits on listen, on `UIScreen.brightnessDidChangeNotification` / screen
  connect-disconnect notifications, and on the 1-second refresh timer while any
  host view is attached (which also calls `commitEdrState()`).

## 3. Dart surface generalization, capabilities, and stats

### `PlayerVideoSurface` and attach options

- `PlayerVideoSurface` renders `UiKitView(viewType: mpvSurfaceViewType, ...)`
  on iOS and `AppKitView(viewType: mpvSurfaceViewType, ...)` on macOS, sharing
  `MpvSurfaceBinding`, `MydiaSubtitleView`, `SurfaceSubtitleLift`,
  `colorspaceHintFor`, and `panscanFor` unchanged.
- `surfaceAttachOptions({TargetPlatform? platform})` emits
  `('gpu-context', 'moltenvk')` on iOS and `('gpu-context', 'macvk')` on macOS.
  All other options (`vo=gpu-next`, `gpu-api=vulkan`, initial
  `target-colorspace-hint=no` flipped dynamically to `yes` for PQ/HLG by
  `colorspaceHintFor`, `hwdec=videotoolbox`, and mpv's quality defaults) are
  shared.

### Output path selection, iOS 15 gate, and escape hatch

- Generalize `player/lib/core/player/mac_video_output.dart` so
  `chooseVideoOutputPath` / `resolveVideoOutputChoice` covers both macOS and
  iOS:
  - On macOS: eligible when `!isWeb && !legacyHatch && failedVersion != appVersion`.
  - On iOS: additionally requires `iosMajorVersion >= 16` (parsed from
    `Platform.operatingSystemVersion` with an injectable parameter for tests,
    defaulting to texture if unparseable). iOS 15 devices stay on the texture
    path and never create a `UiKitView`.
- Expose **Settings → Diagnostics → Use the legacy video output** on iOS 16+ in
  addition to macOS, preserving existing persisted preference keys so macOS
  users' saved settings do not reset.
- Version-scoped failure recording works identically on iOS: a `gpu-next`
  startup failure records the running app version so subsequent playbacks use
  the texture path until an update.

### Capability claims (`hdrFormats`)

- Add an independent `const bool iosDolbyVisionVerified = false;` alongside
  `macDolbyVisionVerified` so each platform's Dolby Vision profile 5 claim is
  gated on its own real-hardware check.
- In `device_profile_native.dart`, resolve the iOS output path when building
  the profile:
  - **iOS 16+ surface path**: claims `hdr10+`, `hdr10`, `hlg`, plus
    `dolby_vision` once `iosDolbyVisionVerified` is flipped after profile 5
    verification.
  - **iOS 15 / escape hatch / fallback texture path**: claims `nativeHdrFormats`
    (`hdr10+`, `hdr10`, `hlg`).
- Before flipping `iosDolbyVisionVerified` (or `macDolbyVisionVerified`) to
  `true`, update profile claim resolution to follow the active output path per
  playback rather than a once-at-startup cached claim, so toggling the escape
  hatch cannot leave a stale `dolby_vision` claim.
- `applyIosHardwareDecode` continues to run unchanged so older devices without
  HEVC or AV1 hardware decoders still transcode those codecs.

### Stats for nerds

- Because iOS emits the same `DisplayInfo` stream on
  `mydia/mpv-surface/display`, the existing stats HDR row works unchanged:
  - `HDR output, PQ, headroom 4.2x` when `video-target-params/gamma` is PQ or
    HLG and `edrHeadroom > 1`;
  - `tonemapped by player (libplacebo)` on SDR screens;
  - adds `RPU applied` when mpv reports the `dolbyvision` color matrix.
- Generalize `StatsWhyKind.macSurfaceFallback` copy so the "Why" row reads
  accurately on both macOS and iOS.

## 4. Failure handling

- **`gpu-next` fails to start**: `awaitVideoOutput` polls up to 2 s. If mpv
  deselects the video track (`failed`), the player detaches, rebuilds playback
  on the texture path, and records the running app version so later playbacks
  skip the surface until an update. A `timedOut` result falls back for that
  playback without recording a permanent failure.
- **Backgrounding races**: `didEnterBackground`, `willEnterForeground`,
  `attach`, and `detach` serialize on one queue; `beginBackgroundTask` ensures
  the Metal swapchain finishes draining before iOS suspends the process.
- **Detach timeout**: logged after 3 s; the `MpvHostView` stays retained so mpv
  never writes into a freed `CAMetalLayer`, and closing the player never hangs.
- **Hardware decode failure**: mpv falls back to software decode, unchanged.

## Testing

### Dart
- `chooseVideoOutputPath` / `resolveVideoOutputChoice`: iOS 15 (texture), iOS
  16+ (surface), unparseable OS version (texture), escape hatch on, failure
  marker matching current vs older app version.
- `surfaceAttachOptions`: `gpu-context=moltenvk` on iOS, `gpu-context=macvk` on
  macOS.
- `PlayerVideoSurface`: builds `UiKitView` on iOS and `AppKitView` on macOS.
- iOS capability claims with/without `iosDolbyVisionVerified`, escape hatch,
  and recorded failure.
- Startup fallback flow and generalized stats "Why" copy.

### Native iOS (`RunnerTests`, fake `MpvApi`)
- `attach` writes `wid` (`CAMetalLayer *`), options, then `vid=auto` off the
  main thread.
- `detach` sets `vid=no` and waits for `current-vo` to clear.
- `willMove(toWindow: nil)` triggers detach and retains the view until cleared.
- Background suspend sets `vid=no`, foreground resume restores `vid=auto`, and
  handles detached while backgrounded are not resumed.
- `layoutSubviews` updates `metalLayer.drawableSize` using backing scale.

### Fork CI (`getmydia/libmpv-darwin-build`)
- Builds `ios-universal` `video-hdr` xcframeworks and verifies `libmpv` links
  with `moltenvk`, `libplacebo`, `shaderc`, and `MoltenVK` symbols present.

### Manual verification (physical HDR iPhone & iPad, before release)
Using the calibrated synthetic fixtures from `scripts/generate-hdr-fixtures.sh`
(`levels_hdr10`, `levels_hlg`, `levels_dv81`, `sdr_testsrc`) plus a local real
Dolby Vision profile 5 file:
- Verify the 203, 1,000, and 4,000-nit patches step up in brightness on an OLED
  iPhone and XDR iPad, and the 203-nit patch matches Flutter's UI white.
- Verify stats reports `HDR output, PQ, headroom X.Xx` (> 1.0x) on HDR screens
  and `tonemapped by player (libplacebo)` on SDR screens.
- Verify real DV profile 5 renders with correct colors and `RPU applied` in
  stats before flipping `iosDolbyVisionVerified`.
- Stress test portrait ↔ landscape rotation, iPad Split View / Slide Over
  resize, backgrounding / app switcher / screen lock + resume (zero Metal
  background crashes), 10 consecutive open-and-close cycles, text and bitmap
  subtitles, fit/fill (`panscan`), and 4K60 dropped frames in stats.
- Verify the Diagnostics escape hatch and iOS 15 gate cleanly select the
  texture path.

## Risks

- **iOS background GPU termination (`0xdead10cc`)**: mitigated by
  `didEnterBackground` + `beginBackgroundTask` + `vid=no` drain on the serial
  queue, verified by lock-screen and app-switcher stress tests.
- **App size and thermals/battery**: `shaderc` and `MoltenVK` add an estimated
  15–25 MB to the iOS bundle, and `gpu-next` costs more GPU than a bilinear
  texture. Measured during implementation; the Diagnostics escape hatch is the
  user safety net.
- **VideoToolbox + MoltenVK zero-copy interop on iOS**: verified on real
  hardware in the first iOS integration task.
- **Patch drift**: `context_moltenvk.m` is isolated from macOS's
  `mac_common.swift` and verified on every `libmpv-darwin-build` rebase.
