#include "wayland_display.h"

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <gdk/gdkwayland.h>
#include <poll.h>
#include <unistd.h>
#include <wayland-client.h>

#include <algorithm>
#include <cstring>
#include <string>
#include <vector>

#include "color-management-v1-client.h"
#include "output_description.h"

namespace mydia {

namespace {

// wl_output v4 adds the connector name; nothing here needs more.
constexpr uint32_t kOutputVersion = 4;
// wl_surface v6 adds preferred scale and transform events, which the
// listeners below do not handle; v4 is all the video surface needs.
constexpr uint32_t kCompositorVersion = 4;
// v2 deprecates `ready` for `ready2` and the `srgb` transfer function for
// `compound_power_2_4`; v1 is enough and is what the spike proved.
constexpr uint32_t kColorManagerVersion = 1;

struct Output {
  WaylandDisplay::Impl* owner = nullptr;
  uint32_t global_name = 0;
  wl_output* output = nullptr;
  uint32_t output_version = 0;
  std::string name;  // connector, e.g. "DP-1"; empty before v4's `name`
  wp_color_management_output_v1* color_output = nullptr;
  // The description being fetched: requested on bind and on `changed`.
  wp_image_description_v1* pending = nullptr;
  wp_image_description_info_v1* info = nullptr;
  ImageDescriptionInfo accumulated;
  bool has_description = false;
  OutputDescription description{};
};

}  // namespace

struct WaylandDisplay::Impl {
  wl_display* display = nullptr;
  wl_event_queue* queue = nullptr;
  wl_display* display_wrapper = nullptr;  // display, on `queue`
  wl_registry* registry = nullptr;
  wl_compositor* compositor = nullptr;
  wl_subcompositor* subcompositor = nullptr;
  wp_color_manager_v1* color_manager = nullptr;
  bool parametric = false;
  bool pq = false;
  bool bt2020 = false;
  bool luminances = false;
  EGLDisplay egl_display = EGL_NO_DISPLAY;
  EGLConfig egl_config = nullptr;
  std::vector<std::unique_ptr<Output>> outputs;

  wl_surface* tracked = nullptr;
  std::function<void(const OutputDescription&)> on_change;
  std::vector<Output*> entered;  // most recent last
  Output* current = nullptr;

  GSource* source = nullptr;

  ~Impl();

