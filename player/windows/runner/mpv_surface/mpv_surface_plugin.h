#ifndef RUNNER_MPV_SURFACE_MPV_SURFACE_PLUGIN_H_
#define RUNNER_MPV_SURFACE_MPV_SURFACE_PLUGIN_H_

#include <flutter/binary_messenger.h>
#include <flutter/encodable_value.h>
#include <flutter/event_channel.h>
#include <flutter/event_sink.h>
#include <flutter/method_call.h>
#include <flutter/method_channel.h>
#include <flutter/method_result.h>
#include <windows.h>

#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <vector>

#include "mpv_surface/attach_sequence.h"
#include "mpv_surface/host_window.h"
#include "mpv_surface/mpv_worker.h"
#include "mpv_surface/mpv_writer.h"

// Puts an mpv player's video output into a HostWindow behind the Flutter
// window on Windows, and takes it out: the Windows side of
// lib/core/player/mpv_surface_channel.dart, with the semantics of
// macos/Runner/MpvSurface/MpvSurfacePlugin.swift.
//
// Method channel `mydia/mpv-surface`:
// - `attach({handle, viewId, options}) -> null`: creates the host window,
//   turns on DWM blur-behind with an empty region over the owner so the
//   Flutter window's transparent pixels show what is behind it, shows the host behind it, then writes
//   `wid` (the host HWND as a decimal integer), each `[name, value]` option in
//   order, then `vid=auto`. The first refused write stops the sequence and
//   replies `attach-failed` naming it. The host and the transparency stay: the Dart
//   side always detaches after a failed attach, and that detach cleans up.
//   `viewId` is ignored: there is no platform view on Windows.
// - `setOption({handle, name, value}) -> null`; a refused write is logged.
// - `awaitVideoOutput({handle}) -> {started, failed}`: polls for up to 2 s
//   (attach_sequence.h has the rules).
// - `detach({handle}) -> null`: writes `vid=no` and waits up to 3 s for
//   `current-vo` to clear, then destroys the host window and turns the
//   transparency off. When it does not clear, mpv may still render into the
//   host, so the host is hidden and kept for the life of the app (a hidden
//   HWND is still a valid mpv target), no longer following the owner, and
//   the transparency is turned off all the same. It is logged and the call still
//   succeeds, so closing a player never hangs. Only a detach for the handle
//   that owns the host touches the host and the transparency
//   (DetachMayTouchHost): one host is shared by successive attachments, so
//   a late detach for an earlier handle only writes its own `vid=no`.
//
// Event channel `mydia/mpv-surface/display`:
// `{edrHeadroom, potentialHeadroom, screenName}` for the monitor holding the
// owner window (display_info.h), sent on listen, on WM_DISPLAYCHANGE (which
// includes Windows HDR being toggled), on WM_DPICHANGED, and when WM_MOVE or
// WM_WINDOWPOSCHANGED lands the window on a different monitor.
//
// Threading: every mpv call runs on one MpvWorker thread, in arrival order,
// because they block (attach can block while mpv builds the output, and the
// polls block on purpose). Method channel results, the host window, DWM and
// the event sink belong to the platform thread: the worker hands each reply
// back through a queue drained when the owner receives a registered window
// message, which the owner's window procedure must route to
// HandleTopLevelMessage.
class MpvSurfacePlugin {
 public:
  // Registers both channels on |messenger|. |owner| is the Flutter top-level
  // window: it owns the replies' window message and the host sits behind it.
  MpvSurfacePlugin(flutter::BinaryMessenger* messenger, HWND owner);

  // Runs Shutdown() if it has not run, then unregisters the channels. The
  // messenger must still be alive.
  ~MpvSurfacePlugin();

  MpvSurfacePlugin(const MpvSurfacePlugin&) = delete;
  MpvSurfacePlugin& operator=(const MpvSurfacePlugin&) = delete;

  // Call from the owner's window procedure for every message, before
  // anything else handles it. Keeps the host windows aligned with the owner
  // (HandleOwnerMessage, current host only), sends display events, and runs
  // worker replies.
  // Returns a result only for the plugin's own reply message.
  std::optional<LRESULT> HandleTopLevelMessage(HWND hwnd, UINT message,
                                               WPARAM wparam, LPARAM lparam);

  // Detaches whatever is attached, synchronously and bounded: it waits up to
  // 3.5 s (the 3 s detach poll plus slack for the handoff) for the worker to
  // finish what is queued and clear the output. Then it runs pending replies,
  // destroys the host window if the output cleared and otherwise hides and
  // leaks it, and stops the worker, abandoning it if it is still busy so the
  // app never hangs on close. Call from the owner's WM_DESTROY, before the
  // Flutter engine is destroyed. Idempotent.
  void Shutdown();

 private:
  class ReplyQueue;

  using MethodResult = flutter::MethodResult<flutter::EncodableValue>;

  void HandleMethodCall(
      const flutter::MethodCall<flutter::EncodableValue>& call,
      std::unique_ptr<MethodResult> result);

  void Attach(int64_t handle, std::vector<MpvOption> options,
              std::shared_ptr<MethodResult> result);
  void Detach(int64_t handle, std::shared_ptr<MethodResult> result);

  // Runs |work| on the worker; the function it returns then runs on the
  // platform thread. Replies "unavailable" once the plugin has shut down.
  void RunOnWorker(std::function<std::function<void()>(MpvWriter&)> work,
                   const std::shared_ptr<MethodResult>& result);

  // Runs every reply the worker handed back.
  void DrainReplies();

  // Turns DWM blur-behind with an empty region on (true) or off (false) for
  // the owner, so its alpha shows the host window behind it. Returns whether
  // DWM accepted the change (true when already in that state). Attach needs
  // it; a failed "off" still resets the flag and callers ignore the result.
  bool SetTransparent(bool transparent);

  // Sends the display event for the owner's current monitor.
  void ReportDisplay();

  HWND owner_;
  std::shared_ptr<MpvWriter> writer_;
  std::shared_ptr<ReplyQueue> replies_;
  std::unique_ptr<MpvWorker> worker_;

  // The host of the current attachment, if any.
  std::unique_ptr<HostWindow> host_;
  // Hosts whose detach timed out, hidden: mpv may still render into them.
  std::vector<std::unique_ptr<HostWindow>> kept_hosts_;
  // Bumped by every attach, so a detach that completes after a newer attach
  // leaves the newer attachment's host alone.
  uint64_t generation_ = 0;
  // The handle of the current attachment, detached by Shutdown().
  std::optional<int64_t> attached_handle_;
  bool transparent_ = false;

  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> methods_;
  std::unique_ptr<flutter::EventChannel<flutter::EncodableValue>> display_;
  std::unique_ptr<flutter::EventSink<flutter::EncodableValue>> display_sink_;
  HMONITOR last_monitor_ = nullptr;
};

#endif  // RUNNER_MPV_SURFACE_MPV_SURFACE_PLUGIN_H_
