# Windows HDR output: mpv gpu-next in a host window behind Flutter

Spec 4 of the HDR roadmap in
`design/specs/2026-11-17-player-hdr-foundation-design.md` (spec 1). Spec 1
makes HDR color correct everywhere by tonemapping. Spec 2
(`2026-11-17-player-apple-hdr-output-design.md`) shows HDR on Apple screens.
This spec makes HDR files show as HDR on a Windows PC with an HDR display.

## Why

On Windows the player renders mpv into a Flutter texture through media_kit's
`VideoController` with `vo=gpu`. The texture is 8-bit SDR, so HDR10 and HLG are
tonemapped down to SDR, and Dolby Vision is not claimed because `vo=gpu`
ignores the RPU.

mpv's `vo=gpu-next` on `gpu-api=d3d11` renders through libplacebo, applies the
RPU, and with `target-colorspace-hint` sets the swapchain's colorspace to PQ.
Windows then composites it as HDR when the display is in HDR mode.

Two things differ from the Mac:

- mpv's d3d11 backend already accepts an `HWND` as `wid`. No mpv patch is
  needed.
- Flutter has no platform views on Windows (flutter/flutter#108486 is open), so
  mpv's window cannot be placed inside the widget tree. It goes behind the
  Flutter window instead, and Flutter is transparent over it.

## Approach

mpv draws into a host window that the plugin owns, placed directly behind the
Flutter top-level window and covering its client area. While a player is
attached, the Flutter window is transparent, and DWM composites Flutter's SDR
chrome and subtitles over mpv's HDR swapchain, as EDR does on the Mac.
flutter_native_view and erika_flutter use the same pattern.

Rejected:

- **Video window on top, chrome in a second Flutter window.** Flutter
  multi-window on Windows is experimental (see flutter/flutter#186948) and
  input routing between two windows is worse.
- **mpv draws Flutter's UI as an overlay** (`overlay-add` with captured Flutter
  frames, as Plex HTPC does). CPU copies every frame and adds latency to the
  chrome. Kept only as the fallback if the spike fails.
- **DirectComposition platform views in the engine.** Out of scope: no engine
  fork.

## Goal

- On Windows, every file plays through gpu-next in the host window. HDR files
  show as HDR when Windows HDR is on, and are tonemapped by libplacebo when it
  is off.
- Dolby Vision, including profile 5, plays with its RPU applied, and is
  claimed on the surface path.
- Tracks, subtitles, chrome, stats, casting and the HLS and p2p plumbing do
  not change for the viewer, apart from the picture.
- Any PC where gpu-next cannot start still plays, on the texture path.

## Non-goals

- Windows on ARM64.
- HDR on the cast receiver.
- Exclusive fullscreen, display mode or refresh-rate switching.
- Contributing anything upstream.
- Linux (spec 5).

## 1. Spike and the libmpv build

### The spike

Runs before the plan's implementation tasks. Its code is throwaway: a bare
Flutter Windows app plus a runner change that creates the host window as in
section 2 and sets `wid`, `vo=gpu-next`, `gpu-api=d3d11`,
`target-colorspace-hint=yes` and `hwdec=d3d11va`. It answers:

1. Does a current libmpv dev build drop in where media_kit's archive sits (the
   same `mpv-dev-x86_64-*.7z` layout with `libmpv-2.dll` and headers)?
2. Does `wid` embedding with the hint give a 10-bit or FP16 swapchain with the
   `RGB_FULL_G2084_NONE_P2020` colorspace, read from mpv's `-v` log and
   `video-target-params`? It also checks mpv issue #10628 (HDR metadata not
   forwarded in windowed mode) and what `target-colorspace-hint-mode` does.
3. Does DWM composite the transparent Flutter window over the host window with
   no black or opaque rectangle, and does the video show through only where
   Flutter is transparent?
4. Do clicks and keys reach Flutter only, never the host window?
5. Does `vid=no` before `player.dispose()` tear the output down cleanly, or
   does Windows have its own deadlock like the Mac's?

Where it runs:

- GitHub Windows runners: the build, plus a headless attach that reads
  `current-vo` and `video-target-params`.
- A Windows VM on raider, with HDR mode turned on through a virtual display
  driver that offers HDR, if one works there. Verification is by log, not by
  eye.
