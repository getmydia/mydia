#include <gtest/gtest.h>

#include <map>
#include <set>
#include <string>
#include <vector>

#include "mpv_surface/attach_sequence.h"

namespace {

// Records every write; refuses the names in |refuse| with error -7
// (MPV_ERROR_OPTION_FORMAT); reads come from |values|.
class FakeMpvWriter : public MpvWriter {
 public:
  int SetProperty(int64_t handle, const std::string& name,
                  const std::string& value) override {
    handles.push_back(handle);
    writes.push_back({name, value});
    if (refuse.count(name) != 0) {
      return -7;
    }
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

  std::vector<int64_t> handles;
  std::vector<MpvOption> writes;
  std::set<std::string> refuse;
  std::map<std::string, std::string> values;
};

const std::vector<MpvOption> kOptions = {
    {"vo", "gpu-next"},
    {"gpu-api", "d3d11"},
    {"hwdec", "d3d11va"},
    {"target-colorspace-hint", "yes"},
};

TEST(AttachToHost, WritesWidFirstThenTheOptionsInOrderThenVidAuto) {
  FakeMpvWriter writer;

  MpvWriteResult result = AttachToHost(writer, 42, "131072", kOptions);

  EXPECT_TRUE(result.ok);
  std::vector<MpvOption> expected = {
      {"wid", "131072"},
      {"vo", "gpu-next"},
      {"gpu-api", "d3d11"},
      {"hwdec", "d3d11va"},
      {"target-colorspace-hint", "yes"},
      {"vid", "auto"},
  };
  EXPECT_EQ(writer.writes, expected);
  EXPECT_EQ(writer.handles, std::vector<int64_t>(expected.size(), 42));
}

TEST(AttachToHost, ARefusedWriteStopsTheSequenceAndNamesIt) {
  FakeMpvWriter writer;
  writer.refuse = {"vo"};

  MpvWriteResult result = AttachToHost(writer, 42, "131072", kOptions);

  EXPECT_FALSE(result.ok);
  EXPECT_EQ(result.refused_name, "vo");
  EXPECT_EQ(result.error_code, -7);
  EXPECT_NE(result.message.find("vo"), std::string::npos);
  std::vector<MpvOption> expected = {
      {"wid", "131072"},
      {"vo", "gpu-next"},
  };
  EXPECT_EQ(writer.writes, expected);
}

TEST(DetachMayTouchHost, TheOwningHandleAtTheCurrentGenerationMay) {
  EXPECT_TRUE(DetachMayTouchHost(true, 3, 3));
}

TEST(DetachMayTouchHost, AHandleThatDoesNotOwnTheHostMayNot) {
  EXPECT_FALSE(DetachMayTouchHost(false, 3, 3));
}

TEST(DetachMayTouchHost, ADetachOvertakenByANewerAttachMayNot) {
  EXPECT_FALSE(DetachMayTouchHost(true, 3, 4));
}

}  // namespace
