#ifndef RUNNER_MPV_SURFACE_ATTACH_SEQUENCE_H_
#define RUNNER_MPV_SURFACE_ATTACH_SEQUENCE_H_

#include <cstdint>
#include <string>
#include <utility>
#include <vector>

#include "mpv_surface/mpv_writer.h"

// The mpv write and poll sequences behind the surface channel's attach,
// awaitVideoOutput and detach, free of windows.h so they are unit tested on
// any host. They block: the plugin runs them on its worker thread.

// One `[name, value]` pair from attach's `options`.
using MpvOption = std::pair<std::string, std::string>;

// How a sequence of writes ended.
struct MpvWriteResult {
  bool ok = true;
  // The property mpv refused, when !ok.
  std::string refused_name;
  // mpv's error code for it, when !ok.
  int error_code = 0;
  // A message naming the refused write, when !ok.
  std::string message;
};

// Time, injectable so the polls are tested without sleeping.
class PollClock {
 public:
  virtual ~PollClock() = default;
  // Seconds on a monotonic clock.
  virtual double Now() = 0;
  virtual void Sleep(double seconds) = 0;
};

// PollClock over std::chrono::steady_clock and std::this_thread.
class SteadyPollClock : public PollClock {
 public:
  double Now() override;
  void Sleep(double seconds) override;
};

constexpr double kStartTimeoutSeconds = 2;
constexpr double kDetachTimeoutSeconds = 3;
constexpr double kPollIntervalSeconds = 0.05;
// How long a deselected video track must stay deselected before it reads as a
// failed output: mpv lists tracks a moment before it sets `selected`.
constexpr double kDeselectGraceSeconds = 0.5;

// Writes `wid` (|wid|, the host window's HWND as a decimal integer), each of
// |options| in order, then `vid=auto`. mpv creates the output when `vid`
// turns on and reads everything else at that moment, hence the order.
//
// The first refused write stops the sequence: the result names it and
// nothing after it is written. `wid` may already be set by then, so the
// caller still detaches.
MpvWriteResult AttachToHost(MpvWriter& writer, int64_t handle,
                            const std::string& wid,
                            const std::vector<MpvOption>& options);

// How the output came up after attach's `vid=auto`.
enum class VideoOutputStart {
  // `current-vo` is set, or the source lists tracks but no video.
  kStarted,
  // mpv deselected the video track (`vid` reads `no`, or no listed video
  // track is selected): how it gives up on an output that failed to start.
  kFailed,
  // Neither within kStartTimeoutSeconds, including a track list still empty
  // or unreadable at the end: possibly just a slow start.
  kTimedOut,
};

// Polls `track-list`, `current-vo` and `vid` every kPollIntervalSeconds for
// up to kStartTimeoutSeconds, with the macOS plugin's rules: an empty or
// unreadable track list says nothing yet; once it lists tracks, no video
// track is kStarted, a set `current-vo` is kStarted, a video track that stays
// deselected for kDeselectGraceSeconds is kFailed (a brief deselected read is
// mpv still selecting it).
VideoOutputStart AwaitVideoOutput(MpvWriter& writer, int64_t handle,
                                  PollClock& clock);

// Writes `vid=no` and polls until `current-vo` reads empty, for up to
// kDetachTimeoutSeconds. Returns whether it cleared: when it did not, mpv may
// still render into the host window, which must then outlive it.
bool DetachFromHost(MpvWriter& writer, int64_t handle, PollClock& clock);

// Whether a detach's completion may destroy or keep the host window and
// turn the owner's transparency off. There is one host per window on Windows, shared by
// successive attachments, so only a detach for the handle that owned the host
// when it was called (|owns_host|) may touch it, and only while no attach has
// come since (|detach_generation| is still |current_generation|). Any other
// detach only takes its own output out (`vid=no`).
bool DetachMayTouchHost(bool owns_host, uint64_t detach_generation,
                        uint64_t current_generation);

#endif  // RUNNER_MPV_SURFACE_ATTACH_SEQUENCE_H_
