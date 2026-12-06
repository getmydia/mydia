#include "mpv_surface/libmpv_writer.h"

#include <windows.h>

namespace {

constexpr const wchar_t kLibmpvName[] = L"libmpv-2.dll";

// GetProcAddress returns FARPROC; going through void (*)() keeps the cast to
// the real signature free of -Wcast-function-type.
template <typename Function>
Function Symbol(HMODULE module, const char* name) {
  return reinterpret_cast<Function>(
      reinterpret_cast<void (*)()>(GetProcAddress(module, name)));
}

void* HandlePointer(int64_t handle) {
  return reinterpret_cast<void*>(static_cast<intptr_t>(handle));
}

}  // namespace

bool LibmpvWriter::Resolve() {
  std::call_once(resolve_once_, [this] {
    HMODULE module = GetModuleHandleW(kLibmpvName);
    if (module == nullptr) {
      // Never freed: libmpv stays loaded for the life of the process anyway.
      module = LoadLibraryW(kLibmpvName);
    }
    if (module != nullptr) {
      set_ = Symbol<SetPropertyString>(module, "mpv_set_property_string");
      get_ = Symbol<GetPropertyString>(module, "mpv_get_property_string");
      free_ = Symbol<Free>(module, "mpv_free");
    }
    if (set_ == nullptr || get_ == nullptr || free_ == nullptr) {
      set_ = nullptr;
      get_ = nullptr;
      free_ = nullptr;
      OutputDebugStringW(
          L"MpvSurface: libmpv-2.dll or its symbols not found; mpv calls are "
          L"no-ops\n");
    }
  });
  return set_ != nullptr;
}

int LibmpvWriter::SetProperty(int64_t handle, const std::string& name,
                              const std::string& value) {
  if (!Resolve()) {
    return kUnavailable;
  }
  return set_(HandlePointer(handle), name.c_str(), value.c_str());
}

std::optional<std::string> LibmpvWriter::GetProperty(int64_t handle,
                                                     const std::string& name) {
  if (!Resolve()) {
    return std::nullopt;
  }
  char* raw = get_(HandlePointer(handle), name.c_str());
  if (raw == nullptr) {
    return std::nullopt;
  }
  std::string value(raw);
  free_(raw);
  return value;
}