  void WatchOutput(Output* output);
  void RequestDescription(Output* output);
  void ReleaseDescriptionRequest(Output* output);
  void DestroyOutput(Output* output);
  Output* FindOutput(wl_output* proxy);
  void SetCurrent(Output* output);
  void Notify();
  void StartDispatch();
  void DispatchQueue();
  bool QueueHasEvents();
};

namespace {

// ---- image description of an output ------------------------------------

void InfoDone(void* data, wp_image_description_info_v1* info) {
  auto* o = static_cast<Output*>(data);
  wp_image_description_info_v1_destroy(info);  // `done` is its destructor
  o->info = nullptr;
  if (o->pending) {
    wp_image_description_v1_destroy(o->pending);
    o->pending = nullptr;
  }
  o->description = ParseImageDescriptionInfo(o->accumulated);
  o->has_description = true;
  if (o->owner->current == o) o->owner->Notify();
}

void InfoIccFile(void*, wp_image_description_info_v1*, int32_t fd, uint32_t) {
  close(fd);
}

void InfoPrimaries(void*, wp_image_description_info_v1*, int32_t, int32_t,
                   int32_t, int32_t, int32_t, int32_t, int32_t, int32_t) {}

void InfoPrimariesNamed(void* data, wp_image_description_info_v1*,
                        uint32_t primaries) {
  static_cast<Output*>(data)->accumulated.primaries_named = primaries;
}

void InfoTfPower(void*, wp_image_description_info_v1*, uint32_t) {}

void InfoTfNamed(void* data, wp_image_description_info_v1*, uint32_t tf) {
  static_cast<Output*>(data)->accumulated.tf_named = tf;
}

void InfoLuminances(void* data, wp_image_description_info_v1*, uint32_t min,
                    uint32_t max, uint32_t reference) {
  auto& a = static_cast<Output*>(data)->accumulated;
  a.min_lum = min;
  a.max_lum = max;
  a.reference_lum = reference;
}

void InfoTargetPrimaries(void*, wp_image_description_info_v1*, int32_t,
                         int32_t, int32_t, int32_t, int32_t, int32_t, int32_t,
                         int32_t) {}

void InfoTargetLuminance(void* data, wp_image_description_info_v1*, uint32_t,
                         uint32_t max) {
  static_cast<Output*>(data)->accumulated.target_max_lum = max;
}

void InfoTargetMaxCll(void*, wp_image_description_info_v1*, uint32_t) {}
void InfoTargetMaxFall(void*, wp_image_description_info_v1*, uint32_t) {}

const wp_image_description_info_v1_listener kInfoListener = {
    InfoDone,         InfoIccFile,         InfoPrimaries,
    InfoPrimariesNamed, InfoTfPower,       InfoTfNamed,
    InfoLuminances,   InfoTargetPrimaries, InfoTargetLuminance,
    InfoTargetMaxCll, InfoTargetMaxFall,
};

void DescriptionFailed(void* data, wp_image_description_v1* description,
                       uint32_t cause, const char* message) {
  auto* o = static_cast<Output*>(data);
  g_warning("mpv_surface: image description of output %s failed (%u): %s",
            o->name.c_str(), cause, message);
  wp_image_description_v1_destroy(description);
  o->pending = nullptr;
  o->has_description = false;
}

void DescriptionReady(void* data, wp_image_description_v1* description,
                      uint32_t) {
  auto* o = static_cast<Output*>(data);
  o->accumulated = ImageDescriptionInfo{};
  o->info = wp_image_description_v1_get_information(description);
  wp_image_description_info_v1_add_listener(o->info, &kInfoListener, o);
}

// Only v1's events: `ready2` (v2) is never sent to a v1 binding.
const wp_image_description_v1_listener kDescriptionListener = {
    DescriptionFailed,
    DescriptionReady,
};

void OutputDescriptionChanged(void* data, wp_color_management_output_v1*) {
  auto* o = static_cast<Output*>(data);
  o->owner->RequestDescription(o);
}

const wp_color_management_output_v1_listener kColorOutputListener = {
    OutputDescriptionChanged,
};

// ---- wl_output ----------------------------------------------------------

void OutputGeometry(void*, wl_output*, int32_t, int32_t, int32_t, int32_t,
                    int32_t, const char*, const char*, int32_t) {}
void OutputMode(void*, wl_output*, uint32_t, int32_t, int32_t, int32_t) {}
void OutputDone(void*, wl_output*) {}
void OutputScale(void*, wl_output*, int32_t) {}
void OutputName(void* data, wl_output*, const char* name) {
  static_cast<Output*>(data)->name = name;
}
void OutputDescriptionText(void*, wl_output*, const char*) {}

const wl_output_listener kOutputListener = {
    OutputGeometry, OutputMode, OutputDone,
    OutputScale,    OutputName, OutputDescriptionText,
};

// ---- colour manager -----------------------------------------------------

void ManagerIntent(void*, wp_color_manager_v1*, uint32_t) {}

void ManagerFeature(void* data, wp_color_manager_v1*, uint32_t feature) {
  auto* d = static_cast<WaylandDisplay::Impl*>(data);
  if (feature == WP_COLOR_MANAGER_V1_FEATURE_PARAMETRIC) d->parametric = true;
  if (feature == WP_COLOR_MANAGER_V1_FEATURE_SET_LUMINANCES)
    d->luminances = true;
}

void ManagerTfNamed(void* data, wp_color_manager_v1*, uint32_t tf) {
  if (tf == WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ)
    static_cast<WaylandDisplay::Impl*>(data)->pq = true;
}

void ManagerPrimariesNamed(void* data, wp_color_manager_v1*,
                           uint32_t primaries) {
  if (primaries == WP_COLOR_MANAGER_V1_PRIMARIES_BT2020)
    static_cast<WaylandDisplay::Impl*>(data)->bt2020 = true;
}

void ManagerDone(void*, wp_color_manager_v1*) {}

const wp_color_manager_v1_listener kManagerListener = {
    ManagerIntent,         ManagerFeature, ManagerTfNamed,
    ManagerPrimariesNamed, ManagerDone,
};

// ---- registry -----------------------------------------------------------

template <typename T>
T* Bind(wl_registry* registry, uint32_t name, const wl_interface* interface,
        uint32_t version) {
  return static_cast<T*>(wl_registry_bind(registry, name, interface, version));
}

void RegistryGlobal(void* data, wl_registry* registry, uint32_t name,
                    const char* interface, uint32_t version) {
  auto* d = static_cast<WaylandDisplay::Impl*>(data);
  if (std::strcmp(interface, wl_compositor_interface.name) == 0) {
    if (d->compositor) return;
    d->compositor =
        Bind<wl_compositor>(registry, name, &wl_compositor_interface,
                            std::min(version, kCompositorVersion));
  } else if (std::strcmp(interface, wl_subcompositor_interface.name) == 0) {
    if (d->subcompositor) return;
    d->subcompositor = Bind<wl_subcompositor>(
        registry, name, &wl_subcompositor_interface, 1);
  } else if (std::strcmp(interface, wp_color_manager_v1_interface.name) == 0) {
    if (d->color_manager) return;
    d->color_manager = Bind<wp_color_manager_v1>(
        registry, name, &wp_color_manager_v1_interface, kColorManagerVersion);
    wp_color_manager_v1_add_listener(d->color_manager, &kManagerListener, d);
    for (auto& o : d->outputs) d->WatchOutput(o.get());
  } else if (std::strcmp(interface, wl_output_interface.name) == 0) {
    auto o = std::make_unique<Output>();
    o->owner = d;
    o->global_name = name;
    o->output_version = std::min(version, kOutputVersion);
    o->output = Bind<wl_output>(registry, name, &wl_output_interface,
                                o->output_version);
    wl_output_add_listener(o->output, &kOutputListener, o.get());
    d->WatchOutput(o.get());
    d->outputs.push_back(std::move(o));
  }
}

void RegistryGlobalRemove(void* data, wl_registry*, uint32_t name) {
  auto* d = static_cast<WaylandDisplay::Impl*>(data);
  for (auto& o : d->outputs) {
    if (o->global_name == name) {
      d->DestroyOutput(o.get());
      return;
    }
  }
}

const wl_registry_listener kRegistryListener = {
    RegistryGlobal,
    RegistryGlobalRemove,
};

// ---- tracked surface ----------------------------------------------------

void SurfaceEnter(void* data, wl_surface* surface, wl_output* proxy) {
  auto* d = static_cast<WaylandDisplay::Impl*>(data);
  if (surface != d->tracked) return;
  Output* o = d->FindOutput(proxy);
  if (!o) return;
  d->entered.erase(std::remove(d->entered.begin(), d->entered.end(), o),
                   d->entered.end());
  d->entered.push_back(o);
  d->SetCurrent(o);
}

void SurfaceLeave(void* data, wl_surface* surface, wl_output* proxy) {
  auto* d = static_cast<WaylandDisplay::Impl*>(data);
  if (surface != d->tracked) return;
  Output* o = d->FindOutput(proxy);
  if (!o) return;
  d->entered.erase(std::remove(d->entered.begin(), d->entered.end(), o),
                   d->entered.end());
  if (d->current != o) return;
  // On no output at all (minimized, workspace hidden), keep no stale output:
  // the next enter, even of the same output, reports again.
  if (d->entered.empty())
    d->current = nullptr;
  else
    d->SetCurrent(d->entered.back());
}

// Only v1 to v4 events: the compositor is bound at v4, so v6's preferred
// scale and transform are never sent.
const wl_surface_listener kSurfaceListener = {
    SurfaceEnter,
    SurfaceLeave,
};

// ---- dispatch -----------------------------------------------------------

// A GLib source for the private queue. GDK's own source reads the shared fd
// and distributes what it reads to every queue, ours included, so ours can
// hold events while the fd is no longer readable: prepare and check look at
// the queue as well as the fd. All reading happens inside dispatch, between
// prepare_read_queue and read_events/cancel_read with no main-loop step in
// between, because GDK holds its own read intent from its prepare to its
// check on this same thread, and wl_display_read_events with two intents
// held on one thread waits for the other forever.
struct QueueSource {
  GSource base;
  WaylandDisplay::Impl* owner;
  gpointer fd_tag;
};

gboolean QueueSourcePrepare(GSource* source, gint* timeout) {
  *timeout = -1;
  return reinterpret_cast<QueueSource*>(source)->owner->QueueHasEvents();
}

gboolean QueueSourceCheck(GSource* source) {
  auto* s = reinterpret_cast<QueueSource*>(source);
  return (g_source_query_unix_fd(source, s->fd_tag) & G_IO_IN) ||
         s->owner->QueueHasEvents();
}

gboolean QueueSourceDispatch(GSource* source, GSourceFunc, gpointer) {
  reinterpret_cast<QueueSource*>(source)->owner->DispatchQueue();
  return G_SOURCE_CONTINUE;
}

GSourceFuncs kQueueSourceFuncs = {
    QueueSourcePrepare, QueueSourceCheck, QueueSourceDispatch,
    nullptr,            nullptr,          nullptr,
};

// ---- EGL ----------------------------------------------------------------

// The exact RGBA1010102 window config, or null. Sets *out_display to the
// initialized EGLDisplay when there is one.
EGLConfig FindTenBitWindowConfig(wl_display* display, EGLDisplay* out_display) {
  EGLDisplay egl =
      eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR, display, nullptr);
  if (egl == EGL_NO_DISPLAY) return nullptr;
  // Never eglTerminate this display: EGL hands GDK the same EGLDisplay for
  // the same wl_display, and terminating it would pull it out from under GDK.
  if (!eglInitialize(egl, nullptr, nullptr)) return nullptr;
  *out_display = egl;
  // EGL_RENDERABLE_TYPE defaults to EGL_OPENGL_ES_BIT (ES 1), which Mesa's
  // radeonsi offers no 10-bit config for; the video surface renders desktop
  // OpenGL, as the spike did.
  const EGLint attribs[] = {
      EGL_RED_SIZE,        10,
      EGL_GREEN_SIZE,      10,
      EGL_BLUE_SIZE,       10,
      EGL_ALPHA_SIZE,      2,
      EGL_SURFACE_TYPE,    EGL_WINDOW_BIT,
      EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT,
      EGL_NONE,
  };
  EGLint count = 0;
  if (!eglChooseConfig(egl, attribs, nullptr, 0, &count) || count <= 0)
    return nullptr;
  std::vector<EGLConfig> configs(count);
  if (!eglChooseConfig(egl, attribs, configs.data(), count, &count))
    return nullptr;
  // The sizes are minimums, so wider configs match too; only exact
  // RGBA1010102 counts.
  for (EGLint i = 0; i < count; i++) {
    EGLint r = 0, g = 0, b = 0, a = 0;
    eglGetConfigAttrib(egl, configs[i], EGL_RED_SIZE, &r);
    eglGetConfigAttrib(egl, configs[i], EGL_GREEN_SIZE, &g);
    eglGetConfigAttrib(egl, configs[i], EGL_BLUE_SIZE, &b);
    eglGetConfigAttrib(egl, configs[i], EGL_ALPHA_SIZE, &a);
    if (r == 10 && g == 10 && b == 10 && a == 2) return configs[i];
  }
  return nullptr;
}

}  // namespace

