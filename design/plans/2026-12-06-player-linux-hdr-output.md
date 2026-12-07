# Linux HDR Output Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On a Wayland compositor with `wp_color_management_v1`, the Linux player renders mpv's `gpu-next` (libmpv render API) into an app-owned 10-bit subsurface below the Flutter UI, tagged PQ/BT.2020 for HDR sources, with the texture path as fallback.

**Architecture:** Both Linux packages move mpv to a master commit that has `MPV_RENDER_PARAM_RENDERER` (`3e8aa53ec`). A C++ plugin in `linux/runner/mpv_surface/` owns a `wl_subsurface`, an EGL window surface, an `mpv_render_context` and the colour-management objects, behind the existing `mydia/mpv-surface` channel contract. The Dart surface stack built for Apple becomes platform-neutral and gains a Linux branch that reports a transparent box's rect instead of hosting a platform view.

**Tech Stack:** C++17, GTK3, libwayland-client, wayland-egl, EGL/GLES, `wayland-scanner`, libmpv render API; Dart/Flutter, Riverpod, media_kit 1.2.6.

**Spec:** `design/specs/2026-12-06-player-linux-hdr-output-design.md`

## Global Constraints

- mpv pinned at or after commit `3e8aa53ec` (v0.42.0 predates it; `2a106158f` is proven for DV); libplacebo 7.387.0 or newer; same commit in `player/flatpak/dev.mydia.player.yml` and the AppImage, via `player/appimage/pins.sh`.
- Eligibility: GDK backend Wayland, `wp_color_manager_v1` with feature `parametric`, transfer `st2084_pq`, primaries `bt2020`, and a 10-bit (`RGBA1010102`) EGL window config. Any miss: texture path, no record.
- `MPV_RENDER_PARAM_RENDERER` (`23`, `char*`) = `"gpu-next"` passed explicitly on every render context the plugin creates; omitted, mpv tries `gpu-next` first and silently falls back to `gpu` when `gpu-next` is unavailable, which loses DV without an error.
- `video-target-params` is unavailable through the render API; use `video-out-params` and the target the plugin applied. `video-params/colormatrix` is not evidence the RPU was applied.
- HDR source on an HDR (PQ) output: surface tagged parametric `bt2020` + `st2084_pq` with luminances min 0, max 10000, reference 203 (as mpv's own Wayland output does); mpv `target-prim=bt.2020` (libplacebo's spelling; mpv rejects `bt2020`), `target-trc=pq`, `target-peak=(max - min) * (203 - min) / (ref - min) + min` over the output's description (`max` = target max luminance if non-zero, else max luminance; within 0.01 of 203 rounds to 203), rounded to a whole number and clamped to 10..10000 because mpv's `target-peak` is an integer option. Every other case: surface untagged, mpv targets `auto`. SDR is never tagged.
- Teardown order: render context, render thread, EGL surface, `wl_egl_window`, colour-management objects, subsurface, then the parent commit. A `wl_surface` is never destroyed before its `wl_subsurface`.
- Settings keys: `legacy_video_output`, `video_surface_failed_version`; migrated once from `legacy_mac_video_output`, `mac_surface_failed_version`.
- Claims: the Linux surface: `dolby_vision` + `nativeHdrFormats`, but only once `linuxDolbyVisionVerified` is true; until then `nativeHdrFormats`. The Linux texture claims `nativeHdrFormats` whatever the flag or libmpv. media_kit creates its render context without `MPV_RENDER_PARAM_RENDERER`; at the pinned mpv that tries `gpu-next` first and falls back to `gpu` only when `gpu-next` is unavailable, so the texture usually renders on `gpu-next`, but nobody has verified that the RPU survives media_kit's texture, and a fallback to `gpu` would ignore it.
- Timeouts unchanged from Apple: attach reply 5 s, `awaitVideoOutput` 2 s, detach reply 5 s.
- No em dashes in docs or comments. No real movie or TV titles in tests or fixtures.

## Review Focus

