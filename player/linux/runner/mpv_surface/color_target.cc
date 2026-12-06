#include "color_target.h"

#include <charconv>
#include <cmath>
#include <cstddef>

namespace mydia {

namespace {

constexpr double kLibplaceboReferenceNits = 203.0;
constexpr double kPeakSnapNits = 0.01;

constexpr double kTagMinLum = 0.0;
constexpr double kTagMaxLum = 10000.0;
constexpr double kTagReferenceLum = 203.0;

// Shortest-enough fixed notation: up to 4 decimals, trailing zeros and a bare
// '.' trimmed ("1000", "406.5"). std::to_chars ignores LC_NUMERIC.
std::string FormatPeak(double value) {
  char buf[64];
  auto res = std::to_chars(buf, buf + sizeof(buf), value,
                           std::chars_format::fixed, 4);
  std::string s(buf, static_cast<std::size_t>(res.ptr - buf));
  if (s.find('.') != std::string::npos) {
    while (!s.empty() && s.back() == '0') s.pop_back();
    if (!s.empty() && s.back() == '.') s.pop_back();
  }
  return s;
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
  t.mpv_options = {{"target-prim", "bt2020"},
                   {"target-trc", "pq"},
                   {"target-peak", FormatPeak(LibplaceboPeak(output))}};
  return t;
}

ColorTarget ResetTarget() { return Untagged(); }

}  // namespace mydia
