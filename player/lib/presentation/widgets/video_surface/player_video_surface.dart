/// Mydia's frame around media_kit_hdr's video surface: [HdrVideo], then
/// Mydia's subtitles, then the chrome. The surface itself (the platform view
/// on macOS and iOS, the host window on Windows, the Wayland subsurface on
/// Linux) and its controller live in the package; see its README.
///
/// `PlayerScreen` builds this instead of media_kit's `Video` when the
/// playback's [VideoOutputPath] is [VideoOutputPath.surface]. Every other
/// platform, and these on the texture path, keeps `Video`.
library;

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart';

import '../../../core/cache/fetch_log.dart';
import '../../../core/player/device_profile.dart';
import '../../../core/player/device_profile_provider.dart';
import '../../../core/player/subtitle_size.dart';
import '../../../core/player/surface_eligibility.dart';
import '../../../core/player/video_output.dart';
import '../../../core/player/video_scaling.dart';
import '../../../core/settings/settings_providers.dart';
import '../../../core/update/update_provider.dart';
import '../video_controls/chrome_subtitle_lift.dart';
import 'mydia_subtitle_view.dart';
import 'surface_subtitle_lift.dart';

/// Whether a failed attach is recorded against the app version, so later
/// playbacks take the texture path until an update.
///
/// Only a refusal on Windows or Linux. Windows refuses on any attach option
/// mpv rejects, and the Linux plugin when it cannot build the subsurface,
/// its 10-bit EGL surface or the gpu-next render context; the next playback
/// would be refused the same way. On macOS and iOS a refused attach costs
/// this playback only. Every other outcome may be transient (a minimized
/// window, a busy queue, a surface the Linux plugin lost during the attach),
/// so it never records.
bool surfaceAttachFailureRecords(
  HdrAttachResult outcome,
  TargetPlatform platform,
) =>
    outcome == HdrAttachResult.refused &&
    (platform == TargetPlatform.windows || platform == TargetPlatform.linux);

/// The surface's fit for [scaling]: the same picture media_kit's `Video`
/// draws with [VideoScaling.boxFit].
HdrVideoFit hdrVideoFitFor(VideoScaling scaling) => switch (scaling) {
  VideoScaling.fit => HdrVideoFit.contain,
  VideoScaling.fill => HdrVideoFit.cover,
};

/// The surface and what Flutter draws over it.
///
/// With [chrome] null (while loading) it is the bare surface under
/// [overlay].
///
/// [HdrVideo]'s own wakelock and background pause are off: the screen's
/// `PlaybackSessionPolicy` applies both, for every output.
class PlayerVideoSurface extends StatefulWidget {
  const PlayerVideoSurface({
    super.key,
    required this.controller,
    required this.scaling,
    required this.subtitleSize,
    this.chrome,
    this.overlay,
  });

  final HdrVideoController controller;
  final VideoScaling scaling;
  final SubtitleSize subtitleSize;
  final Widget Function(Player player, SubtitleLift lift)? chrome;
  final Widget? overlay;

  @override
  State<PlayerVideoSurface> createState() => _PlayerVideoSurfaceState();
}

class _PlayerVideoSurfaceState extends State<PlayerVideoSurface> {
  Size _box = Size.zero;
  final _subtitles = MydiaSubtitleViewController();

