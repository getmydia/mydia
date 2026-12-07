#include "mpv_surface/host_geometry.h"

#include <gtest/gtest.h>

namespace {

int32_t Width(const HostRect& rect) {
  return rect.right - rect.left;
}

int32_t Height(const HostRect& rect) {
  return rect.bottom - rect.top;
}

TEST(HostRectFromClient, OffsetsTheClientRectByItsScreenOrigin) {
  HostRect rect = HostRectFromClient({0, 0, 1280, 720}, {100, 50});

  EXPECT_EQ(rect.left, 100);
  EXPECT_EQ(rect.top, 50);
  EXPECT_EQ(rect.right, 1380);
  EXPECT_EQ(rect.bottom, 770);
}

TEST(HostRectFromClient, KeepsThePhysicalSizeAt144Dpi) {
  HostRect rect = HostRectFromClient({0, 0, 1920, 1080}, {100, 50});

  EXPECT_EQ(rect.left, 100);
  EXPECT_EQ(rect.top, 50);
  EXPECT_EQ(Width(rect), 1920);
  EXPECT_EQ(Height(rect), 1080);
}

TEST(HostRectFromClient, KeepsThePhysicalSizeAt192Dpi) {
  HostRect rect = HostRectFromClient({0, 0, 2560, 1440}, {100, 50});

  EXPECT_EQ(rect.left, 100);
  EXPECT_EQ(rect.top, 50);
  EXPECT_EQ(Width(rect), 2560);
  EXPECT_EQ(Height(rect), 1440);
}

TEST(HostRectFromClient, AnEmptyClientRectYieldsAnEmptyRect) {
  HostRect rect = HostRectFromClient({0, 0, 0, 0}, {100, 50});

  EXPECT_TRUE(HostRectIsEmpty(rect));
  EXPECT_EQ(Width(rect), 0);
  EXPECT_EQ(Height(rect), 0);
}

TEST(HostMustLeaveTopmostBand, OnlyWhenTheHostIsTopmostAndTheOwnerIsNot) {
  EXPECT_TRUE(HostMustLeaveTopmostBand(/*owner_topmost=*/false,
                                       /*host_topmost=*/true));
}

TEST(HostMustLeaveTopmostBand, JoiningTheBandIsTheInsertAfterTheOwner) {
  EXPECT_FALSE(HostMustLeaveTopmostBand(/*owner_topmost=*/true,
                                        /*host_topmost=*/false));
}

TEST(HostMustLeaveTopmostBand, NothingWhenAlreadyInTheOwnersBand) {
  EXPECT_FALSE(HostMustLeaveTopmostBand(true, true));
  EXPECT_FALSE(HostMustLeaveTopmostBand(false, false));
}

}  // namespace
