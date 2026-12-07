#include "mpv_surface/host_window.h"

#include "mpv_surface/host_geometry.h"

namespace {

constexpr const wchar_t kHostWindowClassName[] = L"MYDIA_MPV_HOST_WINDOW";

LRESULT CALLBACK HostWndProc(HWND const window, UINT const message,
                             WPARAM const wparam,
                             LPARAM const lparam) noexcept {
  switch (message) {
    case WM_NCHITTEST:
      // Input always belongs to the Flutter window in front.
      return HTTRANSPARENT;
    case WM_MOUSEACTIVATE:
      return MA_NOACTIVATE;
  }
  return DefWindowProc(window, message, wparam, lparam);
}

// Registers the host window class once per process. It is left registered
// for the life of the process: a player can attach many times.
const wchar_t* HostWindowClass() {
  static bool registered = false;
  if (!registered) {
    WNDCLASS window_class{};
    window_class.lpfnWndProc = HostWndProc;
    window_class.hInstance = GetModuleHandle(nullptr);
    window_class.hCursor = LoadCursor(nullptr, IDC_ARROW);
    window_class.hbrBackground =
        static_cast<HBRUSH>(GetStockObject(BLACK_BRUSH));
    window_class.lpszClassName = kHostWindowClassName;
    registered = RegisterClass(&window_class) != 0 ||
                 GetLastError() == ERROR_CLASS_ALREADY_EXISTS;
  }
  return kHostWindowClassName;
}

}  // namespace

RECT HostRectFor(HWND owner) {
  RECT client{};
  GetClientRect(owner, &client);
  POINT origin = {0, 0};
  ClientToScreen(owner, &origin);

  HostRect rect = HostRectFromClient(
      {client.left, client.top, client.right, client.bottom},
      {origin.x, origin.y});
  return {rect.left, rect.top, rect.right, rect.bottom};
}

// static
std::unique_ptr<HostWindow> HostWindow::Create(HWND owner) {
  if (owner == nullptr) {
    return nullptr;
  }
  RECT rect = HostRectFor(owner);
  // No owner/parent on purpose: see the class comment in host_window.h.
  HWND hwnd = CreateWindowEx(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                             HostWindowClass(), L"", WS_POPUP, rect.left,
                             rect.top, rect.right - rect.left,
                             rect.bottom - rect.top, nullptr, nullptr,
                             GetModuleHandle(nullptr), nullptr);
  if (hwnd == nullptr) {
    return nullptr;
  }
  return std::unique_ptr<HostWindow>(new HostWindow(hwnd, owner));
}

HostWindow::HostWindow(HWND hwnd, HWND owner) : hwnd_(hwnd), owner_(owner) {}

HostWindow::~HostWindow() {
  if (hwnd_ != nullptr) {
    DestroyWindow(hwnd_);
    hwnd_ = nullptr;
  }
}

void HostWindow::SyncTo(HWND owner) {
  if (hwnd_ == nullptr || owner == nullptr) {
    return;
  }
  owner_ = owner;
  if (!visible_ || !IsWindowVisible(owner) || IsIconic(owner)) {
    Hide();
    return;
  }
  RECT rect = HostRectFor(owner);
  if (rect.right <= rect.left || rect.bottom <= rect.top) {
    Hide();
    return;
  }
  // Stay in the owner's band. The player pins its window topmost during
  // playback. Inserting after a topmost owner makes the host topmost too,
  // directly below the owner, so joining the band is the insert below; only
  // leaving it, once the owner is unpinned, needs a step of its own.
  const bool owner_topmost =
      (GetWindowLongPtr(owner, GWL_EXSTYLE) & WS_EX_TOPMOST) != 0;
  const bool host_topmost =
      (GetWindowLongPtr(hwnd_, GWL_EXSTYLE) & WS_EX_TOPMOST) != 0;
  if (HostMustLeaveTopmostBand(owner_topmost, host_topmost)) {
    SetWindowPos(hwnd_, HWND_NOTOPMOST, 0, 0, 0, 0,
                 SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
  }
  // hWndInsertAfter = owner puts the host immediately below the owner.
  SetWindowPos(hwnd_, owner, rect.left, rect.top, rect.right - rect.left,
               rect.bottom - rect.top,
               SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
}

void HostWindow::Show(bool visible) {
  visible_ = visible;
  SyncTo(owner_);
}

void HostWindow::Hide() {
  if (IsWindowVisible(hwnd_)) {
    ShowWindow(hwnd_, SW_HIDE);
  }
}

bool HandleOwnerMessage(HostWindow* host, HWND owner, UINT msg,
                        WPARAM wparam) {
  if (host == nullptr) {
    return false;
  }
  switch (msg) {
    case WM_SHOWWINDOW:
      // Sent before the owner's visibility changes, so IsWindowVisible still
      // reads the old state here. Hiding is handled now; showing is handled
      // by the WM_WINDOWPOSCHANGED that follows, once the owner is visible.
      // Hide without touching Show()'s state, so the host returns with the
      // owner.
      if (wparam == FALSE) {
        ShowWindow(host->hwnd(), SW_HIDE);
        return true;
      }
      return false;
    case WM_SIZE:
      // SIZE_MINIMIZED: IsIconic(owner) is already true, so SyncTo hides.
      // SIZE_RESTORED and SIZE_MAXIMIZED: shown again, aligned.
    case WM_MOVE:
    case WM_WINDOWPOSCHANGED:
      // Also covers z-order changes: when the owner is activated and raised,
      // the host is re-placed directly behind it.
    case WM_DPICHANGED:
      host->SyncTo(owner);
      return true;
  }
  return false;
}