- The maintainer's HDR hardware, later: by eye, with the clips in Testing.

If question 2 or 3 fails, work stops and the overlay approach is reconsidered
before this spec is revised.

### Consuming the build

media_kit's `media_kit_libs_windows_video` 1.0.11 pins an mpv git build from
2023-09-24. It is replaced through a `dependency_overrides` entry pointing at
`packages/media_kit_libs_windows_video_hdr`, like the macOS and iOS overrides.
The package's `windows/CMakeLists.txt` downloads a current libmpv dev build by
URL and verifies its hash. No fork. The package README records the build's
origin, mpv and libplacebo versions, and how to bump it.

### Spike findings

Run on 2026-12-06 on GitHub's Windows runner (SDR display, WARP) and in a
Windows 11 Pro 26200 VM on raider with the MttVDD virtual display driver,
Windows HDR on (12 bpc, peak about 1,670 nits), also on WARP.

1. **libmpv drop-in: yes.** shinchiro's `mpv-dev-x86_64-20261204-git-97f1d50712`
   (mpv v0.42.0-248, libplacebo v7.403) has the layout media_kit expects.
2. **HDR swapchain: yes.** On the HDR display, the integration test's HDR10
   case reads `video-target-params` gamma `pq` and primaries `bt.2020` through
   the host window, and libplacebo logs a `R10G10B10A2_UNORM`,
   `RGB_FULL_G2084_NONE_P2020` swapchain from the hint. On an SDR display the
   same build keeps `RGB_FULL_G22_NONE_P709` and tonemaps.
3. **Compositing: yes, after a change.** With the DWM frame extended into the
   client area, the whole client area was the caption color (white; red when
   the caption color was set to red), with no video. flutter_native_view's
   undocumented accent state 6, and a `DWMWA_COLOR_NONE` caption with no system
   backdrop, did not help. Blur-behind with an empty region shows the video
   under Flutter's chrome and overlays, and leaves the title bar opaque.
4. **Input:** not yet checked by hand. The host returns `HTTRANSPARENT` and is
   `WS_EX_NOACTIVATE`.
5. **Teardown: clean.** `vid=no` uninitialises the output and the close-order
   test passes. No Windows deadlock seen.

## 2. The native surface plugin

`MpvSurfacePlugin` lives in `windows/runner/mpv_surface/` and is registered in
`flutter_window.cpp`. It implements the existing `MpvSurface` interface
(`lib/core/player/mpv_surface_channel.dart`), so the player screen has one code
path for both surfaces. There is no platform view, so `attach`'s `viewId` is
ignored on Windows.

### The host window

- A borderless, unowned window with a black background, kept directly behind
  the Flutter top-level window in z-order and covering its client area. It
  cannot be owned: Windows always keeps an owned window above its owner. The
  runner re-places it behind the Flutter window on every
  `WM_WINDOWPOSCHANGED`, mirrors the Flutter window's topmost state, and
  destroys it with the Flutter window.
- `WS_EX_NOACTIVATE`, not in the taskbar or Alt-Tab, and returns
  `HTTRANSPARENT` from `WM_NCHITTEST`, so input always goes to Flutter.
- The runner's window procedure keeps it in place on move, size, minimize,
  restore, fullscreen (the observed-state toggle) and DPI change.
- Created by `attach`, destroyed by `detach`. It exists only while a player is
  attached.

### Transparency

The Flutter window is made transparent only while attached: the runner turns
on DWM blur-behind with an empty region (`DwmEnableBlurBehindWindow` with
`CreateRectRgn(0, 0, -1, -1)`), and the player route clears to
`Colors.transparent`. DWM then honours the alpha Flutter renders, with no blur.
Extending the DWM frame into the client area does not work: since Windows 8
the extended frame is opaque, so transparent pixels show the caption color
instead of the host window (see Spike findings). `detach` turns blur-behind
off, so the rest of the app never runs transparent.

### Who writes to mpv

Every write that creates, changes or destroys the video output goes through
the plugin on its own worker thread and replies to Dart asynchronously, never
on the platform thread.

### attach(handle, viewId)

Creates the host window, then sets, in order: `wid` (the host `HWND`),
`vo=gpu-next`, `gpu-api=d3d11`, `hwdec=d3d11va`,
`target-colorspace-hint=yes`, the quality options shared with the Mac
(`surface_attach_options.dart`), then `vid=auto`. A refused write throws
`attach-failed`, as on the Mac.

