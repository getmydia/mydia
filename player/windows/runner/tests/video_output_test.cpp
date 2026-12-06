#include <gtest/gtest.h>

#include <functional>
#include <map>
#include <string>

#include "mpv_surface/attach_sequence.h"

namespace {

// A clock that only moves when the code under test sleeps.
class FakeClock : public PollClock {
 public:
  double Now() override { return now; }
  void Sleep(double seconds) override {
    now += seconds;
    if (on_sleep) {
      on_sleep();
    }
  }

  double now = 100;
  std::function<void()> on_sleep;
};

// Answers reads from |values|; records writes into it.
class ScriptedMpv : public MpvWriter {
 public:
  int SetProperty(int64_t /*handle*/, const std::string& name,
                  const std::string& value) override {
    values[name] = value;
    return 0;
  }

  std::optional<std::string> GetProperty(int64_t /*handle*/,
                                         const std::string& name) override {
    auto it = values.find(name);
    if (it == values.end()) {
      return std::nullopt;
    }
    return it->second;
  }

  std::map<std::string, std::string> values;
};

void ListVideoTrack(ScriptedMpv& mpv, bool selected) {
  mpv.values["track-list/count"] = "2";
  mpv.values["track-list/0/type"] = "audio";
  mpv.values["track-list/0/selected"] = "yes";
  mpv.values["track-list/1/type"] = "video";
  mpv.values["track-list/1/selected"] = selected ? "yes" : "no";
}

TEST(AwaitVideoOutput, StartsOnceCurrentVoIsSet) {
  ScriptedMpv mpv;
  FakeClock clock;
  ListVideoTrack(mpv, true);
  mpv.values["vid"] = "1";
  clock.on_sleep = [&] {
    if (clock.now > 100.5) {
      mpv.values["current-vo"] = "gpu-next";
    }
  };

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kStarted);
  EXPECT_LT(clock.now, 100 + kStartTimeoutSeconds);
}

TEST(AwaitVideoOutput, StartsAtOnceForTracksWithoutVideo) {
  ScriptedMpv mpv;
  FakeClock clock;
  mpv.values["track-list/count"] = "1";
  mpv.values["track-list/0/type"] = "audio";

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kStarted);
  EXPECT_EQ(clock.now, 100);
}

TEST(AwaitVideoOutput, FailsWhenMpvSetsVidToNo) {
  ScriptedMpv mpv;
  FakeClock clock;
  ListVideoTrack(mpv, true);
  mpv.values["vid"] = "no";

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kFailed);
}

TEST(AwaitVideoOutput, FailsWhenNoListedVideoTrackIsSelected) {
  ScriptedMpv mpv;
  FakeClock clock;
  ListVideoTrack(mpv, false);
  mpv.values["vid"] = "auto";

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kFailed);
}

TEST(AwaitVideoOutput, ATransientDeselectedReadIsNotAFailure) {
  ScriptedMpv mpv;
  FakeClock clock;
  // mpv has listed the track but not yet selected it.
  ListVideoTrack(mpv, false);
  mpv.values["vid"] = "auto";
  clock.on_sleep = [&] {
    if (clock.now > 100.1) {
      ListVideoTrack(mpv, true);
      mpv.values["vid"] = "1";
      mpv.values["current-vo"] = "gpu-next";
    }
  };

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kStarted);
}

TEST(AwaitVideoOutput, ASelectionLaterThanHalfASecondIsNotAFailure) {
  ScriptedMpv mpv;
  FakeClock clock;
  // mpv is slow to select the listed track, but selects it inside the grace.
  ListVideoTrack(mpv, false);
  mpv.values["vid"] = "auto";
  clock.on_sleep = [&] {
    if (clock.now > 100.8) {
      ListVideoTrack(mpv, true);
      mpv.values["vid"] = "1";
      mpv.values["current-vo"] = "gpu-next";
    }
  };

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kStarted);
}

TEST(AwaitVideoOutput, APersistentDeselectedStateFailsAfterTheGracePeriod) {
  ScriptedMpv mpv;
  FakeClock clock;
  ListVideoTrack(mpv, false);
  mpv.values["vid"] = "auto";

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kFailed);
  EXPECT_GE(clock.now, 100 + kDeselectGraceSeconds);
  EXPECT_LT(clock.now, 100 + kStartTimeoutSeconds);
}

TEST(AwaitVideoOutput, AnUnreadableTrackTypeIsNotAudio) {
  ScriptedMpv mpv;
  FakeClock clock;
  // A listed track whose type cannot be read yet must not read as an
  // audio-only file and start without a video output.
  mpv.values["track-list/count"] = "1";
  mpv.values["vid"] = "auto";

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kTimedOut);
}

TEST(AwaitVideoOutput, TimesOutWhileTheTrackListIsEmpty) {
  ScriptedMpv mpv;
  FakeClock clock;
  mpv.values["track-list/count"] = "0";
  mpv.values["vid"] = "no";

  EXPECT_EQ(AwaitVideoOutput(mpv, 1, clock), VideoOutputStart::kTimedOut);
  EXPECT_GE(clock.now, 100 + kStartTimeoutSeconds);
}

TEST(DetachFromHost, WritesVidNoAndReportsTheOutputCleared) {
  ScriptedMpv mpv;
  FakeClock clock;
  mpv.values["current-vo"] = "gpu-next";
  clock.on_sleep = [&] {
    if (clock.now > 100.2) {
      mpv.values["current-vo"] = "";
    }
  };

  EXPECT_TRUE(DetachFromHost(mpv, 1, clock));
  EXPECT_EQ(mpv.values["vid"], "no");
}

TEST(DetachFromHost, TreatsAnUnreadableCurrentVoAsCleared) {
  ScriptedMpv mpv;
  FakeClock clock;

  EXPECT_TRUE(DetachFromHost(mpv, 1, clock));
}

TEST(DetachFromHost, GivesUpAfterThreeSeconds) {
  ScriptedMpv mpv;
  FakeClock clock;
  mpv.values["current-vo"] = "gpu-next";

  EXPECT_FALSE(DetachFromHost(mpv, 1, clock));
  EXPECT_GE(clock.now, 100 + kDetachTimeoutSeconds);
  EXPECT_LT(clock.now, 100 + kDetachTimeoutSeconds + 0.1);
}

}  // namespace
