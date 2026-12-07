#include "mpv_surface/mpv_surface_plugin.h"

#include <dwmapi.h>
#include <flutter/event_stream_handler_functions.h>
#include <flutter/standard_method_codec.h>

#include <atomic>
#include <chrono>
#include <deque>
#include <mutex>
#include <string>
#include <utility>

#include "mpv_surface/display_info.h"
#include "mpv_surface/libmpv_writer.h"

namespace {

using flutter::EncodableList;
using flutter::EncodableMap;
using flutter::EncodableValue;

constexpr const char kChannelName[] = "mydia/mpv-surface";
constexpr const char kDisplayChannelName[] = "mydia/mpv-surface/display";
constexpr const wchar_t kReplyMessageName[] = L"MydiaMpvSurfaceReply";

// How long Shutdown() waits for the worker: the detach poll plus slack for
// the handoff back.
constexpr std::chrono::milliseconds kShutdownWait(
    static_cast<int>(kDetachTimeoutSeconds * 1000) + 500);

void Log(const std::string& message) {
  OutputDebugStringA(("MpvSurface: " + message + "\n").c_str());
}

const EncodableValue* Argument(const EncodableMap& args, const char* name) {
  auto it = args.find(EncodableValue(name));
  return it == args.end() ? nullptr : &it->second;
}

std::optional<int64_t> LongArgument(const EncodableMap& args,
                                    const char* name) {
  const EncodableValue* value = Argument(args, name);
  return value == nullptr ? std::nullopt : value->TryGetLongValue();
}

const std::string* StringArgument(const EncodableMap& args, const char* name) {
  const EncodableValue* value = Argument(args, name);
  return value == nullptr ? nullptr : std::get_if<std::string>(value);
}

// attach's `options`: a list of `[name, value]` string pairs. Absent is no
// options; anything malformed is nullopt.
std::optional<std::vector<MpvOption>> ParseOptions(const EncodableMap& args) {
  const EncodableValue* raw = Argument(args, "options");
  if (raw == nullptr || raw->IsNull()) {
    return std::vector<MpvOption>{};
  }
  const auto* list = std::get_if<EncodableList>(raw);
  if (list == nullptr) {
    return std::nullopt;
  }
  std::vector<MpvOption> options;
  for (const EncodableValue& entry : *list) {
    const auto* pair = std::get_if<EncodableList>(&entry);
    if (pair == nullptr || pair->size() != 2) {
      return std::nullopt;
    }
    const auto* name = std::get_if<std::string>(&(*pair)[0]);
    const auto* value = std::get_if<std::string>(&(*pair)[1]);
    if (name == nullptr || value == nullptr) {
      return std::nullopt;
    }
    options.emplace_back(*name, *value);
  }
  return options;
}

// Waits, bounded, for the worker to signal from Shutdown()'s last task.
//
// The wait keeps servicing messages other threads send to this one: mpv's
// output runs its own window thread, and tearing down its child of the host
// window sends messages to windows this thread owns. A plain blocking wait
// would stall that teardown until the bound runs out. Posted messages stay
// queued.
class Barrier {
 public:
  Barrier() : event_(CreateEventW(nullptr, TRUE, FALSE, nullptr)) {}
  ~Barrier() {
    if (event_ != nullptr) {
      CloseHandle(event_);
    }
  }

  Barrier(const Barrier&) = delete;
  Barrier& operator=(const Barrier&) = delete;

  void Signal(bool cleared) {
    cleared_.store(cleared ? kCleared : kNotCleared);
    if (event_ != nullptr) {
      SetEvent(event_);
    }
  }

  // Whether the output cleared, or nullopt if the worker did not get there
  // within |timeout|.
  std::optional<bool> WaitFor(std::chrono::milliseconds timeout) {
    using std::chrono::steady_clock;
    const steady_clock::time_point deadline = steady_clock::now() + timeout;
    while (event_ != nullptr) {
      auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(
          deadline - steady_clock::now());
      if (remaining.count() <= 0) {
        break;
      }
      DWORD status = MsgWaitForMultipleObjectsEx(
          1, &event_, static_cast<DWORD>(remaining.count()), QS_SENDMESSAGE,
          0);
      if (status == WAIT_OBJECT_0 + 1) {
        // Dispatches the sent messages; removes nothing from the queue.
        MSG msg;
        PeekMessageW(&msg, nullptr, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
        continue;
      }
      break;
    }
    switch (cleared_.load()) {
      case kCleared:
        return true;
      case kNotCleared:
        return false;
      default:
        return std::nullopt;
    }
  }

 private:
  static constexpr int kPending = 0;
  static constexpr int kCleared = 1;
  static constexpr int kNotCleared = 2;

  HANDLE event_;
  std::atomic<int> cleared_{kPending};
};

}  // namespace

// Hands work from the worker thread to the platform thread: Post queues it
// and wakes the owner window with the registered reply message, whose
// handler calls Take. Once closed, posted work is dropped.
class MpvSurfacePlugin::ReplyQueue {
 public:
  ReplyQueue(HWND window, UINT message) : window_(window), message_(message) {}

