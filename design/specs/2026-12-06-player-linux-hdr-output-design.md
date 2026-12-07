# Linux HDR output: mpv gpu-next into a colour-managed Wayland subsurface

Spec 5 of the roadmap in `design/specs/2026-11-17-player-hdr-foundation-design.md`.
Spec 1 made HDR colour correct everywhere by tonemapping. Spec 2
(`2026-11-17-player-apple-hdr-output-design.md`) and the iOS follow-up
(`2026-11-28-player-ios-hdr-output-design.md`) brought real HDR output to Apple
through mpv's `gpu-next` in a native surface. This spec brings real HDR output,
Dolby Vision included, to the Linux desktop player on Wayland.

It supersedes `2026-11-17-player-linux-hdr-output-design.md` (branch
`feat/player-linux-hdr-output`, never merged), which embedded a patched mpv
into the subsurface through `wid`. That spec was written before mpv could run
`gpu-next` through the render API; its spike findings on raider still hold and
are carried into "Findings from the earlier spike" below.

## Why

On Linux today the player renders mpv into media_kit's 8-bit SDR Flutter
texture through the libmpv render API, with mpv 0.41's `gpu` renderer. HDR10
and HLG are tonemapped to SDR (`sdrTonemapMpvOptions`) and Dolby Vision is not
claimed, because `gpu` ignores the RPU. A Linux viewer with an HDR screen never
sees HDR.

