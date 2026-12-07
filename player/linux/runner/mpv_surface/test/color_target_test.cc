// Plain-assert unit test for color_target. Build and run standalone:
//   D="$(mktemp -d)"; R=player/linux/runner/mpv_surface
//   g++ -std=c++17 -Wall -Wextra -I "$R" "$R/color_target.cc"
//       "$R/test/color_target_test.cc" -o "$D/color_target_test"
//   "$D/color_target_test"
// (one command line; wrapped here for width)
// Also registered with ctest from player/linux/runner/CMakeLists.txt.
#undef NDEBUG
#include <cassert>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <string>

#include "color_target.h"

using namespace mydia;

static OutputDescription Pq(double min, double max, double target_max,
                            double ref) {
  return {Primaries::kBt2020, Transfer::kPq, min, max, target_max, ref};
}

static std::string Opt(const ColorTarget& t, const std::string& key) {
  for (const auto& kv : t.mpv_options)
    if (kv.first == key) return kv.second;
  return "<missing>";
}

static void ExpectAuto(const ColorTarget& t) {
  assert(!t.tag.tagged);
  assert(t.mpv_options.size() == 3);
  assert(Opt(t, "target-prim") == "auto");
  assert(Opt(t, "target-trc") == "auto");
  assert(Opt(t, "target-peak") == "auto");
}

static void HdrSourceOnPqOutputTagsAndRescalesPeak() {
  ColorTarget t = ColorTargetFor(true, Pq(0.005, 1000, 0, 406));
  assert(t.tag.tagged);
  assert(t.tag.primaries == Primaries::kBt2020);
  assert(t.tag.transfer == Transfer::kPq);
  assert(t.tag.min_lum == 0 && t.tag.max_lum == 10000 &&
         t.tag.reference_lum == 203);
  // libplacebo's primaries name, the only spelling mpv's option accepts.
  assert(Opt(t, "target-prim") == "bt.2020");
  assert(Opt(t, "target-trc") == "pq");
  // mpv's target-peak is an integer option: the formula, rounded.
  assert(Opt(t, "target-peak") == "500");
  // A minimum large enough to move the result: (1000 - 1) * (203 - 1) /
  // (406 - 1) + 1 = 499.27. Dropping the minimum terms would give 500.
  assert(Opt(ColorTargetFor(true, Pq(1, 1000, 0, 406)), "target-peak") ==
         "499");
}

static void RaidersDescriptionGivesPeakNear5000() {
  double p = LibplaceboPeak(Pq(0.005, 10000, 0, 406));
  assert(std::fabs(p - 4999.5) < 1);
}

static void TargetMaxWinsOverMaxWhenNonZero() {
  double p = LibplaceboPeak(Pq(0, 10000, 1000, 203));
  assert(p == 1000);
  assert(Opt(ColorTargetFor(true, Pq(0, 10000, 1000, 203)), "target-peak") ==
         "1000");
}

static void PeakWithin001Of203RoundsTo203() {
  assert(LibplaceboPeak(Pq(0, 203, 0, 203)) == 203);
  assert(LibplaceboPeak(Pq(0, 203.005, 0, 203)) == 203);
  assert(LibplaceboPeak(Pq(0, 203.5, 0, 203)) != 203);
}

static void PeakIsAnIntegerMpvAccepts() {
  // mpv rejects "406.5" ("Invalid value for option target-peak").
  assert(Opt(ColorTargetFor(true, Pq(0, 406.4, 0, 203)), "target-peak") ==
         "406");
  // raider: 4999.94 -> 5000.
  assert(Opt(ColorTargetFor(true, Pq(0.005, 10000, 0, 406)), "target-peak") ==
         "5000");
}

static void PeakIsClampedToMpvsRange() {
  // M_RANGE(10, 10000) on target-peak.
  assert(Opt(ColorTargetFor(true, Pq(0, 10000, 0, 100)), "target-peak") ==
         "10000");
  assert(Opt(ColorTargetFor(true, Pq(0, 8, 0, 203)), "target-peak") == "10");
}

static void HdrSourceOnSdrOutputIsUntagged() {
  OutputDescription sdr = {Primaries::kSrgb, Transfer::kGamma22, 0.2, 300, 0,
                           203};
  assert(!IsHdrOutput(sdr));
  ExpectAuto(ColorTargetFor(true, sdr));
}

static void SdrSourceOnPqOutputIsUntagged() {
  assert(IsHdrOutput(Pq(0.005, 1000, 0, 406)));
  ExpectAuto(ColorTargetFor(false, Pq(0.005, 1000, 0, 406)));
}

static void DegenerateDescriptionsAreUntagged() {
  ExpectAuto(ColorTargetFor(true, Pq(0.5, 1000, 0, 0.5)));   // ref == min
  ExpectAuto(ColorTargetFor(true, Pq(0, 1000, 0, 0)));       // ref 0, min 0
  ExpectAuto(ColorTargetFor(true, Pq(0, 1000, 0, std::nan(""))));
  ExpectAuto(ColorTargetFor(true, Pq(5, 1000, 0, 1)));       // ref < min
  ExpectAuto(ColorTargetFor(true, Pq(0, INFINITY, 0, 203)));
}

static void ResetTargetIsUntaggedAuto() { ExpectAuto(ResetTarget()); }

static void OptionsAreOrderedPrimTrcPeak() {
  ColorTarget t = ColorTargetFor(true, Pq(0.005, 1000, 0, 406));
  assert(t.mpv_options.size() == 3);
  assert(t.mpv_options[0].first == "target-prim");
  assert(t.mpv_options[1].first == "target-trc");
  assert(t.mpv_options[2].first == "target-peak");
}

int main() {
  HdrSourceOnPqOutputTagsAndRescalesPeak();
  RaidersDescriptionGivesPeakNear5000();
  TargetMaxWinsOverMaxWhenNonZero();
  PeakWithin001Of203RoundsTo203();
  PeakIsAnIntegerMpvAccepts();
  PeakIsClampedToMpvsRange();
  HdrSourceOnSdrOutputIsUntagged();
  SdrSourceOnPqOutputIsUntagged();
  DegenerateDescriptionsAreUntagged();
  ResetTargetIsUntaggedAuto();
  OptionsAreOrderedPrimTrcPeak();
  std::puts("color_target_test: all passed");
  return 0;
}