### detach(handle)

Sets `vid=no` and waits up to 3 seconds for `current-vo` to read empty, then
destroys the host window and restores the opaque Flutter window. On timeout it
logs, keeps the host window alive for good, and returns, so closing the player
never hangs.

### Reporting

The `display` stream sends the host monitor's state whenever the window changes
monitor or Windows HDR is toggled: HDR on or off and peak luminance from
`IDXGIOutput6::GetDesc1`, and the SDR white level from DisplayConfig. It maps
onto `DisplayInfo`: `edrHeadroom` is peak divided by SDR white when HDR is on,
1 otherwise. `screenName` is the monitor's friendly name.

## 3. The Flutter side

- `PlayerVideoSurface` on Windows is a transparent `SizedBox.expand`, with
  `MydiaSubtitleView` and the chrome over it. No `VideoController` is built.
- `VideoOutputPath` resolution covers Windows: surface by default, texture
  when the legacy toggle is on or the surface failed this session.
- **Settings → Diagnostics → Use the legacy video output** becomes
  platform-neutral. Its key moves from `legacy_mac_video_output` to a neutral
  key, migrated by reading the old key once.
- Claims: `windowsHdrFormats(path)` returns `nativeHdrFormats` plus
  `dolby_vision` on the surface path and `nativeHdrFormats` on the texture
  path. `syncAppleProfileHdrFormats` is generalized so a path change on
  Windows also updates the profile and clears the fetch log.
- Fit and fill use `panscan`, as on the Mac.
- Tonemap options: `sdrTonemapMpvOptionsFor` already returns none for the
  surface path.
- Stats: the HDR row reads the `display` stream as on the Mac. On Windows,
  `HdrTonemapper.edr` is worded as "HDR display".

## 4. Failures

- **gpu-next or d3d11 cannot start** (`awaitVideoOutput` reads `failed`): the
  plugin detaches, and the screen rebuilds on the texture path for this
  playback. The surface is marked failed for the session, so the claim drops to
  the texture list and the next fetch is clean.
- **`attach-failed`**: same fallback, with the mpv error logged.
- **HDR turns off mid-play** (Windows HDR toggled, or the window moves to an
  SDR monitor): libplacebo re-targets from the swapchain and tonemaps. Nothing
  restarts. The `display` stream updates stats.
- **Detach timeout**: the host window is leaked rather than hanging close.
- **Driver bugs** (for example, green lines on some Intel GPUs with the hint):
  the legacy toggle is the escape hatch. Diagnostics shows the GPU vendor.

## Testing

- **Dart unit tests**: path resolution on Windows, `windowsHdrFormats`, the
  settings key migration, the generalized claim sync, and stats wording.
- **C++ GoogleTest** in `windows/runner`: client rect to host rect at several
  DPIs, and the attach option order against a fake mpv property setter.
- **Windows CI integration test**: attaches a real player to a short HDR10
  fixture and asserts `current-vo` is `gpu-next`, and `video-target-params/gamma`
  is `pq` on an HDR display or an SDR transfer otherwise. Runs on every player
  PR, like the macOS surface test.
- **Raider VM**: the same test with Windows HDR on, if a virtual display
  driver can provide it.
- **Manual, on HDR hardware**: the reference-white clips from spec 2 (SDR
  content at 203 nits plus 203, 1,000 and 4,000-nit patches) for HDR10, HLG,
  DV 8.1 and DV 5. Resize, fullscreen, minimize, a second monitor, and
  subtitles at SDR white. Clicks and keys over the video reach Flutter, never
  the host window. Moving the app to another virtual desktop (Task View,
  "Move to") takes the video with the window, and Win+D (show desktop) hides
  the video with the window: an unowned `WS_EX_TOOLWINDOW` host may not
  follow the app in either.

## Risks

- DWM may not honour blur-behind alpha on some Windows versions or GPU
  drivers. The spike passed on Windows 11 26200 with WARP; the CI screen
  captures check it on every run.
- Window sync can visibly lag during a drag or resize: the host window is a
  separate window, not a child.
- A current libmpv dev build may change its archive layout or drop libraries
  media_kit expects.
- No HDR hardware in CI: HDR correctness by eye depends on manual checks.