1. A window moved between an HDR and an SDR output mid-playback: the surface retags and mpv's target follows within a frame; SDR output never shows a PQ-tagged surface (Task 4 tests `hdr source on pq output tags and sets pq target` and `hdr source on sdr output is untagged with auto targets` pin the mapping; Task 6 Step 1 reapplies it on every `on_change`; Task 9 Step 3 checks it by hand).
2. Closing the player or advancing to the next episode while the render thread is mid-frame: no `invalid object` protocol error, no crash, no hang beyond the detach timeout (Task 9 integration `closing mid-playback detaches first and does not hang`).
3. Fractional scale (125%, 150%): the subsurface covers exactly the box, no one-pixel gap or overdraw at the edges (Task 7 test `rect converts with a fractional device pixel ratio`).
4. An opaque Flutter background anywhere under the box hides the video: the player screen's Scaffold and the surface's own fill must be transparent on the Linux surface path (Task 7 test `linux surface paints nothing opaque under the box`).
5. A host libmpv without `MPV_RENDER_PARAM_RENDERER` (tarball): the attach fails cleanly into the texture path and Dolby Vision is not claimed (Task 3 test `pre-gpu-next libmpv claims nativeHdrFormats`; Task 6 attach error path).

---

### Task 0: Spike on raider (gate, throwaway)

Nothing from this task is committed except the findings written into the spec.

**Files:**
- Modify: `design/specs/2026-12-06-player-linux-hdr-output-design.md` (append "Spike findings (2026-12-xx)")

- [ ] **Step 1:** Run `./dev flutter run -d linux` on raider's Wayland session with the repo's Flutter pin. Expected: the app window appears. If it hangs in `gtk_widget_realize(view)` as the earlier spike saw with nixpkgs' Flutter 3.47.4, find the cause before going on (GDK backend, EGL vendor, `GDK_GL`); record it.
- [ ] **Step 2:** Done 2026-12-06 (spec, "Dolby Vision through the render API"): mpv `2a106158f` builds against libplacebo 7.387.0 (nix override needs `doInstallCheck = false`), and the render API on `gpu-next` applies DV P5 and 8.1 correctly offscreen. Reuse that build for Step 3.
- [ ] **Step 3:** In a scratch branch of the runner, create a desync `wl_subsurface` below the toplevel's `wl_surface`, an `RGBA1010102` EGL window surface on it, an `mpv_render_context` with `gpu-next`, tag it parametric `bt2020`/`st2084_pq`, and play the HDR10 and DV 8.1 fixtures from `scripts/generate-hdr-fixtures.sh` under a transparent FlView region (window `mydia-frame` background made transparent).
- [ ] **Step 4:** Check: `current-vo` set, `video-out-params/colormatrix` `dolbyvision` for DV; highlights brighter than UI white by eye; DV colours correct; video aligned under the region through resize, maximize, fullscreen. Record whether buffer-size lag on live resize is visible.
- [ ] **Step 5:** Write the findings into the spec. Go: continue to Task 1. If the below placement fails, revise the spec to the "above + controls subsurface" fallback and stop for review. If neither works, stop.
- [ ] **Step 6: Commit** the spec change: `docs(design): record the Linux HDR spike findings`.

### Task 1: Pin mpv to the render-API renderer commit in both Linux packages

**Files:**
- Modify: `player/flatpak/dev.mydia.player.yml` (mpv and, if Task 0 Step 2 requires, libplacebo sources)
- Modify: `player/appimage/pins.sh`, `player/appimage/build.sh`
- Modify: `player/appimage/test/pins-test.sh`
- Modify: `player/docs/packaging.md`

**Interfaces:**
- Produces: `pins.sh` prints `MPV_COMMIT=<sha>` (and keeps `MPV_TAG` empty when the manifest has no tag); `build.sh` fetches mpv by commit.

- [ ] **Step 1:** Extend `pins-test.sh`: the mpv module has a 40-hex `commit:`; `pins.sh` prints that commit as `MPV_COMMIT`; when `tag:` is absent `MPV_TAG` is empty and `build.sh` does not pass `--branch`. Run `player/appimage/test/pins-test.sh`. Expected: FAIL.
- [ ] **Step 2:** In the manifest, replace mpv's `tag: v0.41.0`/`commit:` with only `commit: <pinned sha>` plus a comment saying why (render-API renderer, `3e8aa53ec`) and that it moves to the first release tag containing it. Bump libplacebo from `v7.360.1` to `v7.387.0` (tag and commit), the floor of mpv master. `pins.sh` gains `commit_of`; `build.sh` clones mpv with `git init && git fetch --depth 1 origin <sha> && git checkout FETCH_HEAD`.
- [ ] **Step 3:** Run `player/appimage/test/pins-test.sh`. Expected: PASS.
- [ ] **Step 4:** Run `./dev player flatpak build`, `./dev player flatpak install`, then play the SDR fixture on the texture path with `MPV_LOG_FILE`-style verbose logging (media_kit `logLevel: MPVLogLevel.v`). Expected: mpv logs `Using the gpu-next renderer.` for media_kit's render context (it omits the parameter, so mpv tried `gpu-next` first), and playback is normal. Run `./dev player flatpak smoke`. Expected: PASS.
- [ ] **Step 5:** `packaging.md`, "The Linux AppImage builds its own mpv": state that mpv is pinned to a commit, why, and when it returns to a tag.
- [ ] **Step 6: Commit** `build(player): pin mpv to the gpu-next render API commit on Linux`.

