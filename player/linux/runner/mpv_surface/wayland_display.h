// The video surface's view of GDK's Wayland connection: its own globals on a
// private wl_event_queue, the colour-management eligibility probe, and the
// image description of the output a surface is on.
//
// Everything here runs on the GTK main thread. The private queue is dispatched
// by a GLib source on the default main context, so GTK's own queue is never
// dispatched from here and GDK never dispatches ours.
#ifndef MYDIA_MPV_SURFACE_WAYLAND_DISPLAY_H_
#define MYDIA_MPV_SURFACE_WAYLAND_DISPLAY_H_

#include <gdk/gdk.h>

#include <functional>
#include <memory>

#include "color_target.h"

struct wl_compositor;
struct wl_display;
struct wl_subcompositor;
struct wl_surface;
struct wp_color_manager_v1;

namespace mydia {

class WaylandDisplay {
 public:
  struct Probe {
    bool color_manager;  // wp_color_manager_v1 is advertised
    bool parametric;     // ... with the parametric feature
    bool pq;             // ... and the st2084_pq transfer function
    bool bt2020;         // ... and bt2020 primaries
    bool egl_10bit;      // EGL offers an RGBA1010102 window config
  };

  // Null when the display is not a Wayland one. Binds the globals and probes
  // synchronously (a few roundtrips on the private queue), then starts
  // dispatching the private queue from the GLib main loop.
  static std::unique_ptr<WaylandDisplay> FromGdk(GdkDisplay* display);

  // Surfaces made from compositor() and passed to TrackOutputs must be
  // destroyed before this object.
  ~WaylandDisplay();

  WaylandDisplay(const WaylandDisplay&) = delete;
  WaylandDisplay& operator=(const WaylandDisplay&) = delete;

  Probe probe() const;

  // Tracks the output `surface` is on and calls `on_change` with its image
  // description: on wl_surface.enter of a new output, on leave of the current
  // one while the surface is still on another, and when the current output's
  // description sends `changed`.
  //
  // `surface` must come from compositor(), so its events arrive on the private
  // queue, and must have no listener yet: this sets it. GDK's own toplevel
  // wl_surface cannot be passed, because GDK owns its listener and its queue;
  // a subsurface of the toplevel enters the same outputs.
  //
  // Until the compositor sends the first enter, which needs a committed
  // buffer, `on_change` is called once from inside this call with the first
  // output that has a description, as the best guess available.
  //
  // One surface at a time: a second call replaces the first.
  void TrackOutputs(wl_surface* surface,
                    std::function<void(const OutputDescription&)> on_change);

  // Drops the tracked surface and the callback. Call before destroying it.
  void StopTracking();

  // Bound on the private queue; null when the compositor lacks them.
  wp_color_manager_v1* color_manager() const;
  wl_compositor* compositor() const;
  wl_subcompositor* subcompositor() const;

  // GDK's wl_display. Shared: never disconnect it.
  wl_display* display() const;

  // A roundtrip on the private queue only.
  void Roundtrip();

  struct Impl;

 private:
  explicit WaylandDisplay(std::unique_ptr<Impl> impl);

  std::unique_ptr<Impl> impl_;
};

}  // namespace mydia

#endif  // MYDIA_MPV_SURFACE_WAYLAND_DISPLAY_H_
