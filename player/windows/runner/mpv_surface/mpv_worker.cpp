#include "mpv_surface/mpv_worker.h"

#include <condition_variable>
#include <deque>
#include <mutex>
#include <utility>

// Shared by the worker object and its thread, so an abandoned thread can
// finish its running task after the MpvWorker is gone.
struct MpvWorker::Queue {
  std::mutex mutex;
  std::condition_variable wake;
  std::deque<std::function<void()>> tasks;
  bool stopping = false;
};

MpvWorker::MpvWorker()
    : queue_(std::make_shared<Queue>()), thread_(RunTasks, queue_) {}

MpvWorker::~MpvWorker() {
  {
    std::lock_guard<std::mutex> lock(queue_->mutex);
    queue_->stopping = true;
    queue_->tasks.clear();
  }
  queue_->wake.notify_all();
  if (thread_.joinable()) {
    thread_.join();
  }
}

bool MpvWorker::Post(std::function<void()> task) {
  {
    std::lock_guard<std::mutex> lock(queue_->mutex);
    if (queue_->stopping) {
      return false;
    }
    queue_->tasks.push_back(std::move(task));
  }
  queue_->wake.notify_one();
  return true;
}

void MpvWorker::Abandon() {
  std::deque<std::function<void()>> dropped;
  {
    std::lock_guard<std::mutex> lock(queue_->mutex);
    queue_->stopping = true;
    dropped.swap(queue_->tasks);
  }
  queue_->wake.notify_all();
  if (thread_.joinable()) {
    thread_.detach();
  }
  // |dropped| is destroyed here, outside the lock.
}

// static
void MpvWorker::RunTasks(std::shared_ptr<Queue> queue) {
  while (true) {
    std::function<void()> task;
    {
      std::unique_lock<std::mutex> lock(queue->mutex);
      queue->wake.wait(lock,
                       [&] { return queue->stopping || !queue->tasks.empty(); });
      if (queue->stopping) {
        return;
      }
      task = std::move(queue->tasks.front());
      queue->tasks.pop_front();
    }
    task();
  }
}
