#ifndef RUNNER_MPV_SURFACE_HOST_GEOMETRY_H_
#define RUNNER_MPV_SURFACE_HOST_GEOMETRY_H_

#include <cstdint>

// Plain mirrors of Win32's RECT and POINT, so the geometry can be unit tested
// on any host without windows.h.
struct HostRect {
  int32_t left;
  int32_t top;
  int32_t right;
  int32_t bottom;
};

struct HostPoint {
  int32_t x;
  int32_t y;
};

// The screen rectangle the host window must cover: |client| (the owner's
// client rect, origin 0,0, in physical pixels) moved to |client_origin_screen|
// (where that client origin sits on screen). Sizes are never rescaled: the
// runner is per-monitor DPI aware, so both inputs are already physical.
HostRect HostRectFromClient(HostRect client, HostPoint client_origin_screen);

// True when |rect| covers no pixels, as a minimized owner's client rect does.
bool HostRectIsEmpty(const HostRect& rect);

// Whether the host must first leave the topmost band before it is inserted
// after its owner. Inserting after a topmost owner already makes the host
// topmost, directly below the owner, so joining the band needs no step of
// its own (a separate HWND_TOPMOST move would put the host above the owner
// for a moment). Inserting after a non-topmost owner does not take a topmost
// host out of the band, so leaving it does: HWND_NOTOPMOST.
bool HostMustLeaveTopmostBand(bool owner_topmost, bool host_topmost);

#endif  // RUNNER_MPV_SURFACE_HOST_GEOMETRY_H_
