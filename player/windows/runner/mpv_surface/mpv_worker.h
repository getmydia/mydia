#ifndef RUNNER_MPV_SURFACE_MPV_WORKER_H_
#define RUNNER_MPV_SURFACE_MPV_WORKER_H_

#include <functional>
#include <memory>
#include <thread>

// One background thread running tasks in the order they were posted: the
// surface plugin's only path to mpv. Free of windows.h.
//
// mpv calls that create or destroy a video output can block for a while, and
// the polls in attach_sequence.h block on purpose, so none of them may run on
// the platform thread.
class MpvWorker {
 public:
  MpvWorker();

  // Drops tasks not yet started, waits for the running one, joins. After
  // Abandon(), returns at once.
  ~MpvWorker();

  MpvWorker(const MpvWorker&) = delete;
  MpvWorker& operator=(const MpvWorker&) = delete;

  // Queues |task|. Returns false, dropping it, once the worker is stopping.
  bool Post(std::function<void()> task);

  // Stops taking tasks, drops those not yet started, and detaches the thread
  // without waiting for the running task: for a shutdown that must not hang
  // on mpv. A running task must then only touch state it co-owns.
  void Abandon();

 private:
  struct Queue;

  static void RunTasks(std::shared_ptr<Queue> queue);

  std::shared_ptr<Queue> queue_;
  std::thread thread_;
};

#endif  // RUNNER_MPV_SURFACE_MPV_WORKER_H_