// ---- Impl ---------------------------------------------------------------

WaylandDisplay::Impl::~Impl() {
  tracked = nullptr;
  on_change = nullptr;
  if (source) {
    g_source_destroy(source);
    g_source_unref(source);
  }
  while (!outputs.empty()) DestroyOutput(outputs.back().get());
  if (color_manager) wp_color_manager_v1_destroy(color_manager);
  if (subcompositor) wl_subcompositor_destroy(subcompositor);
  if (compositor) wl_compositor_destroy(compositor);
  if (registry) wl_registry_destroy(registry);
  if (display_wrapper) wl_proxy_wrapper_destroy(display_wrapper);
  if (display) wl_display_flush(display);
  if (queue) wl_event_queue_destroy(queue);
}

void WaylandDisplay::Impl::WatchOutput(Output* o) {
  if (!color_manager || o->color_output) return;
  o->color_output = wp_color_manager_v1_get_output(color_manager, o->output);
  wp_color_management_output_v1_add_listener(o->color_output,
                                             &kColorOutputListener, o);
  RequestDescription(o);
}

void WaylandDisplay::Impl::ReleaseDescriptionRequest(Output* o) {
  if (o->info) {
    wp_image_description_info_v1_destroy(o->info);
    o->info = nullptr;
  }
  if (o->pending) {
    wp_image_description_v1_destroy(o->pending);
    o->pending = nullptr;
  }
}

