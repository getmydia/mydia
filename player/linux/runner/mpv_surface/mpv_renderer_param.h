// libmpv's render API renderer selection, shared by the surface's render
// context and the plugin's gpu-next probe.
#ifndef MYDIA_MPV_SURFACE_MPV_RENDERER_PARAM_H_
#define MYDIA_MPV_SURFACE_MPV_RENDERER_PARAM_H_

namespace mydia {

// MPV_RENDER_PARAM_RENDERER, by number: the named constant only exists in
// headers from mpv #18845 (client API 2.7) on, and the release builds compile
// against older ones.
inline constexpr int kRenderParamRenderer = 23;
inline constexpr char kRendererGpuNext[] = "gpu-next";

// The client API version that added MPV_RENDER_PARAM_RENDERER
// (DOCS/client-api-changes.rst). libmpv ignores render parameters it does not
// know, so an older one accepts 23 and silently renders with `gpu`: only the
// version tells them apart (0.41 reports 2.5 and creates the context fine).
inline constexpr unsigned long kRendererApiVersion = (2UL << 16) | 7UL;

}  // namespace mydia

#endif  // MYDIA_MPV_SURFACE_MPV_RENDERER_PARAM_H_
