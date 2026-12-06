#ifndef RUNNER_MPV_SURFACE_HOST_WINDOW_H_
#define RUNNER_MPV_SURFACE_HOST_WINDOW_H_

#include <windows.h>

#include <memory>

// The owner's client area in screen coordinates: the rectangle the host
// window covers. Empty while the owner is minimized.
RECT HostRectFor(HWND owner);

// A borderless black window that mpv renders into (its `wid`), kept directly
// behind the Flutter top-level window and covering its client area, so the
// video shows through Flutter while Flutter is transparent.
//
// It never takes input or activation: WM_NCHITTEST answers HTTRANSPARENT and
// WM_MOUSEACTIVATE answers MA_NOACTIVATE, so clicks and focus stay with
// Flutter.
//
// It is deliberately not an owned window. Windows always keeps an owned
// window above its owner in z-order, which would put the video in front of
// Flutter. Instead it is an unowned WS_POPUP with WS_EX_TOOLWINDOW (so it is
// in neither the taskbar nor Alt-Tab), placed behind the Flutter window with
// SetWindowPos(host, owner, ...) and re-placed whenever the owner moves,
// resizes, changes z-order or topmost state, minimizes or restores (see
// HandleOwnerMessage). It always joins the owner's band: topmost while the
// owner is pinned topmost, non-topmost otherwise.
//
// Threading and lifetime: create, use and destroy it on the UI thread (the
// thread that runs the owner's message loop). mpv must be detached from the
// window (its video output gone) before the HostWindow is destroyed; destroying
// it while mpv still renders into hwnd() leaves mpv with a dead window.
class HostWindow {
 public:
  // Creates the host window behind |owner|. Returns nullptr on failure. The
  // window starts hidden; call Show(true) once mpv is attached.
  static std::unique_ptr<HostWindow> Create(HWND owner);

  ~HostWindow();

  HostWindow(const HostWindow&) = delete;
  HostWindow& operator=(const HostWindow&) = delete;

  // The window mpv renders into.
  HWND hwnd() const { return hwnd_; }

  // Covers |owner|'s client area and sits directly behind it in z-order. Hides
  // the host while the owner is minimized or hidden, or while Show(false).
  void SyncTo(HWND owner);

  // Whether the host should be on screen at all. It still only appears while
  // the owner itself is visible and not minimized.
  void Show(bool visible);

 private:
  HostWindow(HWND hwnd, HWND owner);

  void Hide();

  HWND hwnd_;
  HWND owner_;
  bool visible_ = false;
};

// Keeps |host| aligned with |owner|. Call it from the owner's window procedure
// for every message; it acts on WM_MOVE, WM_SIZE (including SIZE_MINIMIZED),
// WM_WINDOWPOSCHANGED, WM_DPICHANGED and WM_SHOWWINDOW and ignores the rest.
// Returns true when it acted. It never consumes the message: the owner must
// still run its own handling. |host| may be null (no player attached).
bool HandleOwnerMessage(HostWindow* host, HWND owner, UINT msg,
                        WPARAM wparam);

#endif  // RUNNER_MPV_SURFACE_HOST_WINDOW_H_
