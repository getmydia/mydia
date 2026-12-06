#include "color_target.h"

#include <algorithm>
#include <cmath>

namespace mydia {

namespace {

constexpr double kLibplaceboReferenceNits = 203.0;
constexpr double kPeakSnapNits = 0.01;

constexpr double kTagMinLum = 0.0;
constexpr double kTagMaxLum = 10000.0;
constexpr double kTagReferenceLum = 203.0;

// mpv's target-peak is an int option with M_RANGE(10, 10000)
// (video/out/gpu/video.c at 2a106158f): it rejects "4999.9409" outright, so
// the peak is rounded and clamped. std::to_string on an integer ignores
// LC_NUMERIC.
constexpr long kMpvPeakMin = 10;
constexpr long kMpvPeakMax = 10000;

std::string FormatPeak(double value) {
  return std::to_string(
      std::clamp(std::lround(value), kMpvPeakMin, kMpvPeakMax));
}

ColorTarget Untagged() {
  ColorTarget t;
  t.tag = {false, Primaries::kUnknown, Transfer::kUnknown, 0, 0, 0};
  t.mpv_options = {
      {"target-prim", "auto"}, {"target-trc", "auto"}, {"target-peak", "auto"}};
  return t;
}

}  // namespace

double LibplaceboPeak(const OutputDescription& output) {
  const double max =
      output.target_max_lum != 0 ? output.target_max_lum : output.max_lum;
  const double min = output.min_lum;
  const double peak = (max - min) * (kLibplaceboReferenceNits - min) /
                          (output.reference_lum - min) +
                      min;
  if (std::fabs(peak - kLibplaceboReferenceNits) < kPeakSnapNits)
    return kLibplaceboReferenceNits;
  return peak;
}

bool IsHdrOutput(const OutputDescription& output) {
  return output.transfer == Transfer::kPq;
}

namespace {

// A description the compositor reported that cannot yield a sane peak: treat it
// like an SDR output rather than emitting inf, nan or a non-positive peak.
bool IsDegenerate(const OutputDescription& o) {
  if (!std::isfinite(o.min_lum) || !std::isfinite(o.max_lum) ||
      !std::isfinite(o.target_max_lum) || !std::isfinite(o.reference_lum))
    return true;
  if (o.reference_lum <= o.min_lum) return true;
  const double peak = LibplaceboPeak(o);
  return !std::isfinite(peak) || peak <= 0;
}

}  // namespace

ColorTarget ColorTargetFor(bool hint_on, const OutputDescription& output) {
  if (!hint_on || !IsHdrOutput(output) || IsDegenerate(output))
    return Untagged();
  ColorTarget t;
  t.tag = {true,        Primaries::kBt2020, Transfer::kPq,
           kTagMinLum,  kTagMaxLum,         kTagReferenceLum};
  // libplacebo's name (pl_csp_prim_names); mpv rejects "bt2020".
  t.mpv_options = {{"target-prim", "bt.2020"},
                   {"target-trc", "pq"},
                   {"target-peak", FormatPeak(LibplaceboPeak(output))}};
  return t;
}

ColorTarget ResetTarget() { return Untagged(); }

}  // namespace mydia
