/// The Dart side of `MpvSurfacePlugin`: `macos/Runner/MpvSurface/` on macOS,
/// `ios/Runner/MpvSurface/` on iOS, `windows/runner/mpv_surface/` on Windows
/// and `linux/runner/mpv_surface/` on Linux.
library;

import 'dart:async';

import 'package:flutter/foundation.dart'
    show
        TargetPlatform,
        debugPrint,
        defaultTargetPlatform,
        kIsWeb,
        visibleForTesting;
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'surface_attach_options.dart';

/// The platform view type the plugin registers.
const mpvSurfaceViewType = 'mydia/mpv-surface';

/// Whether the surface on [platform] is a Flutter platform view.
///
/// False on Windows, where mpv draws into a host window behind the
/// transparent Flutter window, and on Linux, where it draws into a Wayland
/// subsurface under the Flutter view: there is no view, and the plugin
/// ignores the attach's `viewId` (sent as 0).
bool surfaceUsesPlatformView(TargetPlatform platform) =>
    platform != TargetPlatform.windows && platform != TargetPlatform.linux;

/// What the host window's screen offers, as the plugin reports it.
///
/// macOS and iOS fill the EDR fields; Linux fills [hdr] and the output's
/// colour description instead and leaves the headroom at 1.
class DisplayInfo {
  const DisplayInfo({
    required this.edrHeadroom,
    required this.potentialHeadroom,
    required this.screenName,
    this.hdr = false,
    this.transfer,
    this.primaries,
    this.maxLuminance,
    this.referenceLuminance,
  });

  /// How far above SDR white the screen can draw right now. 1 means no
  /// headroom.
  final double edrHeadroom;

  /// The most headroom the screen can ever offer.
  final double potentialHeadroom;
  final String screenName;

  /// Linux: whether the output is in HDR mode (a PQ description).
  final bool hdr;

  /// Linux: the output's transfer function, as the plugin names it (`pq`,
  /// `hlg`, `srgb`, ...).
  final String? transfer;

  /// Linux: the output's primaries, as the plugin names them (`bt2020`,
  /// `srgb`, ...).
  final String? primaries;

  /// Linux: the panel's peak in nits, or the description's when the
  /// compositor does not know the panel's.
  final double? maxLuminance;

  /// Linux: the output's reference (SDR white) luminance in nits.
  final double? referenceLuminance;

  static DisplayInfo fromMap(Map<Object?, Object?> map) => DisplayInfo(
    edrHeadroom: (map['edrHeadroom'] as num?)?.toDouble() ?? 1,
    potentialHeadroom: (map['potentialHeadroom'] as num?)?.toDouble() ?? 1,
    screenName: map['screenName'] as String? ?? '',
    hdr: map['hdr'] == true,
    transfer: map['transfer'] as String?,
    primaries: map['primaries'] as String?,
    maxLuminance: (map['maxLuminance'] as num?)?.toDouble(),
    referenceLuminance: (map['referenceLuminance'] as num?)?.toDouble(),
  );
}

/// The colour target the Linux plugin last applied to a surface: mpv's
/// `target-prim`, `target-trc` and `target-peak`, and whether the Wayland
/// surface carries a matching colour description.
///
/// The render API does not expose `video-target-params`, so this is the
/// output side of the stats panel's Color row on Linux.
class AppliedTarget {
  const AppliedTarget({
    required this.primaries,
    required this.transfer,
    required this.peak,
    required this.tagged,
  });

  /// `target-prim` as set, in mpv's spelling (`bt.2020`); `auto` while mpv
  /// picks the target itself.
  final String primaries;

  /// `target-trc` as set, in mpv's spelling (`pq`); `auto` while mpv picks
  /// the target itself.
  final String transfer;

  /// `target-peak` in nits, or null while it is `auto`.
  final double? peak;

  /// Whether the surface carries a colour description.
  final bool tagged;

  static AppliedTarget fromMap(Map<Object?, Object?> map) => AppliedTarget(
    primaries: map['primaries'] as String? ?? 'auto',
    transfer: map['transfer'] as String? ?? 'auto',
    peak: (map['peak'] as num?)?.toDouble(),
    tagged: map['tagged'] == true,
  );
}

/// Why the Linux plugin cannot take the surface.
enum SurfaceIneligibleReason {
  /// The session is not Wayland.
  notWayland,

  /// The compositor has no colour-management protocol.
  noColorManagement,

  /// EGL cannot create a 10-bit surface.
  no10BitEgl;

  static SurfaceIneligibleReason? parse(Object? name) => switch (name) {
    'notWayland' => notWayland,
    'noColorManagement' => noColorManagement,
    'no10BitEgl' => no10BitEgl,
    _ => null,
  };
}

/// What the Linux plugin's probe found: whether the surface can run here, and
/// whether the bundled libmpv has the gpu-next render API.
class SurfaceEligibility {
  const SurfaceEligibility({
    required this.surface,
    required this.gpuNextRenderer,
    this.reason,
  });

  final bool surface;
  final bool gpuNextRenderer;
  final SurfaceIneligibleReason? reason;

