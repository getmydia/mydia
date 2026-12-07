// Pure colour model for the Linux video surface: maps the compositor's output
// image description and the source's HDR-ness to a Wayland surface tag and to
// mpv's target options. No Wayland, EGL or mpv dependency, so it is unit tested
// on its own (see test/color_target_test.cc).
#ifndef MYDIA_MPV_SURFACE_COLOR_TARGET_H_
#define MYDIA_MPV_SURFACE_COLOR_TARGET_H_

#include <string>
#include <utility>
#include <vector>

namespace mydia {

enum class Transfer { kUnknown, kSrgb, kGamma22, kBt1886, kPq, kHlg, kLinear };
enum class Primaries { kUnknown, kSrgb, kBt2020 };

struct OutputDescription {
  Primaries primaries;
  Transfer transfer;
  double min_lum;
  double max_lum;
  double target_max_lum;
  double reference_lum;
};

// The output's peak on libplacebo's 203-nit reference scale:
//   peak = (max - min) * (203 - min) / (ref - min) + min
// where max is target_max_lum when non-zero and max_lum otherwise. A result
// within 0.01 of 203 is rounded to exactly 203.
double LibplaceboPeak(const OutputDescription& output);

// True when the output is in HDR mode (a PQ description).
bool IsHdrOutput(const OutputDescription& output);

struct SurfaceTag {
  bool tagged;
  Primaries primaries;
  Transfer transfer;
  double min_lum;
  double max_lum;
  double reference_lum;
};

struct ColorTarget {
  SurfaceTag tag;
  // Ordered: target-prim, target-trc, target-peak, spelled as mpv parses
  // them: "bt.2020", "pq", and an integer peak in [10, 10000].
  std::vector<std::pair<std::string, std::string>> mpv_options;
};

// hint_on: Dart's target-colorspace-hint=yes (PQ or HLG source). The HDR tag is
// always min 0, max 10000, reference 203, which is mpv's own Wayland tag.
ColorTarget ColorTargetFor(bool hint_on, const OutputDescription& output);

// Untagged surface; target-prim, target-trc and target-peak all auto.
ColorTarget ResetTarget();

}  // namespace mydia

#endif  // MYDIA_MPV_SURFACE_COLOR_TARGET_H_