  @override
  Widget build(BuildContext context) {
    final controller = widget.controller;
    final player = controller.player;
    final chrome = widget.chrome;
    final overlay = widget.overlay;
    return LayoutBuilder(
      builder: (context, constraints) {
        _box = constraints.biggest;
        final subtitles = subtitleViewConfigurationFor(
          constraints.biggest,
          widget.subtitleSize,
        );
        return Stack(
          fit: StackFit.expand,
          children: [
            HdrVideo(
              controller: controller,
              fit: hdrVideoFitFor(widget.scaling),
              wakelock: false,
              pauseUponEnteringBackgroundMode: false,
            ),
            if (chrome != null) ...[
              // The same condition media_kit's `Video` puts on its
              // `SubtitleView`: with libass, mpv draws text subtitles itself.
              if (subtitles.visible &&
                  !(player.platform?.configuration.libass ?? false))
                Positioned.fill(
                  child: MydiaSubtitleView(
                    player: player,
                    configuration: subtitles,
                    controller: _subtitles,
                  ),
                ),
              Positioned.fill(
                child: chrome(
                  player,
                  SurfaceSubtitleLift(
                    player: player,
                    subtitles: _subtitles,
                    box: () => _box,
                    scaling: widget.scaling,
                  ),
                ),
              ),
            ],
            if (overlay != null) Positioned.fill(child: overlay),
          ],
        );
      },
    );
  }
}

/// Decides the output for a playback that is about to start.
///
/// Reads from storage rather than through the hatch's provider, which is
/// auto-dispose and has no listener here. The decision itself is
/// [resolveVideoOutputChoice], shared with the device profile. Linux asks
/// the plugin's probe ([surfaceEligibilityProvider]) first.
///
/// Takes its reads before any await, so it is safe from a `State` that may
/// unmount meanwhile.
Future<VideoOutputChoice> resolveSurfaceVideoOutput(WidgetRef ref) async {
  final settings = ref.read(coreSettingsServiceProvider);
  final readVersion = ref.read(installedVersionReaderProvider);
  final eligibility = ref.read(surfaceEligibilityProvider.future);
  final linux = defaultTargetPlatform == TargetPlatform.linux
      ? await eligibility
      : HdrEligibility.unsupported;
  if (!supportsMpvSurface(
    platform: defaultTargetPlatform,
    isWeb: kIsWeb,
    iosMajorVersion: currentIosMajorVersion(),
    linux: linux,
  )) {
    return (path: VideoOutputPath.texture, failedEarlier: false);
  }
  return resolveVideoOutputChoice(
    readLegacyHatch: settings.getLegacyVideoOutput,
    readFailedVersion: settings.getSurfaceFailedVersion,
    appVersion: await readInstalledVersion(readVersion),
    linux: linux,
  );
}

/// Points the device profile's HDR claim at [path], the output this
/// playback now uses, without recording anything: a texture fallback that
/// costs this playback only, or a surface that started after one. Later
/// negotiations in this session then claim what the output renders.
///
/// Takes its reads before any await, like [recordSurfaceFailure].
Future<void> syncSurfaceProfileOutput(
  WidgetRef ref,
  VideoOutputPath path,
) async {
  final fetchLog = ref.read(fetchLogProvider);
  final eligibility = ref.read(surfaceEligibilityProvider.future);
  await syncSurfaceProfileHdrFormats(
    DeviceProfileHolder.instance,
    path,
    fetchLog,
    gpuNextRenderer: (await eligibility).eligible,
  );
}

/// Records that the surface failed to start on the running app version, so
/// later playbacks take the texture path until an update.
///
/// Takes its reads before any await, so it is safe from a `State` that may
/// unmount meanwhile. The version is the one Diagnostics compares against.
Future<void> recordSurfaceFailure(WidgetRef ref) async {
  final settings = ref.read(coreSettingsServiceProvider);
  final readVersion = ref.read(installedVersionReaderProvider);
  final fetchLog = ref.read(fetchLogProvider);
  final eligibility = ref.read(surfaceEligibilityProvider.future);
  final version = await readInstalledVersion(readVersion);
  if (version.isNotEmpty) {
    try {
      await settings.setSurfaceFailedVersion(version);
    } catch (e) {
      debugPrint('[PlayerVideoSurface] Could not record the failure: $e');
    }
  }
  await syncSurfaceProfileHdrFormats(
    DeviceProfileHolder.instance,
    VideoOutputPath.texture,
    fetchLog,
    gpuNextRenderer: (await eligibility).eligible,
  );
}
