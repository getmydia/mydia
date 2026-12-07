#include "mpv_surface/display_info.h"

#include <dxgi1_6.h>
#include <wrl/client.h>

#include <vector>

#include "mpv_surface/display_headroom.h"
#include "utils.h"

using Microsoft::WRL::ComPtr;

namespace {

// HDR state and peak luminance of the DXGI output driving |monitor|. Leaves
// |luminance| untouched when no output matches or the OS predates
// IDXGIOutput6 (Windows 10 1703).
void ReadDxgiOutput(HMONITOR monitor, MonitorLuminance& luminance) {
  // A fresh factory every time: a factory's outputs do not follow a later HDR
  // toggle or display change.
  ComPtr<IDXGIFactory1> factory;
  if (FAILED(CreateDXGIFactory1(IID_PPV_ARGS(&factory)))) {
    return;
  }
  // Indices are dense, so the walk stops at the first failure: past the end
  // (DXGI_ERROR_NOT_FOUND) or any other error, which may leave the pointer
  // null.
  ComPtr<IDXGIAdapter1> adapter;
  for (UINT a = 0; SUCCEEDED(factory->EnumAdapters1(a, &adapter)) && adapter;
       ++a) {
    ComPtr<IDXGIOutput> output;
    for (UINT o = 0; SUCCEEDED(adapter->EnumOutputs(o, &output)) && output;
         ++o) {
      DXGI_OUTPUT_DESC desc{};
      if (FAILED(output->GetDesc(&desc)) || desc.Monitor != monitor) {
        continue;
      }
      ComPtr<IDXGIOutput6> output6;
      DXGI_OUTPUT_DESC1 desc1{};
      if (SUCCEEDED(output.As(&output6)) &&
          SUCCEEDED(output6->GetDesc1(&desc1))) {
        luminance.hdr =
            desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
        luminance.max_luminance = desc1.MaxLuminance;
      }
      return;
    }
  }
}

// The active DisplayConfig paths; empty on failure.
std::vector<DISPLAYCONFIG_PATH_INFO> ActivePaths() {
  std::vector<DISPLAYCONFIG_PATH_INFO> paths;
  std::vector<DISPLAYCONFIG_MODE_INFO> modes;
  LONG status = ERROR_INSUFFICIENT_BUFFER;
  // The topology can change between sizing and querying; retry then.
  while (status == ERROR_INSUFFICIENT_BUFFER) {
    UINT32 path_count = 0;
    UINT32 mode_count = 0;
    if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &path_count,
                                    &mode_count) != ERROR_SUCCESS) {
      return {};
    }
    paths.resize(path_count);
    modes.resize(mode_count);
    status = QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &path_count,
                                paths.data(), &mode_count, modes.data(),
                                nullptr);
    paths.resize(path_count);
  }
  if (status != ERROR_SUCCESS) {
    return {};
  }
  return paths;
}

// SDR white level and friendly name of the target that shows the GDI device
// |gdi_device_name| (MONITORINFOEXW::szDevice). Takes the first target when
// the source is cloned onto several.
void ReadDisplayConfig(const wchar_t* gdi_device_name,
                       MonitorLuminance& luminance, std::string& name) {
  for (const DISPLAYCONFIG_PATH_INFO& path : ActivePaths()) {
    DISPLAYCONFIG_SOURCE_DEVICE_NAME source{};
    source.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    source.header.size = sizeof(source);
    source.header.adapterId = path.sourceInfo.adapterId;
    source.header.id = path.sourceInfo.id;
    if (DisplayConfigGetDeviceInfo(&source.header) != ERROR_SUCCESS ||
        wcscmp(source.viewGdiDeviceName, gdi_device_name) != 0) {
      continue;
    }

    DISPLAYCONFIG_SDR_WHITE_LEVEL white{};
    white.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
    white.header.size = sizeof(white);
    white.header.adapterId = path.targetInfo.adapterId;
    white.header.id = path.targetInfo.id;
    if (DisplayConfigGetDeviceInfo(&white.header) == ERROR_SUCCESS) {
      luminance.sdr_white_level = white.SDRWhiteLevel;
    }

    DISPLAYCONFIG_TARGET_DEVICE_NAME target{};
    target.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    target.header.size = sizeof(target);
    target.header.adapterId = path.targetInfo.adapterId;
    target.header.id = path.targetInfo.id;
    if (DisplayConfigGetDeviceInfo(&target.header) == ERROR_SUCCESS) {
      name = Utf8FromUtf16(target.monitorFriendlyDeviceName);
    }
    return;
  }
}

}  // namespace

DisplayInfo ReadDisplayInfo(HMONITOR monitor) {
  DisplayInfo info;
  if (monitor == nullptr) {
    return info;
  }
  MonitorLuminance luminance;
  ReadDxgiOutput(monitor, luminance);

  MONITORINFOEXW monitor_info{};
  monitor_info.cbSize = sizeof(monitor_info);
  if (GetMonitorInfoW(monitor, &monitor_info)) {
    ReadDisplayConfig(monitor_info.szDevice, luminance, info.screen_name);
    if (info.screen_name.empty()) {
      // A monitor without EDID name data, such as some virtual displays.
      info.screen_name = Utf8FromUtf16(monitor_info.szDevice);
    }
  }

  DisplayHeadroom headroom = HeadroomFor(luminance);
  info.edr_headroom = headroom.edr;
  info.potential_headroom = headroom.potential;
  return info;
}
