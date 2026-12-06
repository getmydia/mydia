/// The mpv video surface: mpv's gpu-next output in a platform view (macOS,
/// iOS) or in a host window behind the Flutter window (Windows), with
/// Flutter's subtitles and chrome over it.
///
/// `PlayerScreen` builds this instead of media_kit's `Video` when the
/// playback's [VideoOutputPath] is [VideoOutputPath.surface]. Every other
/// platform, and these on the texture path, keeps `Video`.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit/media_kit.dart';

import '../../../core/cache/fetch_log.dart';
import '../../../core/player/device_profile.dart';
import '../../../core/player/device_profile_provider.dart';
import '../../../core/player/mac_video_output.dart';
import '../../../core/player/mpv_surface_channel.dart';
import '../../../core/player/subtitle_size.dart';
import '../../../core/player/surface_attach_options.dart';
import '../../../core/player/video_scaling.dart';
import '../../../core/settings/settings_providers.dart';
import '../../../core/update/update_provider.dart';
import '../video_controls/chrome_subtitle_lift.dart';
import 'mydia_subtitle_view.dart';
import 'surface_subtitle_lift.dart';

/// How long the platform view may take to appear before the surface counts
/// as failed. Creating one is a single round trip to AppKit, so reaching
/// this means the plugin is missing, not slow.
const _viewCreationTimeout = Duration(seconds: 5);

/// How long a detach waits for the plugin's reply.
///
/// The plugin runs every call on one serial queue, so the reply can sit
/// behind an `awaitVideoOutput` still polling (up to 2 seconds) before the
/// detach's own `current-vo` poll (up to 3 seconds) even starts. 7 seconds
/// is that 2 + 3 plus slack for the writes around them. Expiring sooner
/// would let the caller dispose the player, freeing the mpv handle, while
/// the queue is still reading properties of it. Past this bound the queue
/// is stuck on an mpv core that stopped answering; the plugin keeps the
/// host views alive, so the player may still be disposed.
const _detachReplyTimeout = Duration(seconds: 7);

/// How long the attach writes may take. They are a handful of option
/// writes; no reply by then means the plugin's queue is stuck, and the
/// playback goes to the texture instead of waiting on it.
const _attachReplyTimeout = Duration(seconds: 5);

/// The error code the plugins give an attach that mpv refused: a write of
/// `wid`, `vid` or (on Windows) any attach option failed.
const surfaceAttachRefusedCode = 'attach-failed';

/// What [MpvSurfaceBinding.attach] came to.
enum SurfaceAttach {
  /// The output is in the surface.
  attached,

  /// mpv refused an attach write ([surfaceAttachRefusedCode]): this libmpv
  /// cannot run the surface as configured.
  refused,

  /// The surface could not be used this time, for a reason that says
  /// nothing about the libmpv: the platform view never appeared, the plugin
  /// did not reply in time, was unavailable, or failed outside mpv (the
  /// Windows host window, for one).
  unavailable,

  /// [MpvSurfaceBinding.detach] ran first.
  cancelled,
}

/// Whether a failed attach is recorded against the app version, so later
/// playbacks take the texture path until an update.
///
/// Only a refusal on Windows, where the plugin refuses on any attach option
/// mpv rejects and the next playback would be refused the same way. On
/// macOS and iOS a refused attach costs this playback only. Every other
/// outcome may be transient (a minimized window, a busy queue), so it never
/// records.
bool surfaceAttachFailureRecords(
  SurfaceAttach outcome,
  TargetPlatform platform,
) => outcome == SurfaceAttach.refused && platform == TargetPlatform.windows;

/// The surface's hold on one [Player]: its platform view, its handle while
/// attached, and the panscan it last sent.
///
/// One per player. The view is keyed globally so it survives the screen
/// moving it from the loading layout to the playing one: a new view would
/// be a new `NSView`, and the old one leaving its window detaches the
/// output.
class MpvSurfaceBinding {
  MpvSurfaceBinding({required this.player, required this.surface}) {
    // Without a platform view there is nothing to wait for: the plugin
    // ignores the view id. Completed here, not when the surface widget is
    // built, so an attach whose widget is not on screen (a minimized
    // window, the cast placeholder) does not wait for a view that never
    // comes.
    if (!surfaceUsesPlatformView(defaultTargetPlatform)) _viewId.complete(0);
  }

  final Player player;
  final MpvSurface surface;

  final viewKey = GlobalKey(debugLabel: 'mpv-surface');
  final subtitles = MydiaSubtitleViewController();

