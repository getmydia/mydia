#include "mpv_surface/host_geometry.h"

HostRect HostRectFromClient(HostRect client, HostPoint client_origin_screen) {
  if (HostRectIsEmpty(client)) {
    return {client_origin_screen.x, client_origin_screen.y,
            client_origin_screen.x, client_origin_screen.y};
  }
  return {client_origin_screen.x + client.left,
          client_origin_screen.y + client.top,
          client_origin_screen.x + client.right,
          client_origin_screen.y + client.bottom};
}

bool HostMustLeaveTopmostBand(bool owner_topmost, bool host_topmost) {
  return host_topmost && !owner_topmost;
}

bool HostRectIsEmpty(const HostRect& rect) {
  return rect.right <= rect.left || rect.bottom <= rect.top;
}