### Task 2: Make the surface plumbing platform-neutral (no behaviour change)

**Files:**
- Rename: `player/lib/core/player/mac_video_output.dart` → `video_output.dart`; `mac_hdr_claims.dart` → `surface_hdr_claims.dart`; `player/lib/core/settings/legacy_mac_video_output_setting.dart` → `legacy_video_output_setting.dart` (regenerate `.g.dart` with `./dev flutter pub run build_runner build`)
- Modify: `player/lib/core/settings/settings_service.dart`, `player/lib/core/player/device_profile_provider.dart`, `player/lib/presentation/widgets/video_surface/player_video_surface.dart`, `player/lib/presentation/screens/player/player_screen.dart`, `player/lib/presentation/screens/settings/diagnostics_screen.dart`, every importer
- Rename tests: `test/core/player/mac_video_output_test.dart` → `video_output_test.dart`, `mac_hdr_claims_test.dart` → `surface_hdr_claims_test.dart`
- Test: `player/test/core/settings/settings_service_video_output_test.dart`

**Interfaces:**
- Produces: `typedef VideoOutputChoice = ({VideoOutputPath path, bool failedEarlier})`; `Future<VideoOutputChoice> resolveVideoOutput(WidgetRef ref)`; `Future<void> recordSurfaceFailure(WidgetRef ref)`; `Future<void> syncSurfaceProfileHdrFormats(DeviceProfileHolder, VideoOutputPath, FetchLog, {TargetPlatform? platform, bool? isWeb})`; `SettingsService.getLegacyVideoOutput()/setLegacyVideoOutput(bool)`, `getSurfaceFailedVersion()/setSurfaceFailedVersion(String)`; provider `legacyVideoOutputProvider`; `DeviceProfileHolder.pendingSurfaceOutputPath`.

- [ ] **Step 1: Write the failing tests** in `settings_service_video_output_test.dart`:
  - `migrates legacy_mac_video_output to legacy_video_output once`: storage holds `legacy_mac_video_output=true`; `getLegacyVideoOutput()` returns true; storage now holds `legacy_video_output=true` and no `legacy_mac_video_output`.
  - `migrates mac_surface_failed_version`: same for `mac_surface_failed_version=1.2.3` → `video_surface_failed_version=1.2.3`.
  - `new key wins over an old one`: both present, values differ; the new key's value is returned and the old key removed.
- [ ] **Step 2:** Run `./dev flutter test --concurrency=1 test/core/settings/settings_service_video_output_test.dart`. Expected: FAIL.
- [ ] **Step 3:** Do the renames with the names in Interfaces; the migration runs inside the two getters (read new, else read old and write new, then delete old). Keep `macHdrFormats`/`iosHdrFormats` names; they move to `surface_hdr_claims.dart`.
- [ ] **Step 4:** Run `./dev flutter analyze` and `./dev flutter test --concurrency=1` over `test/core/player`, `test/core/settings` and the player-screen tests. Expected: PASS, no analyzer issues.
- [ ] **Step 5: Commit** `refactor(player): name the video surface plumbing for every platform`.

### Task 3: Linux eligibility and HDR claims in Dart

**Files:**
- Modify: `player/lib/core/player/video_output.dart`, `player/lib/core/player/surface_hdr_claims.dart`, `player/lib/core/player/hdr_claims.dart`, `player/lib/core/player/device_profile_native.dart`, `player/lib/core/player/device_profile_provider.dart`, `player/lib/core/player/mpv_surface_channel.dart`
- Test: `player/test/core/player/video_output_test.dart`, `surface_hdr_claims_test.dart`, `mpv_surface_channel_test.dart`, `device_profile_provider_test.dart`

