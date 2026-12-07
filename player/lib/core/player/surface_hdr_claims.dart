/// The HDR formats macOS, iOS, Windows and Linux claim, from the output path
/// resolved when the device profile is detected.
///
/// The server direct-plays an HDR file only to a client sharing a token with
/// it (see `hdr_claims.dart`), so the claim must match what the output can
/// show: the mpv gpu-next surface reaches the display's HDR range and the
/// texture does not.
///
/// The profile resolves the path at startup, and [syncSurfaceProfileHdrFormats]
/// updates [DeviceProfileHolder.instance] whenever the active surface
/// platform's output path (macOS, iOS, Windows or Linux) changes mid-session
/// (the viewer toggles the legacy output hatch in Diagnostics, or the surface
/// fails to start on this app version). That keeps the server's
/// `dolby_vision` claim aligned with the output each playback actually uses,
/// so a texture playback is never sent Dolby Vision it cannot render.
library;

import 'package:flutter/foundation.dart' show debugPrint;
import 'package:media_kit_hdr/media_kit_hdr.dart' show HdrEligibility;

import 'hdr_claims.dart';
import 'video_output.dart';

/// Dolby Vision is not gated behind a compile-time flag on macOS, iOS and
/// Windows: those surfaces run mpv `gpu-next` + `libplacebo` (MoltenVK on
/// Apple, d3d11 on Windows) and claim `dolby_vision` on
/// [VideoOutputPath.surface], dropping back to [nativeHdrFormats] on
/// [VideoOutputPath.texture]. Linux claims it on the surface only, when
/// libmpv has the gpu-next render API, gated on [linuxDolbyVisionVerified]
/// (see [linuxHdrFormats]).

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
/// [iosHdrFormats] on iOS, [windowsHdrFormats] on Windows and
/// [linuxHdrFormats] on Linux, resolving the path with [resolvePath], and
/// [nativeHdrFormats] anywhere else. Linux also asks
/// [resolveLinuxEligibility] whether libmpv renders with gpu-next; without
/// one it counts as [HdrEligibility.unsupported].
///
/// A resolver that throws falls back to [nativeHdrFormats]. Without a
/// [resolvePath] macOS, iOS, Windows and Linux claim the texture's list,
/// which is what they claimed before the surface existed.
/// [dolbyVisionVerified] is [linuxDolbyVisionVerified] outside tests.
Future<List<String>> nativeProfileHdrFormats({
  required bool isMacOS,
  bool isIOS = false,
  bool isWindows = false,
  bool isLinux = false,
  Future<HdrEligibility> Function()? resolveLinuxEligibility,
  Future<VideoOutputPath> Function()? resolvePath,
  bool dolbyVisionVerified = linuxDolbyVisionVerified,
}) async {
  if (!isMacOS && !isIOS && !isWindows && !isLinux) return nativeHdrFormats;
  // Never throws: profile detection is fire-and-forget, and a throw here
  // would leave the surface platforms with no profile at all.
  try {
    final path = await resolvePath?.call() ?? VideoOutputPath.texture;
    if (isWindows) return windowsHdrFormats(path);
    if (isLinux) {
      final eligibility =
          await resolveLinuxEligibility?.call() ?? HdrEligibility.unsupported;
      return linuxHdrFormats(
        path,
        gpuNextRenderer: eligibility.eligible,
        dolbyVisionVerified: dolbyVisionVerified,
      );
    }
    return isIOS ? iosHdrFormats(path) : macHdrFormats(path);
  } catch (e) {
    debugPrint('[DeviceProfile] Could not resolve the surface output path: $e');
    return nativeHdrFormats;
  }
}
