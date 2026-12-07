#include "output_description.h"

#include "color-management-v1-client.h"

namespace mydia {

namespace {

Primaries PrimariesFor(uint32_t named) {
  switch (named) {
    case WP_COLOR_MANAGER_V1_PRIMARIES_SRGB:
      return Primaries::kSrgb;
    case WP_COLOR_MANAGER_V1_PRIMARIES_BT2020:
      return Primaries::kBt2020;
    default:
      return Primaries::kUnknown;
  }
}

// Version 1 of the protocol, which WaylandDisplay binds, names sRGB `srgb`;
// version 2 deprecates it for `compound_power_2_4`, which a v1 client is never
// sent.
Transfer TransferFor(uint32_t named) {
  switch (named) {
    case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_SRGB:
      return Transfer::kSrgb;
    case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_GAMMA22:
      return Transfer::kGamma22;
    case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_BT1886:
      return Transfer::kBt1886;
    case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ:
      return Transfer::kPq;
    case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_HLG:
      return Transfer::kHlg;
    case WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_EXT_LINEAR:
      return Transfer::kLinear;
    default:
      return Transfer::kUnknown;
  }
}

}  // namespace

OutputDescription ParseImageDescriptionInfo(const ImageDescriptionInfo& info) {
  OutputDescription out;
  out.primaries = PrimariesFor(info.primaries_named);
  out.transfer = TransferFor(info.tf_named);
  out.min_lum = info.min_lum / 10000.0;
  out.max_lum = info.max_lum;
  out.target_max_lum = info.target_max_lum;
  out.reference_lum = info.reference_lum;
  return out;
}

}  // namespace mydia