**Interfaces:**
- Produces:
  - `class SurfaceEligibility { const SurfaceEligibility({required this.surface, required this.gpuNextRenderer, this.reason}); final bool surface; final bool gpuNextRenderer; final SurfaceIneligibleReason? reason; static SurfaceEligibility fromMap(Map<Object?, Object?>); static const none = SurfaceEligibility(surface: false, gpuNextRenderer: false); }`
  - `enum SurfaceIneligibleReason { notWayland, noColorManagement, no10BitEgl }`
  - `MpvSurface.eligibility() → Future<SurfaceEligibility>` (method `eligibility`; any `PlatformException` or `MissingPluginException` maps to `SurfaceEligibility.none`); cached in `final surfaceEligibilityProvider = FutureProvider<SurfaceEligibility>`.
  - `bool supportsSurface({required TargetPlatform platform, required bool isWeb, int? iosMajorVersion, SurfaceEligibility linux = SurfaceEligibility.none})` replacing `supportsAppleSurface`; `chooseVideoOutputPath` gains `SurfaceEligibility linux = SurfaceEligibility.none`.
  - `const bool linuxDolbyVisionVerified = false;` in `hdr_claims.dart`.
  - `List<String> linuxHdrFormats(VideoOutputPath path, {required bool gpuNextRenderer, bool dolbyVisionVerified = linuxDolbyVisionVerified})`.
- Consumes: Task 2 names.

- [ ] **Step 1: Write the failing tests.**
  - `video_output_test.dart`: `linux takes the surface when eligible` (`linux: SurfaceEligibility(surface: true, gpuNextRenderer: true)` → `surface`); `linux keeps the texture when ineligible`; `linux respects the legacy hatch and the recorded failure` (same rules as macOS).
  - `surface_hdr_claims_test.dart`: `linux surface claims dolby_vision once verified` → `['dolby_vision', 'hdr10+', 'hdr10', 'hlg']` with `dolbyVisionVerified: true`; `linux texture on gpu-next claims nativeHdrFormats` (flag true, no `dolby_vision`); `linux claims nativeHdrFormats until verified` (default flag); `pre-gpu-next libmpv claims nativeHdrFormats` (`gpuNextRenderer: false`, flag true).
  - `mpv_surface_channel_test.dart`: `eligibility parses the plugin map` (`{'surface': true, 'gpuNextRenderer': true}`); `eligibility maps a missing plugin to none`; `eligibility parses reason noColorManagement`.
  - `device_profile_provider_test.dart`: `syncSurfaceProfileHdrFormats updates linux` (platform linux, path texture → `linuxHdrFormats(texture, gpuNextRenderer: …)`).
- [ ] **Step 2:** Run those four test files. Expected: FAIL.
- [ ] **Step 3:** Implement. `detectDeviceProfile` adds a Linux branch using `linuxHdrFormats` with the path from `resolveMacOutputPath` (renamed `resolveOutputPath`) and the eligibility's `gpuNextRenderer`. Update the `nativeHdrFormats` doc comment in `hdr_claims.dart`.
- [ ] **Step 4:** Run the same tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(player): decide Linux surface eligibility and claims`.

### Task 4: Native colour model and mapping (pure C++, unit tested)

**Files:**
- Create: `player/linux/runner/mpv_surface/color_target.h`, `color_target.cc`
- Create: `player/linux/runner/mpv_surface/test/color_target_test.cc`
- Modify: `player/linux/runner/CMakeLists.txt` (add the sources; add a `color_target_test` executable and `add_test` under `if(BUILD_TESTING)`)

**Interfaces:**
- Produces:
  ```cpp
  enum class Transfer { kUnknown, kSrgb, kGamma22, kBt1886, kPq, kHlg, kLinear };
  enum class Primaries { kUnknown, kSrgb, kBt2020 };
  struct OutputDescription { Primaries primaries; Transfer transfer;
    double min_lum; double max_lum; double target_max_lum; double reference_lum; };
  double LibplaceboPeak(const OutputDescription&);
  bool IsHdrOutput(const OutputDescription&);           // transfer == kPq
  struct SurfaceTag { bool tagged; Primaries primaries; Transfer transfer;
    double min_lum; double max_lum; double reference_lum; };
  struct ColorTarget { SurfaceTag tag;
    std::vector<std::pair<std::string, std::string>> mpv_options; };
  // hint_on: Dart's target-colorspace-hint=yes (PQ or HLG source).
  // HDR tag is always min 0, max 10000, reference 203 (mpv's own Wayland tag);
  // target-peak = LibplaceboPeak(output) per the spec's section 3 formula.
  ColorTarget ColorTargetFor(bool hint_on, const OutputDescription& output);
  ColorTarget ResetTarget();  // untagged; target-prim/trc/peak = auto
  ```
- [ ] **Step 1: Write the failing tests** (plain asserts, no framework): `hdr source on pq output tags 0/10000/203 and rescales the peak` (output bt2020/pq, min 0.005, max 1000, ref 406, target max 0 → tagged bt2020/pq/0/10000/203; options `target-prim=bt.2020`, `target-trc=pq`, `target-peak=` (1000-0.005)*(203-0.005)/(406-0.005)+0.005 rounded to a whole number and clamped to 10..10000); `raider's description gives a peak near 5000` (max 10000, target max 0, ref 406 → `LibplaceboPeak` within 1 of 4999.5; the fractional value is the intermediate calculation, the option is the rounded integer); `target max wins over max when non-zero`; `a peak within 0.01 of 203 rounds to 203` (ref 203, max 203); `hdr source on sdr output is untagged with auto targets`; `sdr source on pq output is untagged with auto targets`; `options are ordered prim, trc, peak`.
- [ ] **Step 2:** Configure and run: `cmake -S player/linux -B /tmp/<unique>/linux-ct -DBUILD_TESTING=ON && cmake --build /tmp/<unique>/linux-ct --target color_target_test && ctest --test-dir /tmp/<unique>/linux-ct -R color_target`. Expected: FAIL (link error or assertion).
- [ ] **Step 3:** Implement `ColorTargetFor` and `ResetTarget` per the spec's colour table. `target-peak` is the peak rounded to a whole number and clamped to 10..10000 (`1000`, `407`), because mpv's option is an integer.
- [ ] **Step 4:** Rerun the ctest. Expected: PASS.
- [ ] **Step 5: Commit** `feat(player): map Linux display descriptions to mpv HDR targets`.

