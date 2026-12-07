#ifndef RUNNER_MPV_SURFACE_LIBMPV_WRITER_H_
#define RUNNER_MPV_SURFACE_LIBMPV_WRITER_H_

#include <mutex>

#include "mpv_surface/mpv_writer.h"

// MpvWriter over the libmpv-2.dll media_kit loads into the process.
//
// The symbols are resolved at runtime (GetModuleHandleW, else LoadLibraryW,
// then GetProcAddress), like the macOS MpvApi.swift's dlsym, so the runner
// links no import library for a DLL a plugin already ships. Resolution
// happens on the first call, not at startup: media_kit opens the DLL lazily
// when the first player is created. If the symbols cannot be found, every
// write fails with MPV_ERROR_NOT_IMPLEMENTED, every read returns nullopt, and
// the failure is logged once.
class LibmpvWriter : public MpvWriter {
 public:
  // MPV_ERROR_NOT_IMPLEMENTED in client.h.
  static constexpr int kUnavailable = -19;

  int SetProperty(int64_t handle, const std::string& name,
                  const std::string& value) override;
  std::optional<std::string> GetProperty(int64_t handle,
                                         const std::string& name) override;

 private:
  using SetPropertyString = int (*)(void*, const char*, const char*);
  using GetPropertyString = char* (*)(void*, const char*);
  using Free = void (*)(void*);

  // Resolves the symbols once. Returns whether all three were found.
  bool Resolve();

  std::once_flag resolve_once_;
  SetPropertyString set_ = nullptr;
  GetPropertyString get_ = nullptr;
  Free free_ = nullptr;
};

#endif  // RUNNER_MPV_SURFACE_LIBMPV_WRITER_H_