// A `changed` while a fetch is in flight supersedes it: the stale objects
// are dropped and their remaining events ignored.
void WaylandDisplay::Impl::RequestDescription(Output* o) {
  ReleaseDescriptionRequest(o);
  o->pending =
      wp_color_management_output_v1_get_image_description(o->color_output);
  wp_image_description_v1_add_listener(o->pending, &kDescriptionListener, o);
}

void WaylandDisplay::Impl::DestroyOutput(Output* o) {
  entered.erase(std::remove(entered.begin(), entered.end(), o), entered.end());
  bool was_current = current == o;
  if (was_current) current = nullptr;
  ReleaseDescriptionRequest(o);
  if (o->color_output) wp_color_management_output_v1_destroy(o->color_output);
  if (o->output_version >= WL_OUTPUT_RELEASE_SINCE_VERSION)
    wl_output_release(o->output);
  else
    wl_output_destroy(o->output);
  outputs.erase(std::remove_if(outputs.begin(), outputs.end(),
                               [o](const std::unique_ptr<Output>& p) {
                                 return p.get() == o;
                               }),
                outputs.end());
  if (was_current && !entered.empty()) SetCurrent(entered.back());
}

Output* WaylandDisplay::Impl::FindOutput(wl_output* proxy) {
  for (auto& o : outputs)
    if (o->output == proxy) return o.get();
  return nullptr;
}