### Task 5: Native Wayland plumbing: protocols, probe and output tracking

**Files:**
- Modify: `player/linux/runner/CMakeLists.txt` (pkg-config `wayland-client`, `wayland-egl`, `egl`, `glesv2`, `wayland-protocols>=1.41`; `wayland-scanner client-header` and `private-code` for `staging/color-management/color-management-v1.xml` into the build dir)
- Create: `player/linux/runner/mpv_surface/wayland_display.h`, `wayland_display.cc`
- Create: `player/linux/runner/mpv_surface/test/output_description_test.cc`
- Modify: `player/flatpak/dev.mydia.player.yml` and `player/appimage/build.sh` only if the runtime or image lacks a dependency (the build tells you)

**Interfaces:**
- Produces:
  ```cpp
  // Owns a private wl_event_queue on GDK's wl_display; never dispatches GTK's.
  class WaylandDisplay {
   public:
    static std::unique_ptr<WaylandDisplay> FromGdk(GdkDisplay*);  // null if not Wayland
    struct Probe { bool color_manager; bool parametric; bool pq; bool bt2020; bool egl_10bit; };
    Probe probe() const;
    // Tracks the output the toplevel surface is on; calls back on enter and on
    // the image description's `changed` event.
    void TrackOutputs(wl_surface* toplevel,
                      std::function<void(const OutputDescription&)> on_change);
    wp_color_manager_v1* color_manager() const;
    wl_display* display() const;  wl_compositor* compositor() const;
    wl_subcompositor* subcompositor() const;
    void Roundtrip();  // on the private queue
  };
  OutputDescription ParseImageDescriptionInfo(/* accumulated info events */);
  ```
- Consumes: Task 4 `OutputDescription`.