  // Any thread.
  void Post(std::function<void()> task) {
    {
      std::lock_guard<std::mutex> lock(mutex_);
      if (closed_) {
        return;
      }
      tasks_.push_back(std::move(task));
    }
    PostMessageW(window_, message_, 0, 0);
  }

  // Platform thread.
  std::deque<std::function<void()>> Take() {
    std::lock_guard<std::mutex> lock(mutex_);
    std::deque<std::function<void()>> tasks;
    tasks.swap(tasks_);
    return tasks;
  }

  void Close() {
    std::deque<std::function<void()>> dropped;
    std::lock_guard<std::mutex> lock(mutex_);
    closed_ = true;
    dropped.swap(tasks_);
  }

  UINT message() const { return message_; }

 private:
  const HWND window_;
  const UINT message_;
  std::mutex mutex_;
  std::deque<std::function<void()>> tasks_;
  bool closed_ = false;
};

MpvSurfacePlugin::MpvSurfacePlugin(flutter::BinaryMessenger* messenger,
                                   HWND owner)
    : owner_(owner),
      writer_(std::make_shared<LibmpvWriter>()),
      replies_(std::make_shared<ReplyQueue>(
          owner, RegisterWindowMessageW(kReplyMessageName))),
      worker_(std::make_unique<MpvWorker>()) {
  methods_ = std::make_unique<flutter::MethodChannel<EncodableValue>>(
      messenger, kChannelName, &flutter::StandardMethodCodec::GetInstance());
  methods_->SetMethodCallHandler(
      [this](const flutter::MethodCall<EncodableValue>& call,
             std::unique_ptr<MethodResult> result) {
        HandleMethodCall(call, std::move(result));
      });

  display_ = std::make_unique<flutter::EventChannel<EncodableValue>>(
      messenger, kDisplayChannelName,
      &flutter::StandardMethodCodec::GetInstance());
  display_->SetStreamHandler(
      std::make_unique<flutter::StreamHandlerFunctions<EncodableValue>>(
          [this](const EncodableValue*,
                 std::unique_ptr<flutter::EventSink<EncodableValue>>&& events)
              -> std::unique_ptr<flutter::StreamHandlerError<EncodableValue>> {
            display_sink_ = std::move(events);
            ReportDisplay();
            return nullptr;
          },
          [this](const EncodableValue*)
              -> std::unique_ptr<flutter::StreamHandlerError<EncodableValue>> {
            display_sink_ = nullptr;
            return nullptr;
          }));
}

MpvSurfacePlugin::~MpvSurfacePlugin() {
  Shutdown();
  methods_->SetMethodCallHandler(nullptr);
  display_->SetStreamHandler(nullptr);
  display_sink_ = nullptr;
}

std::optional<LRESULT> MpvSurfacePlugin::HandleTopLevelMessage(
    HWND hwnd, UINT message, WPARAM wparam, LPARAM /*lparam*/) {
  if (message == replies_->message()) {
    DrainReplies();
    return 0;
  }

  // Only the current host follows the owner. Kept hosts stay hidden, so
  // they can never land above it.
  HandleOwnerMessage(host_.get(), hwnd, message, wparam);

  switch (message) {
    case WM_DISPLAYCHANGE:
    case WM_DPICHANGED:
      ReportDisplay();
      break;
    case WM_MOVE:
    case WM_WINDOWPOSCHANGED:
      if (display_sink_ &&
          MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) != last_monitor_) {
        ReportDisplay();
      }
      break;
  }
  return std::nullopt;
}

