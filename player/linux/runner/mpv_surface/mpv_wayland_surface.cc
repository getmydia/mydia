#include "mpv_wayland_surface.h"

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <glib.h>
#include <mpv/client.h>
#include <mpv/render.h>
#include <mpv/render_gl.h>
#include <wayland-client.h>
#include <wayland-egl.h>

#include <algorithm>
#include <atomic>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <future>
#include <mutex>
#include <thread>

#include "color-management-v1-client.h"
#include "mpv_renderer_param.h"
#include "wayland_display.h"

namespace mydia {

namespace {

// Lives as long as anyone may still post a loss: the render thread's idle
// callback holds a reference, and the destructor cancels it.
struct LossNotice {
  std::function<void()> on_lost;
  bool cancelled = false;  // main thread only
};

gboolean DeliverLoss(gpointer data) {
  auto* notice = static_cast<std::shared_ptr<LossNotice>*>(data);
  if (!(*notice)->cancelled && (*notice)->on_lost) {
    // Copy first: on_lost destroys the surface, which cancels the notice.
    auto on_lost = (*notice)->on_lost;
    (*notice)->cancelled = true;
    on_lost();
  }
  delete notice;
  return G_SOURCE_REMOVE;
}

void* GetProcAddress(void*, const char* name) {
  return reinterpret_cast<void*>(eglGetProcAddress(name));
}

uint32_t ToProtocolPrimaries(Primaries p) {
  return p == Primaries::kBt2020 ? WP_COLOR_MANAGER_V1_PRIMARIES_BT2020
                                 : WP_COLOR_MANAGER_V1_PRIMARIES_SRGB;
}

uint32_t ToProtocolTransfer(Transfer t) {
  switch (t) {
    case Transfer::kPq:
      return WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ;
    case Transfer::kHlg:
      return WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_HLG;
    case Transfer::kGamma22:
      return WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_GAMMA22;
    case Transfer::kBt1886:
      return WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_BT1886;
    case Transfer::kLinear:
      return WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_EXT_LINEAR;
    default:
      return WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_SRGB;
  }
}

int BufferSize(int logical, int scale) { return std::max(1, logical * scale); }

}  // namespace

struct MpvWaylandSurface::Impl {
  WaylandDisplay* display = nullptr;  // main thread only
  wl_display* wayland = nullptr;      // GDK's, for mpv's hwdec interop
  mpv_handle* mpv = nullptr;
  wl_surface* parent = nullptr;

  wl_surface* surface = nullptr;
  wl_subsurface* subsurface = nullptr;
  wl_egl_window* egl_window = nullptr;
  EGLDisplay egl_display = EGL_NO_DISPLAY;
  EGLConfig egl_config = nullptr;
  EGLSurface egl_surface = EGL_NO_SURFACE;

  wp_color_management_surface_v1* color_surface = nullptr;
  // The description set on the surface, and one waiting for `ready`.
  wp_image_description_v1* current_tag = nullptr;
  wp_image_description_v1* pending_tag = nullptr;
  bool luminances_supported = false;

  std::shared_ptr<LossNotice> loss = std::make_shared<LossNotice>();

  // Shared with the render thread, under `mu`.
  std::mutex mu;
  std::condition_variable cv;
  bool wake = false;
  bool redraw = false;
  bool quit = false;
  int want_width = 1;  // buffer pixels
  int want_height = 1;
  int want_scale = 1;

  std::thread thread;
  std::atomic<int> frames{0};

  // Render thread only.
  EGLContext egl_context = EGL_NO_CONTEXT;
  mpv_render_context* render = nullptr;
  int width = 1;
  int height = 1;
  int scale = 1;
  bool lost = false;

  ~Impl();

  void Wake(bool force_redraw);
  void SetOpaqueRegion(int width, int height);
  void OnTagReady(wp_image_description_v1* description);
  void OnTagFailed(wp_image_description_v1* description, const char* message);