  final _viewId = Completer<int>();
  final _cancelled = Completer<void>();
  int? _handle;
  VideoScaling? _scaling;
  Future<void>? _detaching;

  /// The `target-colorspace-hint` mpv has: the attach options' until the
  /// source's gamma is known.
  String _colorspaceHint = surfaceAttachOptions()
      .firstWhere((o) => o.$1 == 'target-colorspace-hint')
      .$2;
  StreamSubscription<VideoParams>? _videoParams;

  void _onViewCreated(int id) {
    if (!_viewId.isCompleted) _viewId.complete(id);
  }

  /// Waits for the platform view and the player's handle, then attaches.
  /// Anything but [SurfaceAttach.attached] means the surface cannot be used
  /// for this playback; [surfaceAttachFailureRecords] says whether for
  /// longer.
  Future<SurfaceAttach> attach() async {
    final int viewId;
    final int handle;
    try {
      final view = await _unlessCancelled(_viewId.future)
          .timeout(_viewCreationTimeout);
      if (view == null) return SurfaceAttach.cancelled;
      viewId = view;
      final resolved = await _unlessCancelled(player.handle);
      if (resolved == null) return SurfaceAttach.cancelled;
      handle = resolved;
    } on TimeoutException {
      debugPrint('[MpvSurface] platform view never appeared');
      return SurfaceAttach.unavailable;
    }
    if (_cancelled.isCompleted) return SurfaceAttach.cancelled;
    // Before the call, so a detach racing this attach still detaches it:
    // the plugin runs both on one serial queue, in the order they arrive.
    _handle = handle;
    try {
      await surface.attach(handle, viewId).timeout(_attachReplyTimeout);
    } on PlatformException catch (e) {
      debugPrint('[MpvSurface] attach failed: ${e.code} ${e.message}');
      return e.code == surfaceAttachRefusedCode
          ? SurfaceAttach.refused
          : SurfaceAttach.unavailable;
    } on MissingPluginException {
      debugPrint('[MpvSurface] no native surface plugin on this platform');
      return SurfaceAttach.unavailable;
    } on TimeoutException {
      // The caller's teardown detaches whatever the writes got to.
      debugPrint(
        '[MpvSurface] attach got no reply within '
        '${_attachReplyTimeout.inSeconds}s',
      );
      return SurfaceAttach.unavailable;
    }
    // A detach sent while the attach was in flight is already queued behind
    // it: nothing more may go to a handle on its way out.
    if (_cancelled.isCompleted) return SurfaceAttach.cancelled;
    final scaling = _scaling;
    if (scaling != null) await _sendScaling(handle, scaling);
    if (_cancelled.isCompleted) return SurfaceAttach.cancelled;
    _followColorspace(handle);
    return SurfaceAttach.attached;
  }

  /// Turns `target-colorspace-hint` on for an HDR source and off for SDR,
  /// as the source's gamma becomes known or changes. See [colorspaceHintFor].
  void _followColorspace(int handle) {
    void apply(VideoParams params) {
      final hint = colorspaceHintFor(params.gamma);
      if (hint == null || hint == _colorspaceHint || _cancelled.isCompleted) {
        return;
      }
      _colorspaceHint = hint;
      unawaited(_sendOption(handle, 'target-colorspace-hint', hint));
    }

    _videoParams = player.stream.videoParams.listen(apply);
    apply(player.state.videoParams);
  }

  /// [future]'s value, or null once [detach] has run.
  Future<T?> _unlessCancelled<T extends Object>(Future<T> future) =>
      Future.any<T?>([future, _cancelled.future.then((_) => null)]);

  /// How mpv's output came up. Call once the source's tracks are known.
  ///
  /// A check that could not run reads as [VideoOutputStart.timedOut]: it says
  /// nothing about whether gpu-next works on this Mac.
  Future<VideoOutputStart> awaitVideoOutput() async {
    final handle = _handle;
    if (handle == null) return VideoOutputStart.timedOut;
    try {
      return await surface.awaitVideoOutput(handle);
    } on PlatformException catch (e) {
      debugPrint('[MpvSurface] start check failed: ${e.code} ${e.message}');
      return VideoOutputStart.timedOut;
    }
  }

  /// Sends `panscan` for [scaling] now, or on attach.
  void applyScaling(VideoScaling scaling) {
    if (scaling == _scaling) return;
    _scaling = scaling;
    final handle = _handle;
    if (handle != null && !_cancelled.isCompleted) {
      unawaited(_sendScaling(handle, scaling));
    }
  }

