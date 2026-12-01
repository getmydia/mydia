/// The HDR formats macOS and iOS claim, from the output path resolved when the
/// device profile is detected.
///
/// The server direct-plays an HDR file only to a client sharing a token with
/// it (see `hdr_claims.dart`), so the claim must match what the output can
/// show: the mpv gpu-next surface reaches the display's HDR range and the
/// texture does not.
///
/// The profile resolves the path at startup, and [syncAppleProfileHdrFormats]
/// updates [DeviceProfileHolder.instance] whenever the active Apple output
/// path changes mid-session (the viewer toggles the legacy output hatch in
/// Diagnostics, or the surface fails to start on this app version). That keeps
/// the server's `dolby_vision` claim aligned with the output each playback
/// actually uses, so a texture playback is never sent Dolby Vision it cannot
/// render.
library;

import 'package:flutter/foundation.dart' show debugPrint;

import 'hdr_claims.dart';
import 'mac_video_output.dart';

/// Whether Dolby Vision has been checked on real macOS hardware through the
/// surface. Ships false: flip it only after that check, never on reasoning.
const bool macDolbyVisionVerified = false;

/// Whether Dolby Vision has been checked on real iOS hardware through the
/// surface. Verified on physical iPhone hardware (Dolby Vision Profile 5 RPU
/// applied via libplacebo + MoltenVK on CAMetalLayer EDR).
const bool iosDolbyVisionVerified = true;

/// The `hdrFormats` macOS sends for [path].
///
/// The texture claims what it always has ([nativeHdrFormats]). The surface
/// adds `dolby_vision`, first, only when [dolbyVisionVerified].
List<String> macHdrFormats(
  VideoOutputPath path, {
  bool dolbyVisionVerified = macDolbyVisionVerified,
}) {
  return switch (path) {
    VideoOutputPath.texture => nativeHdrFormats,
    VideoOutputPath.surface => [
      if (dolbyVisionVerified) 'dolby_vision',
      ...nativeHdrFormats,
    ],
  };
}

/// The `hdrFormats` iOS sends for [path].
///
/// The texture claims what it always has ([nativeHdrFormats]). The surface
/// adds `dolby_vision`, first, only when [dolbyVisionVerified].
List<String> iosHdrFormats(
  VideoOutputPath path, {
  bool dolbyVisionVerified = iosDolbyVisionVerified,
}) {
  return switch (path) {
    VideoOutputPath.texture => nativeHdrFormats,
    VideoOutputPath.surface => [
      if (dolbyVisionVerified) 'dolby_vision',
      ...nativeHdrFormats,
    ],
  };
}

/// The HDR claim for a native profile: [macHdrFormats] on macOS,
/// [iosHdrFormats] on iOS, resolving the path with [resolvePath], and
/// [nativeHdrFormats] anywhere else.
///
/// A resolver that throws falls back to [nativeHdrFormats]. Without a
/// [resolvePath] macOS and iOS claim the texture's list, which is what they
/// claimed before the surface existed.
Future<List<String>> nativeProfileHdrFormats({
  required bool isMacOS,
  bool isIOS = false,
  Future<VideoOutputPath> Function()? resolvePath,
}) async {
  if (!isMacOS && !isIOS) return nativeHdrFormats;
  // Never throws: profile detection is fire-and-forget, and a throw here
  // would leave Apple platforms with no profile at all.
  try {
    final path = await resolvePath?.call() ?? VideoOutputPath.texture;
    return isIOS ? iosHdrFormats(path) : macHdrFormats(path);
  } catch (e) {
    debugPrint('[DeviceProfile] Could not resolve the Apple output path: $e');
    return nativeHdrFormats;
  }
}
