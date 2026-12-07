/// Whether this machine can host the HDR surface, asked once per session.
library;

import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform, kIsWeb;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart';

/// media_kit_hdr's probe, shared by the device profile, the output decision,
/// the failure record, the legacy setting and the stats panel's Why row, so
/// the HDR claim and the output that renders it cannot disagree.
///
/// Asked on Linux only, the one platform whose answer depends on the machine
/// (Wayland, colour management, 10-bit EGL, the gpu-next render API). macOS,
/// iOS and Windows decide from the platform and iOS version
/// ([supportsMpvSurface]) and read nothing from this, so it answers
/// [HdrEligibility.unsupported] there without a channel call.
///
/// Not auto-dispose: the answer is kept for the life of the app, so every
/// playback and the profile agree. A desktop change that alters it (a
/// compositor gaining colour management, a session moving off X11) takes
/// effect at the next launch. Turning HDR on or off does not change it: the
/// plugin retags an attached surface instead.
///
/// Never completes with an error: [hdrSurfaceEligibility] answers
/// [HdrEligibility.unsupported] for a missing or failing plugin, and a
/// profile left unset would block playback.
final surfaceEligibilityProvider = FutureProvider<HdrEligibility>((ref) async {
  if (kIsWeb || defaultTargetPlatform != TargetPlatform.linux) {
    return HdrEligibility.unsupported;
  }
  return hdrSurfaceEligibility();
});