  /// No plugin, or a plugin that failed: neither the surface nor gpu-next.
  static const none = SurfaceEligibility(
    surface: false,
    gpuNextRenderer: false,
  );

  static SurfaceEligibility fromMap(Map<Object?, Object?> map) =>
      SurfaceEligibility(
        surface: map['surface'] == true,
        gpuNextRenderer: map['gpuNextRenderer'] == true,
        reason: SurfaceIneligibleReason.parse(map['reason']),
      );
}

/// What [MpvSurface.awaitVideoOutput] found.
enum VideoOutputStart {
  /// `current-vo` is set, or the source has no video.
  started,

  /// mpv rejected the video output: it deselected the video track (`vid`
  /// reads `no`, or no video entry in `track-list` is selected). This is
  /// what a gpu-next that cannot run on this Mac looks like.
  failed,

  /// Neither within 2 seconds: the output may only be slow to start.
  timedOut,

  /// The Linux plugin lost the output (its render thread failed a swap or
  /// lost its EGL context) and has already torn it down. The channel never
  /// answers this; [MpvSurfaceBinding] does, once the plugin's `surfaceLost`
  /// for its handle has arrived. Not a failure of this app version.
  lost,
}

/// Puts an mpv player's video output into a platform view (macOS, iOS), a
/// host window behind the Flutter window (Windows) or a Wayland subsurface
/// under the Flutter view (Linux), and takes it out.
///
/// On macOS every call reaches mpv on the plugin's own serial queue, never on
/// the main thread: mpv's mac output does `DispatchQueue.main.sync` while it
/// is created and destroyed. The Linux plugin runs on GTK's main loop.
abstract interface class MpvSurface {
  /// macOS and iOS: writes `wid` (the view [viewId]), [surfaceAttachOptions],
  /// then `vid=auto`. Windows: the same into its host window, with [viewId]
  /// 0. Linux: [viewId] is 0, and the plugin writes the options, then
  /// creates the subsurface at [rect] (the box's global rect in logical
  /// pixels, scaled by [devicePixelRatio]) and a gpu-next render context on
  /// it, then writes `vid=auto`. Returns once the writes are done, before
  /// the output exists.
  ///
  /// Throws a [PlatformException] (`attach-failed`) when mpv or the
  /// compositor refuses: on macOS only `wid` or `vid` (a refused option is
  /// logged), on Windows any write, the first refusal stopping the sequence.
  /// `wid` may already be set, so the caller still detaches. Windows throws
  /// `host-failed` when it could not create the host window, and Linux
  /// `window-gone` when the window has already been destroyed: failures
  /// outside mpv that say nothing about this machine's surface.
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
  });

  /// Linux only: moves and resizes the subsurface to [rect], the box's
  /// global rect in logical pixels, scaled by [devicePixelRatio]. A handle
  /// with no live surface is ignored.
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio);

  /// How the output came up after `vid=auto`, checked for up to 2 seconds.
  /// [VideoOutputStart.started] at once for a source whose listed tracks
  /// include no video; [VideoOutputStart.timedOut] when mpv has listed no
  /// tracks by then.
  Future<VideoOutputStart> awaitVideoOutput(int handle);

  /// Writes an mpv option on an attached surface. The Linux plugin ignores
  /// a handle with no live surface (never attached, detached, or lost) and
  /// leaves mpv alone.
  Future<void> setOption(int handle, String name, String value);

  /// Sets `vid=no` and waits, up to 3 seconds, for the output to go. Must
  /// complete before the player is disposed. When the output does not go,
  /// the plugin keeps the host view alive for good, so disposing the player
  /// afterwards is still safe. The Linux plugin leaves mpv alone for a
  /// handle with no live surface (never attached, or lost).
  Future<void> detach(int handle);

  /// What the Linux plugin's probe found. [SurfaceEligibility.none] when the
  /// plugin is absent or fails.
  Future<SurfaceEligibility> eligibility();

  /// Linux: the colour target the plugin last applied to [handle]'s surface.
  /// Null when the plugin is absent or fails.
  Future<AppliedTarget?> appliedTarget(int handle);

  /// The host window's screen, on every change of screen or headroom.
  Stream<DisplayInfo> get display;

  /// Linux: the handles whose surface the plugin lost and tore down.
  Stream<int> get surfaceLost;
}

/// [MpvSurface] over the plugin's method and event channels.
class MpvSurfaceChannel implements MpvSurface {
  const MpvSurfaceChannel() : _attachOptions = null;

  /// Sends [options] with every attach instead of [surfaceAttachOptions]:
  /// how the Windows integration test makes the plugin refuse one.
  @visibleForTesting
  const MpvSurfaceChannel.withAttachOptions(List<(String, String)> options)
    : _attachOptions = options;

  final List<(String, String)>? _attachOptions;

  static const _methods = MethodChannel('mydia/mpv-surface');
  static const _display = EventChannel('mydia/mpv-surface/display');

