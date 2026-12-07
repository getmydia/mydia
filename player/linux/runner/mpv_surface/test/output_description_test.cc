// Plain-assert unit test for output_description. Needs the generated
// color-management-v1-client.h (for the protocol's enum values) and the
// wayland-client headers, but links nothing from Wayland. Built and run by
// ctest from player/linux/runner/CMakeLists.txt with -DBUILD_TESTING=ON.
#undef NDEBUG
#include <cassert>
#include <cmath>
#include <cstdio>

#include "color-management-v1-client.h"
#include "color_target.h"
#include "output_description.h"

using namespace mydia;

static bool Near(double a, double b) { return std::fabs(a - b) < 1e-9; }

// What raider's Gala (Mutter 48.7) reports for its HDR output.
static ImageDescriptionInfo RaiderHdr() {
  ImageDescriptionInfo info;
  info.primaries_named = WP_COLOR_MANAGER_V1_PRIMARIES_BT2020;
  info.tf_named = WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ;
  info.min_lum = 50;  // 0.005 cd/m2, sent as cd/m2 * 10000
  info.max_lum = 10000;
  info.reference_lum = 406;
  info.target_max_lum = 0;
  return info;
}

static void RaidersHdrOutputParses() {
  OutputDescription d = ParseImageDescriptionInfo(RaiderHdr());
  assert(d.primaries == Primaries::kBt2020);
  assert(d.transfer == Transfer::kPq);
  assert(Near(d.min_lum, 0.005));
  assert(Near(d.max_lum, 10000));
  assert(Near(d.target_max_lum, 0));
  assert(Near(d.reference_lum, 406));
  assert(IsHdrOutput(d));
}

static void TargetMaxComesFromTargetLuminance() {
  ImageDescriptionInfo info = RaiderHdr();
  info.target_max_lum = 1000;
  OutputDescription d = ParseImageDescriptionInfo(info);
  assert(Near(d.max_lum, 10000));
  assert(Near(d.target_max_lum, 1000));
}

static void SrgbOutputIsNotHdr() {
  ImageDescriptionInfo info;
  info.primaries_named = WP_COLOR_MANAGER_V1_PRIMARIES_SRGB;
  info.tf_named = WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_SRGB;
  info.min_lum = 2000;  // 0.2 cd/m2
  info.max_lum = 80;
  info.reference_lum = 80;
  OutputDescription d = ParseImageDescriptionInfo(info);
  assert(d.primaries == Primaries::kSrgb);
  assert(d.transfer == Transfer::kSrgb);
  assert(Near(d.min_lum, 0.2));
  assert(Near(d.max_lum, 80));
  assert(Near(d.reference_lum, 80));
  assert(!IsHdrOutput(d));
}

static void NamedTransfersMap() {
  struct Case {
    uint32_t tf;
    Transfer expected;
  };
  const Case cases[] = {
      {WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_BT1886, Transfer::kBt1886},
      {WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_GAMMA22, Transfer::kGamma22},
      {WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_EXT_LINEAR, Transfer::kLinear},
      {WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_HLG, Transfer::kHlg},
      {WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ, Transfer::kPq},
      {WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_LOG_100, Transfer::kUnknown},
  };
  for (const Case& c : cases) {
    ImageDescriptionInfo info = RaiderHdr();
    info.tf_named = c.tf;
    assert(ParseImageDescriptionInfo(info).transfer == c.expected);
  }
}

static void UnlistedPrimariesAreUnknown() {
  ImageDescriptionInfo info = RaiderHdr();
  info.primaries_named = WP_COLOR_MANAGER_V1_PRIMARIES_DCI_P3;
  assert(ParseImageDescriptionInfo(info).primaries == Primaries::kUnknown);
}

// No named events: an ICC description, or a parametric one with chromaticity
// primaries and a power curve. Nothing to map, so nothing claims HDR.
static void NoNamedEventsGivesUnknown() {
  OutputDescription d = ParseImageDescriptionInfo(ImageDescriptionInfo{});
  assert(d.primaries == Primaries::kUnknown);
  assert(d.transfer == Transfer::kUnknown);
  assert(d.min_lum == 0 && d.max_lum == 0 && d.target_max_lum == 0 &&
         d.reference_lum == 0);
  assert(!IsHdrOutput(d));
}

int main() {
  RaidersHdrOutputParses();
  TargetMaxComesFromTargetLuminance();
  SrgbOutputIsNotHdr();
  NamedTransfersMap();
  UnlistedPrimariesAreUnknown();
  NoNamedEventsGivesUnknown();
  std::printf("output_description_test: all passed\n");
  return 0;
}