void WaylandDisplay::Impl::SetCurrent(Output* o) {
  if (current == o) return;
  current = o;
  Notify();
}

void WaylandDisplay::Impl::Notify() {
  if (!tracked || !current || !current->has_description || !on_change) return;
  // Copy first: the callback may call StopTracking or TrackOutputs.
  auto callback = on_change;
  callback(current->description);
}

void WaylandDisplay::Impl::StartDispatch() {
  source = g_source_new(&kQueueSourceFuncs, sizeof(QueueSource));
  auto* s = reinterpret_cast<QueueSource*>(source);
  s->owner = this;
  s->fd_tag = g_source_add_unix_fd(source, wl_display_get_fd(display), G_IO_IN);
  g_source_set_name(source, "mydia-wayland-queue");
  g_source_attach(source, nullptr);
}

bool WaylandDisplay::Impl::QueueHasEvents() {
  // prepare_read_queue fails exactly when the queue is not empty. When it
  // succeeds it takes a read intent, released straight away.
  if (wl_display_prepare_read_queue(display, queue) != 0) return true;
  wl_display_cancel_read(display);
  return false;
}

// Reached when the queue holds events or the fd was readable at poll time
// (by now GDK's check may already have read it). Drains the queue, takes one
// read intent, reads if the fd is readable now, and dispatches what that
// brought.
void WaylandDisplay::Impl::DispatchQueue() {
  while (wl_display_prepare_read_queue(display, queue) != 0) {
    if (wl_display_dispatch_queue_pending(display, queue) < 0) return;
  }
  wl_display_flush(display);
  pollfd pfd = {wl_display_get_fd(display), POLLIN, 0};
  if (poll(&pfd, 1, 0) > 0 && (pfd.revents & POLLIN)) {
    if (wl_display_read_events(display) < 0) {
      g_warning("mpv_surface: reading Wayland events failed");
      return;
    }
  } else {
    wl_display_cancel_read(display);
  }
  wl_display_dispatch_queue_pending(display, queue);
}