- [ ] **Step 1: Write the failing test** `output_description_test.cc`: feeding the info events raider reports (primaries_named bt2020, tf_named st2084_pq, luminances min 0.005 max 10000 reference 406, target_luminances 0/0) yields `{kBt2020, kPq, 0.005, 10000, 0, 406}` (`max_lum` from `luminances`, `target_max_lum` from `target_luminances`); an `srgb` description yields `IsHdrOutput == false`.
- [ ] **Step 2:** Run the ctest as in Task 4. Expected: FAIL.
- [ ] **Step 3:** Implement the parser and `WaylandDisplay`. Dispatch the private queue continuously after attach (a GLib source on the queue's fd via `wl_display_prepare_read_queue`/`read_events`/`dispatch_queue_pending`), or `wl_surface.enter` and the description's `changed` never arrive (spike finding). Never `eglTerminate` the `EGLDisplay`: GDK shares it for the same `wl_display`. Bind globals on the private queue with `wl_proxy_create_wrapper`. EGL 10-bit check: `eglChooseConfig` with `EGL_RED_SIZE 10, GREEN 10, BLUE 10, ALPHA 2, EGL_SURFACE_TYPE EGL_WINDOW_BIT`, on `eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR, wl_display)`.
- [ ] **Step 4:** Rerun the ctest. Expected: PASS. Build the app (`./dev flutter build linux`). Expected: compiles on the host; the Flatpak build also compiles it (`./dev player flatpak build`).
- [ ] **Step 5: Commit** `feat(player): probe Wayland colour management from the Linux runner`.

### Task 6: Native `MpvWaylandSurface` plugin

**Files:**
- Create: `player/linux/runner/mpv_surface/mpv_wayland_surface.h`, `mpv_wayland_surface.cc` (one attachment: subsurface, EGL, render context, render thread, colour)
- Create: `player/linux/runner/mpv_surface/mpv_surface_plugin.h`, `mpv_surface_plugin.cc` (channels, handle → attachment map, eligibility cache)
- Modify: `player/linux/runner/my_application.cc` (register the plugin after the FlView is realized; add the `window.mydia-frame.mydia-video { background-color: transparent; }` CSS rule)
- Modify: `player/linux/runner/CMakeLists.txt`

**Interfaces:**
- Consumes: Tasks 4 and 5; libmpv's `mpv_render_context_*` (header from the pinned commit; handle is the `mpv_handle*` media_kit reports as `player.handle`).
- Produces, on `MethodChannel('mydia/mpv-surface')` with `StandardMethodCodec`:
  - `eligibility` → `{'surface': bool, 'gpuNextRenderer': bool, 'reason': 'notWayland'|'noColorManagement'|'no10BitEgl'|null}`. `gpuNextRenderer` comes from creating and freeing a probe render context with the renderer param on a throwaway `mpv_create()` handle (`LC_NUMERIC=C` set first).
  - `attach {handle, viewId, options: [[name, value]], rect: [x, y, w, h], devicePixelRatio}`: writes `options` in order (they include `vo=libmpv`), builds the attachment, then `vid=auto`. Error code `attach-failed` with a message naming the failing step.
  - `setRect {handle, rect: [x, y, w, h], devicePixelRatio}`.
  - `setOption {handle, name, value}`: `target-colorspace-hint` is intercepted and applies `ColorTargetFor`/`ResetTarget` (spec section 3 ordering: on enable set mpv options then tag; on disable reset options then untag); any other name goes to mpv.
  - `awaitVideoOutput {handle}` → `{'started': bool, 'failed': bool}` with the macOS semantics, `started` also requiring one rendered frame.
  - `appliedTarget {handle}` → `{'primaries': str, 'transfer': str, 'peak': double|null, 'tagged': bool}`: the colour target in force, the source of truth for stats and tests since the render API has no `video-target-params`.
  - `detach {handle}`: teardown in the Global Constraints order; replies within 3 s.
  - `EventChannel('mydia/mpv-surface/display')` events: `{'screenName': str, 'hdr': bool, 'primaries': 'bt2020'|'srgb'|…, 'transfer': 'pq'|…, 'maxLuminance': double, 'referenceLuminance': double}`.

- [ ] **Step 1:** Implement the attachment and plugin to the contract above. Set mpv's Wayland clipboard off on the surface's handle before `mpv_initialize` side effects matter (spike: libmpv opens a second Wayland connection and binds `wl_seat` for its clipboard; use the clipboard backend option in the pinned commit's `options/options.c`). The `mydia-video` transparent style is also what makes GTK drop the toplevel's opaque region; Flutter draws in its own sibling subsurface above the toplevel. Subsurface position = rect origin × dpr + FlView's offset inside the toplevel (`gtk_widget_translate_coordinates` to the toplevel, which includes the CSD shadow margin). Add the `mydia-video` style class on the first attach, remove on the last detach. Run teardown from the window's `destroy` signal for any live attachment. `TrackOutputs`'s callback recomputes `ColorTargetFor` with the current hint and reapplies it. A failed `eglSwapBuffers` or lost context on the render thread detaches that attachment and emits `{'event': 'surfaceLost'}` on the display channel; Dart (Task 7) falls back to the texture for that playback without recording a failure.
- [ ] **Step 2:** Build and run the app on raider; from a debug-only Dart hook (Task 7 wires the real one), call `eligibility`. Expected: `{'surface': true, 'gpuNextRenderer': true, 'reason': null}` in the Flatpak; `surface: false, reason: notWayland` with `GDK_BACKEND=x11`.
- [ ] **Step 3:** Run `WAYLAND_DEBUG=client` through one attach, play, detach cycle (after Task 7, or with the spike harness). Expected: no `error` events; `wl_subsurface.destroy` precedes `wl_surface.destroy`.
- [ ] **Step 4: Commit** `feat(player): render mpv gpu-next into a colour-managed Wayland subsurface`.

### Task 7: Dart Linux branch of the surface

**Files:**
- Modify: `player/lib/core/player/mpv_surface_channel.dart` (`setRect`, Linux `attach` payload, `DisplayInfo` Linux fields)
- Modify: `player/lib/core/player/surface_attach_options.dart` (Linux list)
- Modify: `player/lib/presentation/widgets/video_surface/player_video_surface.dart` (Linux box instead of `AppKitView`/`UiKitView`, rect reporting, transparent fill)
- Modify: `player/lib/presentation/screens/player/player_screen.dart` (transparent Scaffold background on the Linux surface path; Linux eligibility into `resolveVideoOutput`)
- Test: `player/test/core/player/surface_attach_options_test.dart`, `mpv_surface_channel_test.dart`, `player/test/presentation/widgets/video_surface/player_video_surface_linux_test.dart`

**Interfaces:**
- Produces:
  - `Future<void> MpvSurface.setRect(int handle, Rect rect, double devicePixelRatio)` (macOS channel never calls it).
  - `MpvSurface.attach(int handle, int viewId, {Rect? rect, double? devicePixelRatio})`; on Linux `viewId` is `0`.
  - `DisplayInfo` gains `bool hdr`, `String? transfer`, `String? primaries`, `double? maxLuminance`, `double? referenceLuminance` (all optional; macOS maps leave them null/false).
  - `surfaceAttachOptions(platform: TargetPlatform.linux)` → `[('vo','libmpv'), ('target-colorspace-hint','no'), ('scale','lanczos'), ('dscale','hermite'), ('dither','fruit'), ('correct-downscaling','yes'), ('linear-downscaling','yes'), ('sigmoid-upscaling','yes'), ('hdr-compute-peak','auto')]` (no `gpu-api`, `gpu-context` or `hwdec`).
- Consumes: Tasks 2, 3 and 6.

- [ ] **Step 1: Write the failing tests.**
  - `surface_attach_options_test.dart`: `linux options select the libmpv vo and no gpu context` (exact list above).
  - `mpv_surface_channel_test.dart`: `linux attach sends rect and devicePixelRatio`; `setRect sends logical rect and dpr`.
  - `player_video_surface_linux_test.dart` (with `debugDefaultTargetPlatformOverride = TargetPlatform.linux` and a fake `MpvSurface`): `linux builds no platform view`; `linux surface paints nothing opaque under the box` (no `ColoredBox` with alpha > 0 among the surface's ancestors up to the route, and the player Scaffold's `backgroundColor` is transparent on the surface path); `rect is sent once per frame after layout changes` (two size changes in one frame → one `setRect`); `rect converts with a fractional device pixel ratio` (dpr 1.25, box at (10.4, 20.6) size 800.2×450.4 → sent rect equals the box's global rect, dpr 1.25); `attach waits for the first rect`; `surfaceLost falls back without recording` (fake surface emits it → binding reports failure, `recordSurfaceFailure` not called).
- [ ] **Step 2:** Run the three test files. Expected: FAIL.
- [ ] **Step 3:** Implement. On Linux the binding completes `_viewId` with `0` after the first post-frame rect is known and reports later rects from a post-frame callback that compares against the last sent rect. `resolveVideoOutput` passes `await ref.read(surfaceEligibilityProvider.future)` as `linux`.
- [ ] **Step 4:** Run the three test files, then `flutter analyze` and the existing player-screen and `mac_*`/`video_output` tests. Expected: PASS.
- [ ] **Step 5:** On raider, play an SDR and an HDR10 file in a debug build. Expected: video visible under the controls, aligned through resize, maximize and fullscreen; `WAYLAND_DEBUG` shows no errors.
- [ ] **Step 6: Commit** `feat(player): play through the Wayland HDR surface on Linux`.

### Task 8: Stats rows on the Linux surface

**Files:**
- Modify: `player/lib/core/playback/stats/playback_stats.dart` (`HdrTonemapper.hdrOutput`, `StatsHdr.peakNits`, `StatsContext.outputDescription`)
- Modify: `player/lib/core/playback/stats/stats_report.dart` (`statsHdrFor`, Display row, Why row)
- Modify: `player/lib/presentation/screens/player/stats_context_builder.dart`, `player_screen.dart` (feed `DisplayInfo` into the context), the stats panel's wording and `player/lib/l10n/app_en.arb` (plus generated l10n)
- Test: `player/test/core/playback/stats/stats_report_linux_test.dart`

**Interfaces:**
- Produces: `class OutputDescriptionInfo { final bool hdr; final String? transfer; final String? primaries; final double? maxLuminance; final double? referenceLuminance; }`; `StatsContext.outputDescription` (null except on the Linux surface); `StatsDisplayValue` gains an optional `OutputDescriptionInfo? description` with `headroom` made nullable; `StatsWhy.noHdrColorManagement`.
- Consumes: Task 7 `DisplayInfo`.

- [ ] **Step 1: Write the failing tests** in `stats_report_linux_test.dart`: `hdr source on an hdr output reads hdrOutput with PQ and peak` (applied target transfer `pq` from `appliedTarget`, description hdr/pq/max 1000 → `StatsHdr(by: HdrTonemapper.hdrOutput, transfer: 'PQ', peakNits: 1000)`); `rpu applied on the dolbyvision matrix`; `sdr output reads playerLibplacebo`; `display row carries the description`; `why row says noHdrColorManagement when wayland lacks it` (eligibility reason `noColorManagement`, path texture).
- [ ] **Step 2:** Run the file. Expected: FAIL.
- [ ] **Step 3:** Implement; English copy: HDR row `HDR output, PQ, peak {nits} nits`; Display row `PQ bt.2020, ref {ref} nits, max {max} nits` or `SDR`; Why row `compositor has no HDR colour management`. The copied stats include the same text.
- [ ] **Step 4:** Run the file and `test/core/playback/stats`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(player): show the Linux HDR output in stats`.

### Task 9: Integration test, hardware gates and docs

**Files:**
- Create: `player/integration_test/linux_surface_test.dart` (modelled on `mac_surface_test.dart`, same `MYDIA_HDR_FIXTURES` rules)
- Modify: `player/lib/core/player/hdr_claims.dart` (`linuxDolbyVisionVerified = true` only after Step 4 passes)
- Modify: `player/docs/playback.md` ("Linux video output" section after "macOS video output"; HDR claims table), `player/docs/packaging.md` if Task 1 left anything

- [ ] **Step 1: Write the integration tests**: `HDR10 plays with a PQ target` (`current-vo` set; `appliedTarget` transfer `pq`, primaries `bt2020`, `tagged` when `DisplayInfo.hdr`); `HLG plays with a PQ target`; `DV 8.1 and DV 5 keep the RPU through the filter chain` (`video-out-params/colormatrix == 'dolbyvision'`); `SDR is not PQ` (`appliedTarget` untagged, transfer `auto`); `a text subtitle shows in MydiaSubtitleView`; `closing mid-playback detaches first and does not hang` (dispose within 6 s, no plugin error); `the next source detaches the old handle before attaching`. Each skips without fixtures, fails when `MYDIA_HDR_FIXTURES` is set and a clip is missing.
- [ ] **Step 2:** Run on raider: `scripts/generate-hdr-fixtures.sh ~/mydia-hdr/fixtures`, then `flutter test integration_test/linux_surface_test.dart -d linux --dart-define=MYDIA_HDR_FIXTURES=$HOME/mydia-hdr/fixtures` (inside `./dev shell`). Expected: all PASS. Without the define: all skip.
- [ ] **Step 3: Manual pass on raider**, recorded in the PR: highlights above UI white; SDR video matches the texture path side by side (legacy switch on vs off); resize, maximize, fullscreen; toggle the output's HDR mode in system settings mid-playback (retags, no fallback); legacy switch; `MYDIA_FORCE_SURFACE_FAIL=1` (debug builds only, makes `attach` return `attach-failed`) falls back and records the version.
- [ ] **Step 4: Dolby Vision gate.** The renderer is already proven offscreen (spec). This gate checks the shipped app path: play the Jellyfin "DV P5" test clip in the Flatpak on raider's surface. Expected: correct colours, `colormatrix` `dolbyvision`. Only then set `linuxDolbyVisionVerified = true`, update the claims tests' expectation for the default, and rerun `test/core/player`.
- [ ] **Step 5:** Write the docs sections (subsurface, colour table, geometry, frame style, fallback, claims, the mpv pin).
- [ ] **Step 6:** Run `./dev flutter analyze`, `./dev player test`, then `./dev player flatpak build`, `./dev player flatpak install` and `./dev player flatpak smoke`, in that order, so the smoke test runs the build just made. Expected: PASS.
- [ ] **Step 7: Commit** `test(player): cover the Linux HDR surface on hardware, and document it`.