  // Render thread.
  void RenderMain(std::promise<std::string> started);
  std::string StartRendering();
  std::string PresentBlack();
  void RenderLoop();
  void PostLoss(const std::string& why);
  void StopRendering();
};

namespace {

void TagFailed(void* data, wp_image_description_v1* description, uint32_t,
               const char* message) {
  static_cast<MpvWaylandSurface::Impl*>(data)->OnTagFailed(description,
                                                           message);
}

void TagReady(void* data, wp_image_description_v1* description, uint32_t) {
  static_cast<MpvWaylandSurface::Impl*>(data)->OnTagReady(description);
}

// v1's events only; the colour manager is bound at v1.
const wp_image_description_v1_listener kTagListener = {TagFailed, TagReady};

void OnMpvUpdate(void* data) {
  // An mpv thread: only wake the render thread.
  static_cast<MpvWaylandSurface::Impl*>(data)->Wake(false);
}

}  // namespace

// ---- main thread --------------------------------------------------------

MpvWaylandSurface::Impl::~Impl() {
  loss->cancelled = true;
  if (thread.joinable()) {
    {
      std::lock_guard<std::mutex> lock(mu);
      quit = true;
    }
    cv.notify_one();
    // The render thread frees the render context and its GL context on its
    // way out, so both are gone before anything it drew into.
    thread.join();
  }
  if (egl_surface != EGL_NO_SURFACE) eglDestroySurface(egl_display, egl_surface);
  if (egl_window) wl_egl_window_destroy(egl_window);
  if (pending_tag) wp_image_description_v1_destroy(pending_tag);
  if (current_tag) wp_image_description_v1_destroy(current_tag);
  if (color_surface) wp_color_management_surface_v1_destroy(color_surface);
  // The subsurface strictly before its surface: destroying a wl_surface that
  // still has a wl_subsurface role is a protocol error, and Mutter
  // disconnects the client for it.
  if (subsurface) wl_subsurface_destroy(subsurface);
  if (surface) wl_surface_destroy(surface);
  if (wayland) wl_display_flush(wayland);
}

void MpvWaylandSurface::Impl::Wake(bool force_redraw) {
  {
    std::lock_guard<std::mutex> lock(mu);
    wake = true;
    if (force_redraw) redraw = true;
  }
  cv.notify_one();
}

void MpvWaylandSurface::Impl::SetOpaqueRegion(int w, int h) {
  wl_region* opaque = wl_compositor_create_region(display->compositor());
  wl_region_add(opaque, 0, 0, w, h);
  wl_surface_set_opaque_region(surface, opaque);
  wl_region_destroy(opaque);
}

void MpvWaylandSurface::Impl::OnTagReady(wp_image_description_v1* d) {
  if (d != pending_tag) return;
  pending_tag = nullptr;
  wp_color_management_surface_v1_set_image_description(
      color_surface, d, WP_COLOR_MANAGER_V1_RENDER_INTENT_PERCEPTUAL);
  if (current_tag) wp_image_description_v1_destroy(current_tag);
  current_tag = d;
  // Surface state: it lands with the next commit, which is the next swap.
  Wake(true);
}

void MpvWaylandSurface::Impl::OnTagFailed(wp_image_description_v1* d,
                                          const char* message) {
  g_warning("mpv_surface: surface image description failed: %s", message);
  if (d == pending_tag) pending_tag = nullptr;
  wp_image_description_v1_destroy(d);
}

// ---- render thread ------------------------------------------------------

void MpvWaylandSurface::Impl::RenderMain(std::promise<std::string> started) {
  std::string error = StartRendering();
  // The black frame is part of starting: a surface that cannot clear and
  // swap cannot show video either, so it fails the attach.
  if (error.empty()) error = PresentBlack();
  bool ok = error.empty();
  started.set_value(std::move(error));
  if (ok) {
    // An update that arrived before the callback was set would otherwise be
    // lost: the first pass asks the core unconditionally.
    {
      std::lock_guard<std::mutex> lock(mu);
      wake = true;
    }
    RenderLoop();
  }
  StopRendering();
}

std::string MpvWaylandSurface::Impl::StartRendering() {
  if (!eglBindAPI(EGL_OPENGL_API)) return "eglBindAPI(OpenGL)";
  // Desktop GL 4.5 core, as the spike proved on radeonsi; a driver without
  // it gets whatever default context it offers, which mpv may still accept.
  const EGLint core45[] = {
      EGL_CONTEXT_MAJOR_VERSION,       4,
      EGL_CONTEXT_MINOR_VERSION,       5,
      EGL_CONTEXT_OPENGL_PROFILE_MASK, EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
      EGL_NONE,
  };
  egl_context =
      eglCreateContext(egl_display, egl_config, EGL_NO_CONTEXT, core45);
  if (egl_context == EGL_NO_CONTEXT)
    egl_context =
        eglCreateContext(egl_display, egl_config, EGL_NO_CONTEXT, nullptr);
  if (egl_context == EGL_NO_CONTEXT) return "eglCreateContext";
  if (!eglMakeCurrent(egl_display, egl_surface, egl_surface, egl_context))
    return "eglMakeCurrent";
  // mpv paces frames itself; never block the swap on the compositor.
  eglSwapInterval(egl_display, 0);

  mpv_opengl_init_params gl = {GetProcAddress, nullptr};
  int advanced = 1;
  mpv_render_param params[] = {
      {MPV_RENDER_PARAM_API_TYPE,
       const_cast<char*>(MPV_RENDER_API_TYPE_OPENGL)},
      {MPV_RENDER_PARAM_OPENGL_INIT_PARAMS, &gl},
      {MPV_RENDER_PARAM_ADVANCED_CONTROL, &advanced},
      {MPV_RENDER_PARAM_WL_DISPLAY, wayland},
      {static_cast<mpv_render_param_type>(kRenderParamRenderer),
       const_cast<char*>(kRendererGpuNext)},
      {MPV_RENDER_PARAM_INVALID, nullptr},
  };
  int r = mpv_render_context_create(&render, mpv, params);
  if (r < 0) {
    render = nullptr;
    return std::string("mpv_render_context_create(gpu-next): ") +
           mpv_error_string(r);
  }
  // Straight away: with advanced control the core can block until the
  // callback is set and mpv_render_context_update is called.
  mpv_render_context_set_update_callback(render, OnMpvUpdate, this);
  return "";
}

std::string MpvWaylandSurface::Impl::PresentBlack() {
  // Until mpv delivers its first video frame the subsurface would have no
  // buffer, and the toplevel is transparent over it (the mydia-video style):
  // the desktop shows through the player while the file opens. One opaque
  // black frame closes that, and its commit maps the surface, so
  // wl_surface.enter arrives before the first video frame too. It is not a
  // video frame and does not count as one.
  //
  // No GL library is linked; core GL entry points come through
  // eglGetProcAddress (EGL_KHR_get_all_proc_addresses), as they do for mpv.
  using ClearColorFn = void (*)(float, float, float, float);
  using ClearFn = void (*)(unsigned int);
  auto clear_color =
      reinterpret_cast<ClearColorFn>(eglGetProcAddress("glClearColor"));
  auto clear = reinterpret_cast<ClearFn>(eglGetProcAddress("glClear"));
  if (!clear_color || !clear) return "glClear entry points";
  constexpr unsigned int kColorBufferBit = 0x00004000;  // GL_COLOR_BUFFER_BIT
  clear_color(0.0f, 0.0f, 0.0f, 1.0f);
  clear(kColorBufferBit);
  if (!eglSwapBuffers(egl_display, egl_surface)) return "eglSwapBuffers";
  mpv_render_context_report_swap(render);
  return "";
}

void MpvWaylandSurface::Impl::RenderLoop() {
  while (true) {
    int w, h, s;
    bool force;
    {
      std::unique_lock<std::mutex> lock(mu);
      cv.wait(lock, [this] { return wake || quit; });
      if (quit) return;
      wake = false;
      force = redraw;
      redraw = false;
      w = want_width;
      h = want_height;
      s = want_scale;
    }
    // Always answer the core: with advanced control it may be waiting on
    // this call even when there is no frame, and after a loss too.
    uint64_t flags = mpv_render_context_update(render);
    if (lost) continue;

    bool resized = w != width || h != height || s != scale;
    if (resized) {
      // Buffer scale and buffer size land together with the next commit.
      if (s != scale) wl_surface_set_buffer_scale(surface, s);
      wl_egl_window_resize(egl_window, w, h, 0, 0);
      width = w;
      height = h;
      scale = s;
    }
    bool video_frame = flags & MPV_RENDER_UPDATE_FRAME;
    if (!video_frame && !resized && !force) continue;

    mpv_opengl_fbo fbo = {0, width, height, 0};
    int flip_y = 1;
    int block = 0;
    mpv_render_param render_params[] = {
        {MPV_RENDER_PARAM_OPENGL_FBO, &fbo},
        {MPV_RENDER_PARAM_FLIP_Y, &flip_y},
        {MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &block},
        {MPV_RENDER_PARAM_INVALID, nullptr},
    };
    int rendered = mpv_render_context_render(render, render_params);
    if (rendered < 0) {
      PostLoss(std::string("mpv_render_context_render: ") +
               mpv_error_string(rendered));
      continue;
    }
    if (!eglSwapBuffers(egl_display, egl_surface)) {
      EGLint error = eglGetError();
      char code[16];
      snprintf(code, sizeof(code), " (0x%x)", error);
      PostLoss(std::string(error == EGL_CONTEXT_LOST ? "EGL context lost"
                                                     : "eglSwapBuffers failed") +
               code);
      continue;
    }
    mpv_render_context_report_swap(render);
    // Only frames mpv asked for count as video: the forced redraws from a
    // geometry change or a landed tag present whatever mpv drew last, which
    // before the first video frame is nothing.
    if (video_frame) frames++;
  }
}

void MpvWaylandSurface::Impl::PostLoss(const std::string& why) {
  g_warning("mpv_surface: %s; detaching the surface", why.c_str());
  lost = true;
  g_idle_add(DeliverLoss, new std::shared_ptr<LossNotice>(loss));
}

void MpvWaylandSurface::Impl::StopRendering() {
  // mpv requires the render context gone before the player is destroyed and
  // before another is created on the handle; freeing it with video active
  // disables video. It needs its GL context current.
  if (render) {
    mpv_render_context_free(render);
    render = nullptr;
  }
  eglMakeCurrent(egl_display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
  if (egl_context != EGL_NO_CONTEXT) {
    eglDestroyContext(egl_display, egl_context);
    egl_context = EGL_NO_CONTEXT;
  }
  eglReleaseThread();
}

// ---- MpvWaylandSurface --------------------------------------------------

MpvWaylandSurface::MpvWaylandSurface(std::unique_ptr<Impl> impl)
    : impl_(std::move(impl)) {}

MpvWaylandSurface::~MpvWaylandSurface() = default;

std::unique_ptr<MpvWaylandSurface> MpvWaylandSurface::Create(
    const Config& config, std::string* failed_step) {
  WaylandDisplay* display = config.display;
  auto impl = std::make_unique<Impl>();
  Impl& d = *impl;
  d.display = display;
  d.wayland = display->display();
  d.mpv = config.mpv;
  d.parent = config.parent;
  d.loss->on_lost = config.on_lost;
  d.luminances_supported = display->probe().luminances;
  d.egl_display = display->egl_display();
  d.egl_config = display->egl_config();
  auto fail = [&](const char* step) {
    *failed_step = step;
    return nullptr;
  };
  if (d.egl_display == EGL_NO_DISPLAY || !d.egl_config)
    return fail("no RGBA1010102 EGL window config");
  if (!display->compositor() || !display->subcompositor() ||
      !display->color_manager() || !d.parent)
    return fail("Wayland globals");

  const Geometry& g = config.geometry;
  d.surface = wl_compositor_create_surface(display->compositor());
  wl_surface_set_buffer_scale(d.surface, g.scale);
  // Pointer and touch fall through to Flutter above and GTK around it.
  wl_region* empty = wl_compositor_create_region(display->compositor());
  wl_surface_set_input_region(d.surface, empty);
  wl_region_destroy(empty);
  d.SetOpaqueRegion(g.width, g.height);
  d.subsurface = wl_subcompositor_get_subsurface(display->subcompositor(),
                                                 d.surface, d.parent);
  // Below the toplevel: Flutter is a sibling subsurface above it, and the
  // toplevel goes transparent (the mydia-video style) where the video shows.
  wl_subsurface_place_below(d.subsurface, d.parent);
  wl_subsurface_set_position(d.subsurface, g.x, g.y);
  // Frames commit on mpv's clock, not with the toplevel.
  wl_subsurface_set_desync(d.subsurface);
  d.color_surface =
      wp_color_manager_v1_get_surface(display->color_manager(), d.surface);

  d.width = d.want_width = BufferSize(g.width, g.scale);
  d.height = d.want_height = BufferSize(g.height, g.scale);
  d.scale = d.want_scale = g.scale;
  d.egl_window = wl_egl_window_create(d.surface, d.width, d.height);
  if (!d.egl_window) return fail("wl_egl_window_create");
  d.egl_surface = eglCreateWindowSurface(
      d.egl_display, d.egl_config,
      reinterpret_cast<EGLNativeWindowType>(d.egl_window), nullptr);
  if (d.egl_surface == EGL_NO_SURFACE) return fail("eglCreateWindowSurface");

  std::promise<std::string> started;
  std::future<std::string> result = started.get_future();
  Impl* raw = impl.get();
  d.thread = std::thread(
      [raw, p = std::move(started)]() mutable { raw->RenderMain(std::move(p)); });
  std::string error = result.get();
  if (!error.empty()) {
    g_warning("mpv_surface: render thread: %s", error.c_str());
    *failed_step = error;
    return nullptr;  // ~Impl joins the thread and tears down the rest
  }
  return std::unique_ptr<MpvWaylandSurface>(
      new MpvWaylandSurface(std::move(impl)));
}

void MpvWaylandSurface::SetGeometry(const Geometry& g) {
  Impl& d = *impl_;
  wl_subsurface_set_position(d.subsurface, g.x, g.y);
  d.SetOpaqueRegion(g.width, g.height);
  {
    std::lock_guard<std::mutex> lock(d.mu);
    d.want_width = BufferSize(g.width, g.scale);
    d.want_height = BufferSize(g.height, g.scale);
    d.want_scale = g.scale;
  }
  d.Wake(true);
}

void MpvWaylandSurface::SetTag(const SurfaceTag& tag) {
  Impl& d = *impl_;
  if (d.pending_tag) {
    wp_image_description_v1_destroy(d.pending_tag);
    d.pending_tag = nullptr;
  }
  if (!tag.tagged) {
    if (d.current_tag) {
      wp_color_management_surface_v1_unset_image_description(d.color_surface);
      wp_image_description_v1_destroy(d.current_tag);
      d.current_tag = nullptr;
      d.Wake(true);
    }
    return;
  }
  wp_image_description_creator_params_v1* creator =
      wp_color_manager_v1_create_parametric_creator(
          d.display->color_manager());
  wp_image_description_creator_params_v1_set_tf_named(
      creator, ToProtocolTransfer(tag.transfer));
  wp_image_description_creator_params_v1_set_primaries_named(
      creator, ToProtocolPrimaries(tag.primaries));
  // Without the feature the request is a protocol error; the defaults for a
  // PQ description are 0.005, 10000 and 203, which is what the tag asks for
  // within the black level.
  if (d.luminances_supported) {
    wp_image_description_creator_params_v1_set_luminances(
        creator, static_cast<uint32_t>(std::lround(tag.min_lum * 10000.0)),
        static_cast<uint32_t>(std::lround(tag.max_lum)),
        static_cast<uint32_t>(std::lround(tag.reference_lum)));
  }
  // `create` destroys the creator.
  d.pending_tag = wp_image_description_creator_params_v1_create(creator);
  wp_image_description_v1_add_listener(d.pending_tag, &kTagListener, &d);
  wl_display_flush(d.display->display());
}

wl_surface* MpvWaylandSurface::surface() const { return impl_->surface; }

int MpvWaylandSurface::frames_presented() const { return impl_->frames; }

}  // namespace mydia