void MpvSurfacePlugin::HandleMethodCall(
    const flutter::MethodCall<EncodableValue>& call,
    std::unique_ptr<MethodResult> unique_result) {
  // Shared so worker tasks, which std::function must be able to copy, can
  // carry it.
  std::shared_ptr<MethodResult> result = std::move(unique_result);
  const std::string& method = call.method_name();
  const auto* args = std::get_if<EncodableMap>(call.arguments());
  std::optional<int64_t> handle_arg =
      args == nullptr ? std::nullopt : LongArgument(*args, "handle");
  if (!handle_arg.has_value() || *handle_arg == 0) {
    result->Error("bad-args", method + ": missing handle");
    return;
  }

  if (method == "attach") {
    std::optional<std::vector<MpvOption>> options = ParseOptions(*args);
    if (!options.has_value()) {
      result->Error("bad-args", "attach: bad options");
      return;
    }
    Attach(*handle_arg, std::move(*options), result);
  } else if (method == "setOption") {
    const std::string* name_arg = StringArgument(*args, "name");
    const std::string* value_arg = StringArgument(*args, "value");
    if (name_arg == nullptr || value_arg == nullptr) {
      result->Error("bad-args", "setOption: name and value");
      return;
    }
    RunOnWorker(
        [handle = *handle_arg, name = *name_arg, value = *value_arg,
         result](MpvWriter& writer) -> std::function<void()> {
          int code = writer.SetProperty(handle, name, value);
          if (code != 0) {
            Log("set " + name + "=" + value + " failed: " +
                std::to_string(code));
          }
          return [result] { result->Success(); };
        },
        result);
  } else if (method == "awaitVideoOutput") {
    RunOnWorker(
        [handle = *handle_arg,
         result](MpvWriter& writer) -> std::function<void()> {
          SteadyPollClock clock;
          VideoOutputStart outcome = AwaitVideoOutput(writer, handle, clock);
          if (outcome == VideoOutputStart::kFailed) {
            Log("mpv deselected the video track: the video output failed");
          } else if (outcome == VideoOutputStart::kTimedOut) {
            Log("video output did not start within 2s");
          }
          return [result, outcome] {
            result->Success(EncodableValue(EncodableMap{
                {EncodableValue("started"),
                 EncodableValue(outcome == VideoOutputStart::kStarted)},
                {EncodableValue("failed"),
                 EncodableValue(outcome == VideoOutputStart::kFailed)},
            }));
          };
        },
        result);
  } else if (method == "detach") {
    Detach(*handle_arg, result);
  } else {
    result->NotImplemented();
  }
}

void MpvSurfacePlugin::Attach(int64_t handle, std::vector<MpvOption> options,
                              std::shared_ptr<MethodResult> result) {
  if (!worker_) {
    result->Error("unavailable", "attach: the mpv surface has shut down");
    return;
  }
  // A re-attach (another handle, or the same one again) reuses the current
  // host: the previous handle's output is the caller's to detach first.
  if (!host_) {
    host_ = HostWindow::Create(owner_);
    if (!host_) {
      // Not `attach-failed`: that code means mpv refused a write, which Dart
      // records against the app version. A window that could not be created
      // says nothing about this libmpv.
      result->Error("host-failed", "attach: could not create the host window");
      return;
    }
  }
  if (!SetTransparent(true)) {
    // Without transparency the opaque owner hides the video, so the attach
    // would succeed and show nothing. Undo what this call created (a host
    // that another attachment still owns stays) and let Dart fall back to the
    // texture path. `host-failed` is not a refusal: it says nothing about
    // this libmpv, so Dart does not record it.
    if (!attached_handle_) {
      host_.reset();
    }
    result->Error("host-failed",
                  "attach: could not make the Flutter window transparent");
    return;
  }
  // Aligns the host behind the owner and shows it.
  host_->Show(true);
  ++generation_;
  attached_handle_ = handle;

  const std::string wid =
      std::to_string(reinterpret_cast<intptr_t>(host_->hwnd()));
  RunOnWorker(
      [handle, wid, options = std::move(options),
       result](MpvWriter& writer) -> std::function<void()> {
        MpvWriteResult written = AttachToHost(writer, handle, wid, options);
        if (!written.ok) {
          Log(written.message);
        }
        return [result, written] {
          if (written.ok) {
            result->Success();
          } else {
            result->Error("attach-failed", written.message);
          }
        };
      },
      result);
}

void MpvSurfacePlugin::Detach(int64_t handle,
                              std::shared_ptr<MethodResult> result) {
  // The host is shared by successive attachments: a detach for a handle that
  // no longer owns it (another attach came first) only takes its own output
  // out.
  const bool owns_host = attached_handle_ == handle;
  if (owns_host) {
    attached_handle_.reset();
  }
  const uint64_t generation = generation_;
  RunOnWorker(
      [this, handle, owns_host, generation,
       result](MpvWriter& writer) -> std::function<void()> {
        SteadyPollClock clock;
        bool cleared = DetachFromHost(writer, handle, clock);
        if (!cleared) {
          Log("detach timed out after 3s waiting for current-vo to clear");
        }
        // Runs on the platform thread, only while the plugin is alive: the
        // reply queue is drained by the plugin and closed in Shutdown().
        return [this, owns_host, generation, cleared, result] {
          if (DetachMayTouchHost(owns_host, generation, generation_)) {
            if (cleared) {
              host_.reset();
            } else if (host_) {
              // mpv may still render into it, so the window lives on, hidden
              // (a hidden HWND is still a valid target) and no longer
              // following the owner.
              Log("keeping the host window for good, hidden: mpv may still "
                  "render into it");
              host_->Show(false);
              kept_hosts_.push_back(std::move(host_));
            }
            static_cast<void>(SetTransparent(false));
          }
          result->Success();
        };
      },
      result);
}