  Future<void> _sendScaling(int handle, VideoScaling scaling) =>
      _sendOption(handle, 'panscan', panscanFor(scaling));

  Future<void> _sendOption(int handle, String name, String value) async {
    try {
      await surface.setOption(handle, name, value);
    } on PlatformException catch (e) {
      debugPrint('[MpvSurface] $name failed: ${e.code} ${e.message}');
    }
  }

  /// Takes the output out of the view. Completes before the player may be
  /// disposed, within [_detachReplyTimeout], and never throws. Idempotent.
  Future<void> detach() => _detaching ??= _detach();

  Future<void> _detach() async {
    if (!_cancelled.isCompleted) _cancelled.complete();
    unawaited(_videoParams?.cancel());
    _videoParams = null;
    final handle = _handle;
    if (handle == null) return;
    try {
      await surface.detach(handle).timeout(_detachReplyTimeout);
    } on TimeoutException {
      debugPrint(
        '[MpvSurface] detach got no reply within '
        '${_detachReplyTimeout.inSeconds}s; disposing anyway',
      );
    } catch (e) {
      debugPrint('[MpvSurface] detach failed: $e');
    }
  }
}

/// The surface and what Flutter draws over it.
///
/// With [chrome] null (while loading) it is the bare view under [overlay].
class PlayerVideoSurface extends StatefulWidget {
  const PlayerVideoSurface({
    super.key,
    required this.binding,
    required this.scaling,
    required this.subtitleSize,
    this.chrome,
    this.overlay,
  });

  final MpvSurfaceBinding binding;
  final VideoScaling scaling;
  final SubtitleSize subtitleSize;
  final Widget Function(Player player, SubtitleLift lift)? chrome;
  final Widget? overlay;

  @override
  State<PlayerVideoSurface> createState() => _PlayerVideoSurfaceState();
}

class _PlayerVideoSurfaceState extends State<PlayerVideoSurface> {
  Size _box = Size.zero;

  @override
  void initState() {
    super.initState();
    widget.binding.applyScaling(widget.scaling);
  }

  @override
  void didUpdateWidget(PlayerVideoSurface old) {
    super.didUpdateWidget(old);
    widget.binding.applyScaling(widget.scaling);
  }

  @override
  Widget build(BuildContext context) {
    final binding = widget.binding;
    final player = binding.player;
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
            // On Windows mpv draws behind the Flutter window, which shows
            // through wherever Flutter paints nothing.
            if (!surfaceUsesPlatformView(defaultTargetPlatform))
              const ColoredBox(color: Color(0x00000000))
            else
              ColoredBox(
                color: const Color(0xFF000000),
                child: defaultTargetPlatform == TargetPlatform.iOS
                    ? UiKitView(
                        key: binding.viewKey,
                        viewType: mpvSurfaceViewType,
                        creationParamsCodec: const StandardMessageCodec(),
                        onPlatformViewCreated: binding._onViewCreated,
                      )
                    : AppKitView(
                        key: binding.viewKey,
                        viewType: mpvSurfaceViewType,
                        creationParamsCodec: const StandardMessageCodec(),
                        onPlatformViewCreated: binding._onViewCreated,
                      ),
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
                    controller: binding.subtitles,
                  ),
                ),
              Positioned.fill(
                child: chrome(
                  player,
                  SurfaceSubtitleLift(
                    player: player,
                    subtitles: binding.subtitles,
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
/// [resolveVideoOutputChoice], shared with the device profile.
Future<VideoOutputChoice> resolveSurfaceVideoOutput(WidgetRef ref) async {
  if (!supportsMpvSurface(
    platform: defaultTargetPlatform,
    isWeb: kIsWeb,
    iosMajorVersion: currentIosMajorVersion(),
  )) {
    return (path: VideoOutputPath.texture, failedEarlier: false);
  }
  final settings = ref.read(coreSettingsServiceProvider);
  final readVersion = ref.read(installedVersionReaderProvider);
  return resolveVideoOutputChoice(
    readLegacyHatch: settings.getLegacyVideoOutput,
    readFailedVersion: settings.getSurfaceFailedVersion,
    appVersion: await readInstalledVersion(readVersion),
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
  final version = await readInstalledVersion(readVersion);
  if (version.isNotEmpty) {
    try {
      await settings.setSurfaceFailedVersion(version);
    } catch (e) {
      debugPrint('[MpvSurface] Could not record the failure: $e');
    }
  }
  await syncSurfaceProfileHdrFormats(
    DeviceProfileHolder.instance,
    VideoOutputPath.texture,
    fetchLog,
  );
}
