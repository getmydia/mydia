#include "mpv_surface/mpv_worker.h"

#include <gtest/gtest.h>

#include <chrono>
#include <condition_variable>
#include <future>
#include <mutex>
#include <thread>
#include <vector>

namespace {

TEST(MpvWorker, RunsTasksInOrderOffTheCallingThread) {
  std::vector<int> order;
  std::promise<std::thread::id> last;
  {
    MpvWorker worker;
    for (int i = 0; i < 5; ++i) {
      ASSERT_TRUE(worker.Post([&order, i] { order.push_back(i); }));
    }
    worker.Post([&last] { last.set_value(std::this_thread::get_id()); });
    EXPECT_NE(last.get_future().get(), std::this_thread::get_id());
  }
  EXPECT_EQ(order, (std::vector<int>{0, 1, 2, 3, 4}));
}

TEST(MpvWorker, AbandonReturnsWithoutWaitingForTheRunningTask) {
  auto release = std::make_shared<std::promise<void>>();
  std::shared_future<void> released = release->get_future().share();
  auto started = std::make_shared<std::promise<void>>();
  auto dropped_ran = std::make_shared<bool>(false);
  {
    MpvWorker worker;
    worker.Post([started, released] {
      started->set_value();
      released.wait();
    });
    worker.Post([dropped_ran] { *dropped_ran = true; });
    started->get_future().wait();
    worker.Abandon();
    EXPECT_FALSE(worker.Post([] {}));
  }
  // The destructor returned while the first task still blocks.
  release->set_value();
  std::this_thread::sleep_for(std::chrono::milliseconds(50));
  EXPECT_FALSE(*dropped_ran);
}

}  // namespace
