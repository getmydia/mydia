// Turns the events of one wp_image_description_info_v1 into an
// OutputDescription. WaylandDisplay copies the raw event arguments into
// ImageDescriptionInfo as they arrive and parses on `done`; the parse is kept
// apart so it is unit tested without a compositor
// (see test/output_description_test.cc).
#ifndef MYDIA_MPV_SURFACE_OUTPUT_DESCRIPTION_H_
#define MYDIA_MPV_SURFACE_OUTPUT_DESCRIPTION_H_

#include <cstdint>

#include "color_target.h"

namespace mydia {

// Arguments as the protocol sends them. A field left at 0 means its event was
// not sent: 0 is not a value of either named enum, and a parametric
// description always sends `luminances` and `target_luminance`.
struct ImageDescriptionInfo {
  // `primaries_named`: a wp_color_manager_v1 primaries value.
  uint32_t primaries_named = 0;
  // `tf_named`: a wp_color_manager_v1 transfer_function value.
  uint32_t tf_named = 0;
  // `luminances`: min in cd/m2 * 10000; max and reference in cd/m2.
  uint32_t min_lum = 0;
  uint32_t max_lum = 0;
  uint32_t reference_lum = 0;
  // `target_luminance` max, in cd/m2. 0 when the panel's peak is unknown.
  uint32_t target_max_lum = 0;
};

// Named primaries and transfers this player maps; anything else is kUnknown.
// min_lum is converted to cd/m2.
OutputDescription ParseImageDescriptionInfo(const ImageDescriptionInfo& info);

}  // namespace mydia

#endif  // MYDIA_MPV_SURFACE_OUTPUT_DESCRIPTION_H_