  /// One subscription to the plugin's event channel, shared by [display]
  /// and [surfaceLost]: each `receiveBroadcastStream` call installs its own
  /// handler on the channel, so a second one would take the first's events
  /// and its cancel would stop the plugin sending to both.
  static final StreamController<Map<Object?, Object?>> _events =
      StreamController<Map<Object?, Object?>>.broadcast(
        onListen: _listenToPlugin,
        onCancel: _cancelPlugin,
      );
  // Cancelled by _cancelPlugin, when the last listener of _events goes.
  // ignore: cancel_subscriptions
  static StreamSubscription<Object?>? _pluginSubscription;

  /// The newest display event while the channel is listened to. The plugin
  /// replays its description only when the channel's first listener
  /// arrives, so a [display] listener that joins while [surfaceLost] (or
  /// another [display]) keeps the channel open gets this one first.
  static Map<Object?, Object?>? _lastDisplay;

  static void _listenToPlugin() {
    _pluginSubscription = _display.receiveBroadcastStream().listen((raw) {
      final event = raw as Map<Object?, Object?>;
      if (event['event'] == null) _lastDisplay = event;
      _events.add(event);
    }, onError: _events.addError);
  }

  static Future<void> _cancelPlugin() async {
    final subscription = _pluginSubscription;
    _pluginSubscription = null;
    _lastDisplay = null;
    await subscription?.cancel();
  }

  static List<double> _rectArg(Rect rect) => [
    rect.left,
    rect.top,
    rect.width,
    rect.height,
  ];

  @override
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
  }) => _methods.invokeMethod<void>('attach', {
    'handle': handle,
    'viewId': viewId,
    'options': [
      for (final (name, value) in _attachOptions ?? surfaceAttachOptions())
        [name, value],
    ],
    if (rect != null) 'rect': _rectArg(rect),
    'devicePixelRatio': ?devicePixelRatio,
  });

  @override
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio) =>
      _methods.invokeMethod<void>('setRect', {
        'handle': handle,
        'rect': _rectArg(rect),
        'devicePixelRatio': devicePixelRatio,
      });

  @override
  Future<VideoOutputStart> awaitVideoOutput(int handle) async {
    final result = await _methods.invokeMapMethod<String, Object?>(
      'awaitVideoOutput',
      {'handle': handle},
    );
    if (result?['started'] == true) return VideoOutputStart.started;
    if (result?['failed'] == true) return VideoOutputStart.failed;
    return VideoOutputStart.timedOut;
  }

  @override
  Future<void> setOption(int handle, String name, String value) =>
      _methods.invokeMethod<void>('setOption', {
        'handle': handle,
        'name': name,
        'value': value,
      });

  @override
  Future<void> detach(int handle) =>
      _methods.invokeMethod<void>('detach', {'handle': handle});

  @override
  Future<SurfaceEligibility> eligibility() async {
    try {
      final result = await _methods.invokeMapMethod<Object?, Object?>(
        'eligibility',
      );
      return result == null
          ? SurfaceEligibility.none
          : SurfaceEligibility.fromMap(result);
    } on MissingPluginException {
      return SurfaceEligibility.none;
    } on PlatformException catch (e) {
      debugPrint('[MpvSurface] eligibility probe failed: $e');
      return SurfaceEligibility.none;
    }
  }

  @override
  Future<AppliedTarget?> appliedTarget(int handle) async {
    try {
      final result = await _methods.invokeMapMethod<Object?, Object?>(
        'appliedTarget',
        {'handle': handle},
      );
      return result == null ? null : AppliedTarget.fromMap(result);
    } on MissingPluginException {
      return null;
    } on PlatformException catch (e) {
      debugPrint('[MpvSurface] appliedTarget failed: $e');
      return null;
    }
  }

  @override
  Stream<DisplayInfo> get display async* {
    final last = _lastDisplay;
    if (last != null) yield DisplayInfo.fromMap(last);
    yield* _events.stream
        .where((event) => event['event'] == null)
        .map(DisplayInfo.fromMap);
  }

  @override
  Stream<int> get surfaceLost => _events.stream
      .where((event) => event['event'] == 'surfaceLost')
      .map((event) => event['handle'])
      .where((handle) => handle is int)
      .cast<int>();
}

/// The Linux plugin's probe, asked once per session and shared by the device
/// profile, the output decision and the HDR claim. [SurfaceEligibility.none]
/// off Linux, without asking.
///
/// Never completes with an error: every reader (the device profile, the
/// output decision, the failure record, the legacy setting) would otherwise
/// skip its work, and a profile left unset blocks playback. Anything the
/// channel does not already map to [SurfaceEligibility.none] (a reply that
/// is not a map, say) lands there too.
final surfaceEligibilityProvider = FutureProvider<SurfaceEligibility>((
  ref,
) async {
  if (kIsWeb || defaultTargetPlatform != TargetPlatform.linux) {
    return SurfaceEligibility.none;
  }
  try {
    return await const MpvSurfaceChannel().eligibility();
  } catch (e) {
    debugPrint('[MpvSurface] eligibility probe threw: $e');
    return SurfaceEligibility.none;
  }
});
