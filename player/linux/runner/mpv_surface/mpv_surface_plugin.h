// The Linux side of `mydia/mpv-surface`: puts an mpv player's video on a
// colour-managed Wayland subsurface below the Flutter view (one
// MpvWaylandSurface per player handle), and reports the output it is on.
// The macOS counterpart is macos/Runner/MpvSurface/MpvSurfacePlugin.swift.
//
// Method channel `mydia/mpv-surface` (standard codec):
// - `eligibility() -> {surface, gpuNextRenderer, reason}`: probed once and
//   cached. `reason` is `notWayland`, `noColorManagement`, `no10BitEgl` or
//   null. `gpuNextRenderer` says whether libmpv's render API takes the
//   gpu-next renderer: client API 2.7 or later, and a throwaway player
//   creates a render context with it. attach fails when it is false.
// - `attach({handle, viewId, options, rect, devicePixelRatio}) -> null`:
//   writes each `[name, value]` option in order, builds the surface, then
//   sets `vid=auto`. `attach-failed` names the step that failed; whatever was
//   built is torn down. A refused option is only logged. `window-gone` when
//   the window was already destroyed, which says nothing about the surface.
//   The first frame presented is opaque black, so nothing shows through
//   before mpv's first video frame.
// - `setRect({handle, rect, devicePixelRatio}) -> null`: `rect` is
//   `[x, y, w, h]` in Flutter logical pixels, global to the view.
// - `setOption({handle, name, value}) -> null`: `target-colorspace-hint` is
//   the plugin's (it picks the colour target, below); anything else goes to
//   mpv. With no live attachment it replies at once and leaves mpv alone.
// - `awaitVideoOutput({handle}) -> {started, failed}`: polls up to 2 s, as on
//   macOS; `started` also needs one video frame presented. With no live
//   attachment it answers `{started: false, failed: true}` without reading
//   mpv.
// - `appliedTarget({handle}) -> {primaries, transfer, peak, tagged}`: the
//   mpv target options and surface tag in force. The render API has no
//   `video-target-params`, so this is what stats and tests read.
// - `detach({handle}) -> null`: `vid=no`, up to 2 s for the output to go,
//   then the teardown. Replies within 3 s. With no live attachment it
//   replies at once and leaves mpv alone, so a texture fallback keeps its
//   video.
//
// Event channel `mydia/mpv-surface/display`: `{screenName, hdr, primaries,
// transfer, maxLuminance, referenceLuminance}` for the output the video is
// on, once the compositor says which (and on listen when known), with no
// handle: one output stands for the window; and `{event: 'surfaceLost',
// handle}` when a surface's render thread failed and the plugin detached it.
#ifndef MYDIA_MPV_SURFACE_MPV_SURFACE_PLUGIN_H_
#define MYDIA_MPV_SURFACE_MPV_SURFACE_PLUGIN_H_

#include <flutter_linux/flutter_linux.h>
#include <gtk/gtk.h>

namespace mydia {

class MpvSurfacePlugin;

// Registers both channels on `view`'s engine. Call once `view` is realized
// inside `window`. Every live attachment is torn down when `window` is
// destroyed. Free with MpvSurfacePluginFree.
MpvSurfacePlugin* MpvSurfacePluginRegister(GtkWindow* window, FlView* view);
void MpvSurfacePluginFree(MpvSurfacePlugin* plugin);

}  // namespace mydia

#endif  // MYDIA_MPV_SURFACE_MPV_SURFACE_PLUGIN_H_