void MpvSurfacePlugin::RunOnWorker(
    std::function<std::function<void()>(MpvWriter&)> work,
    const std::shared_ptr<MethodResult>& result) {
  std::shared_ptr<MpvWriter> writer = writer_;
  std::shared_ptr<ReplyQueue> replies = replies_;
  // The task holds only what it co-owns, so an abandoned worker can finish it
  // after the plugin is gone.
  bool posted =
      worker_ && worker_->Post([work = std::move(work), writer, replies] {
        replies->Post(work(*writer));
      });
  if (!posted) {
    result->Error("unavailable", "the mpv surface has shut down");
  }
}

void MpvSurfacePlugin::DrainReplies() {
  for (std::function<void()>& reply : replies_->Take()) {
    reply();
  }
}

void MpvSurfacePlugin::Shutdown() {
  if (!worker_) {
    return;
  }
  std::optional<int64_t> handle = attached_handle_;
  attached_handle_.reset();

  // Queued behind everything Dart already asked for, including a detach in
  // flight, then detaches what is still attached.
  auto barrier = std::make_shared<Barrier>();
  std::shared_ptr<MpvWriter> writer = writer_;
  bool posted = worker_->Post([writer, handle, barrier] {
    bool cleared = true;
    if (handle.has_value()) {
      SteadyPollClock clock;
      cleared = DetachFromHost(*writer, *handle, clock);
    }
    barrier->Signal(cleared);
  });
  std::optional<bool> cleared =
      posted ? barrier->WaitFor(kShutdownWait) : std::nullopt;

  if (cleared.has_value()) {
    worker_.reset();
    // The replies to what ran before the barrier, a detach among them, still
    // apply: the engine is alive until the owner finishes WM_DESTROY.
    DrainReplies();
  } else {
    Log("shutdown: the worker did not finish within the bound; abandoning it");
    worker_->Abandon();
    worker_.reset();
  }
  replies_->Close();

  if (cleared.value_or(false)) {
    host_.reset();
  } else if (host_) {
    kept_hosts_.push_back(std::move(host_));
  }
  // mpv may still render into these: hide them and let them go with the
  // process rather than destroy a window it uses.
  for (auto& kept : kept_hosts_) {
    kept->Show(false);
    static_cast<void>(kept.release());
  }
  kept_hosts_.clear();
}

bool MpvSurfacePlugin::SetTransparent(bool transparent) {
  if (transparent_ == transparent) {
    return true;
  }
  // Blur-behind with an empty region makes DWM honour the alpha Flutter
  // renders, without any blur. DwmExtendFrameIntoClientArea is not enough:
  // since Windows 8 the extended frame is opaque, so transparent pixels show
  // the caption color (white in light mode), never the host window behind.
  // This is the same trick GLFW uses for transparent framebuffers.
  DWM_BLURBEHIND blur = {};
  blur.dwFlags = DWM_BB_ENABLE | DWM_BB_BLURREGION;
  blur.fEnable = transparent ? TRUE : FALSE;
  HRGN region = transparent ? CreateRectRgn(0, 0, -1, -1) : nullptr;
  blur.hRgnBlur = region;
  const HRESULT result = DwmEnableBlurBehindWindow(owner_, &blur);
  if (region) {
    DeleteObject(region);
  }
  if (FAILED(result)) {
    Log(std::string("DwmEnableBlurBehindWindow failed to turn transparency ") +
        (transparent ? "on" : "off"));
  }
  // A failed "on" stays off, so the next attach tries again. A failed "off"
  // still counts as off: the window may stay see-through, but the next
  // attach then asks for "on" again instead of finding it already on, and
  // every detach after it tries "off" again.
  if (SUCCEEDED(result) || !transparent) {
    transparent_ = transparent;
  }
  return SUCCEEDED(result);
}

void MpvSurfacePlugin::ReportDisplay() {
  if (!display_sink_) {
    return;
  }
  last_monitor_ = MonitorFromWindow(owner_, MONITOR_DEFAULTTONEAREST);
  DisplayInfo info = ReadDisplayInfo(last_monitor_);
  display_sink_->Success(EncodableValue(EncodableMap{
      {EncodableValue("edrHeadroom"), EncodableValue(info.edr_headroom)},
      {EncodableValue("potentialHeadroom"),
       EncodableValue(info.potential_headroom)},
      {EncodableValue("screenName"), EncodableValue(info.screen_name)},
  }));
}
