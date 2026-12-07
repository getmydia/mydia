#include "mpv_surface/display_headroom.h"

double SdrWhiteNits(uint32_t sdr_white_level) {
  return sdr_white_level / 1000.0 * 80.0;
}

DisplayHeadroom HeadroomFor(const MonitorLuminance& monitor) {
  const double white = SdrWhiteNits(monitor.sdr_white_level);
  if (!monitor.hdr || white <= 0 || monitor.max_luminance <= 0) {
    return {1, 1};
  }
  double headroom = monitor.max_luminance / white;
  if (headroom < 1) {
    headroom = 1;
  }
  return {headroom, headroom};
}
