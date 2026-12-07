// One mpv player's video on a colour-managed Wayland subsurface: a
// wl_subsurface placed below the GTK toplevel, a 10-bit EGL window surface on
// it, and a render thread that draws mpv's gpu-next renderer into it through
// libmpv's render API. Flutter's transparent region over the subsurface shows
// the video through.
//
// Threads. Everything public runs on the GTK main thread. The render thread
// owns the GL context and the mpv_render_context and touches no GTK object
// and nothing of WaylandDisplay; its only Wayland calls are on this object's
// own wl_surface and wl_egl_window. mpv's update callback runs on an mpv
// thread and only wakes the render thread.
#ifndef MYDIA_MPV_SURFACE_MPV_WAYLAND_SURFACE_H_
#define MYDIA_MPV_SURFACE_MPV_WAYLAND_SURFACE_H_

#include <functional>
#include <memory>
#include <string>

#include "color_target.h"

struct mpv_handle;
struct wl_surface;

namespace mydia {

class WaylandDisplay;

class MpvWaylandSurface {
 public:
  // Where the video goes, in the toplevel wl_surface's coordinates (GDK's
  // logical pixels), and the buffer scale of the toplevel.
  struct Geometry {
    int x;
    int y;
    int width;
    int height;
    int scale;
  };

  struct Config {
    // Must outlive this object. Used on the main thread only.
    WaylandDisplay* display;
    mpv_handle* mpv;
    // GDK's toplevel wl_surface.
    wl_surface* parent;
    Geometry geometry;
    // Called on the main thread, from an idle callback, once the render
    // thread has failed a swap or lost its context. Never called after the
    // destructor started. The owner is expected to destroy this object.
    std::function<void()> on_lost;
  };

  // Builds the subsurface, the EGL surface, the render thread and the
  // render context. On failure returns null and names the step that failed in
  // *failed_step; whatever was built is torn down.
  static std::unique_ptr<MpvWaylandSurface> Create(const Config& config,
                                                   std::string* failed_step);

  // Tears down in this order: the render context, the render thread, the EGL
  // surface, the wl_egl_window, the image descriptions and the colour surface,
  // the subsurface, the wl_surface. The parent commit that drops the
  // subsurface from the screen is the owner's: GTK's next frame.
  //
  // Stop WaylandDisplay tracking surface() before this runs.
  ~MpvWaylandSurface();

  MpvWaylandSurface(const MpvWaylandSurface&) = delete;
  MpvWaylandSurface& operator=(const MpvWaylandSurface&) = delete;

  // Moves the subsurface now (applied on the parent's next commit) and
  // renders at the new size on the render thread's next frame.
  void SetGeometry(const Geometry& geometry);

  // Tags the surface with a parametric image description, or untags it.
  // A tag lands once the compositor has made the description ready, with the
  // next frame, which this asks the render thread to draw even when paused.
  void SetTag(const SurfaceTag& tag);

  wl_surface* surface() const;

  // Video frames presented so far: renders mpv asked for with
  // MPV_RENDER_UPDATE_FRAME. Forced redraws (geometry, tag) do not count.
  int frames_presented() const;

  struct Impl;

 private:
  explicit MpvWaylandSurface(std::unique_ptr<Impl> impl);

  std::unique_ptr<Impl> impl_;
};

}  // namespace mydia

#endif  // MYDIA_MPV_SURFACE_MPV_WAYLAND_SURFACE_H_
