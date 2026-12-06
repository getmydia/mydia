// The video surface's view of GDK's Wayland connection: its own globals on a
// private wl_event_queue, the colour-management eligibility probe, and the
// image description of the output a surface is on.
//
// Everything here runs on the GTK main thread. The private queue is dispatched
// by a GLib source on the default main context, so GTK's own queue is never
// dispatched from here and GDK never dispatches ours.
//
// FromGdk and Roundtrip block on the compositor. Call them only from callbacks
// that run at the default main-loop priority (a method channel handler
// qualifies), never from a high-priority source: a roundtrip there can run
// ahead of GDK's own dispatch of the events it is waiting behind.
#ifndef MYDIA_MPV_SURFACE_WAYLAND_DISPLAY_H_
#define MYDIA_MPV_SURFACE_WAYLAND_DISPLAY_H_

#include <EGL/egl.h>
#include <gdk/gdk.h>

#include <functional>
#include <memory>
#include <string>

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
    bool luminances;     // ... and the set_luminances feature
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
  // Nothing is reported before the compositor sends the first enter, which
  // only comes after the surface commits a buffer. There is no guess from the
  // list of outputs: with more than one monitor it can name the wrong one,
  // and an HDR tag on an SDR output is the failure that matters. The caller
  // renders untagged until then. Leaving the last output clears the current
  // one without a call.
  //
  // `on_change` runs from the private queue's dispatch. It may call
  // StopTracking or TrackOutputs, but must not destroy this object: defer
  // that (g_idle_add) so the dispatch returns into a live object.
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

  // The EGLDisplay for display() and the RGBA1010102 window config the probe
  // found; EGL_NO_DISPLAY and null when it found none. The EGLDisplay is the
  // one GDK gets for the same wl_display: never eglTerminate it.
  EGLDisplay egl_display() const;
  EGLConfig egl_config() const;

  // The connector name (e.g. "DP-1") of the output the tracked surface is
  // on, empty before the first enter or before wl_output v4's `name`.
  std::string current_output_name() const;

  // A roundtrip on the private queue only.
  void Roundtrip();

  struct Impl;

 private:
  explicit WaylandDisplay(std::unique_ptr<Impl> impl);

  std::unique_ptr<Impl> impl_;
};

}  // namespace mydia

#endif  // MYDIA_MPV_SURFACE_WAYLAND_DISPLAY_H_