The Apple recipe does not carry over as is. It hands mpv a native view through
`wid` and lets mpv's own output drive the swapchain. mpv's `--wid` does not
work on Wayland, and upstream has said it probably never will
(mpv-player/mpv#9654): the only supported embedding on Wayland is the render
API, where the application owns the surface.

Two things changed in late 2026 that make the render API enough:

- mpv merged mpv-player/mpv#18845 on 2026-11-22. It adds
  `MPV_RENDER_PARAM_RENDERER` and makes `gpu-next` (libplacebo) the default
  renderer of the render API for the OpenGL and D3D11 contexts. libplacebo
  applies Dolby Vision RPU reshaping and HDR target mapping, so the render API
  now reaches everything `vo=gpu-next` does. The commits are `eb565a237`
  (renderer selection) and `3e8aa53ec` (gpu-next default). mpv v0.42.0 was
  tagged on 2026-11-05, before them, so they ship in no release yet.
- Wayland compositors ship `wp_color_management_v1` (wayland-protocols 1.41).
  The reference machine, raider (Pantheon, Gala 8.6.2 on Mutter 48.7),
  advertises it with the `parametric` feature, `st2084_pq` and `bt2020`, and
  its HDR output reports a PQ/BT.2020 image description with a 406 nit
  reference white.

A forked mpv that embeds its own `waylandvk` output into our surface was
considered and rejected: the earlier spec built it (a 415-line patch to mpv's
Wayland backend, Flatpak only), and upstream refuses that embedding, so it is
carried forever and keeps the AppImage and tarball out. Waiting for mpv's planned Vulkan render API
was rejected as an open-ended block.

## Goal

- On a Wayland session whose compositor offers `wp_color_management_v1` with
  PQ and BT.2020, every file plays through mpv's `gpu-next` renderer into an
  application-owned 10-bit Wayland subsurface below the Flutter UI. HDR10,
  HDR10+ (as HDR10), HLG and Dolby Vision (profiles 5 and 8.1) render as real
  HDR on an output in HDR mode, with highlights above UI white up to the
  panel's peak, and are tonemapped by libplacebo on an output in SDR mode.
- Every other Linux session (X11, XWayland, compositors without colour
  management) keeps the texture path. With the pinned libmpv it usually
  renders on `gpu-next`, but a libmpv that falls back to `gpu` (or a host
  0.41 in the tarball) ignores the RPU and draws profile 5 with the wrong
  colour, so the texture path claims no Dolby Vision (section 6).
- The HDR formats the player claims match the renderer actually in use.
- The viewer can see in stats which output rendered the file and what the
  display was told.

## Non-goals

- Windows HDR (spec 4). #18845's D3D11 context makes the same render-API shape
  available there; that is its own spec.
- HDR on X11. X11 has no colour-management path.
- HDR UI. The Flutter UI stays SDR; the compositor maps it to its reference
  white.
- A Vulkan render path. Revisit when mpv ships Vulkan in the render API.
- `hwdec` changes. The surface uses media_kit's decoder default on Linux.

## Findings from the earlier spike (2026-11-17, raider)

From the superseded spec, still true for this design:

- Gala on raider (RX 6650 XT, RADV, Mesa 26.3.0, a GBT M34WQ in HDR mode)
  advertises `wp_color_manager_v1` with parametric descriptions and
  `st2084_pq`; its preferred description is PQ, BT.2020, reference white
  406 nits.
- A subsurface placed below GTK's surface and desynced is blended under GTK's
  ARGB buffers: GTK sets no opaque region, so Mutter composites the UI over
  the video.
- The runner paints the window black under the transparent FlView
  (`window.mydia-frame`), which would cover the video. The window needs a
  transparent style while a surface is attached.
- The subsurface position is relative to the toplevel's `wl_surface`, so it
  must add FlView's offset inside the window, which includes the CSD shadow
  margin.
- Destroying a `wl_surface` before its `wl_subsurface` is a fatal
  `invalid object` protocol error under Mutter, and on a shared connection it
  kills the app. Teardown destroys the subsurface first.
- `gtk_init` sets the user's locale; libmpv needs `LC_NUMERIC=C`, which
  media_kit already resets on Linux.
- Not verified then, and gates here: pixels on screen (Gala allows
  screenshots only from its own app and the portal, whose non-interactive call
  never answered); FlView over the subsurface (a Flutter app built with
  nixpkgs' Flutter 3.47.4 hung inside `gtk_widget_realize(view)` on raider's
  Wayland session); the Flatpak sandbox.

## Dolby Vision through the render API (proven 2026-12-06, raider)

An offscreen run on raider (radeonsi, Mesa 26.3.1, EGL surfaceless, desktop GL
4.6 into an `RGBA16F` FBO) rendered through libmpv's render API at mpv master
`2a106158f` against libplacebo 7.387.0, targeting `bt.2020`/`pq` with
tonemapping and gamut mapping set to clip:

- **Profile 5, synthetic, known ground truth** (12 flat patches encoded as the
  exact inverse of libplacebo's decode chain, x265 lossless, a `dovi_tool`
  profile 5 RPU): every channel carrying 0.5 nit or more within 0.62 PQ code
  values (10-bit), max ΔE ITP 0.43. With DV metadata stripped the same clip is
  off by up to 372 codes, ΔE ITP up to 271.
- **Profile 5 and 8.1, real public clips** (Jellyfin's test videos): against
  ffmpeg's `libplacebo` filter on Vulkan with the RPU applied, 75.9 dB and
  74.7 dB whole-frame PSNR, mean error 0.04 codes. Stripping the RPU drops P5 to
  21.5 dB. The reference shares libplacebo's shader code, so this checks the
  render-API integration against a second host; the synthetic clip is the
  independent check.
- **The legacy `gpu` renderer ignores the RPU** (P5 at 21.4 dB, purple and
  green), while `video-params/colormatrix` still reads `dolbyvision`.
- Not covered: non-identity reshaping curves (polynomial or MMR). No available
  RPU carries them and `dovi_tool` 2.3.4 cannot author them.

What this changes in the design:

- `MPV_RENDER_PARAM_RENDERER` is `23`, a `char*` (`"gpu"` or `"gpu-next"`),
  for `mpv_render_context_create`. Omitted, mpv tries `gpu-next` first and
  silently falls back to `gpu` when `gpu-next` reports itself unavailable
  (`vo_libmpv.c` walks its backends in that order), which would lose DV
  without an error. The plugin always passes `gpu-next` explicitly.
- libplacebo 7.387.0 is mpv master's floor and was sufficient.
- `video-target-params` is unavailable through the render API. The plugin and
  tests read `video-out-params` (its `colormatrix` shows whether DV survived
  the filter chain) and know the target from the options they set.
- `video-params/colormatrix` is not evidence that the RPU was applied.

## Spike (gate before planning)

A throwaway spike on raider decides go or no-go. Nothing from it is kept.

0. Get a Flutter app to realize on raider's Wayland session (the repo's own
   Flutter pin and `./dev player` build, not nixpkgs' Flutter), or explain the
   hang. Without it nothing below can run.
1. Build mpv at `3e8aa53ec` or later with libplacebo, as the Flatpak does.
2. In a minimal GTK3 + `FlView` window (the runner already gives `FlView` a
   transparent `#00000000` background on an RGBA visual), create a
   `wl_subsurface` placed below the toplevel's `wl_surface`, with a 10-bit EGL
   window surface on it, and leave a transparent Flutter region over it.
3. Tag it with a parametric BT.2020 / `st2084_pq` image description and render
   an HDR10 fixture and a DV 8.1 fixture with `MPV_RENDER_PARAM_RENDERER`
   `gpu-next` and a PQ target.

Pixels are checked by eye on raider and, for a record, through the screenshot
portal once its permission is granted to the app, or on a compositor that
allows headless capture (Mutter `--headless` with a virtual monitor).

Pass criteria: `current-vo` is set, the plugin's applied target is `pq` and
`bt.2020` and `video-out-params/colormatrix` reads `dolbyvision` for DV; highlights are visibly brighter than UI white; DV colours are right;
the video stays aligned under the Flutter region through resize, maximize and
fullscreen with no tearing or one-frame offsets that read as a defect.

If a subsurface below the parent cannot show through Flutter's transparent
region, the fallback design places the video subsurface above and moves the
Flutter controls into a second, higher subsurface. This spec is then revised
before planning. If neither works, the spec stops and Linux stays on the
texture path with `gpu-next`.

## Design

### 1. mpv pin

`player/flatpak/dev.mydia.player.yml` moves mpv from `v0.41.0` to a pinned
master commit at or after `3e8aa53ec` (v0.42.0 predates it; `2a106158f` is
proven above), and libplacebo from v7.360.1 to 7.387.0 or newer, mpv master's floor. `player/appimage/pins.sh` reads the same manifest, so both Linux
packages move together; `player/appimage/test/pins-test.sh` keeps failing if
the manifest changes shape and also checks that the mpv source is a commit or
tag both builds accept. The pin moves to the first release tag that contains `3e8aa53ec`.
`player/docs/packaging.md` records why mpv is pinned to a commit and the rule
for moving it.

The Flatpak's libplacebo keeps `-Dvulkan=enabled` (the texture path does not
need it, but it costs nothing new); the AppImage's libplacebo stays built
without Vulkan, since the render API here is OpenGL. libplacebo's OpenGL
backend compiles GLSL itself and needs no shaderc.

A side effect is intended: media_kit's texture path uses the render API too,
so it renders through `gpu-next` from this pin on. The `sdrTonemapMpvOptions`
(`tone-mapping=bt.2390`, `hdr-compute-peak=auto`) are libplacebo options as
well and stay as they are.

The tarball release links the host's libmpv, which may predate #18845. It is
handled by detection, below, not by a version check.

### 2. Native: `MpvWaylandSurface` (linux/runner)

A C++ plugin registered by `my_application.cc` on the existing
`mydia/mpv-surface` method channel, with the macOS contract:
`attach`, `detach`, `awaitVideoOutput`, `setPanscan`, `setColorspaceHint`, plus
`setRect` (Linux only) and an event channel for the display.

Owned objects, per attachment:

- a `wl_subsurface` of the toplevel's `wl_surface`
  (`gdk_wayland_window_get_wl_surface`), `place_below` the parent, in desync
  mode, on the GDK `wl_display` with its own event queue so the plugin never
  dispatches GTK's queue;
- a `wl_egl_window` and an `EGLSurface` from a 10-bit config
  (`RGBA1010102`, falling back to failure, not to 8-bit), on a GL context that
  shares nothing with Flutter's;
- an `mpv_render_context` created on the player's handle with
  `MPV_RENDER_API_TYPE_OPENGL` and `MPV_RENDER_PARAM_RENDERER=gpu-next`;
- a render thread. mpv's update callback wakes it; it makes the context
  current, calls `mpv_render_context_render` into FBO 0 at the surface's buffer
  size, `eglSwapBuffers`, and reports the swap with
  `mpv_render_context_report_swap`;
- a `wp_color_management_surface_v1` on the subsurface and a
  `wp_color_management_output_v1` for the output the window is on.

The plugin probes eligibility once at startup and caches it: GDK backend is
Wayland; the registry has `wp_color_manager_v1` with `parametric`,
`st2084_pq` and `bt2020`; EGL offers a 10-bit window config. Dart reads the
result through an `eligibility` call.

`attach(handle, rect, devicePixelRatio)` creates the objects above, and only
when the startup probe found the gpu-next render API. libmpv ignores render
parameters it does not know, so an older one accepts
`MPV_RENDER_PARAM_RENDERER` and silently renders with `gpu`: accepting the
parameter proves nothing, and with it nothing about Dolby Vision. The probe
therefore checks for libmpv client API 2.7 (the version that added the
parameter) before it creates its `gpu-next` probe context, and attach refuses
without both, so Dart sees the surface as ineligible and keeps the texture.
Any attach failure tears down what was created and returns an error; Dart
falls back to the texture.

`detach` frees the render context first (mpv requires it gone before the
player is destroyed and before another context is created on the handle),
stops the render thread, then destroys the EGL surface, the `wl_egl_window`,
the colour-management objects and the subsurface, in that order, and commits
the parent. A window destroyed without a detach (hot restart, error path)
runs the same teardown from the window's `destroy` signal.

`awaitVideoOutput` keeps the macOS semantics: poll up to 2 seconds; `started`
once a video track is selected and the render context has rendered a frame,
`failed` once mpv deselects video, `timeout` otherwise.

### 3. Colour

The display side comes from `wp_color_management_output_v1`'s image
description for the window's output: primaries, transfer function, and
min/max/reference luminance. It is re-read on the description's `changed`
event and when the window enters another output (`wl_surface.enter`), and each
change reconfigures the surface and mpv's target.

`setColorspaceHint(on)` is driven by Dart exactly as on macOS
(`colorspaceHintFor` over `videoParams`): on for a PQ or HLG source, off
otherwise.

| Source | Output in HDR mode (PQ description) | Output in SDR mode |
| --- | --- | --- |
| PQ, HLG, DV | surface tagged parametric `bt2020` + `st2084_pq`, luminances min 0, max 10000, reference 203; mpv `target-prim=bt.2020` (libplacebo's spelling; mpv rejects `bt2020`), `target-trc=pq`, `target-peak=<output peak on libplacebo's 203-nit scale, a whole number>` (below) | surface untagged; mpv target left auto, libplacebo tonemaps to SDR |
| SDR | surface untagged; mpv target left auto | surface untagged; mpv target left auto |

The tag and the peak copy what mpv's own `vo=gpu-next` does on Wayland
(`video/out/wayland_common.c` at `2a106158f`), so the player looks the same as
mpv on the same screen. The surface's reference is 203 nits (BT.2408 diffuse
white), and the compositor maps it to the output's reference (406 on raider), so
HDR diffuse white lands at UI white. Wayland luminances are relative to the
reference, while libplacebo assumes 203, so the output's peak is rescaled:
`peak = (max - min) * (203 - min) / (ref - min) + min`, with `max` the output's
target max luminance when it is non-zero and its max luminance otherwise. On
raider (min 0.005, max 10000, target max 0, ref 406) that is about 5000. A
result within 0.01 of 203 is rounded to 203. mpv's `target-peak` is an integer
option from 10 to 10000 and refuses a fraction such as `4999.94`, so the value
sent is rounded to a whole number and clamped to that range (5000 on raider).
The plugin's `appliedTarget` reports what it applied in mpv's spelling:
primaries `bt.2020`, transfer `pq`, that whole-number peak, and `tagged`;
`auto` for both names, no peak and `tagged: false` while the surface is
untagged. The spike measured the other
choice (the output's own luminances in the tag): Mutter honours the tag's
reference, and HDR diffuse white then showed at half of UI white.

libplacebo applies the RPU and maps to the panel's real peak, so the
compositor receives content already inside the panel's range and does not
tonemap a second time. HLG is rendered to the PQ target rather than tagged as
HLG, so the output's peak drives the system gamma in one place (libplacebo).

SDR is left untagged on purpose. An untagged surface is treated by the
compositor as sRGB, which is what the texture path and the Flutter UI already
are, so SDR video looks the same as it does today. Tagging SDR as BT.709 /
BT.1886 is the macOS trap documented in `player/docs/playback.md` (shadows up
to 60% darker), and is not repeated.

Changing the hint resets the mpv target options (`target-prim`, `target-trc`,
`target-peak` back to `auto`) before the surface is untagged, and tags the
surface only after mpv has the PQ target, so no frame is presented with
mismatched tags.

### 4. Geometry and the window frame

While a surface is attached the window gets a `mydia-video` style class whose
background is transparent, so the runner's black `mydia-frame` background does
not cover the video; detach removes it. Rounded corners and tiling rules stay
as they are.

`PlayerVideoSurface`'s Linux branch is a transparent box. A
`RenderObject`-level listener sends its global rect in logical pixels through
`setRect`, coalesced to one call per frame. The plugin converts with the
device pixel ratio, adds FlView's offset inside the toplevel (CSD shadow margin included), calls
`wl_subsurface_set_position` and
`wl_egl_window_resize` together, and lets the next render use the new size.
Subsurface position is applied on the parent's commit, so the position moves
in step with the Flutter frame that moved the box; the buffer size follows on
the next mpv frame. The spike decides whether that one-frame size lag is
acceptable during live resize or needs the render thread to render
synchronously on `setRect`.

Fit and fill stay mpv's `panscan` (0.0 and 1.0), as on macOS. Subtitles keep
the existing split: text subtitles in `MydiaSubtitleView` over the box, image
subtitles and the OSD rendered by mpv into the surface.

### 5. Dart

- `core/player/mac_video_output.dart` becomes `video_output.dart`
  (`VideoOutputPath`, `chooseVideoOutputPath`). Eligibility gains
  `TargetPlatform.linux`, true when the plugin's cached eligibility is true.
  The legacy hatch and the failed-version rule apply unchanged.
- One renderer per player. libmpv allows a single render context per handle,
  so on the surface path the screen builds no `VideoController`, as on macOS.
  The texture fallback detaches (freeing the plugin's context) before it
  builds the controller.
- Settings are platform-neutral, in the shape the Windows surface already
  gave them: the hatch is `legacy_video_output`, which honours a stored
  `legacy_mac_video_output` while it is absent, and the failure record keeps
  its macOS-era key `mac_surface_failed_version`. Nothing is migrated.
  Diagnostics shows the switch on macOS, iOS 16+, Windows and Linux.
- `PlayerVideoSurface` and `MpvSurfaceBinding` gain the Linux branch; the
  attach, await, fallback and dispose sequence is shared code.

### 6. Claims

`mac_hdr_claims.dart` becomes `surface_hdr_claims.dart`, and the Linux rule
joins it:

- Linux on the surface: `dolby_vision`, `hdr10+`, `hdr10`, `hlg`.
- Linux on the texture: `nativeHdrFormats`, even with a libmpv whose render
  API takes `gpu-next`. media_kit creates the texture's render context
  without `MPV_RENDER_PARAM_RENDERER`, so mpv tries `gpu-next` first and
  falls back to `gpu`, which ignores the RPU, only when `gpu-next` is
  unavailable. The texture usually renders on `gpu-next`, but nobody has
  verified that the RPU survives media_kit's texture, so it claims no
  Dolby Vision. (Amended after the final review; an earlier revision
  claimed the full set here, and a later one said the texture always
  renders with `gpu`.)
- `dolby_vision` is claimed on Linux only after a real profile 5 file (not
  only the synthetic fixture) has played with correct colour on raider. Until
  then both Linux paths claim `nativeHdrFormats`.
- Linux on the texture with a libmpv that predates #18845 (tarball on a host
  libmpv): `nativeHdrFormats`, without `dolby_vision`.

Which renderer libmpv uses is read once at startup in the plugin (texture
builds included): a libmpv client API below 2.7 has no gpu-next render API;
otherwise the plugin creates and frees a probe render context with
`MPV_RENDER_PARAM_RENDERER=gpu-next`. The answer is exposed with the
eligibility result, and the surface is used only when both are true.
`syncAppleProfileHdrFormats` becomes `syncSurfaceProfileHdrFormats` and runs
on Linux on the same triggers (hatch toggled, surface fallback).

### 7. Stats

- HDR row on the Linux surface: `HDR output, PQ, peak N nits` when the hint is
  on and the output is in HDR mode, plus `RPU applied` on the `dolbyvision`
  matrix, as on macOS.
- Display row (full panel, surface only): the output's description in place of
  EDR headroom, for example `PQ bt.2020, ref 406 nits, max 1000 nits`, or
  `SDR` for an output in SDR mode.
- Color row: the source side unchanged; the output side comes from the target
  the plugin applied, since the render API does not expose
  `video-target-params`.
- Why row: `HDR renderer could not start` after a recorded fallback, and
  `compositor has no HDR colour management` when Wayland is up but the probe
  failed, so a viewer on X11 or an older compositor sees why.

## Error handling

| Failure | Result |
| --- | --- |
| Not Wayland, no `wp_color_manager_v1`, no PQ/BT.2020, no 10-bit EGL config | texture path, no record |
| libmpv has no gpu-next render API (client API below 2.7, or the probe context fails) | surface ineligible: texture path, no record |
| attach error | texture path, failure recorded for this version |
| attach after the window was destroyed (`window-gone`) | texture path for this playback only |
| `awaitVideoOutput` = `failed` | texture path for this playback only: the render context already exists, so a deselected track is almost always the file (amended after the final review) |
| `awaitVideoOutput` = `timeout` | texture path for this playback only |
| output switches between HDR and SDR mode during playback | surface and mpv target reconfigure; no fallback |
| render thread loses the EGL context or a swap fails | detach, texture path for this playback only, logged |

A recorded failure is cleared by an app update, as on macOS.

## Testing

- Dart unit tests: Linux eligibility in `chooseVideoOutputPath`; claims per
  path and per libmpv renderer; the stats strings; the
  per-frame rect coalescing.
- Native unit tests (a small C++ test target in `linux/`): parsing an image
  description into the output model, and the colour mapping table in section 3
  (source × output mode to surface tag and mpv options).
- Integration test `integration_test/linux_surface_test.dart`, the analogue of
  `mac_surface_test.dart`: with `MYDIA_HDR_FIXTURES` set, play the HDR10, HLG,
  DV 8.1, DV 5 and SDR fixtures from `scripts/generate-hdr-fixtures.sh`; assert
  `current-vo` is set, the plugin's applied target is PQ/BT.2020 for HDR on an
  HDR output and not PQ for SDR, `video-out-params/colormatrix` reads
  `dolbyvision` for the DV clips, and a text subtitle renders. Without fixtures it
  skips, as on macOS. Run on raider.
- Manual pass on raider: highlights above UI white; SDR video matches the
  texture path side by side; resize, maximize, fullscreen; switching the
  output's HDR mode during playback; the legacy switch; a forced fallback
  through a debug-only `MYDIA_FORCE_SURFACE_FAIL=1`.
- CI: the Flatpak and AppImage builds compile the plugin; `smoke-test.sh` stays
  under Xvfb, which exercises the texture path and the probe's X11 rejection.

## Packaging

- The wayland-protocols client code for `color-management-v1` is generated at
  build time with `wayland-scanner` from CMake. The Flatpak's GNOME 50 runtime
  provides wayland-protocols 1.41 or newer; the AppImage builds
  wayland-protocols 1.48 and bundles libwayland-client 1.23.1 (`build.sh`).
- The runner links `wayland-client`, `wayland-egl` and EGL from the host (the
  AppImage excludelist rule for the GL stack is unchanged).
- Nothing new in the tarball; its HDR behaviour depends on the host libmpv,
  as detected above.

## Docs

- `player/docs/playback.md`: a "Linux video output" section next to "macOS
  video output" (the subsurface, the colour table, geometry, fallback), and the
  HDR claims table updated.
- `player/docs/packaging.md`: the mpv commit pin and its retirement at the
  first release containing `3e8aa53ec` (the render API's gpu-next renderer).

## Spike findings (2026-12-06)

The amendments listed at the end of this section are folded in: the reference
white is ruled in section 3 (copy mpv), and the plan carries the event-queue
dispatch, the clipboard switch-off, the opaque-region note and the shared
`EGLDisplay` rule.

Run on raider (RX 6650 XT, radeonsi, Mesa 26.3.1, Gala 8.6.2 on Mutter 48.7)
with throwaway code: a `flutter create` app whose runner is a copy of the
player's `my_application.cc` plus a C++ spike plugin, and libmpv from mpv
master `2a106158f` (the build proven above). The plugin drove libmpv directly,
not through media_kit. Nothing from it is kept.

**Verdict: go.** The below placement works: a desynced `wl_subsurface` placed
below the toplevel shows through Flutter's transparent region, with Flutter's
controls composited over the video, aligned through resize, maximize and
fullscreen. HDR10, Dolby Vision 8.1 and a real profile 5 clip render through
`gpu-next` into a 10-bit, PQ/BT.2020-tagged surface. The fallback ("above +
controls subsurface") is not needed. Four amendments follow at the end.

### Step 1: the realize hang

Not reproduced, so there was nothing to fix. The repo's pin (Flutter 3.50.1,
also what raider's system `flutter` resolves to) realizes on raider's Wayland
session: a minimal app, and a real player debug build with the player's runner,
both map a window and keep attaching buffers. A minimal app built with nixpkgs'
Flutter 3.47.4 now realizes too, so the hang the earlier spike saw was not the
Flutter version; its cause is unknown. Removing `DBUS_SESSION_BUS_ADDRESS` or
`XDG_RUNTIME_DIR` does not bring it back. There is no `./dev player linux`
command; the spike used `flutter build linux` and ran the bundle.

### What the pipeline looks like on the wire

- Flutter 3.50 draws into its own `wl_subsurface` of the toplevel, at FlView's
  offset (49, 36 here: the CSD shadow margin), not into the toplevel's
  `wl_surface`. The toplevel carries only GTK's background, frame and shadow.
  The video subsurface, placed below the toplevel, ends up stacked video, then
  toplevel, then Flutter.
- While `window.mydia-frame` is black, GTK sets an opaque region on the
  toplevel. Switching to a transparent background (the spike's `mydia-video`
  class) makes GTK clear it (`set_opaque_region(nil)`). The earlier finding
  that GTK sets no opaque region was true only of a transparent window: the
  transparent style is needed for the opaque region as well as for paint.
- The video buffers are `DRM_FORMAT_ABGR2101010` from an `RGBA1010102` EGL
  window config (Flutter's are `ARGB8888`). The video surface sets its whole
  area opaque and an empty input region.
- The parametric description (`set_tf_named(st2084_pq)`,
  `set_primaries_named(bt2020)`, `set_luminances` from the output) reaches
  `ready` within one roundtrip on both Mutters.
- Teardown in the spec's order (render context, EGL surface, `wl_egl_window`,
  colour-management surface, subsurface, surface) raised no protocol error.
- `current-vo` is `libmpv`; `video-target-params` is unavailable, as found
  offscreen; `video-out-params/colormatrix` is `dolbyvision` for DV 8.1 and P5
  on both compositors. 24 fps playback with 0 or 1 dropped frames per run.

### Measurements

The render thread read back each presented frame's back buffer (the exact
pixels handed to the compositor) with `glReadPixels` as 10-bit codes:

| Patch (source nits) | Expected PQ code | HDR10 buffer | DV 8.1 buffer |
| --- | --- | --- | --- |
| 203 | 594.0 | 594.1 | 593.9 |
| 1000 | 769.1 | 768.2 | 767.9 |
| 4000 | 923.3 | 923.6 | 923.3 |

Identical on headless Mutter and on raider's Gala. With Ruling 1
(`target-peak=auto` because the output's target luminances are 0) libplacebo
does not tonemap: the 4000-nit patch leaves as 4000 nits, and with the output
advertising max 10000 the compositor has no reason to tonemap either, so the
panel does. Raider's UI white sits at the output's 406-nit reference (PQ code
669), so in the signal the 1000-nit patch is 2.5 times and the 4000-nit patch
about 10 times UI white. Whether that reads as brighter by eye was not checked:
nobody was at the screen.

Real DV profile 5 (Jellyfin's test clip, paused at 10 s): the on-screen buffer,
compared against the offscreen ffmpeg `libplacebo` reference with the RPU
applied (area-resampled to the 1038x584 buffer, so edges dominate the error),
gives 33.05 dB PSNR, mean error 3.5 codes; against the RPU-stripped reference,
20.53 dB, mean error 66 codes. The RPU is applied on screen.

### Reference white: a decision the spike surfaced

Mutter honours the surface tag's `reference_lum`: it maps the tag's reference
to the output's. Shown on headless Mutter (output reference 203): tagging the
surface with reference 406 dims the video by half against the same tag with
203 (the 203-nit patch goes from UI white to 187 of 255 in the capture).
Ruling 1 tags the surface with the output's own luminances, so on raider the
mapping is identity and HDR10's diffuse white (203 nits by BT.2408) is shown at
203 nits, half the UI's 406. Tagging reference 203 instead would make the
compositor raise the whole video by 406/203, putting diffuse white at UI white
and pushing highlights up with it. Section 3 needs a ruling on which reference
the tag carries; check what mpv's own `vo=gpu-next` sends on Wayland before
choosing.

### Geometry and resize

- Live resize, scripted as 90 window resizes 16 ms apart: Flutter's frame
  calls `setRect` 10 to 23 ms after GTK's `configure`, and the render thread
  presents a buffer at the new size 1 to 3 ms after `setRect`. 40 consecutive
  compositor frames captured during the resize show at most 2 px of desktop at
  any edge of the hole (rounding), so the one-frame size lag is not visible and
  rendering stays asynchronous on the render thread; no synchronous render on
  `setRect` is needed. This was a programmatic resize, not a pointer drag on
  raider's panel.
- Maximize sends a first `configure` at the size including the shadow margin
  (2018x1178 on a 1920x1080 monitor) before the final one, so one transient
  `setRect` goes out. The offset drops to (0, 0) while maximized or fullscreen
  and must be re-read on every `setRect`, as the spike did.

### Smaller things for the plan

- The plugin's private event queue must be dispatched after attach: the video
  surface's `wl_surface.enter` was never delivered because the spike only
  roundtripped during attach. Output tracking and the description's `changed`
  event need a dispatch source on the GLib main loop or the render thread.
- libmpv opens a second Wayland connection during `mpv_initialize` and binds
  `wl_seat` on it, for its clipboard backend. Harmless, but the plugin can
  turn it off with mpv's clipboard options.
- One `EGLDisplay` is shared with GDK for the same `wl_display`: the plugin
  must never `eglTerminate` it.

### Screenshot route

Gala's own capture was not used. A headless Mutter 48.7 (`mutter --headless
--no-x11 --virtual-monitor 1920x1080 --debug-control`) on a private
`dbus-run-session` bus, with `org.gnome.Mutter.DebugControl.ForceHDR` set,
advertises the same colour management as raider (PQ, BT.2020, reference 203,
target luminances 0). Frames came from its `org.gnome.Mutter.ScreenCast`
`RecordMonitor` stream through `pipewiresrc`. The capture is 8-bit SDR
(Mutter maps HDR content down and clips everything above reference white), so
the screenshots show geometry, layering and colour, and the buffer readback
above carries the brightness. On raider's real session the evidence is the
protocol trace and the buffer readback, without screenshots.

### Not verified

Highlights brighter than UI white by eye; tearing during a real pointer drag;
the Flatpak sandbox; fractional scaling; more than one output and moving the
window between outputs; an output in SDR mode and switching HDR mode during
playback; `hwdec` (the spike used `hwdec=no`); that detach repaints the black
frame (the class is removed and the parent redrawn, but no frame was captured
after it).

### Amendments to the design

1. Section 3: rule on the tag's reference luminance (above) before planning
   the colour mapping table.
2. Section 4: record that the transparent window style also clears GTK's
   opaque region, that Flutter's content is a sibling subsurface, and that
   rendering stays asynchronous (resize lag measured invisible).
3. Section 2: dispatch the plugin's event queue after attach.
4. Section 2: disable libmpv's Wayland clipboard on the surface's handle.
