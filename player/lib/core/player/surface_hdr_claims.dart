/// The HDR formats macOS and iOS claim, from the output path resolved when the
/// device profile is detected.
///
/// The server direct-plays an HDR file only to a client sharing a token with
/// it (see `hdr_claims.dart`), so the claim must match what the output can
/// show: the mpv gpu-next surface reaches the display's HDR range and the
/// texture does not.
///
/// The profile resolves the path at startup, and [syncSurfaceProfileHdrFormats]
/// updates [DeviceProfileHolder.instance] whenever the active Apple output
/// path changes mid-session (the viewer toggles the legacy output hatch in
/// Diagnostics, or the surface fails to start on this app version). That keeps
/// the server's `dolby_vision` claim aligned with the output each playback
/// actually uses, so a texture playback is never sent Dolby Vision it cannot
/// render.
library;

import 'package:flutter/foundation.dart' show debugPrint;

import 'hdr_claims.dart';
import 'mpv_surface_channel.dart' show SurfaceEligibility;
import 'video_output.dart';

/// Whether Dolby Vision has been checked on real macOS/iOS hardware is no
/// longer gated behind a compile-time flag: both Apple surfaces run mpv
/// `gpu-next` + `libplacebo` + MoltenVK and claim `dolby_vision` on
/// [VideoOutputPath.surface], dropping back to [nativeHdrFormats] on
/// [VideoOutputPath.texture].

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
/// [iosHdrFormats] on iOS, [linuxHdrFormats] on Linux, resolving the path with [resolvePath], and
/// [nativeHdrFormats] anywhere else. A Linux without a resolver for
/// [resolveLinuxEligibility] claims [nativeHdrFormats].
///
/// A resolver that throws falls back to [nativeHdrFormats]. Without a
/// [resolvePath] macOS and iOS claim the texture's list, which is what they
/// claimed before the surface existed.
Future<List<String>> nativeProfileHdrFormats({
  required bool isMacOS,
  bool isIOS = false,
  bool isLinux = false,
  Future<SurfaceEligibility> Function()? resolveLinuxEligibility,
  Future<VideoOutputPath> Function()? resolvePath,
}) async {
  if (!isMacOS && !isIOS && !isLinux) return nativeHdrFormats;
  // Never throws: profile detection is fire-and-forget, and a throw here
  // would leave Apple platforms with no profile at all.
  try {
    final path = await resolvePath?.call() ?? VideoOutputPath.texture;
    if (isLinux) {
      final eligibility =
          await resolveLinuxEligibility?.call() ?? SurfaceEligibility.none;
      return linuxHdrFormats(
        path,
        gpuNextRenderer: eligibility.gpuNextRenderer,
      );
    }
    return isIOS ? iosHdrFormats(path) : macHdrFormats(path);
  } catch (e) {
    debugPrint('[DeviceProfile] Could not resolve the Apple output path: $e');
    return nativeHdrFormats;
  }
}
