#ifndef RUNNER_MPV_SURFACE_DISPLAY_INFO_H_
#define RUNNER_MPV_SURFACE_DISPLAY_INFO_H_

#include <windows.h>

#include <string>

// What the `mydia/mpv-surface/display` event channel reports for a monitor:
// `{edrHeadroom, potentialHeadroom, screenName}`.
struct DisplayInfo {
  double edr_headroom = 1;
  double potential_headroom = 1;
  // The monitor's friendly name, UTF-8. Empty when DisplayConfig has none.
  std::string screen_name;
};

// Reads |monitor|'s state: HDR and peak luminance from IDXGIOutput6::GetDesc1
// on the DXGI output that drives it, SDR white from DisplayConfig
// (DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL) and the friendly name from
// DisplayConfig's target device name. The headroom mapping is
// HeadroomFor (display_headroom.h). Any part that cannot be read falls back to
// no headroom and an empty name. Call on the platform thread; it creates a
// DXGI factory each time, which is cheap next to how rarely it runs.
DisplayInfo ReadDisplayInfo(HMONITOR monitor);

#endif  // RUNNER_MPV_SURFACE_DISPLAY_INFO_H_
