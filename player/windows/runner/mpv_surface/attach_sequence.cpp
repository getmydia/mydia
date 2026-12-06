#include "mpv_surface/attach_sequence.h"

#include <chrono>
#include <cstdlib>
#include <functional>
#include <thread>

namespace {

bool Write(MpvWriter& writer, int64_t handle, const std::string& name,
           const std::string& value, MpvWriteResult& result) {
  int code = writer.SetProperty(handle, name, value);
  if (code == 0) {
    return true;
  }
  result.ok = false;
  result.refused_name = name;
  result.error_code = code;
  result.message = "attach: mpv refused " + name + "=" + value + " (error " +
                   std::to_string(code) + ")";
  return false;
}

bool IsEmpty(const std::optional<std::string>& value) {
  return !value.has_value() || value->empty();
}

// One `track-list` entry, read through mpv's sub-properties so no JSON
// parsing is needed.
struct Track {
  bool video = false;
  bool selected = false;
};

// `track-list`; nullopt while it, or any entry's type, is unreadable.
std::optional<std::vector<Track>> TrackList(MpvWriter& writer,
                                            int64_t handle) {
  std::optional<std::string> count = writer.GetProperty(handle,
                                                        "track-list/count");
  if (IsEmpty(count)) {
    return std::nullopt;
  }
  char* end = nullptr;
  long n = std::strtol(count->c_str(), &end, 10);
  if (end == count->c_str() || n < 0) {
    return std::nullopt;
  }
  std::vector<Track> tracks;
  for (long i = 0; i < n; ++i) {
    std::string prefix = "track-list/" + std::to_string(i) + "/";
    Track track;
    // An unreadable type is not audio: it says nothing yet, like an
    // unreadable list, so the caller keeps waiting.
    std::optional<std::string> type =
        writer.GetProperty(handle, prefix + "type");
    if (IsEmpty(type)) {
      return std::nullopt;
    }
    track.video = *type == "video";
    track.selected = writer.GetProperty(handle, prefix + "selected") == "yes";
    tracks.push_back(track);
  }
  return tracks;
}

// mpv's signal that the output failed to start: it deselects the video
// track, so `vid` reads `no`, or the track is listed but none is selected.
bool VideoDeselected(MpvWriter& writer, int64_t handle,
                     const std::vector<Track>& tracks) {
  if (writer.GetProperty(handle, "vid") == "no") {
    return true;
  }
  bool any_video = false;
  for (const Track& track : tracks) {
    if (track.video) {
      any_video = true;
      if (track.selected) {
        return false;
      }
    }
  }
  return any_video;
}

// Checks |done| every kPollIntervalSeconds until it holds or |timeout|
// passes.
bool Poll(PollClock& clock, double timeout, const std::function<bool()>& done) {
  const double deadline = clock.Now() + timeout;
  while (true) {
    if (done()) {
      return true;
    }
    if (clock.Now() >= deadline) {
      return false;
    }
    clock.Sleep(kPollIntervalSeconds);
  }
}

}  // namespace

double SteadyPollClock::Now() {
  using std::chrono::duration;
  using std::chrono::steady_clock;
  return duration<double>(steady_clock::now().time_since_epoch()).count();
}

void SteadyPollClock::Sleep(double seconds) {
  std::this_thread::sleep_for(std::chrono::duration<double>(seconds));
}

MpvWriteResult AttachToHost(MpvWriter& writer, int64_t handle,
                            const std::string& wid,
                            const std::vector<MpvOption>& options) {
  MpvWriteResult result;
  if (!Write(writer, handle, "wid", wid, result)) {
    return result;
  }
  for (const MpvOption& option : options) {
    if (!Write(writer, handle, option.first, option.second, result)) {
      return result;
    }
  }
  Write(writer, handle, "vid", "auto", result);
  return result;
}

VideoOutputStart AwaitVideoOutput(MpvWriter& writer, int64_t handle,
                                  PollClock& clock) {
  VideoOutputStart outcome = VideoOutputStart::kTimedOut;
  // When the video track was first seen deselected, or negative while it is
  // not. mpv lists the tracks before it sets `selected`, so a video track can
  // read deselected with an empty `current-vo` for a moment on a healthy
  // start. A failed output leaves it deselected for good, so only a state
  // that persists for kDeselectGraceSeconds counts as failed.
  double deselected_since = -1;
  bool settled = Poll(clock, kStartTimeoutSeconds, [&] {
    // An empty or unreadable list says nothing yet: mpv may not have listed
    // the tracks. Only a list with tracks and no video is audio.
    std::optional<std::vector<Track>> tracks = TrackList(writer, handle);
    if (!tracks.has_value() || tracks->empty()) {
      return false;
    }
    bool has_video = false;
    for (const Track& track : *tracks) {
      has_video = has_video || track.video;
    }
    if (!has_video || !IsEmpty(writer.GetProperty(handle, "current-vo"))) {
      outcome = VideoOutputStart::kStarted;
      return true;
    }
    if (VideoDeselected(writer, handle, *tracks)) {
      double now = clock.Now();
      if (deselected_since < 0) {
        deselected_since = now;
      }
      if (now - deselected_since >= kDeselectGraceSeconds) {
        outcome = VideoOutputStart::kFailed;
        return true;
      }
      return false;
    }
    deselected_since = -1;
    return false;
  });
  return settled ? outcome : VideoOutputStart::kTimedOut;
}

bool DetachFromHost(MpvWriter& writer, int64_t handle, PollClock& clock) {
  writer.SetProperty(handle, "vid", "no");
  return Poll(clock, kDetachTimeoutSeconds, [&] {
    return IsEmpty(writer.GetProperty(handle, "current-vo"));
  });
}

bool DetachMayTouchHost(bool owns_host, uint64_t detach_generation,
                        uint64_t current_generation) {
  return owns_host && detach_generation == current_generation;
}
