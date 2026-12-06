#include "mpv_surface/display_headroom.h"

#include <gtest/gtest.h>

namespace {

TEST(SdrWhiteNits, ScalesTheLevelSoThat1000Is80Nits) {
  EXPECT_DOUBLE_EQ(SdrWhiteNits(1000), 80.0);
  EXPECT_DOUBLE_EQ(SdrWhiteNits(2500), 200.0);
}

TEST(HeadroomFor, DividesPeakBySdrWhiteWhileHdrIsOn) {
  DisplayHeadroom headroom = HeadroomFor({true, 1000.0f, 1000});

  EXPECT_DOUBLE_EQ(headroom.edr, 12.5);
  EXPECT_DOUBLE_EQ(headroom.potential, 12.5);
}

TEST(HeadroomFor, IsOneForAnSdrMonitor) {
  DisplayHeadroom headroom = HeadroomFor({false, 1000.0f, 1000});

  EXPECT_DOUBLE_EQ(headroom.edr, 1.0);
  EXPECT_DOUBLE_EQ(headroom.potential, 1.0);
}

TEST(HeadroomFor, IsOneWhenTheSdrWhiteLevelIsZero) {
  DisplayHeadroom headroom = HeadroomFor({true, 1000.0f, 0});

  EXPECT_DOUBLE_EQ(headroom.edr, 1.0);
  EXPECT_DOUBLE_EQ(headroom.potential, 1.0);
}

TEST(HeadroomFor, NeverDropsBelowOne) {
  DisplayHeadroom headroom = HeadroomFor({true, 100.0f, 2500});

  EXPECT_DOUBLE_EQ(headroom.edr, 1.0);
}

}  // namespace
