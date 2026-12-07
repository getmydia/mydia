/// The HDR formats macOS, iOS and Windows claim, from the output path
/// resolved when the device profile is detected.
///
/// The server direct-plays an HDR file only to a client sharing a token with
/// it (see `hdr_claims.dart`), so the claim must match what the output can
/// show: the mpv gpu-next surface reaches the display's HDR range and the
/// texture does not.
///
/// The profile resolves the path at startup, and [syncSurfaceProfileHdrFormats]
/// updates [DeviceProfileHolder.instance] whenever the active surface
/// platform's output path (macOS, iOS or Windows) changes mid-session (the
/// viewer toggles the legacy output hatch in Diagnostics, or the surface
/// fails to start on this app version). That keeps the server's
/// `dolby_vision` claim aligned with the output each playback actually uses,
/// so a texture playback is never sent Dolby Vision it cannot render.
library;

import 'package:flutter/foundation.dart' show debugPrint;

import 'hdr_claims.dart';
import 'mac_video_output.dart';

/// Dolby Vision is not gated behind a compile-time flag: the macOS, iOS and
/// Windows surfaces run mpv `gpu-next` + `libplacebo` (MoltenVK on Apple,
/// d3d11 on Windows) and claim `dolby_vision` on [VideoOutputPath.surface],
/// dropping back to [nativeHdrFormats] on [VideoOutputPath.texture].

/// The `hdrFormats` macOS sends for [path].
///
/// The texture claims what it always has ([nativeHdrFormats]). The surface
/// prepends `dolby_vision`.
List<String> macHdrFormats(VideoOutputPath path) {
  return switch (path) {
    VideoOutputPath.texture => nativeHdrFormats,
    VideoOutputPath.surface => const ['dolby_vision', ...nativeHdrFormats],
  };
}

/// The `hdrFormats` Windows sends for [path].
///
/// The surface claims Dolby Vision, which mpv gpu-next renders on a Windows
/// host window; the texture claims [nativeHdrFormats].
List<String> windowsHdrFormats(VideoOutputPath path) {
  return switch (path) {
    VideoOutputPath.texture => nativeHdrFormats,
    VideoOutputPath.surface => const ['dolby_vision', ...nativeHdrFormats],
  };
}

/// The `hdrFormats` iOS sends for [path].
///
/// The texture claims what it always has ([nativeHdrFormats]). The surface
/// prepends `dolby_vision`.
List<String> iosHdrFormats(VideoOutputPath path) {
  return switch (path) {
    VideoOutputPath.texture => nativeHdrFormats,
    VideoOutputPath.surface => const ['dolby_vision', ...nativeHdrFormats],
  };
}

/// The HDR claim for a native profile: [macHdrFormats] on macOS,
/// [iosHdrFormats] on iOS, [windowsHdrFormats] on Windows, resolving the path
/// with [resolvePath], and [nativeHdrFormats] anywhere else.
///
/// A resolver that throws falls back to [nativeHdrFormats]. Without a
/// [resolvePath] macOS, iOS and Windows claim the texture's list, which is
/// what they claimed before the surface existed.
Future<List<String>> nativeProfileHdrFormats({
  required bool isMacOS,
  bool isIOS = false,
  bool isWindows = false,
  Future<VideoOutputPath> Function()? resolvePath,
}) async {
  if (!isMacOS && !isIOS && !isWindows) return nativeHdrFormats;
  // Never throws: profile detection is fire-and-forget, and a throw here
  // would leave the surface platforms with no profile at all.
  try {
    final path = await resolvePath?.call() ?? VideoOutputPath.texture;
    if (isWindows) return windowsHdrFormats(path);
    return isIOS ? iosHdrFormats(path) : macHdrFormats(path);
  } catch (e) {
    debugPrint('[DeviceProfile] Could not resolve the surface output path: $e');
    return nativeHdrFormats;
  }
}