// ---- WaylandDisplay -----------------------------------------------------

WaylandDisplay::WaylandDisplay(std::unique_ptr<Impl> impl)
    : impl_(std::move(impl)) {}

WaylandDisplay::~WaylandDisplay() = default;

std::unique_ptr<WaylandDisplay> WaylandDisplay::FromGdk(GdkDisplay* display) {
  if (!display || !GDK_IS_WAYLAND_DISPLAY(display)) return nullptr;
  auto impl = std::make_unique<Impl>();
  impl->display = gdk_wayland_display_get_wl_display(display);
  if (!impl->display) return nullptr;
  impl->queue = wl_display_create_queue(impl->display);
  impl->display_wrapper =
      static_cast<wl_display*>(wl_proxy_create_wrapper(impl->display));
  wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(impl->display_wrapper),
                     impl->queue);
  impl->registry = wl_display_get_registry(impl->display_wrapper);
  wl_registry_add_listener(impl->registry, &kRegistryListener, impl.get());

  std::unique_ptr<WaylandDisplay> self(new WaylandDisplay(std::move(impl)));
  // 1: globals, bound in the handler. 2: the colour manager's supported_*
  // events, wl_output's, and each output's image description `ready`.
  // 3: the information about each description.
  self->Roundtrip();
  self->Roundtrip();
  self->Roundtrip();
  self->impl_->egl_config =
      FindTenBitWindowConfig(self->impl_->display, &self->impl_->egl_display);
  self->impl_->StartDispatch();
  return self;
}

WaylandDisplay::Probe WaylandDisplay::probe() const {
  const Impl& d = *impl_;
  return Probe{d.color_manager != nullptr, d.parametric, d.pq, d.bt2020,
               d.luminances, d.egl_config != nullptr};
}

void WaylandDisplay::TrackOutputs(
    wl_surface* surface,
    std::function<void(const OutputDescription&)> on_change) {
  StopTracking();
  if (wl_surface_add_listener(surface, &kSurfaceListener, impl_.get()) != 0) {
    g_warning("mpv_surface: tracked surface already has a listener");
    return;
  }
  impl_->tracked = surface;
  impl_->on_change = std::move(on_change);
}

void WaylandDisplay::StopTracking() {
  impl_->tracked = nullptr;
  impl_->on_change = nullptr;
  impl_->entered.clear();
  impl_->current = nullptr;
}

wp_color_manager_v1* WaylandDisplay::color_manager() const {
  return impl_->color_manager;
}

wl_compositor* WaylandDisplay::compositor() const { return impl_->compositor; }

wl_subcompositor* WaylandDisplay::subcompositor() const {
  return impl_->subcompositor;
}

wl_display* WaylandDisplay::display() const { return impl_->display; }

EGLDisplay WaylandDisplay::egl_display() const { return impl_->egl_display; }

EGLConfig WaylandDisplay::egl_config() const { return impl_->egl_config; }

std::string WaylandDisplay::current_output_name() const {
  return impl_->current ? impl_->current->name : std::string();
}

void WaylandDisplay::Roundtrip() {
  wl_display_roundtrip_queue(impl_->display, impl_->queue);
}

}  // namespace mydia
