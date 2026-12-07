#ifndef RUNNER_MPV_SURFACE_DISPLAY_HEADROOM_H_
#define RUNNER_MPV_SURFACE_DISPLAY_HEADROOM_H_

#include <cstdint>

// What a monitor reports, as display_info.cpp reads it from DXGI and
// DisplayConfig. Free of windows.h so the mapping is unit tested anywhere.
struct MonitorLuminance {
  // DXGI_OUTPUT_DESC1::ColorSpace is DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
  // which is how DXGI says Windows HDR is on for this monitor.
  bool hdr = false;
  // DXGI_OUTPUT_DESC1::MaxLuminance, in nits.
  float max_luminance = 0;
  // DISPLAYCONFIG_SDR_WHITE_LEVEL::SDRWhiteLevel: 1000 is 80 nits. 0 when it
  // could not be read.
  uint32_t sdr_white_level = 0;
};

// The display event's headroom: how far above SDR white the monitor draws.
struct DisplayHeadroom {
  double edr = 1;
  double potential = 1;
};

// SDR white in nits: SDRWhiteLevel / 1000 * 80.
double SdrWhiteNits(uint32_t sdr_white_level);

// Peak luminance over SDR white while HDR is on, else 1. Both headrooms are
// the same: Windows has no separate "current" headroom the way macOS EDR
// does. Never below 1, and 1 when either input is missing.
DisplayHeadroom HeadroomFor(const MonitorLuminance& monitor);

#endif  // RUNNER_MPV_SURFACE_DISPLAY_HEADROOM_H_
