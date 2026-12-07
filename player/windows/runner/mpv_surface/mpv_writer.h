#ifndef RUNNER_MPV_SURFACE_MPV_WRITER_H_
#define RUNNER_MPV_SURFACE_MPV_WRITER_H_

#include <cstdint>
#include <optional>
#include <string>

// The slice of libmpv the surface plugin uses, so the sequences that drive it
// (attach_sequence.h) can be tested against a fake on any host.
//
// Both calls go through mpv's property API: media_kit has already run
// mpv_initialize by the time the plugin sees a handle, and options set after
// that must be set as properties. |handle| is the mpv_handle* as Dart passes
// it, an integer.
//
// Implementations are called from the plugin's worker thread only.
class MpvWriter {
 public:
  virtual ~MpvWriter() = default;

  // mpv_set_property_string. Returns mpv's error code, 0 on success.
  virtual int SetProperty(int64_t handle, const std::string& name,
                          const std::string& value) = 0;

  // mpv_get_property_string, or nullopt when mpv has no value for |name|.
  virtual std::optional<std::string> GetProperty(int64_t handle,
                                                 const std::string& name) = 0;
};

#endif  // RUNNER_MPV_SURFACE_MPV_WRITER_H_
