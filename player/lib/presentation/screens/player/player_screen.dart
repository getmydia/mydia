import 'dart:async';

import 'package:flutter/foundation.dart'
    show defaultTargetPlatform, kIsWeb, listEquals;
import 'package:path_provider/path_provider.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart';
import 'package:media_kit_video/media_kit_video.dart';
import 'package:go_router/go_router.dart';

import '../../../core/app_menu/now_playing.dart';
import '../../../core/media_session/playing_source.dart';
import '../../../core/config/web_config.dart' show isInstanceHostedWeb;
import '../../../core/sources/cache/source_rules.dart';
import '../../../core/sources/files/smb_native.dart'
    show SmbNative, smbNativeProvider;
import '../../../core/cache/watcher_registry.dart';
import '../../../core/language/language_equivalents.dart';
import '../../../core/player/audio_language.dart';
import '../../../core/player/codec_support.dart';
import '../../../core/player/hls_engine.dart';
import '../../../core/player/media_start.dart';
import '../../../core/player/mpv_log_forwarder.dart';
import '../../../core/player/subtitle_cues.dart';
import '../../../core/player/subtitle_gap.dart';
import '../../../core/player/subtitle_size.dart';
import '../../../core/player/player_presentation_lease_controller.dart';
import '../../../core/player/progress_reporter.dart';
import '../../../core/player/progress_service.dart';
import '../../../core/player/subtitle_stream_index.dart';
import '../../../core/player/image_subtitle_sidecar.dart';
import '../../../core/player/subtitle_delay.dart';
import '../../../core/player/hdr_tonemap.dart';
import '../../../core/player/subtitle_render.dart';
import '../../../core/player/windowed_subtitle.dart';
import '../../../core/player/video_output_config.dart';
import '../../../core/player/video_output.dart';
import '../../../core/player/surface_eligibility.dart';
import '../../../core/player/video_scaling.dart';
import '../../../core/player/scrub_controller.dart';
import '../../../core/player/scrub_thumbnails.dart';
import '../../../core/player/thumbnail_service.dart';
import '../../../core/player/tracks_ready.dart';
import '../../../core/playback/isolated_fetches.dart';
import '../../../core/playback/loading_step.dart';
import '../../../core/playback/playback_progress_providers.dart';
import '../../../core/playback/local_playback_progress.dart' show progressKey;
import '../../../core/playback/playback_progress_store.dart';
import '../../../core/startup/startup_timeline.dart';
import '../../../core/utils/file_utils.dart' as file_utils;
import '../../../core/utils/web_lifecycle.dart' as web_lifecycle;
import '../../../core/player/fullscreen/fullscreen_controller.dart';
import '../../../core/player/fullscreen/fullscreen_failure.dart';
import '../../../core/player/fullscreen/fullscreen_report_signal.dart';
import '../../../core/player/fullscreen/fullscreen_session.dart';
import '../../../core/player/input_capabilities.dart';
import '../../../core/player/platform_features.dart';
import '../../../core/player/playback_error.dart';
import '../../../core/player/stream_timeline.dart';
import '../../../core/playback/candidates_from_graphql.dart'
    show kbpsFromBitsPerSecond;
import '../../../core/playback/adaptation_policy.dart';
import '../../../core/playback/adaptation_thresholds.dart';
import '../../../core/playback/frame_stats_sampler.dart';
import '../../../core/playback/health_sample.dart';
import '../../../core/playback/playback_monitor.dart';
import '../../../core/playback/quality_choice.dart';
import '../../../core/playback/seek_decision.dart';
import '../../../core/playback/source_switch_gate.dart';
import '../../../core/playback/playback_controller.dart';
import '../../../core/playback/playback_transport.dart';
import '../../../core/playback/link_path.dart';
import '../../../core/playback/playback_memory.dart';
import '../../../core/playback/playback_memory_providers.dart';
import '../../../core/playback/playback_plan.dart';
import '../../../core/playback/playback_planner.dart';
import '../../../core/playback/quality_display.dart';
import '../../../core/playback/local_playback_state.dart';
import '../../../core/cast/cast_backend.dart';
import '../../../core/cast/cast_providers.dart';
import '../../../core/cast/cast_session_manager.dart';
import '../../../core/cast/cast_target.dart';
import '../../../core/downloads/download_providers.dart';
import '../../../core/downloads/download_service.dart' show DownloadService;
import '../../../l10n/l10n.dart';
import '../../widgets/glass/osd_glass.dart';
import '../../widgets/resume_dialog.dart';
import '../../widgets/subtitle_track_selector.dart';
import '../../widgets/audio_track_selector.dart';
import '../../widgets/hls_quality_selector.dart';
import '../../widgets/gesture_controls.dart';
import '../../widgets/cast_actions.dart';
import '../../widgets/cast_device_picker.dart';
import '../../widgets/video_controls/cast_chrome_icon.dart';
import '../../widgets/video_controls/chrome_top_bar.dart';
import '../../widgets/video_controls/chrome_subtitle_lift.dart';
import '../../widgets/video_controls/custom_video_controls.dart';
import '../../widgets/video_surface/player_video_surface.dart';
import '../../widgets/video_controls/playback_chrome.dart';
import '../../widgets/video_controls/playback_title.dart';
import '../../widgets/video_controls/skip_segment_button.dart';
import '../../widgets/video_controls/chrome_bottom_bar.dart';
import '../../widgets/tap_to_play_overlay.dart';
import '../../widgets/video_controls/up_next_policy.dart';
import '../../widgets/video_controls/up_next_prompt.dart';
import '../../widgets/toast/toaster.dart';
import '../../../domain/models/audio_track.dart' as app_models_audio;
import '../../../domain/models/media_stream.dart';
import '../../../domain/models/quality_delivery_subtitle.dart';
import '../../../domain/models/quality_rung.dart';
import '../../../domain/models/subtitle_candidate.dart';
import '../../../domain/models/subtitle_track.dart' as app_models;
import '../../../domain/models/cast_device.dart';
import '../../../domain/sources/item.dart';
import '../../../domain/sources/playback_sequence.dart';
import '../../../domain/sources/source_error.dart';
import '../../../core/p2p/media_proxy.dart';
import '../../../core/p2p/media_proxy_factory.dart';
import '../../../core/player/player_exit_guard.dart';
import '../../../core/window/desktop_window.dart';
import '../../../core/window/player_window_sizer.dart';
import '../../../core/player/resume_plan.dart';
import '../../../core/remote/remote_control_intent.dart';
import '../../../core/remote/remote_target_controller.dart';
import '../../../native/lib.dart';
import '../../../core/connection/connection_summary.dart';
import '../../../core/p2p/p2p_service.dart';
import '../../../core/playback/stats/playback_stats.dart';
import '../../../core/playback/stats/playback_stats_collector.dart';
import '../../../core/playback/stats/stats_report.dart';
import '../../../core/settings/stats_overlay_setting.dart';
import '../../../core/settings/swipe_gestures_setting.dart';
import '../../../core/settings/subtitle_size_setting.dart';
import '../../../core/update/update_provider.dart';
import '../settings/settings_controller.dart';
import 'session/mydia_playback_session.dart';
import 'session/playback_problem.dart';
import 'session/playback_session.dart';
import 'player_key_bindings.dart';
import 'player_screen_views.dart';
import 'segment_skipper.dart';
import 'session/playback_session_types.dart';
import 'session/source_playback_session.dart';
import 'session/source_playback_sessions.dart' show playsFromSmb;
import 'audio_track_detection.dart';
import 'server_audio_tracks.dart';
import 'remote_control_mapping.dart';
import 'stats_context_builder.dart';
import 'subtitle_delay_controller.dart';
import 'subtitle_preference.dart';
import 'subtitle_selection_target.dart';
import 'subtitle_track_builder.dart';
import 'up_next_controller.dart';

export '../../../core/player/resume_plan.dart'
    show
        kMinResumeThresholdSeconds,
        kEndOfMediaThresholdSeconds,
        kWatchedThreshold,
        shouldOfferResume;
export 'player_key_bindings.dart'
    show ArrowIntent, BackAction, handleEpisodeNavKey;
export 'audio_track_detection.dart';
export 'remote_control_mapping.dart';
export 'up_next_controller.dart' show bindUpNextCountdownElapsed;

/// How many times a subtitle preference may retake a one-shot a track-list
/// revision superseded. Three is well past any revision count media_kit
/// produces in practice; it is a stop, not a budget.
const int _maxPreferenceApplyRetries = 3;

class PlayerScreen extends ConsumerStatefulWidget {
  final String mediaId;
  final String mediaType;
  final String fileId;
  final String? title;
  final String? showId;
  final int? seasonNumber;
  final int? resumeSeconds;

  /// Track ids to select once playback opens, in the same id space
  /// [selectTrack] already accepts. Null means "leave whatever this file
  /// opens on" — the existing behaviour for every call site that predates
  /// remote control, where nothing ever requested a specific track.
  final String? audioTrack;
  final String? subtitleTrack;

  /// Whether to start playing once the media opens. Defaults to true, which
  /// is what every call site did before this field existed: opening this
  /// screen has always meant "play now". A remote `LoadContent` with
  /// `autoplay: false` is the one caller that passes false, to load a title
  /// cued up without starting it.
  final bool autoplay;

  /// Creates the playback engine. Reused across native source switches.
  final Player Function()? createPlayer;

  /// The server conversation for this playback. The route builds it.
  final PlaybackSession session;

  /// Creates the window sizer. Null uses [createPlayerWindowSizer]; tests
  /// pass a recording fake to see whether the window was re-attached.
  @visibleForTesting
  final PlayerWindowSizer Function()? createWindowSizer;

  /// Creates the HDR surface's controller for a surface playback. Null
  /// uses media_kit_hdr's plugin; tests pass one over a recording fake.
  @visibleForTesting
  final HdrVideoController Function(Player player)? createSurfaceController;

  /// Picks the video output for each playback. Null decides from the
  /// platform and settings (`resolveSurfaceVideoOutput`); tests force a path.
  @visibleForTesting
  final VideoOutputPath Function()? outputPath;

  /// When a source counts as failing and is replaced by a transcode. Tests that
  /// decode real video on a slow machine turn the dropped-frame rule off.
  @visibleForTesting
  final AdaptationThresholds adaptationThresholds;

  const PlayerScreen({
    super.key,
    required this.mediaId,
    required this.mediaType,
    required this.fileId,
    this.title,
    this.showId,
    this.seasonNumber,
    this.resumeSeconds,
    this.audioTrack,
    this.subtitleTrack,
    this.autoplay = true,
    this.createPlayer,
    required this.session,
    this.createWindowSizer,
    this.createSurfaceController,
    this.outputPath,
    this.adaptationThresholds = const AdaptationThresholds(),
  });

  @override
  ConsumerState<PlayerScreen> createState() => _PlayerScreenState();

  /// The player's outer frame: a black [Scaffold] with a [SafeArea] that
  /// only insets the sides and bottom, never the top.
  ///
  /// `top: false` is deliberate on every platform, not just macOS. On macOS
  /// windowed, `WindowChromeInset` folds `kMacTitleBarOverlap` into
  /// `MediaQuery.padding.top` app-wide so `SafeArea`/`AppBar` clear the
  /// traffic lights for free; a bare `SafeArea` here would consume that same
  /// strip a second time, pushing the media_kit `Video` down by
  /// `kMacTitleBarOverlap` and putting a black band above every video —
  /// `NativePlayerWindowSizer` then snaps the window to the video's aspect
  /// ratio *without* that inset, so media_kit adds side pillars too.
  /// `playback_chrome.dart`'s own `SafeArea` keeps the same `top: false` for
  /// the same reason; its top bar is placed by `PlayerTopBarSlot` instead,
  /// which reads `WindowChromeInsets` directly to sit level with the window
  /// controls on a windowed desktop, or 16px below the safe area's own
  /// `padding.top` everywhere else. `_withCastAffordance`'s loading/error
  /// cast pill goes through that same slot, so it never drifts from where
  /// playback puts it.
  ///
  /// On iOS this also puts the video full-bleed under the notch, which is
  /// intentional, not a side effect: this is an immersive video player, the
  /// controls keep their own `SafeArea`, and edge-to-edge video is what
  /// video players do.
  ///
  /// Public and `@visibleForTesting` so a test can assert the seam directly
  /// (see `player_screen_frame_inset_test.dart`) without mounting the full
  /// screen, which needs a live player controller and platform channels.
  ///
  /// [background] is black except over the Windows and Linux surfaces: see
  /// [frameBackground].
  @visibleForTesting
  static Widget playerFrame({
    required Widget child,
    Color background = Colors.black,
  }) => Scaffold(
    backgroundColor: background,
    body: SafeArea(top: false, child: child),
  );

  /// The frame's color: transparent where the body shows the mpv surface on
  /// a platform without a platform view, whose video shows only through
  /// pixels Flutter leaves clear: a host window behind the Flutter window on
  /// Windows, a Wayland subsurface below the Flutter view on Linux (the
  /// runner paints the window black behind it until the plugin attaches).
  /// Black everywhere else, including the error and cast views that replace
  /// the surface: a failed Linux surface can still be attached under the
  /// error page, holding its last video frame.
  @visibleForTesting
  static Color frameBackground({
    required bool showsSurface,
    TargetPlatform? platform,
  }) =>
      showsSurface &&
          switch (platform ?? defaultTargetPlatform) {
            TargetPlatform.windows || TargetPlatform.linux => true,
            _ => false,
          }
      ? Colors.transparent
      : Colors.black;

  /// The loading/error state's top bar: the cast capsule alone.
  ///
  /// Public and `@visibleForTesting` so a test can hold its size against the
  /// playing state's bar without mounting the full screen.
  @visibleForTesting
  static Widget castOnlyTopBar(
    BuildContext context, {
    required Widget? castAction,
    required VoidCallback onCastTap,
  }) => ChromeTopBar(
    showBack: false,
    // The same size `PlaybackChrome` gives the bar, so the capsule does not
    // resize when loading finishes.
    compact: ChromeMetrics.isCompactTouch(
      MediaQuery.sizeOf(context),
      touchPrimary: InputCapabilities.touchPrimary,
    ),
    castAction: castAction,
    onCastTap: onCastTap,
  );

  /// Stands in for the platform fullscreen backend while a test is mounted.
  ///
  /// The real one is chosen by a conditional import, so a `flutter test` host
  /// always gets the native backend, which is unconditionally ready. That makes
  /// the case this change exists for — a route that exists but cannot be used
  /// right now, so the button must not draw — unreachable without a seam. The
  /// controller is a field initializer with no constructor to thread an
  /// argument through, hence a static rather than a parameter.
  ///
  /// Null in production, and a test that sets it must clear it.
  @visibleForTesting
  static FullscreenBackendFactory? debugFullscreenBackendFactory;

  /// Answers the requests for subtitle session files in place of HTTP. Null
  /// outside tests.
  @visibleForTesting
  static SubtitleGet? debugSubtitleGet;

  /// Whether this build should install the playback key handler.
  ///
  /// Exposed as a pure predicate rather than inlined at the call site so it
  /// can be checked for every platform combination from one non-web host,
  /// for the same reason `PlatformFeatures.computeSupportsKeyboardShortcuts`
  /// is. Before the directional term, a television fell through both arms:
  /// `supportsKeyboardShortcuts` covers desktop and web only, so a remote's
  /// D-pad reached nothing.
  @visibleForTesting
  static bool wantsKeyHandling({
    required bool supportsKeyboardShortcuts,
    required bool directionalPrimary,
  }) => supportsKeyboardShortcuts || directionalPrimary;

  /// Whether the player route takes the presentation lease at all: system
  /// bars hidden for the whole session on native mobile.
  ///
  /// A television reads `isMobile` true on Android TV but has no system bars
  /// to hide and no rotation to pin, so the directional term opts it out.
  @visibleForTesting
  static bool wantsImmersivePresentation({
    required bool isMobile,
    required bool directionalPrimary,
  }) => isMobile && !directionalPrimary;

  /// Whether to pin the display to landscape on entering playback.
  ///
  /// Phones only. A tablet follows the device, as Infuse and Plex do, and on
  /// iPad the app supports multitasking, so iPadOS would ignore the request
  /// anyway.
  @visibleForTesting
  static bool wantsForcedLandscape({
    required bool isMobile,
    required bool directionalPrimary,
    required bool isTablet,
  }) =>
      wantsImmersivePresentation(
        isMobile: isMobile,
        directionalPrimary: directionalPrimary,
      ) &&
      !isTablet;

  /// Material's tablet breakpoint, in logical pixels on the display's short side.
  static const double _tabletShortestSide = 600;

  /// A tablet by the usual Material threshold. Measured on the display, not the
  /// window, so an iPad in a narrow split-screen window still counts as a
  /// tablet.
  @visibleForTesting
  static bool isTabletSized({required Size logicalScreenSize}) =>
      logicalScreenSize.shortestSide >= _tabletShortestSide;

  /// Resolves an arrow key to its meaning for this input tier and OSD state.
  ///
  /// Pure and exposed for testing, for the same reason
  /// `PlatformFeatures.computeSupportsKeyboardShortcuts` is: the tier is a
  /// runtime platform answer that a single test host cannot vary.
  @visibleForTesting
  static ArrowIntent resolveArrowIntent({
    required LogicalKeyboardKey key,
    required bool directionalPrimary,
    required bool chromeVisible,
  }) => arrowIntentFor(
    key: key,
    directionalPrimary: directionalPrimary,
    chromeVisible: chromeVisible,
  );

  /// Resolves a Back press for this input tier and state.
  ///
  /// Pure and exposed for testing, like [resolveArrowIntent]. Cancelling a
  /// scrub comes before hiding the OSD: the viewer is looking at the cursor,
  /// and Back meaning "never mind" is what every television player does.
  @visibleForTesting
  static BackAction resolveBackAction({
    required bool directionalPrimary,
    required bool scrubActive,
    required bool chromeBlocksBack,
  }) => backActionFor(
    directionalPrimary: directionalPrimary,
    scrubActive: scrubActive,
    chromeBlocksBack: chromeBlocksBack,
  );
}

/// Thrown by [_PlayerScreenState._openPlayerAndStart] when the load it is
/// preparing is superseded before a [Player] exists to hand back or to
/// dispose. Caught only by [_PlayerScreenState._initializePlayer]'s own
/// catch, whose first line already returns as soon as it sees
/// `!_isCurrentLoad(gen)` -- ahead of the `debugPrint`/`_disposePlayer`/
/// `setState` that follow it -- so this reaches the exact same no-op every
/// other stale return in that method does. Never inspected or rethrown.
class _SupersededLoad implements Exception {
  const _SupersededLoad();
}

class _PlayerScreenState extends ConsumerState<PlayerScreen>
    implements RemotePlayerBinding {
  /// Written only through [_setPlayer].
  Player? _player;

  /// The wakelock and background pause for [_player], on every video output.
  PlaybackSessionPolicy? _sessionPolicy;
  VideoController? _videoController;

  /// The one writer of [_player]: swaps the policy with it, so a policy never
  /// outlives its player and no player goes without one.
  void _setPlayer(Player? player) {
    if (identical(player, _player)) return;
    _sessionPolicy?.dispose();
    _sessionPolicy = player == null
        ? null
        : PlaybackSessionPolicy(
            player: player,
            deferPause: () => _switchingSource,
          );
    _player = player;
  }

  /// The surface holding `_player`'s output, when this playback took
  /// [VideoOutputPath.surface]. Null on the texture path, which has
  /// `_videoController` instead; never both.
  HdrVideoController? _surfaceController;

  /// The source `_player` has open: what [_openPlayerAndStart] opened, or
  /// the one a native source switch put on the same player since. A
  /// surface lost mid-playback reopens this on the texture.
  ({String url, Map<String, String> headers})? _openSource;

  /// Captured in [initState], where `ref` is still safe: [dispose] cannot read
  /// it.
  late final VideoSurfaceOutputNotifier _surfaceOutput;

  /// The only writer of [_surfaceController] outside [dispose]: the OSD's glass
  /// mode follows whether the macOS surface, which the shader cannot sample,
  /// holds the video.
  void _setSurfaceController(HdrVideoController? controller) {
    _surfaceController = controller;
    _publishSurfaceOutput(controller != null);
  }

  /// Deferred: this runs from `didUpdateWidget` and `dispose`, which Riverpod
  /// refuses provider writes from (`player/docs/riverpod.md`). The notifier
  /// tracks owners by token, so a screen only ever retracts its own claim
  /// whatever order the microtasks of overlapping screens land in.
  void _publishSurfaceOutput(bool owns) {
    final surfaceOutput = _surfaceOutput;
    Future.microtask(
      () => owns ? surfaceOutput.claim(this) : surfaceOutput.release(this),
    );
  }

  /// This screen's place in [PlayerExitGuard]: quitting the app disposes the
  /// current player first. See that class for the crash it prevents.
  PlayerExitRegistration? _exitRegistration;

  /// Set once the surface failed to start in this screen: later playbacks
  /// here take the texture path whatever storage says.
  bool _surfaceFailed = false;

  /// The surface player whose start check is still running. A fallback the
  /// adaptation policy asks for meanwhile waits in
  /// [_fallbackAfterSurfaceStart]: an output that fails to come up can raise
  /// a playback error too, and the start result, not that error, decides
  /// between the texture and a transcode.
  Player? _surfaceStarting;
  FallbackToTranscode? _fallbackAfterSurfaceStart;

  /// Whether the texture path is in use because the surface failed, on this
  /// app version or for this playback, which the stats panel's Why row
  /// reports.
  bool _videoOutputFellBack = false;

  /// The surface screen's EDR headroom for the stats HDR row, kept only
  /// while the stats collector runs. Null until the plugin reports one.
  double? _edrHeadroom;
  double? _edrPotentialHeadroom;
  StreamSubscription<HdrDisplayInfo>? _displaySubscription;

  /// The Linux surface's output description and applied transfer for the
  /// stats panel, kept only while the stats collector runs.
  OutputDescriptionInfo? _outputDescription;
  HdrAppliedTarget? _appliedTarget;
  bool _refreshingAppliedTarget = false;
  ProgressReporter? _progressService;

  /// Play-to-first-frame marks for this screen's current load. Replaced on
  /// every `_initializePlayer` run, so a source restart times itself.
  StartupTimeline? _playTimeline;

  /// Watches `player.stream.width` for the first positive width, marks
  /// `first_frame` and logs the timeline, then cancels itself. Re-bound
  /// every time `_openPlayerAndStart` runs for a new source, and cancelled
  /// in `dispose` so it never outlives the screen.
  StreamSubscription<int?>? _firstFrameSubscription;

  /// Captured in [initState] rather than read from `dispose()`, for the same
  /// reason as [_invalidator]: `remoteTargetControllerProvider` is a plain
  /// (non-autoDispose) provider, so this stays the same live instance for
  /// the container's lifetime and is safe to call after the widget's
  /// element is defunct.
  late final RemoteTargetController _remoteTargetController;

  /// Set once the offline or already-downloaded branch of
  /// [_initializePlayer] resolves [playbackProgressStoreProvider]. Null
  /// whenever that resolution failed, so a broken box open cannot block
  /// playback; `_saveProgress` treats a null store the same as one that was
  /// never needed.
  PlaybackProgressStore? _progressStore;

  /// True once the offline or already-downloaded branch of
  /// [_initializePlayer] runs. Downloaded media is the only source that can
  /// be played with no server in reach, so it is the only one `_saveProgress`
  /// writes locally for; streaming playback writes straight to the server,
  /// which is reachable by definition.
  bool _isDownloadedSource = false;

  /// The downloaded copy this screen holds, so storage cleanup leaves it
  /// alone. Kept with its service because `dispose` cannot read a provider.
  ({DownloadService downloads, ItemRef item})? _heldDownload;
  bool _heldDownloadWatched = false;

  /// Captured in [initState] rather than read from `dispose()`: by the time
  /// `dispose()` runs the widget's element may already be defunct, and
  /// `ref.read` on a disposed `ConsumerState` is not safe.
  /// `invalidatorProvider` is a keepAlive root provider, so the
  /// `Invalidator` it returns does not depend on the widget's element and
  /// stays valid to call after disposal.
  late final Invalidator _invalidator;

  /// `mediaProxyProvider` is a plain (non-autoDispose) provider, so it
  /// is effectively keep-alive for this container's lifetime — the same
  /// instance `ref.read` would return at any later point. Safe to capture
  /// once here, exactly like [_invalidator], and used by
  /// [_terminateHlsSession] instead of a `dispose()`-time `ref.read`.
  late final MediaProxy _mediaProxy;

  /// Every GraphQL data call this screen makes goes through here.
  late PlaybackSession _session;

  /// Where the local position of the item being played is stored.
  String get _progressKey => progressKey(_session.item);

  /// Set once the 90% watched threshold is first crossed, so the invalidation
  /// fires once per playback rather than on every position tick.
  bool _watchedInvalidationSent = false;

  /// The show and season this load plays, for up-next and navigation. Seeded
  /// from the route on every load, then filled from the session's detail
  /// when the route left them out (Continue Watching, the home hero, the
  /// calendar). The route always wins.
  String? _showId;
  int? _seasonNumber;

  StreamSubscription<Duration>? _positionSubscription;

  /// Keeps the audio track list current as media_kit revises it. Detection
  /// cannot be a one-shot sample after `open()`: mpv publishes tracks only
  /// once it has probed the file, and a probe that outruns the sample used to
  /// leave the selector empty for the rest of the session.
  StreamSubscription<Tracks>? _tracksSubscription;

  /// media_kit reports playback failures asynchronously, long after
  /// [Player.open] has returned, so the try/catch around initialisation cannot
  /// see them. Without this the failure has nowhere to go: the screen sits
  /// there with its loading state cleared and its timeline running off the
  /// duration the server supplied, and a stream that never delivers a byte
  /// looks exactly like one that is merely dark.
  StreamSubscription<String>? _errorSubscription;

  /// The furthest real playback position observed so far, seeded with the
  /// resume offset so a seek is not mistaken for progress.
  Duration _furthestPosition = Duration.zero;

  /// Whether playback has ever actually moved forward.
  ///
  /// This gates [_onPlaybackError], and the gate is the whole reason that
  /// handler is safe. media_kit's error stream carries every mpv log line at
  /// error level, which includes recoverable decoder (`vd`/`ad`) and network
  /// (`ffmpeg tcp:`) complaints that a healthy stream shrugs off. Replacing a
  /// playing video with an error page over one of those would be a worse bug
  /// than the one this exists to fix. A stream that has never advanced is not
  /// having a hiccup: it never played at all, and a black screen is all the
  /// viewer would otherwise get.
  bool _playbackAdvanced = false;

  /// The last real position reached while the file was actually playing,
  /// which is where a lost source reopens. Not [_furthestPosition]: that only
  /// grows, and a viewer who seeks back must not be sent forward again.
  Duration? _lastGoodPosition;

  /// When the last lost-source reopen started. A second loss inside
  /// [_lostSourceWindow] shows the error instead of looping.
  DateTime? _lastLostSourceReopen;

  /// The load generation a lost-source reopen is running for. Owned by its
  /// generation so a reopen still in flight for the previous file does not
  /// make the next file's own lost source look already handled.
  int? _reopeningLostSourceGeneration;
  bool get _reopeningLostSource =>
      _reopeningLostSourceGeneration == _loadGeneration;

  /// A new-port heal arrived during a switch; replayed when the switch ends.
  bool _pendingProxyHeal = false;
  StreamSubscription<ProxyHeal>? _proxyHealSubscription;
  StreamSubscription<ProxyHeal>? _smbHealSubscription;

  /// Null on web. Read in initState: `ref` is not safe from async gaps.
  SmbNative? _smbNative;

  static const _lostSourceWindow = Duration(seconds: 30);
  bool _isLoading = true;

  /// How to word the failure on the error page. A function of the
  /// localizations, so a language change re-words it; it holds the typed
  /// reason, not a sentence.
  String Function(AppLocalizations l10n)? _error;

  /// Whether the browser refused to start playback for want of a user gesture.
  ///
  /// Deliberately not an [_error]. By the time this is set the media is open
  /// and ready and only the *start* was declined, so the video is shown with a
  /// play affordance over it rather than torn down for an error screen. See
  /// [_onPlaybackError].
  ///
  /// Only ever true on web, and [_onPlaybackError] gates on `kIsWeb` to keep
  /// that true by construction rather than by trusting mpv never to phrase an
  /// error the way a browser does. Every browser requires a live user
  /// activation to start an unmuted video, and on a cold start nothing here
  /// can promise one:
  /// the tap that asked for playback is separated from [Player.play] by a
  /// route change, the candidates and progress queries, `StartStreamingSession`
  /// and the open itself. Over a remote server that routinely outlasts the
  /// activation window, which is why this is a state to recover from rather
  /// than a race to try to win.
  bool _autoplayBlocked = false;

  LoadingStep? _loadingStep;
  int? _savedPositionSeconds;
  int? _savedDurationSeconds;

  /// When the server last recorded progress for this media, populated by
  /// [_fetchProgressAndEpisodes]. Feeds [pickNewerProgress] on the
  /// downloaded-online branch, which needs a timestamp to decide whether the
  /// server's record or a local one written offline is more recent.
  DateTime? _serverLastWatchedAt;

  /// Set when a seek forced a session restart, so re-initialization starts at
  /// this position instead of re-asking about the saved progress position.
  int? _resumeOverrideSeconds;

  /// Reads and clears the pending resume override.
  ///
  /// Consume-once matters: a seek-driven restart sets this field too, and a
  /// value that survived would re-apply on every later re-initialization.
  int? _consumeResumeOverride() {
    final value = _resumeOverrideSeconds;
    _resumeOverrideSeconds = null;
    return value;
  }

  int? _runtimeMinutes;

  // Track selection state
  /// The subtitle tracks the *server* reported for this file, exactly as
  /// `MediaFileFragment` delivered them: embedded tracks ffprobe found, plus
  /// sidecars from the database.
  ///
  /// The source of truth, and never overwritten by track detection.
  /// [_subtitleTracks] is derived from this together with whatever media_kit
  /// has probed (see [_applySubtitleTracks]).
  ///
  /// Keeping the two apart is what makes detection re-runnable. The
  /// direct-play branch used to assign media_kit's own list straight over
  /// the one field, so a probe that finished after the fixed sample taken
  /// just after `open()` left an empty list with the server's tracks already
  /// discarded, and nothing could rebuild it.
  List<app_models.SubtitleTrack> _serverSubtitleTracks = [];

  /// The detail the OSD's two-line title is resolved from, at build time so
  /// the wording follows the widget's locale. Null until the detail answers;
  /// the chrome then falls back to the route string.
  PlaybackDetail? _osdDetail;

  /// The tracks actually offered to the viewer in the subtitle sheet.
  /// Derived: never assigned outside [_applySubtitleTracks].
  List<app_models.SubtitleTrack> _subtitleTracks = [];
  app_models.SubtitleTrack? _selectedSubtitleTrack;
  List<app_models_audio.AudioTrack> _audioTracks = [];
  app_models_audio.AudioTrack? _selectedAudioTrack;

  /// The playing file's streams as the server analysed them. Web only, and
  /// null until fetched: while set, [_audioTracks] comes from here rather
  /// than from media_kit, whose web backend reports no tracks at all. See
  /// `server_audio_tracks.dart`.
  List<MediaStream>? _serverAudioStreams;

  /// A remote `LoadContent`'s first audio pick that arrived before
  /// [_serverAudioStreams] on the web, applied once the list lands.
  String? _pendingInitialAudio;

  /// Whether the web load has reached its resume position. The initial
  /// audio pick waits for it: its reopen reads the player's position, which
  /// is near zero until a resumed web load has sought.
  bool _webStartSettled = false;

  /// [_audioPickGeneration] when [_pendingInitialAudio] was set. A pick made
  /// since supersedes the pending one.
  int _pendingInitialAudioGeneration = 0;

  /// Bumped by every web audio pick, so one still waiting behind a source
  /// switch drops itself when a newer one arrives.
  int _audioPickGeneration = 0;

  /// Audio languages this playback should open on, most preferred first, as
  /// resolved by the server from the operator's config and the item's own
  /// original language.
  ///
  /// Populated from the streaming-candidates response and applied to mpv
  /// before the media opens. Empty means no opinion — a server that predates
  /// the field, a failed candidates call, or an operator who asked for the
  /// container's `default` flag to win — and mpv keeps its own selection.
  List<String> _preferredAudioLanguages = const [];

  /// The target of the subtitle selection attempt currently in flight, or
  /// most recently concluded — as opposed to [_selectedSubtitleTrack],
  /// which only reflects what has actually taken effect on the player.
  ///
  /// The no-op guard at the top of [_showSubtitleSelector] compares the
  /// sheet's result against this, not against [_selectedSubtitleTrack] (see
  /// [shouldStartSubtitleSelection]). Comparing against the applied value
  /// would mean a tap matching whatever is still displayed as current —
  /// because its own request hasn't resolved yet — is invisible to the
  /// guard and gets silently dropped instead of registering as a retry or
  /// a cancel.
  ///
  /// `null` means no attempt is in flight, which is not the same as "Off is
  /// the requested state": that is [TargetOff]. Conflating them is what let a
  /// sheet Off tapped from a clean state be dropped before it could be
  /// applied or remembered. See [SubtitleSelectionTarget].
  ///
  /// Written once, up front, to whatever a call is requesting, and — this
  /// is the part a second review round found missing — reverted by
  /// [_resetPendingSubtitleSelection] on every exit that concludes without
  /// applying. Left un-reverted, a failed fetch stuck this at the track
  /// that had just failed, so re-tapping that exact track (the natural
  /// response to a "could not load, try again" toast) matched this
  /// field and was silently swallowed by the no-op guard rather than
  /// starting a genuine retry. See [pendingSubtitleSelectionAfterFailure].
  ///
  /// [_selectedSubtitleTrack] and this field are allowed to disagree while
  /// a request is in flight — that's the whole point of tracking them
  /// separately — and the sheet still displays [_selectedSubtitleTrack] as
  /// checked, not this. Showing the viewer that a selection is pending is
  /// a UI concern for whichever task rebuilds this sheet with real
  /// loading states; this field only exists to make the *comparison*
  /// correct in the meantime.
  SubtitleSelectionTarget? _pendingSubtitleSelection;

  /// Bumped on every non-no-op call into [_showSubtitleSelector].
  ///
  /// A subtitle selection now does real async work (an "Off" call to
  /// media_kit, or a content fetch in [_resolveMediaKitSubtitleTrack]), and
  /// the tap that starts it is fire-and-forget from a sheet that has
  /// already closed, so nothing stops the viewer from picking again before
  /// the first pick resolves. Each call captures the generation it was
  /// issued under; [_canApplySubtitleSelection] re-checks it (together with
  /// `mounted` and whether a player still exists) after every await before
  /// that call is allowed to commit [_selectedSubtitleTrack] or touch the
  /// player. Whichever call the viewer made *last* is the one whose
  /// generation is still current when its work finishes, so it is the only
  /// one that can win; an earlier call that resolves later — a slow
  /// network response losing a race to a fast "Off" tap, for instance —
  /// recognises it has been superseded and backs off instead of fighting
  /// the newer choice for control of the player. Bumped before the
  /// no-player bailout in [_showSubtitleSelector], not after: an in-flight
  /// call from *before* this tap must count as superseded even when this
  /// tap itself has no player to act on.
  int _subtitleSelectionGeneration = 0;

  /// Whether the viewer picked a subtitle, or "Off", this playback.
  ///
  /// What tells "the viewer chose Off" from "the viewer never chose", which
  /// [_pendingSubtitleSelection] cannot: both are null there. A source
  /// switch carries the first and leaves mpv to its own defaults for the
  /// second. Cleared by [_initializePlayer].
  bool _subtitleChosenThisPlayback = false;

  /// What the server says this viewer wants for this show, folding their own
  /// per-show pick over the operator default. Null means no opinion, and the
  /// file is left to do whatever it would have done.
  SubtitlePreference? _subtitlePreference;

  /// The tail of the per-show preference write queue.
  ///
  /// The server's upsert is unconditional, so two writes handed to the
  /// transport at once land in whatever order the network gives them and the
  /// earlier pick can win. Chaining them keeps the order the viewer picked in.
  /// Per screen is the right scope: the case that exists is one viewer tapping
  /// twice.
  Future<void> _subtitlePreferenceWrite = Future<void>.value();

  /// The identity of [screen]'s file: `'mediaType:mediaId:fileId'`.
  ///
  /// The route's three identity fields joined, because one file is what a
  /// subtitle choice is made against and one file is what a preference write
  /// names. [didUpdateWidget] compares one file's key against the next's to
  /// tell whether this reused State has been handed a different file at all,
  /// and a queued write carries the key it was made under so it can be
  /// dropped once that key has moved on.
  static String _mediaKeyOf(PlayerScreen screen) =>
      '${screen.mediaType}:${screen.mediaId}:${screen.fileId}';

  /// The key for the file now showing; see [_mediaKeyOf].
  String get _mediaKey => _mediaKeyOf(widget);

  /// Bumped at the start of every load and every file switch. A load
  /// captures it on entry and stops writing state as soon as it no longer
  /// matches, so a slow answer for a file this State has moved past (see
  /// [didUpdateWidget]) cannot land on the one now showing.
  int _loadGeneration = 0;

  bool _isCurrentLoad(int generation) =>
      mounted && generation == _loadGeneration;

  /// Whether [_applySubtitlePreference] has already run for the file now
  /// loaded. media_kit revises its track list several times per playback and
  /// every revision reaches [_applySubtitleTracks], so without this a
  /// revision landing after a viewer pick would silently undo it.
  bool _preferenceAppliedForPlayback = false;

  /// Whether the open now on screen has passed its wait for mpv's probe
  /// (`awaitRealTracks` in [_openPlayerAndStart]), whether tracks arrived or
  /// the cap ran out. Until then, in native direct play, the subtitle list is
  /// the server's fallback and [_applySubtitlePreference] holds off.
  bool _playerTracksSettled = false;

  /// The generation of the wait now filling in [_playerTracksSettled].
  ///
  /// `_attachSource`'s native branch reuses the same `Player` across a
  /// switch, so `identical(_player, player)` alone cannot tell a wait an
  /// earlier switch started from the current one -- both share it. Every
  /// open bumps this and hands the new value to its own wait as a token; a
  /// wait may only mark [_playerTracksSettled] true when the token it holds
  /// still matches, i.e. nothing newer has started since. See
  /// [_beginTracksSettle] and [_settleTracks].
  int _tracksSettleEpoch = 0;

  bool get _awaitingPlayerTracks =>
      !kIsWeb && _isDirectPlay && !_playerTracksSettled;

  /// Whether mpv's latest track list, for the file now open, has any
  /// subtitle of its own (auto/no excluded). Rewritten by every
  /// [_applySubtitleTracks]. See [preferenceWaitsForMpv].
  bool _mpvListedSubtitles = false;

  /// Whether [embeddedPreferenceBackstop] has run out since the first frame
  /// of the open now on screen. Reset with the settle gate on every open.
  bool _embeddedPreferenceBackstopExpired = false;

  /// Watches the open now on screen for its first frame, to start
  /// [_embeddedPreferenceBackstopTimer]. Separate from
  /// [_firstFrameSubscription], which only `_openPlayerAndStart` arms and
  /// which belongs to the startup timeline: a switch landing on direct play
  /// needs the backstop too.
  StreamSubscription<int?>? _backstopFirstFrameSubscription;
  Timer? _embeddedPreferenceBackstopTimer;

  /// Whether an embedded preference is holding off for mpv right now, so the
  /// backstop only logs when it actually released something.
  bool _preferenceWaitingForMpv = false;

  /// Whether [_restoreSubtitleIntent] held a carried preference back for mpv
  /// (see [preferenceWaitsForMpv]) and has to run again on mpv's next
  /// revision or at the backstop. Only that restore is re-run from there: an
  /// ordinary carried track keeps its existing one-shot restore.
  bool _preferenceRestoreDeferred = false;

  bool get _nativeDirectPlay => !kIsWeb && _isDirectPlay;

  /// Closes the gate for a new open and returns the token its own wait must
  /// carry to be allowed to reopen it. See [_tracksSettleEpoch].
  int _beginTracksSettle() {
    _playerTracksSettled = false;
    _cancelEmbeddedPreferenceBackstop();
    _embeddedPreferenceBackstopExpired = false;
    _preferenceWaitingForMpv = false;
    // A restore held back for the previous file is that file's: a switch
    // landing here runs its own restore for the intent it carries.
    _preferenceRestoreDeferred = false;
    return ++_tracksSettleEpoch;
  }

  void _cancelEmbeddedPreferenceBackstop() {
    unawaited(_backstopFirstFrameSubscription?.cancel());
    _backstopFirstFrameSubscription = null;
    _embeddedPreferenceBackstopTimer?.cancel();
    _embeddedPreferenceBackstopTimer = null;
  }

  /// Starts [embeddedPreferenceBackstop] at [player]'s first frame for the
  /// open [epoch] belongs to. Call right after `open()`, once
  /// [_beginTracksSettle] has handed out [epoch].
  ///
  /// When it runs out, a preference still waiting for mpv falls back to the
  /// server's copy, as it did before the wait existed. If no frame ever
  /// arrives, nothing fires: the preference keeps waiting for mpv's list,
  /// which a file that never decodes a frame has no use for anyway.
  void _armEmbeddedPreferenceBackstop(Player player, int epoch) {
    if (kIsWeb) return;
    _cancelEmbeddedPreferenceBackstop();
    _backstopFirstFrameSubscription = player.stream.width.listen((width) {
      if (width == null || width <= 0) return;
      unawaited(_backstopFirstFrameSubscription?.cancel());
      _backstopFirstFrameSubscription = null;
      _embeddedPreferenceBackstopTimer = Timer(embeddedPreferenceBackstop, () {
        _embeddedPreferenceBackstopTimer = null;
        if (!mounted || !identical(_player, player)) return;
        if (epoch != _tracksSettleEpoch) return;
        _embeddedPreferenceBackstopExpired = true;
        if (_preferenceWaitingForMpv) {
          debugPrint(
            '[PlayerScreen] mpv listed no subtitles '
            '${embeddedPreferenceBackstop.inSeconds}s after the first '
            "frame; applying the subtitle preference from the server",
          );
        }
        _resumePreferenceWaitingForMpv();
      });
    });
  }

  /// Gives a preference held back by [preferenceWaitsForMpv] its next
  /// chance: on mpv's next revision, and at the backstop.
  void _resumePreferenceWaitingForMpv() {
    if (_preferenceRestoreDeferred) {
      _preferenceRestoreDeferred = false;
      unawaited(_restoreSubtitleIntent());
    }
    unawaited(_applySubtitlePreference());
  }

  /// Whether a preference resolved to [target] holds off for mpv now; logs
  /// the first time it does for this open.
  bool _preferenceWaitsForMpv(app_models.SubtitleTrack? target) {
    final waits = preferenceWaitsForMpv(
      nativeDirectPlay: _nativeDirectPlay,
      mpvListedSubtitles: _mpvListedSubtitles,
      backstopExpired: _embeddedPreferenceBackstopExpired,
      target: target,
    );
    if (waits && !_preferenceWaitingForMpv) {
      debugPrint(
        '[PlayerScreen] Subtitle preference waits for mpv to list '
        'embedded ${target?.title ?? target?.language}',
      );
    }
    _preferenceWaitingForMpv = waits;
    return waits;
  }

  /// Whether a carried preference that matches nothing on the list now on
  /// screen holds off for mpv; see [mpvMayStillListSubtitles].
  bool _preferenceMatchWaitsForMpv() {
    final waits = mpvMayStillListSubtitles(
      nativeDirectPlay: _nativeDirectPlay,
      mpvListedSubtitles: _mpvListedSubtitles,
      backstopExpired: _embeddedPreferenceBackstopExpired,
    );
    if (waits && !_preferenceWaitingForMpv) {
      debugPrint(
        '[PlayerScreen] Carried subtitle preference matches nothing '
        'yet; waiting for mpv to list subtitles',
      );
    }
    _preferenceWaitingForMpv = waits;
    return waits;
  }

  /// Reopens the gate for the open [epoch] was handed by
  /// [_beginTracksSettle], and reports whether it did.
  ///
  /// Declines when [player] is no longer the live one, the screen is gone,
  /// or a later open has since bumped [_tracksSettleEpoch] out from under
  /// this wait -- in which case this wait is stale and the newer open's own
  /// wait is the one that gets to decide.
  bool _settleTracks(int epoch, Player player) {
    if (!mounted || !identical(_player, player)) return false;
    if (epoch != _tracksSettleEpoch) return false;
    _playerTracksSettled = true;
    return true;
  }

  /// How many times [_applySubtitlePreference] has retaken its one-shot after
  /// a revision superseded the apply.
  ///
  /// The retry terminates on its own, because it only re-arms when another
  /// real track-list revision supersedes it and revisions are finite. That
  /// relies on mpv behaving, and this is the cheap insurance if it does not.
  int _preferenceApplyRetries = 0;

  /// Exposed for widget tests that assert per-file preference reset on a
  /// reused State. See `player_screen_file_change_test.dart`.
  @visibleForTesting
  SubtitlePreference? get subtitlePreferenceForTesting => _subtitlePreference;

  @visibleForTesting
  bool get preferenceAppliedForTesting => _preferenceAppliedForPlayback;

  @visibleForTesting
  bool get watchedInvalidationSentForTesting => _watchedInvalidationSent;

  @visibleForTesting
  bool get isDownloadedSourceForTesting => _isDownloadedSource;

  /// Exposed so a widget test can prove a failed detail query for the new
  /// file leaves no resume position behind from the one it replaced. See
  /// [_resetPerFileState] and `player_screen_file_change_test.dart`.
  @visibleForTesting
  int? get savedPositionSecondsForTesting => _savedPositionSeconds;

  /// Exposed so a widget test can prove a failed detail query for the new
  /// file leaves no subtitle tracks behind from the one it replaced. See
  /// [_resetPerFileState] and `player_screen_file_change_test.dart`.
  @visibleForTesting
  List<app_models.SubtitleTrack> get serverSubtitleTracksForTesting =>
      _serverSubtitleTracks;

  /// Exposed so a widget test can tell a preference apply that delivered from
  /// one the screen had to retake. See `subtitle_preference_apply_test.dart`.
  @visibleForTesting
  int get preferenceApplyRetriesForTesting => _preferenceApplyRetries;

  /// The viewer's choice while a source switch carries it to the new
  /// source, in the server's id space. See [SubtitleIntent].
  ///
  /// Non-null from when [_switchSource] lands until the restore that
  /// consumes it finishes. A switch sets it only when it is null, so a
  /// rollback after a failed switch reuses the original choice rather than
  /// reading one from the failed source. A sheet or remote pick clears it,
  /// since the pick replaces any carried choice. [_restoreSubtitleIntent]
  /// clears it only when nothing superseded it: a restore cancelled by a
  /// newer switch leaves it for that switch to consume.
  SubtitleIntent? _subtitleIntentAcrossSwitch;

  /// Offsets, baked shift and live nudge for the selected subtitle. See
  /// [SubtitleDelayController].
  late final SubtitleDelayController _subtitleDelay = SubtitleDelayController(
    selectedTrack: () => _selectedSubtitleTrack,
    applyDelay: (delayMs) async {
      final player = _player;
      if (player == null) return;
      await applySubtitleDelay(player, delayMs);
    },
    saveOffset: ({required trackRef, required offsetMs}) =>
        _session.saveSubtitleOffset(trackRef: trackRef, offsetMs: offsetMs),
    canPersist: () => widget.fileId != 'offline' && _session.canWrite,
    toast: (notice, {kind = ToastKind.info}) =>
        _showToast((l10n) => l10n.subtitleDelayNoticeText(notice), kind: kind),
    mounted: () => mounted,
    onChanged: () => setState(() {}),
  );

  // Mapping from app model track IDs to media_kit track objects
  Map<String, AudioTrack> _mediaKitAudioTrackMap = {};
  final Map<String, SubtitleTrack> _mediaKitSubtitleTrackMap = {};

  /// The server track each subtitle window handed to the player stands for.
  /// A window is only a stretch of its track, so it never enters
  /// [_mediaKitSubtitleTrackMap], which would keep it from being replaced;
  /// this is how [_syncSelectedSubtitleTrack] still recognises it.
  final Map<SubtitleTrack, String> _windowSubtitleTracks = {};

  /// The offset the server had shifted each fetched text body by, windows
  /// included, or null where it was not known. A body keeps its own when the
  /// viewer saves another delay, so [_subtitleDelay] is told it whenever the
  /// player gets the body.
  final Map<SubtitleTrack, int?> _bakedSubtitleOffsets = {};

  /// The selection whose whole track the player refused in place of its
  /// window. What shows now is unknown, so [_showSubtitleSelector] lets the
  /// same track be picked again.
  int? _failedSwapGeneration;

  /// The subtitle files `sub-add`ed to the file now loaded, oldest first, so
  /// mpv's entries for them are listed as the server tracks they copy; see
  /// [presentSubAddedAsServerTracks]. Emptied on every open, since mpv drops them when
  /// it loads a new file.
  final List<SubAddedSubtitle> _subAddedSubtitles = [];

  /// Local copies of bitmap subtitle sidecars fetched during this screen's
  /// life, deleted in [dispose]. mpv loads them from disk; see
  /// [_fetchImageSubtitleTrack].
  final List<String> _imageSidecarPaths = [];

  /// [_fetchSubtitleBody] calls still running, by server track id, so a
  /// restore that starts while a pick's fetch is in flight joins it instead
  /// of asking the server for a second extraction. An entry goes when its
  /// fetch completes, success or not, so a retry fetches again.
  final Map<String, Future<SubtitleTrack?>> _subtitleBodyFetches = {};

  // Whether current playback is direct play (vs HLS)
  bool _isDirectPlay = false;

  /// Owns the streaming session for the source now playing. Rebuilt on every
  /// online initialization, since the connection mode it needs can change
  /// between them; the previous one's session is ended first.
  PlaybackTransport? _playback;
  PlaybackMonitor? _monitor;
  AdaptationPolicy? _policy;
  StreamSubscription<HealthSample>? _healthSubscription;

  /// Runs whenever the stats panel is on, including for a downloaded file
  /// and on a source `_startVerification` never arms the monitor for.
  PlaybackStatsCollector? _statsCollector;

  /// The last fallback this session, for the panel's Why row.
  StatsFallback? _lastFallback;

  /// Closed for the whole of [_switchSource], including the progress save
  /// before the controller claims its switch. Subtitle calls pass through
  /// it, so none reaches a player a switch is replacing; see
  /// [SourceSwitchGate].
  final _switchGate = SourceSwitchGate();

  bool get _switchingSource =>
      _switchGate.closed || _playback?.switching == true;

  /// What is playing now and why. Null until the online branch plans, and
  /// on the offline and downloaded branches, which have nothing to plan.
  PlaybackPlan? _plan;

  /// The inputs the current plan was made from, kept for re-planning on a
  /// quality change and for the failure memory's key.
  PlanInputs? _planInputs;

  /// The file id the source was opened for: the route's, or the server's
  /// choice on the two fall-through paths.
  String? _playFileId;

  /// Null when the memory box could not be opened; every read treats that
  /// as an empty memory.
  PlaybackMemory? _memory;

  /// Keys memory by server: the node address over p2p, the URL over HTTP.
  String? _serverKey;

  /// Whether this playback's bytes cross the p2p link, as its setup said.
  bool _streamViaP2p = false;

  /// Whether the server is serving a playlist covering the whole file.
  ///
  /// False against a server too old to know about `playlistMode`, which is the
  /// only reason the restart path below still exists. Delete that path, and
  /// this field, once the compatibility window closes.
  bool _fullPlaylist = false;

  /// The rung in effect, or null before anything has settled one for this
  /// playback.
  ///
  /// Storage seeds this once; quality changes adopt the chosen rung here
  /// before persisting it, so a failed preference write cannot undo the pick.
  QualityRung? _settledQuality;

  /// The choice in effect, which is what gets requested. Auto until something
  /// settles one.
  QualityRung get _selectedQuality => _settledQuality ?? QualityRung.auto;

  /// True when this session's bytes cross our relay: public web
  /// (web.mydia.dev) only.
  ///
  /// Native hole-punches to a direct connection, and the instance-hosted
  /// `/player` build talks to its own origin over plain HTTP; neither costs
  /// the project anything, so both stay uncapped and unblocked. Shared by the
  /// streaming-session cap and the browser-support gate below, so both agree
  /// on exactly which sessions are relayed.
  bool get _relayed => kIsWeb && !isInstanceHostedWeb;

  /// Why this browser cannot play a relayed HLS stream, or null when it can.
  ///
  /// Only ever consulted for [_relayed] sessions, and that distinction is the
  /// whole point. On public web the manifest and every segment are served by a
  /// Service Worker out of the page's p2p connection. The instance-hosted
  /// `/player` build serves a plain same-origin HTTP manifest with no worker
  /// in the path, where everything below plays, so nothing may be blocked
  /// there.
  ///
  /// The caller must consult this before `startStreamingSession`: past that
  /// point an FFmpeg transcode is running on the instance and relay bytes are
  /// being spent on a session that can only end in a spinner.
  ///
  /// [CodecSupport.prefersNativeHls] is deliberately *not* consulted here.
  /// media_kit skips hls.js for any browser answering `canPlayType(
  /// 'application/vnd.apple.mpegurl')` non-empty, and Chromium 149 answers
  /// `maybe`, so that predicate is true on desktop Chrome. There the media
  /// element's own loader was measured fetching both the manifest and its
  /// segment through the Service Worker, so it works. Blocking on it would
  /// turn away most of this site's viewers. Whether WebKit's loader does the
  /// same is the open question, and it needs the manual browser matrix to
  /// answer, not a guess. See that getter's doc.
  PlaybackIssue? _relayedPlaybackBlocker() {
    if (!_relayed) return null;

    // Neither MediaSource nor ManagedMediaSource, so hls.js cannot run at all.
    // iOS Safari below 17.1 is the real-world case.
    if (!CodecSupport.hasHlsMediaSourceSupport) {
      return PlaybackIssue.browserUnsupported;
    }

    return null;
  }

  /// The rung the server reported actually applying, which is what gets
  /// displayed. These differ on a relay connection, where the cap is not
  /// negotiable by the client. Null until a session echoes its caps back,
  /// and reset on every re-initialization so a value from the previous
  /// session cannot label the new one.
  QualityRung? _effectiveQuality;

  /// Ladder for the current file, derived from its source height.
  ///
  /// Original alone — the initial value, and what the downloaded and offline
  /// branches leave in place — hides the control: a local file has no
  /// session to restart and nothing to switch between.
  List<QualityRung> _qualityLadder = const [QualityRung.original];

  /// What the Original rung would do for this file's candidates.
  ///
  /// Cached because the candidate list is not retained after
  /// [_initializePlayer]. Defaults to re-encoding required until candidates
  /// resolve (honest worst case; matches the spec fallback).
  OriginalDelivery _originalDelivery = OriginalDelivery.transcode;

  // Total duration from server (for HLS streams where playlist duration is incomplete)
  Duration? _totalDuration;

  // The mapping from the player's stream-local positions onto real media
  // positions. Populated in two stages for HLS: first with just the
  // resolved duration (offset zero) as soon as it's known — so a cast
  // chosen before the session negotiates still gets a real duration — then
  // rebuilt with the session's echoed start offset once it starts. Stays at
  // its zero default for direct play and offline playback, which hold the
  // whole file and need no correction.
  StreamTimeline _timeline = StreamTimeline.zero;

  /// Set once a cast takes this file over from the local player. The cast
  /// reports progress from then on; the paused player here would write its
  /// old position over it. A field rather than a read of `isCastingProvider`
  /// because [dispose] saves too, and `ref` is gone by then.
  bool _handedToCast = false;

  // Desktop feature state
  final FocusNode _focusNode = FocusNode();

  /// Focus target for the play/pause control, so revealing the OSD lands the
  /// viewer on a real control. Owned here rather than by the chrome because
  /// the key handler that reveals the chrome lives here and is the only caller
  /// that needs to move focus into it.
  final FocusNode _osdPlayPauseFocus = FocusNode(debugLabel: 'osd-play-pause');

  /// Focus target for the error page's Retry, which a remote could not reach
  /// from [_focusNode]: that node fills the screen, so directional traversal
  /// finds nothing beyond its edges.
  final FocusNode _retryFocus = FocusNode(debugLabel: 'player-error-retry');

  /// Focus target for the OSD's scrub bar on the remote tier. Owned here for
  /// the same reason as [_osdPlayPauseFocus]: the key handler that starts a
  /// scrub from a hidden OSD is the caller that moves focus onto it.
  final FocusNode _scrubberFocus = FocusNode(debugLabel: 'osd-scrubber');

  /// D-pad scrub state. Reads the live player and timeline on every call,
  /// so it survives player re-initialisation and source switches without
  /// being rebuilt.
  late final ScrubController _scrub = ScrubController(
    position: () {
      final player = _player;
      return player == null
          ? Duration.zero
          : _timeline.toReal(player.state.position);
    },
    duration: () {
      final player = _player;
      return player == null
          ? Duration.zero
          : _timeline.resolveDuration(player.state.duration);
    },
    onCommit: seekToReal,
  );

  /// Trickplay frames for the scrub bubble, for the file that is playing.
  /// Null over p2p and off the remote tier; see [_attachScrubThumbnails].
  ScrubThumbnails? _scrubThumbnails;

  /// Wraps the whole OSD so the screen can ask "is focus anywhere in the
  /// chrome?" rather than "is it on play/pause?".
  ///
  /// `hasFocus` is true for a node when any descendant holds focus, which is
  /// what makes one node sufficient here. It takes no focus itself and is
  /// skipped by traversal — the same shape `RailFocusScroller` uses — so it
  /// adds no stop and changes no order.
  final FocusNode _chromeFocusNode = FocusNode(
    debugLabel: 'osd-chrome',
    skipTraversal: true,
    canRequestFocus: false,
  );

  /// Handle on the OSD's shown or hidden state, so `_handleKeyEvent` can
  /// decide what an arrow press means and reveal the chrome on demand.
  final ChromeVisibilityController _chromeVisibility =
      ChromeVisibilityController();

  /// Fullscreen state, owned by the controller and sourced from platform
  /// events. Deliberately not a local bool: the previous field was flipped
  /// optimistically and never learned that the platform had refused, which is
  /// why the button reported "exit fullscreen" over an inline video on
  /// iPhone Safari.
  final FullscreenController _fullscreen = FullscreenController(
    backendFactory: PlayerScreen.debugFullscreenBackendFactory,
  );

  /// Live while the screen is mounted. Carries refused requests to the viewer;
  /// see [_onFullscreenFailure].
  StreamSubscription<FullscreenFailure>? _fullscreenFailures;

  // Always-on-top state. Not persisted — starts false for every playback
  // session and is force-disabled in dispose() if still true, so it never
  // leaks into the browse/library window behind this one.
  bool _isAlwaysOnTop = false;

  /// Fit or Fill. Starts at Fit and is replaced by the saved choice once
  /// [VideoScalingPrefs] answers, which is a box read and lands before the
  /// first frame of video in practice. A choice made before that answer
  /// arrives wins: see [_scalingTouched].
  VideoScaling _scaling = VideoScaling.fit;

  /// Set once the user has picked a mode, so a late [_loadScaling] cannot
  /// overwrite it with the older saved value.
  bool _scalingTouched = false;

  /// Skippable segments for the file being played. See [SegmentSkipper].
  final SegmentSkipper _segmentSkipper = SegmentSkipper();

  /// The season being played and the "Up Next" prompt. See
  /// [UpNextController].
  late final UpNextController _upNext = UpNextController(
    fetchSeason: (season) => _session.seasonEpisodes(season),
    isDownloaded: (episodeId) async {
      final manager = await ref.read(downloadManagerProvider.future);
      return manager.getDownloaded(
            ItemRef(
              sourceId: _session.item.sourceId,
              kind: ItemKind.episode,
              externalId: episodeId,
            ),
          ) !=
          null;
    },
    navigate: _navigateToEpisode,
    navigateSequence: _navigateToSequence,
    playingSignal: () {
      final player = _player;
      return player == null
          ? null
          : (playing: player.state.playing, changes: player.stream.playing);
    },
    isEpisode: () => widget.mediaType == 'episode',
    hasShow: () => _showId != null,
    seasonNumber: () => _seasonNumber,
    isDownloadedSource: () => _isDownloadedSource,
    mounted: () => mounted,
    onChanged: () => setState(() {}),
  );

  /// Reports this screen's playback to the macOS Dock menu. Claimed in
  /// [initState] so a newer screen's claim supersedes this one before this
  /// one disposes; see [NowPlayingPublisher].
  late final NowPlayingPublisher _nowPlaying;

  /// Re-bound per `Player`, like [_errorSubscription].
  StreamSubscription<bool>? _nowPlayingSubscription;

  /// Player events that change what the OS media session shows but that
  /// [_publishNowPlaying] does not already cover.
  final List<StreamSubscription<Object?>> _mediaSessionSubscriptions = [];

  Future<void> _cancelMediaSessionSubscriptions() async {
    final subscriptions = List.of(_mediaSessionSubscriptions);
    _mediaSessionSubscriptions.clear();
    for (final sub in subscriptions) {
      await sub.cancel();
    }
  }

  /// Reshapes the OS window to the video's aspect on desktop. A no-op
  /// everywhere else, so no platform check is needed at the call sites.
  ///
  /// Nullable rather than `late final`: it is assigned in [initState] after
  /// two `ref.read` calls and two `fireImmediately` listener callbacks, any
  /// of which could throw first. `dispose()` always reaches
  /// `_windowSizer?.detach()` regardless of how far `initState` got, and a
  /// `late` field that was never assigned would throw
  /// `LateInitializationError` there instead of letting `dispose` finish.
  PlayerWindowSizer? _windowSizer;

  /// Identity handle for this screen's presentation lease. The controller
  /// tracks owners by identity, so a route replacement (a different player
  /// route, not an episode advance, which reuses this State) has a handle
  /// distinct from this one's, and only the last release restores the system
  /// bars and normal orientations.
  final Object _presentationLeaseOwner = Object();

  /// Whether [initState] acquired the lease above, so [dispose] releases only
  /// what this screen actually owns.
  bool _ownsPresentationLease = false;

  /// Tracks local playback activity so global cast bars are suppressed
  /// during active on-device playback.
  LocalPlaybackNotifier? _localPlaybackNotifier;
  late final PlayingSource _playingSource;
  bool _acquiredPlayback = false;

  @override
  void initState() {
    super.initState();
    unawaited(_loadScaling());
    _invalidator = ref.read(invalidatorProvider);
    _surfaceOutput = ref.read(videoSurfaceOutputProvider.notifier);
    _mediaProxy = ref.read(mediaProxyProvider);
    // The SMB loopback listener heals independently of the media proxy, and
    // each heal only concerns playback through its own listener: any other
    // would be reopened for nothing and spend the lost-source throttle
    // window. Web has no SMB native, so there is nothing to listen to.
    _proxyHealSubscription = _mediaProxy.heals.listen((heal) {
      if (!playsFromSmb(_session)) _onProxyHeal(heal);
    });
    if (!kIsWeb) {
      final smb = ref.read(smbNativeProvider);
      _smbNative = smb;
      _smbHealSubscription = smb.heals.listen((heal) {
        if (playsFromSmb(_session)) _onProxyHeal(heal);
      });
    }
    _remoteTargetController = ref.read(remoteTargetControllerProvider);
    _remoteTargetController.attachPlayer(this);
    _nowPlaying = ref.read(nowPlayingPublisherProvider)..claim(this);
    final localPlaybackNotifier = ref.read(
      localPlaybackActiveProvider.notifier,
    );
    _localPlaybackNotifier = localPlaybackNotifier;
    Future.microtask(() {
      if (mounted) {
        _acquiredPlayback = true;
        localPlaybackNotifier.acquire();
      }
    });

    // Seeded here rather than read at each branch: an entry-point that already
    // said "Continue" has answered the resume question, and all three
    // initialization branches must honour that, not just the streaming one.
    _resumeOverrideSeconds = widget.resumeSeconds;

    _session = widget.session;
    _playingSource = ref.read(playingSourceProvider)
      ..claim(this, _session.item.sourceId);

    // Before `_initializePlayer`: attach pauses geometry persistence and
    // snapshots the browse window, and the snapshot must be taken before
    // anything reshapes the window.
    final windowSizer =
        widget.createWindowSizer?.call() ?? createPlayerWindowSizer();
    _windowSizer = windowSizer;
    unawaited(windowSizer.attach());

    _loadAutoSkipPreference();
    playerFullscreenSession.join(_fullscreen);
    _fullscreen.isFullscreen.addListener(_onFullscreenChanged);
    // Availability moves at runtime on web: the media element route is not
    // ready until a player is attached, and a refused request can retire the
    // route mid-session. The button follows it, so the rebuild has to as well.
    _fullscreen.available.addListener(_onFullscreenChanged);
    _fullscreenFailures = _fullscreen.failures.listen(_onFullscreenFailure);
    _initializePlayer();

    // An auto-hidden OSD that kept focus would swallow the next OK: the
    // focused control is still live but no longer on screen, so the press
    // would activate something the viewer cannot see. Handing focus back to
    // the player makes the next reveal start from a known place.
    _chromeVisibility.addListener(_onChromeVisibilityChanged);

    // Keep one shared lease for the complete player route lifetime. During a
    // route replacement (a different player route, not an episode advance,
    // which reuses this State), the incoming and outgoing screens hand this
    // lease off without briefly restoring the system bars or orientations.
    _ownsPresentationLease = PlayerScreen.wantsImmersivePresentation(
      isMobile: PlatformFeatures.isMobile,
      directionalPrimary: InputCapabilities.directionalPrimary,
    );
    if (_ownsPresentationLease) {
      playerPresentationLeaseController.acquire(
        _presentationLeaseOwner,
        lockLandscape: PlayerScreen.wantsForcedLandscape(
          isMobile: PlatformFeatures.isMobile,
          directionalPrimary: InputCapabilities.directionalPrimary,
          isTablet: PlayerScreen.isTabletSized(
            logicalScreenSize: _logicalDisplaySize(),
          ),
        ),
      );
    }

    // Register beforeunload handler for web to terminate HLS session on tab close
    if (kIsWeb) {
      web_lifecycle.registerBeforeUnload(_terminateHlsSession);
    }
  }

  /// Loads the new file when this State is handed a different one.
  ///
  /// Only a route that keeps its page across items gets here. The source player
  /// route and the queue player key by item and build a new State instead; see
  /// `FullscreenSession`.
  ///
  /// go_router keys `/player/:type/:id`'s page off the route *pattern* rather
  /// than the resolved location (`go_router/lib/src/match.dart:231`:
  /// `pageKey: ValueKey<String>(newMatchedPath)`, where `newMatchedPath` is
  /// `concatenatePaths(matchedPath, route.path)`). `_navigateToEpisode`'s own
  /// first `context.go` mounts a new State instead, because the player was
  /// opened with `context.push` (the usual case, see
  /// `test/core/router/player_route_handoff_test.dart`) and a pushed page is
  /// keyed per push rather than per pattern. Every advance after that first
  /// one -- `_navigateToEpisode`'s `context.go`, a remote `LoadContent`, a
  /// deep link while playing -- goes between two declarative player
  /// locations with the same pattern key, so it updates this State in place
  /// instead of building a new one, and [_switchToFile] does the per-file
  /// teardown and reload -- including re-entering [_initializePlayer] -- that
  /// a new State would otherwise have done in `initState`.
  @override
  void didUpdateWidget(PlayerScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_mediaKeyOf(oldWidget) == _mediaKey) return;
    // The session is bound to one file, so a new file brings a new session.
    if (!identical(widget.session, oldWidget.session)) {
      _session = widget.session;
      _playingSource.claim(this, _session.item.sourceId);
    }
    unawaited(_switchToFile(oldWidget));
  }

  /// Replaces the file this State plays with the one `widget` now names.
  ///
  /// [previous] is the widget the old file came from. `widget` already names
  /// the new file here, so anything that must still address the old one
  /// (its progress save) takes [previous]'s identity explicitly.
  ///
  /// Screen-scoped state (window sizer, fullscreen, presentation lease, proxy
  /// hold) is deliberately untouched: this is the same screen, and tearing
  /// any of it down would exit fullscreen or reshape the window on every
  /// episode advance.
  ///
  /// Everything the old file owns is detached from State before this
  /// function's own first `await` -- every statement up to (and including)
  /// starting [disposal] below runs synchronously, with no suspension point
  /// in between. `didUpdateWidget` calls this unawaited, so nothing stops a
  /// second file switch (a remote command, a fast deep link, up-next racing
  /// a manual tap) from starting on this same State while this one is still
  /// awaiting its own save or session end. Without the synchronous detach, a
  /// second switch's *own* first step -- saving progress for the file it is
  /// leaving -- would still find this switch's `_player`, undisposed, and
  /// credit this switch's position to the second switch's id. The same
  /// applies to `dispose()`'s fire-and-forget save, which reads whatever
  /// `_player` and `widget` (already the new file) happen to hold at the
  /// moment the screen goes away. [_saveProgressFor] already bails out at
  /// its first line when `_player` is null, so detaching it here is what
  /// makes both races harmless: a second switch's own save, and dispose's,
  /// simply find nothing left to save.
  Future<void> _switchToFile(PlayerScreen previous) async {
    final gen = ++_loadGeneration;

    // Started here, not awaited yet -- an async function runs synchronously
    // up to its own first `await`, and that covers every read
    // [_saveProgressFor] and `ProgressService`'s sync helpers do
    // (`_player`, `_progressStore`, `_progressService`, `_isDownloadedSource`,
    // `_totalDuration`, and `player.state.position`/`duration` inside
    // `resolveSync`) -- so the old file's position is captured before the
    // detach below ever runs.
    final save = _bestEffort(
      'save progress',
      () => _saveProgressFor(
        mediaType: previous.mediaType,
        mediaId: previous.mediaId,
      ),
    );

    _stopVerification();
    // The old file's neighbours must not outlive the file: until
    // [_resetPerFileState] runs (after the save, session end and disposal) a
    // keyboard or remote next/previous would pair them with the new session.
    if (mounted) {
      setState(() {
        _upNext.clearSequence();
        _upNext.clearSeason();
        _upNext.reset();
        _isLoading = true;
      });
    } else {
      _upNext.clearSequence();
      _upNext.clearSeason();
      _upNext.reset();
      _isLoading = true;
    }

    // Ends the old file's server session without `_terminateHlsSession`,
    // which would also release this screen's proxy hold.
    final playback = _playback;
    _playback = null;

    // Also started here, not awaited yet: [_disposePlayer] nulls `_player`
    // and `_videoController` at its own very first (synchronous) lines,
    // before its own first `await` -- see its doc comment. So by the time
    // this line returns, `_player` is already gone from State.
    final disposal = _bestEffort('dispose player', _disposePlayer);

    await save;
    await _bestEffort('end session', () async => playback?.endSession());
    await disposal;
    // A second switch that started while this one was still awaiting above
    // has already bumped `_loadGeneration` past `gen` (and may already have
    // reloaded, registering sidecars of its own). Only the most recent switch
    // may discard sidecars or reload; it discards this switch's old ones too,
    // since they are still in the list.
    if (!_isCurrentLoad(gen)) return;
    for (final path in _imageSidecarPaths) {
      unawaited(discardImageSidecar(path));
    }
    _imageSidecarPaths.clear();
    _subtitleBodyFetches.clear();
    _resumeOverrideSeconds = widget.resumeSeconds;
    await _initializePlayer();
  }

  /// Runs one teardown step of [_switchToFile], logging instead of throwing,
  /// so an unreachable server cannot strand the viewer on the old file.
  Future<void> _bestEffort(String step, Future<void> Function() action) async {
    try {
      await action();
    } catch (e) {
      debugPrint('[PlayerScreen] File switch: $step failed: $e');
    }
  }

  /// Read the auto-skip preferences once at mount.
  ///
  /// Failure is not propagated: secure storage being unreadable is no reason
  /// to fail playback. Each preference is read on its own, so one unreadable
  /// key leaves the other's value intact and its own at the skipper default
  /// (intros manual, commercials skipped).
  Future<void> _loadAutoSkipPreference() async {
    final settings = ref.read(settingsServiceProvider);
    await _readAutoSkip(
      settings.getAutoSkipSegments,
      (enabled) => _segmentSkipper.autoSkipIntroCredits = enabled,
    );
    await _readAutoSkip(
      settings.getAutoSkipCommercials,
      (enabled) => _segmentSkipper.autoSkipCommercials = enabled,
    );
    // Only now may anything be skipped automatically, whether the reads
    // succeeded or fell back to the defaults.
    _segmentSkipper.preferencesLoaded();
  }

  Future<void> _readAutoSkip(
    Future<bool> Function() read,
    void Function(bool) apply,
  ) async {
    try {
      final enabled = await read();
      if (!mounted) return;
      apply(enabled);
    } catch (e) {
      debugPrint('[PlayerScreen] Could not read auto-skip preference: $e');
    }
  }

  /// The file's subtitle tracks, in the shape the cast stack wants.
  ///
  /// `url` here is still the media-file URL; `CastRouteResolver` rewrites it
  /// to a session path once a route exists. Only `trackId` and `language`
  /// survive that rewrite, but the URL is what the progressive DLNA route
  /// keeps using, so it is carried rather than blanked.
  ///
  /// `deliverable` is one half of the filter: image tracks (PGS, VobSub)
  /// must never be offered, since a receiver fetching one gets a 415. `url`
  /// is allowed to be null here — `SubtitleTrack.fromDownload` deliberately
  /// leaves it null for a track that was just downloaded but never had a
  /// media-file URL assigned — and is passed through as an empty string.
  /// That is only a progressive-route concern: `CastRouteResolver.
  /// _progressiveSubtitles` drops any track it can't build a URL for, while
  /// the session-addressed (HLS) routes ignore this field entirely and
  /// rewrite it from `trackId`.
  ///
  /// The other half is `CastSubtitleTrack.isServableTrackId`. In direct play
  /// `_detectTracks` replaces `_subtitleTracks` with media_kit's own track
  /// list for every embedded track, carrying synthetic ids like `mk_0` (see
  /// the comment there). Those have no url and default to `deliverable`, so
  /// dropping the old `url != null` half of this filter (to let a
  /// just-downloaded sidecar through) would also let `mk_0` through — and
  /// `CastRouteResolver._sessionSubtitles` builds `subs_mk_0.vtt` for it
  /// unconditionally, which `Mydia.Streaming.SessionSubtitles`'s anchored
  /// filename regex rejects outright, so the receiver 404s and shows
  /// nothing. Filtering on id shape instead keeps downloaded sidecars (UUID,
  /// null url) working while excluding every `mk_` id — at the cost that a
  /// direct-play session, whose whole `_subtitleTracks` list is `mk_` ids
  /// plus sidecars, now offers no *embedded* subtitles to a receiver at all,
  /// only sidecars. That is strictly better than offering ids that 404, but
  /// it is a real gap: there is no server-side stream index to fall back to
  /// here, because media_kit's own track ordering is not guaranteed to match
  /// ffprobe's, and guessing one would show the wrong subtitle instead of
  /// none.
  List<CastSubtitleTrack> _castSubtitleTracks() => _subtitleTracks
      .where(
        (track) =>
            track.deliverable && CastSubtitleTrack.isServableTrackId(track.id),
      )
      .map(
        (track) => CastSubtitleTrack(
          trackId: track.id,
          url: track.url ?? '',
          label: context.l10n.subtitleTrackName(track),
          language: track.language,
        ),
      )
      .toList();

  /// Start on the receiver instead of locally, when a device was chosen
  /// before playback began.
  ///
  /// Returns true when a cast was started, in which case the caller must not
  /// build a local `Player` — the point of choosing a device up front is that
  /// the file never opens on this machine. Called from three points inside
  /// [_initializePlayer], each immediately before it would otherwise start
  /// local-only setup (HLS session negotiation, the P2P proxy, or opening a
  /// downloaded file): the offline-playback branch, the "already downloaded,
  /// still online" branch, and the network streaming branch. Checking before
  /// that setup — rather than once at the top of [_initializePlayer], or once
  /// right before each `Player` is constructed — means a chosen cast target
  /// never pays for local streaming infrastructure it immediately throws
  /// away, while still reaching the metadata fetch that populates
  /// `_totalDuration` on the streaming path.
  ///
  /// [plan] is resolved by the caller before this runs, on every branch that
  /// calls it — so the receiver starts where the user asked, instead of
  /// always at zero the way it did when each of the three call sites reached
  /// this before the resume decision existed.
  ///
  /// [fileId] is the file id to hand the receiver. Callers before the
  /// streaming-candidates fetch pass `widget.fileId` (there is no other id
  /// yet); the caller after it must pass `playFileId` instead, so a self-heal
  /// that swaps in the server-ranked file for local playback (see
  /// [MydiaPlaybackSession.candidates]) reaches the receiver too, rather than
  /// sending it the id the server just rejected.
  ///
  /// [loadGeneration] is the caller's own `gen` (like
  /// [_openPlayerAndStart]'s). Both awaits below -- resolving the cast
  /// manager and `startCast` itself -- can outlast this load: a file switch
  /// (or a second cast request) can bump `_loadGeneration` while either is in
  /// flight, and this call must not start a cast for a file this State has
  /// already moved past. Rechecked right before `startCast`, closing the
  /// manager-resolution window; once `startCast` itself is in flight there is
  /// no cancellation to fall back on, so a switch landing during that
  /// specific await can still launch a stale cast; every caller's own
  /// `_isCurrentLoad(gen)` check right after this returns is what stops the
  /// stale load from acting on it. A stale caller gets `false` here (no cast
  /// was started), which -- unlike returning `true` -- falls through to that
  /// existing post-await guard instead of skipping it.
  Future<bool> _castToTargetIfSet(
    ResumePlan plan, {
    required String fileId,
    int? loadGeneration,
  }) async {
    if (!_session.features.contains(PlaybackFeature.cast)) return false;
    final target = ref.read(castTargetProvider);
    if (target == null) return false;

    // Downloaded media lives only on this device; the route resolver has no
    // server-side file to hand the receiver. Playing locally is the useful
    // outcome, but silently ignoring the chosen device is not, so say why.
    if (fileId == 'offline') {
      if (mounted) {
        showToast(context, context.l10n.castDownloadsCannotCast);
      }
      return false;
    }

    try {
      final manager = await ref.read(castSessionManagerProvider.future);
      // Superseded while resolving the manager: this load's plan and file id
      // already belong to a file this State has moved past. Bail before the
      // side effect a stale caller cannot take back -- launching a cast on
      // the receiver for the wrong file.
      if (loadGeneration != null && !_isCurrentLoad(loadGeneration)) {
        return false;
      }
      await manager.startCast(
        device: target,
        request: CastLaunchRequest.forContent(
          content: _castContent(fileId),
          // Sent to the receiver, and read after an await: no `context`.
          title: widget.title ?? currentAppLocalizations().playerUntitled,
          duration: _knownCastDuration(),
          startPosition: plan.position,
          subtitles: _session is SourcePlaybackSession
              ? const []
              : _castSubtitleTracks(),
        ),
      );
      // The target and the session coexist deliberately: the target is what
      // the user chose, the session is what is connected. Clearing it here
      // would drop the cast icon to white mid-cast. Opting out is the bar's ✕
      // or Stop, both of which disconnect — and "every future playback casts"
      // is the correct behaviour while the user is visibly connected to a TV.
      return true;
    } catch (e) {
      // A dead screen is the one outcome worse than not casting: fall through
      // so the user still gets their episode. The chosen device is kept, so
      // the bar offers a reconnect rather than silently discarding it.
      debugPrint('[PlayerScreen] Cast target failed, playing locally: $e');
      if (mounted) {
        if (e is CastBackendException) {
          showCastErrorToast(
            context,
            e,
            ref: ref,
            isMydiaTarget: target.protocol == CastProtocolKind.mydia,
          );
        } else {
          showToast(
            context,
            context.l10n.castStartFailed('$e'),
            kind: ToastKind.error,
          );
        }
      }
      return false;
    }
  }

  /// Clears everything that describes one file's playback, before a load.
  ///
  /// Runs at the top of every [_initializePlayer]: first mount, a cast-stop
  /// restart, and a file switch on a reused State (see [didUpdateWidget]).
  /// Pure; the `setState` that follows in [_initializePlayer] rebuilds.
  void _resetPerFileState() {
    // Cleared up front so the branches that never reach a streaming session —
    // offline, and already-downloaded — cannot inherit a ladder derived for a
    // previous one. Both return early below, and a local file has no session
    // to restart and nothing to switch between, so Original alone is right
    // for them and hides the control.
    _qualityLadder = const [QualityRung.original];
    _effectiveQuality = null;
    _originalDelivery = OriginalDelivery.transcode;
    // A stale plan from the previous file must not offer a control, or
    // narrate its old delivery, for the one about to load.
    _plan = null;
    _planInputs = null;
    _lastGoodPosition = null;
    _lastLostSourceReopen = null;
    _pendingProxyHeal = false;
    // A choice carried by a switch that never landed belongs to the source
    // this load replaces, and a fresh load starts with no choice made.
    _subtitleIntentAcrossSwitch = null;
    _subtitleChosenThisPlayback = false;
    // The preference belongs to the show, not the file, so it is refetched
    // with the new file's media-file document rather than carried. Clearing
    // it here means a file whose query has not landed yet cannot apply the
    // previous episode's answer to this one.
    _subtitlePreference = null;
    _preferenceAppliedForPlayback = false;
    _preferenceApplyRetries = 0;

    // Each load branch sets these again; a load that stops early (an error
    // before its branch) must not keep the previous file's answer.
    _isDownloadedSource = false;
    _releaseDownload();
    _progressStore = null;
    _progressService?.dispose();
    _progressService = null;
    // Once per file: crossing 90% on the next episode must invalidate again.
    _watchedInvalidationSent = false;

    // These are all re-fetched by `_fetchProgressAndEpisodes` (detail and
    // season queries) or the offline/downloaded-progress branches below, but
    // only on success. A failed or empty detail query used to leave whatever
    // the previous file left behind in place: the new file could offer the
    // old one's resume position, subtitle tracks, or episode list. Clearing
    // them here means a load that stops before its branch reassigns them
    // shows nothing for this file rather than something stale for the last
    // one. `_saveProgressFor` for the file this reset is replacing already
    // ran synchronously in `_switchToFile`, before this reset, so clearing
    // `_totalDuration` here cannot affect that save.
    _savedPositionSeconds = null;
    _savedDurationSeconds = null;
    _serverLastWatchedAt = null;
    _runtimeMinutes = null;
    _osdDetail = null;
    _totalDuration = null;
    // Only the streaming branch sets these, so a downloaded file would keep
    // the previous stream's length, start offset, file id and thumbnails.
    _timeline = StreamTimeline.zero;
    _playFileId = null;
    _scrubThumbnails?.dispose();
    _scrubThumbnails = null;
    _handedToCast = false;
    _serverSubtitleTracks = [];
    // Keyed by the server's stream index, which the next file uses for a
    // track of its own. mpv's half stays: [_applySubtitleTracks] refills it
    // only when the list it derives changes.
    _mediaKitSubtitleTrackMap.removeWhere(
      (id, _) => !isMpvNativeSubtitleTrackId(id),
    );
    _windowSubtitleTracks.clear();
    _bakedSubtitleOffsets.clear();
    _serverAudioStreams = null;
    _pendingInitialAudio = null;
    _webStartSettled = false;
    _showId = widget.showId;
    _seasonNumber = widget.seasonNumber;
    _upNext.clearSeason();
    _upNext.clearSequence();
    _upNext.reset();
  }

  Future<void> _initializePlayer() async {
    final gen = ++_loadGeneration;
    // Flushes whatever the *previous* load's timeline reached before this
    // one takes over the field -- e.g. `_restartLocalPlayback` calling this
    // again after a cast session ends abandons the cast-era timeline, which
    // would otherwise never print. A no-op on the very first call, when
    // `_playTimeline` is still null.
    _playTimeline?.logOnce();
    _playTimeline = StartupTimeline('playback');
    _resetSegmentsIfMediaChanged();
    _resetPerFileState();

    try {
      setState(() {
        _isLoading = true;
        _error = null;
        _autoplayBlocked = false;
      });

      final isOfflineMode = !_session.reachable;

      // Check for downloaded content first (before any network operations).
      // Looked up under the session's own source, so a third-party id never
      // finds a home download that happens to share it.
      final downloadedMedia = kIsWeb
          ? null
          : (await ref.read(downloadManagerProvider.future))
                .getDownloaded(_session.item);
      if (!_isCurrentLoad(gen)) return;
      // From here on, so that cleanup cannot delete the file between finding
      // it and opening it.
      if (downloadedMedia != null) _holdDownload();

      // In offline mode, only downloaded content can be played
      if (isOfflineMode) {
        if (downloadedMedia == null || kIsWeb) {
          setState(() {
            _error = (l10n) =>
                l10n.playbackIssueText(PlaybackIssue.notAvailableOffline);
            _isLoading = false;
          });
          return;
        }

        final offlinePath = await _resolveDownloadedFilePath(
          downloadedMedia.filePath,
        );
        if (!_isCurrentLoad(gen)) return;
        if (offlinePath == null) {
          _releaseDownload();
          setState(() {
            _error = (l10n) =>
                l10n.playbackIssueText(PlaybackIssue.downloadMissing);
            _isLoading = false;
          });
          return;
        }

        // The whole file is on disk, so this is direct play in every sense
        // `seekToReal` and `_detectTracks` care about: no HLS session exists
        // to restart, and media_kit's own duration is already the true
        // runtime.
        _isDirectPlay = true;

        _isDownloadedSource = true;
        try {
          _progressStore = await ref.read(playbackProgressStoreProvider.future);
        } catch (e) {
          debugPrint('Could not open local progress store: $e');
        }
        if (!_isCurrentLoad(gen)) return;

        // No server is reachable, so the saved position comes from whatever a
        // previous offline session recorded locally. The stored duration is
        // preferred over the download's own runtime metadata: it reflects the
        // media's real duration as measured during actual playback, while
        // `runtime` is catalog metadata that can be missing or approximate.
        // Without either, `shouldOfferResume` declines and this path silently
        // loses its prompt.
        final localProgress = _progressStore?.get(_progressKey);
        _savedPositionSeconds = localProgress?.positionSeconds;
        _savedDurationSeconds = localProgress?.durationSeconds;
        _totalDuration =
            _savedDurationSeconds != null && _savedDurationSeconds! > 0
            ? Duration(seconds: _savedDurationSeconds!)
            : (downloadedMedia.runtime != null
                  ? Duration(minutes: downloadedMedia.runtime!)
                  : null);

        final plan = await resolveResumePlan(
          savedPositionSeconds: _savedPositionSeconds,
          realDuration: _totalDuration,
          resumeOverride: _consumeResumeOverride(),
          mounted: mounted,
          ask: (saved, total) async {
            if (!_isCurrentLoad(gen)) return null;
            return showResumeDialog(context, saved, total);
          },
        );
        if (plan == null) {
          _releaseDownloadOf(gen);
          return;
        }
        if (!_isCurrentLoad(gen)) return;

        if (await _castToTargetIfSet(
          plan,
          fileId: widget.fileId,
          loadGeneration: gen,
        )) {
          _releaseDownloadOf(gen);
          return;
        }
        if (!_isCurrentLoad(gen)) return;

        _noteDownloadOpened();
        await _openPlayerAndStart(
          offlinePath,
          {},
          plan: plan,
          loadGeneration: gen,
        );
        return;
      }

      // In online mode, if content is downloaded locally, play it directly
      // without requiring network for streaming
      if (downloadedMedia != null && !kIsWeb) {
        final localPath = await _resolveDownloadedFilePath(
          downloadedMedia.filePath,
        );
        if (!_isCurrentLoad(gen)) return;
        if (localPath != null) {
          debugPrint('Playing from local file: $localPath');

          // Try to initialize progress sync (optional - local playback
          // works even if server is unreachable)
          try {
            final progress = await _session.openProgress();
            if (!_isCurrentLoad(gen)) return;
            _progressService = progress;
            await _fetchProgressAndEpisodes(gen);
            if (!_isCurrentLoad(gen)) return;
          } catch (e) {
            debugPrint('Could not initialize progress sync: $e');
          }

          // Same reasoning as the offline branch above: the whole file is
          // already local, so this holds the whole file exactly like direct
          // play and must never be treated as a restartable HLS session.
          _isDirectPlay = true;

          _isDownloadedSource = true;
          try {
            _progressStore = await ref.read(
              playbackProgressStoreProvider.future,
            );
          } catch (e) {
            debugPrint('Could not open local progress store: $e');
          }
          if (!_isCurrentLoad(gen)) return;

          // Reconcile the server's progress (just loaded above) against
          // whatever this device recorded locally, e.g. during an earlier
          // offline session the server never heard about. The more
          // recently-updated side wins.
          final reconciled = pickNewerProgress(
            local: _progressStore?.get(_progressKey),
            serverPositionSeconds: _savedPositionSeconds,
            serverDurationSeconds: _savedDurationSeconds,
            serverLastWatchedAt: _serverLastWatchedAt,
          );
          _savedPositionSeconds = reconciled.positionSeconds;
          _savedDurationSeconds = reconciled.durationSeconds;

          // No candidates query runs on this branch — there is no server-side
          // stream to negotiate — so the runtime has to come from whatever
          // was just reconciled above. `shouldOfferResume` declines outright
          // without one, which would silently cost this path its resume
          // prompt. Only `_totalDuration` is set, not `_timeline`: the file
          // is entirely local, so media_kit's own duration is the
          // authoritative one for everything else.
          _totalDuration = _resolveRealDuration(null);

          final plan = await resolveResumePlan(
            savedPositionSeconds: _savedPositionSeconds,
            realDuration: _totalDuration,
            resumeOverride: _consumeResumeOverride(),
            mounted: mounted,
            ask: (saved, total) async {
              if (!_isCurrentLoad(gen)) return null;
              return showResumeDialog(context, saved, total);
            },
          );
          if (plan == null) {
            _releaseDownloadOf(gen);
            return;
          }
          if (!_isCurrentLoad(gen)) return;

          if (await _castToTargetIfSet(
            plan,
            fileId: widget.fileId,
            loadGeneration: gen,
          )) {
            _releaseDownloadOf(gen);
            return;
          }
          if (!_isCurrentLoad(gen)) return;

          _noteDownloadOpened();
          await _openPlayerAndStart(
            localPath,
            {},
            plan: plan,
            loadGeneration: gen,
          );
          return;
        }
        debugPrint('Downloaded file not found, falling back to streaming');
        _releaseDownload();
      }

      // Online mode: the session sets up its own transport and progress.
      final preparation = await _session.prepareStreaming(
        owner: this,
        onProgress: _setLoadingStep,
        isCurrent: () => _isCurrentLoad(gen),
      );
      if (!_isCurrentLoad(gen)) return;
      final StreamingSetup setup;
      switch (preparation) {
        case StreamingSuperseded():
          return;
        case StreamingUnavailable(:final problem):
          if (mounted) {
            setState(() {
              _error = (l10n) => l10n.playbackProblemText(problem);
              _isLoading = false;
            });
          }
          return;
        case StreamingReady(setup: final ready):
          setup = ready;
      }
      _progressService = setup.progress;

      // Ask about the *file* the user picked. Keying this on mediaId left
      // the server to pick one of the item's files with no way to express the
      // user's choice, and its pick then won on the direct-play path below.
      //
      // The exception is the `'offline'` sentinel: a downloaded item whose
      // local file has gone missing falls through to streaming from above,
      // still carrying that sentinel instead of a real file id. There is no
      // file to ask about, so ask about the media item and let the server rank.
      final byFile = widget.fileId != 'offline';
      // Started now and awaited below: it shares nothing with the queries in
      // `_fetchProgressAndEpisodes`, and never throws (it catches everything).
      final candidatesFuture = _session.candidates(
        byFile ? CandidateScope.file : CandidateScope.item,
      );

      // Fetch saved progress and episode list for TV shows
      await _fetchProgressAndEpisodes(gen);
      if (!_isCurrentLoad(gen)) return;
      _playTimeline?.mark('queries_done');

      // Fetch streaming candidates to determine optimal strategy
      if (mounted) {
        setState(() {
          _loadingStep = const LoadingStep(
            LoadingStepKind.checkingCompatibility,
          );
        });
      }

      var candidatesFetch = await candidatesFuture;
      if (!_isCurrentLoad(gen)) return;

      // A selected file can go missing out from under a live route: a
      // quality upgrade replaces an episode's file, writing a new
      // `media_files` row and deleting the old one, and the route still
      // carries the old id. The server tells us that explicitly —
      // `serverRejected`, a GraphQL error, not a transport failure — so
      // re-ask by media item and let the server rank a file that still
      // exists, the same fallback the offline sentinel already uses below.
      //
      // A transport failure (unreachable server, timeout, socket error) gets
      // no such retry: `serverRejected` is false in that case specifically so
      // this branch is skipped, and `playFileId` below keeps resolving to
      // `widget.fileId`. Falling back on a network blip would silently swap
      // the user's chosen file for a different one.
      var usesServerRankedFile = !byFile;
      if (byFile && candidatesFetch.serverRejected) {
        usesServerRankedFile = true;
        candidatesFetch = await _session.candidates(CandidateScope.item);
        if (!_isCurrentLoad(gen)) return;
      }

      final offer = candidatesFetch.offer;

      // Held for _openPlayerAndStart, which builds the media_kit Player and
      // has to set mpv's alang before opening the media.
      //
      // Only overwritten when the server actually answered. A null here is
      // either a failed candidates call (offline fall-through, transient
      // error) or a server too old to carry the field, and neither is a
      // statement that the viewer has no preference. Assigning `const []`
      // unconditionally would discard what `_rememberAudioLanguage` stored on
      // the previous episode whenever this State is reused for the next one
      // (a `go` between two declarative player locations; a pushed player
      // gets a new State instead, see
      // `test/core/router/player_route_handoff_test.dart`).
      final serverPreference = offer?.preferredAudioLanguages;
      if (serverPreference != null) {
        _preferredAudioLanguages = serverPreference;
      }

      // The file actually being played. Normally the user's choice; on the
      // offline fall-through, or when the selected file was rejected by the
      // server and re-asked above, it is whatever the server ranked highest
      // instead.
      //
      // On both of those fall-throughs there is no `widget.fileId` worth
      // falling back to if the candidates call itself failed (network
      // hiccup, server unreachable): `widget.fileId` is either the
      // `'offline'` sentinel or a file id the server has just said does not
      // exist. Sending either on to `StartStreamingSession` would just
      // repeat a failure this branch exists to avoid, so fail here instead
      // with a message the user can act on — the same
      // throw-into-the-surrounding-catch convention used above for the
      // missing P2P server address.
      final playFileId = usesServerRankedFile
          ? offer?.fileId ??
                (throw const PlaybackIssueException(
                  PlaybackIssue.noFileOffered,
                ))
          : widget.fileId;

      await _resolveQualityForFile(offer, gen);
      if (!_isCurrentLoad(gen)) return;

      final memory = await _openPlaybackMemory();
      if (!_isCurrentLoad(gen)) return;
      // Mydia keys stall and failure memory by server URL or p2p node; a
      // third-party session by its source id.
      final serverKey = setup.memoryKey;
      _memory = memory;
      _serverKey = serverKey;
      _streamViaP2p = setup.viaP2p;
      _playFileId = playFileId;
      // In the background: the list is only needed once the viewer opens
      // the audio sheet, and a slow answer must not hold playback.
      if (kIsWeb) unawaited(_fetchServerAudio(gen, playFileId));
      final thumbnails = setup.scrubThumbnails;
      if (thumbnails != null) {
        _attachScrubThumbnails(
          serverUrl: thumbnails.serverUrl,
          token: thumbnails.token,
          fileId: playFileId,
          isP2PMode: thumbnails.isP2PMode,
        );
      } else {
        _scrubThumbnails?.dispose();
        _scrubThumbnails = null;
      }
      // After an await: `ref` is only safe while mounted.
      final linkPath = mounted ? _currentLinkPath() : null;

      final inputs = PlanInputs(
        candidates: offer?.candidates ?? const [],
        isWeb: kIsWeb,
        typeSupported: CodecSupport.isTypeSupported,
        choice: QualityChoice.fromRung(_selectedQuality),
        sourceHeight: offer?.height,
        fileBitrateKbps: kbpsFromBitsPerSecond(offer?.bitrateBps),
        sourceHdrFormat: offer?.hdrFormat,
        sourceDolbyVisionProfile: offer?.dolbyVisionProfile,
        recentStall: linkPath == null
            ? null
            : memory?.recentStall(serverKey, linkPath, now: DateTime.now()),
        knownFailures:
            memory?.failuresFor(serverKey, now: DateTime.now()) ?? const {},
      );
      final playbackPlan = planPlayback(inputs);
      // The one line that turns "it picked the wrong path" into a lookup.
      debugPrint(
        '[PlayerScreen] Plan: ${playbackPlan.describe()} '
        'shape=${inputs.shape.videoCodec}/${inputs.shape.heightBucket} '
        'bitrateKbps=${inputs.fileBitrateKbps} '
        'path=${linkPath?.name ?? 'unknown'} '
        'stallCeilingKbps=${inputs.recentStall?.ceilingKbps}',
      );
      _playTimeline?.mark('planned');
      _plan = playbackPlan;
      _planInputs = inputs;
      _rememberOriginalDeliverySubtitle(inputs);
      _isDirectPlay = playbackPlan is DirectPlayPlan;

      // Resolve the real runtime before anything asks the player for it. On a
      // cold HLS stream media_kit only sees a partial, still-growing playlist,
      // so its own duration is useless here.
      //
      // The saved progress record ranks below server metadata deliberately: it
      // may itself have been written against a partial duration by an older
      // build.
      _totalDuration = _resolveRealDuration(offer);

      // Publish the duration to the timeline as soon as we know it. Casting can
      // short-circuit playback below, before any streaming session exists, and
      // the receiver cannot work the runtime out for itself: a Mydia HLS
      // playlist carries no EXT-X-ENDLIST until FFmpeg finishes. The offset is
      // still zero here; the session result rebuilds this with the real one.
      _timeline = StreamTimeline(totalDuration: _totalDuration);

      // Resolved here, upstream of both the cast fork below and the
      // HLS/direct fork further down. Every branch consumes this one value.
      // Keeping the decision inside the branches is what let three cast
      // exits and the offline path start at zero without ever asking.
      final plan = await resolveResumePlan(
        savedPositionSeconds: _savedPositionSeconds,
        realDuration: _totalDuration,
        resumeOverride: _consumeResumeOverride(),
        mounted: mounted,
        ask: (saved, total) async {
          if (!_isCurrentLoad(gen)) return null;
          return showResumeDialog(context, saved, total);
        },
      );
      if (plan == null) return;
      if (!_isCurrentLoad(gen)) return;

      if (await _castToTargetIfSet(
        plan,
        fileId: playFileId,
        loadGeneration: gen,
      )) {
        return;
      }
      if (!_isCurrentLoad(gen)) return;

      if (playbackPlan is HlsPlan) {
        // Before a session is requested: past this point an FFmpeg transcode
        // runs on the instance and relay bytes are spent.
        final blocker = _relayedPlaybackBlocker();
        if (blocker != null) {
          if (mounted) {
            setState(() {
              _error = (l10n) => l10n.playbackIssueText(blocker);
              _isLoading = false;
            });
          }
          return;
        }
      }

      // A previous controller's session, from a cast stop or a proxy
      // handoff re-running this method, is ended before it is dropped.
      await _playback?.endSession();
      if (!_isCurrentLoad(gen)) return;
      final playback = setup.createTransport(relayed: _relayed);
      _playback = playback;

      final source = await playback.open(
        playbackPlan,
        fileId: playFileId,
        startAt: plan.position,
        totalDuration: _totalDuration,
        onProgress: _setLoadingStep,
      );
      if (!_isCurrentLoad(gen)) {
        // Opened for a file this State has moved past. The switch already
        // detached `_playback`, so nothing else will end this session.
        if (identical(_playback, playback)) _playback = null;
        await playback.endSession();
        return;
      }
      _applySource(source);

      // A windowed session baked the resume offset into FFmpeg's -ss, so it
      // opens at zero; every other source seeks to the real position.
      await _openPlayerAndStart(
        source.url,
        source.headers,
        plan: source.seekOnOpen ? plan : ResumePlan.fromStart,
        verificationPlan: playbackPlan,
        loadGeneration: gen,
      );
    } catch (e) {
      // A superseded load that fails must not tear down the player the
      // current load built.
      if (!_isCurrentLoad(gen)) return;
      debugPrint('Error initializing player: $e');
      // Nothing plays the download now; a retry holds it again.
      _releaseDownload();
      // The player and its verification monitor, not the streaming session:
      // that stays owned by this screen until `dispose()`'s own
      // `_terminateHlsSession` ends it, same as every other error path here.
      // A widget test's `Player()` throws for an unrelated reason (no
      // `MediaKit.ensureInitialized`), and ending the session on that throw
      // would tear it down before the screen is ever unmounted.
      _stopVerification();
      await _disposePlayer();
      // `_disposePlayer` awaits; a switch can land during that await and
      // move this State on to a newer file. Recheck before setState, or
      // this load's error overwrites the newer load's loading or playback
      // view with a failure that belongs to the file it left behind.
      if (!_isCurrentLoad(gen)) return;
      if (mounted) {
        setState(() {
          _error = (l10n) => _loadFailureText(l10n, e);
          _isLoading = false;
        });
      }
    }
  }

  /// The error page's text for a load that threw: the app's own typed
  /// failures are worded, anything else keeps the old `toString` text.
  static String _loadFailureText(AppLocalizations l10n, Object e) =>
      e is SourceException || e is PlaybackIssueException
      ? l10n.playbackFailureText(e)
      : e.toString();

  /// The real runtime, from the most trustworthy source available.
  Duration? _resolveRealDuration(PlaybackOffer? offer) {
    final fromCandidates = offer?.durationSeconds;
    if (fromCandidates != null && fromCandidates > 0) {
      return Duration(milliseconds: (fromCandidates * 1000).round());
    }

    final fromProgress = _savedDurationSeconds;
    if (fromProgress != null && fromProgress > 0) {
      return Duration(seconds: fromProgress);
    }

    final fromRuntime = _runtimeMinutes;
    if (fromRuntime != null && fromRuntime > 0) {
      return Duration(minutes: fromRuntime);
    }

    return null;
  }

  /// Rebuilds the quality ladder for the file about to play and settles which
  /// rung this playback will request.
  ///
  /// The ladder is per-file, not per-widget: it depends on the source height,
  /// and a rung chosen while watching a taller file may not exist in this
  /// one's ladder. Falling back to Auto there beats requesting an upscale,
  /// which costs encode time to produce a larger, blurrier picture.
  ///
  /// The rung is *seeded* from storage and then carried in memory. Re-reading
  /// it here on every re-initialization would put a fallible platform channel
  /// on the only path carrying the viewer's choice: a swallowed write failure
  /// would make the restart negotiate the rung they just replaced, and the
  /// label would revert in front of them. See [_settledQuality].
  Future<void> _resolveQualityForFile(PlaybackOffer? offer, int gen) async {
    _qualityLadder = deriveQualityLadder(sourceHeight: offer?.height);

    final requested = _settledQuality ?? await _storedDefaultQuality();
    if (!_isCurrentLoad(gen)) return;

    if (requested.isAuto || _qualityLadder.contains(requested)) {
      _settledQuality = requested;
    } else {
      // The carried rung would upscale this file; Auto, the default, decides
      // instead.
      _settledQuality = QualityRung.auto;
    }
  }

  Future<PlaybackMemory?> _openPlaybackMemory() async {
    try {
      return await ref.read(playbackMemoryProvider.future);
    } catch (e) {
      debugPrint('[PlayerScreen] Playback memory unavailable: $e');
      return null;
    }
  }

  /// Everything the screen keeps from a source the controller opened.
  void _applySource(PlaybackSource source) {
    _fullPlaylist = source.fullPlaylist;
    _timeline = source.timeline;
    _effectiveQuality = source.effectiveRung;
    _totalDuration ??= source.timeline.totalDuration;
    _progressService?.timeline = _timeline;
    debugPrint('[PlayerScreen] Stream timeline: $_timeline');
  }

  /// Opens [source] on the live player at [at], and returns the position
  /// stream the controller waits on before ending the old session.
  ///
  /// Native keeps the `Player`: the last frame holds and every subscription
  /// stays bound. Web recreates it, because media_kit 1.2.6's web backend
  /// stacks an hls.js instance per `open()` and never destroys the previous
  /// one. See "The switch" in player/docs/playback.md.
  ///
  /// Never arms verification, on either platform: a switch is already the
  /// policy's own decision (or a seek/quality change the viewer made), and
  /// the controller serialises it against a second switch or a fallback —
  /// `_switchSource` re-arms only once `replaceSource` has actually landed
  /// the new source. Arming here would let a fault on the incoming source
  /// be deferred to a policy that is about to mark itself done and hand
  /// back a `FallbackToTranscode` `_fallbackToTranscode` immediately drops
  /// (`_switchingSource` is still true), silently swallowing the fault for
  /// up to `replaceSource`'s 60s first-advance bound.
  Future<Stream<Duration>> _attachSource(
    Player player,
    PlaybackSource source, {
    required Duration at,
  }) async {
    // The live subscriptions observe the new source as soon as open starts,
    // including while the controller still waits for its first advance.
    _applySource(source);
    if (kIsWeb) {
      await _disposePlayer();
      final fresh = await _openPlayerAndStart(
        source.url,
        source.headers,
        plan: source.seekOnOpen ? ResumePlan(at) : ResumePlan.fromStart,
        // This is `_switchSource`'s web continuation, not a fresh media
        // item: a fallback's `_lastFallback` was set moments ago by the
        // caller and must survive into the replacement source.
        isSourceSwitch: true,
      );
      return fresh.stream.position;
    }

    _openSource = (url: source.url, headers: source.headers);
    // Same bookkeeping `_openPlayerAndStart` does for a new player: nothing
    // this source has done has been observed yet.
    final playerTarget = source.seekOnOpen
        ? source.timeline.toPlayer(at)
        : Duration.zero;
    _playbackAdvanced = false;
    _furthestPosition = playerTarget;
    final opening = mediaStartingAt(
      source.url,
      httpHeaders: source.headers,
      position: playerTarget,
      isWeb: kIsWeb,
    );
    // A new open on the same `Player`: its track list is not mpv's own until
    // the probe below settles, exactly like a fresh `_openPlayerAndStart`.
    // Without this a switch landing on direct play would leave the previous
    // source's `true` in place, and a preference not yet applied could match
    // this file's pre-probe server fallback and fetch a stream mpv is about
    // to report itself.
    final tracksSettleEpoch = _beginTracksSettle();
    _subAddedSubtitles.clear();
    await player.open(opening.media, play: false);
    _armEmbeddedPreferenceBackstop(player, tracksSettleEpoch);
    _detectTracks();
    if (opening.seekAfterOpen) await player.seek(playerTarget);
    await player.play();
    // Not awaited: unlike `_openPlayerAndStart`, this switch must not wait on
    // mpv's probe before returning. `_detectTracks()` above already read
    // whatever mpv knew synchronously; this only re-runs it once the probe
    // actually settles, so a preference still waiting on `_awaitingPlayerTracks`
    // gets its chance through `_onTracksChanged` instead of being stuck behind
    // the outgoing source's flag for the rest of the playback.
    //
    // `player.state.tracks` is the right `current` to hand `awaitRealTracks`
    // even though `player` is reused across the switch: media_kit's native
    // `open()` resets it to `const Tracks()` through its own internal
    // `stop(open: true)` before it loads anything (media_kit 1.2.6
    // `lib/src/player/native/player/real.dart`, `open()`'s call to `stop()`
    // around line 173; `stop()`'s `state = PlayerState().copyWith(...)`
    // there does not carry `tracks` forward, so it reverts to the
    // `PlayerState()` default). By the time `await player.open(...)` above
    // returns, `player.state.tracks` already reflects that reset, or real
    // tracks mpv reported just as fast -- never the outgoing file's list.
    //
    // `_settleTracks` (not the plain identity check `_openPlayerAndStart`
    // gets away with) is what makes this safe to fire late: two switches on
    // the same `Player` share both `_player` and `player`, so a stale wait
    // from a switch a second one already superseded would otherwise pass an
    // identity check and mark a newer, still-probing file settled. The
    // epoch `_beginTracksSettle` handed this wait is what tells the two
    // apart.
    unawaited(
      awaitRealTracks(
        current: player.state.tracks,
        updates: player.stream.tracks,
      ).then((_) {
        if (_settleTracks(tracksSettleEpoch, player)) _detectTracks();
      }),
    );
    return player.stream.position;
  }

  /// Replaces what is playing with [plan] at [at], keeping the player.
  ///
  /// Serialised by the controller: a switch while one is in flight throws,
  /// and every caller checks `switching` first. Returns whether the new
  /// source actually took effect: `false` when this call did nothing (a
  /// switch was already in flight, the playback, player or file id was
  /// missing, or the widget was unmounted or `_playback` had already been
  /// replaced before the new source landed), `true` once it applied.
  Future<bool> _switchSource(PlaybackPlan plan, {required Duration at}) async {
    try {
      return await _runSwitchSource(plan, at: at);
    } finally {
      // A heal that moved the proxy while this switch was in flight found it
      // dropped, though the switch may hold a URL from the old port.
      if (_pendingProxyHeal && mounted && !_reopeningLostSource) {
        _pendingProxyHeal = false;
        _onProxyHeal(ProxyHeal.reboundNewPort);
      }
    }
  }

  Future<bool> _runSwitchSource(
    PlaybackPlan plan, {
    required Duration at,
  }) async {
    if (_switchingSource) return false;
    final playback = _playback;
    final player = _player;
    final fileId = _playFileId;
    if (playback == null || player == null || fileId == null) return false;

    // An active scrub must not commit into the stream being replaced. A
    // settling target survives: when this switch is a seek restart, it is
    // the very target the restart is heading for.
    _scrub.cancel();

    // Closed from the progress save through the landing, so no subtitle call
    // reaches a player this is replacing. The restore starts only once the
    // gate has reopened, since its own calls pass through it.
    final landed = await _switchGate.closeWhile(() async {
      // A texture recovery after a lost surface that held the gate (see
      // `fallBackToTexture`) has disposed the player this switch was for.
      if (!identical(player, _player)) return false;
      // Persist where the viewer actually is before the old source goes away.
      await _saveProgress();
      // Read while the old file is still loaded, since an mpv track's stream
      // index can only be read from its own file. Committed only once
      // replaceSource has landed, so a throw there does not leave intent
      // pending and block sync for the rest of playback.
      final subtitleIntent =
          _subtitleIntentAcrossSwitch ?? await _captureSubtitleIntent(player);
      if (!mounted ||
          !identical(playback, _playback) ||
          !identical(player, _player)) {
        return false;
      }
      _stopVerification();

      // Every switch past this point keeps the same `Player` (a fallback, a
      // manual quality change, a seek restart): a fresh dropped-frame
      // baseline and an empty sparkline history, or the next sample diffs
      // against the outgoing source's counters and reports a spike that
      // never happened. After the abort checks above, not before: an
      // aborted switch (unmounted, or `_playback` already replaced) must
      // not wipe a history nothing is actually replacing.
      _statsCollector?.rebind();

      // `_attachSource` points [_openSource] at the incoming source before
      // it opens. A switch that fails keeps the old session, so a texture
      // fallback after it reopens that one, not the source that failed.
      final openBefore = _openSource;
      final PlaybackSource source;
      try {
        source = await playback.replaceSource(
          plan,
          fileId: fileId,
          realPosition: at,
          totalDuration: _totalDuration,
          attach: (source) => _attachSource(player, source, at: at),
          // `playing` is false at the end of a file too, which is no pause.
          isPaused: () {
            final state = _player?.state;
            return state != null && !state.playing && !state.completed;
          },
          onProgress: (message) => debugPrint('[PlayerScreen] $message'),
        );
      } catch (_) {
        // Only for this playback: a newer one has opened its own source.
        if (mounted && identical(playback, _playback)) {
          _openSource = openBefore;
        }
        rethrow;
      }
      if (!mounted || !identical(playback, _playback)) return false;
      _subtitleIntentAcrossSwitch = subtitleIntent;
      if (subtitleIntent != null) {
        // Supersedes a pick or restore still resolving, which is waiting at
        // the gate for this switch: its target is the intent just captured,
        // and the restore below applies that to the new file instead.
        _subtitleSelectionGeneration++;
      }
      setState(() {
        _plan = plan;
        _isDirectPlay = plan is DirectPlayPlan;
        _applySource(source);
        // A fault that landed on `player.stream.error` while this switch was
        // in flight (verification is deliberately unarmed until it lands,
        // see `_attachSource`) can still have set `_error` even though the
        // switch just succeeded. Clear it here so a working video is never
        // left behind the error page.
        _error = null;
        // Derived again for the mode just adopted: `_attachSource` detected
        // tracks while `_isDirectPlay` still described the old source.
        _applySubtitleTracks(
          _player?.state.tracks.subtitle ?? const <SubtitleTrack>[],
        );
        // Nothing is applied on the new file yet. The restore below sets
        // this once the carried choice actually takes effect.
        if (_subtitleIntentAcrossSwitch != null) _selectedSubtitleTrack = null;
      });
      _startVerification(plan);
      return true;
    });
    if (landed) unawaited(_restoreSubtitleIntent());
    return landed;
  }

  /// What [_switchSource] carries to the new source: the latest pick,
  /// counting one still resolving, in the server's id space. When the stored
  /// preference chose instead of the viewer, the preference itself, to be
  /// matched again on the new source. Null when neither chose this
  /// playback, so mpv keeps its own defaults.
  ///
  /// An mpv-native pick is translated through its stream index, which has
  /// to be read now, while the file it belongs to is still loaded. Read
  /// directly, not through [_switchGate]: this runs inside the switch that
  /// holds the gate, so a pass would wait for its own switch forever.
  Future<SubtitleIntent?> _captureSubtitleIntent(Player player) async {
    final pending = _pendingSubtitleSelection;
    final selected = pending is TargetTrack ? pending.track : null;
    final mpvId = selected == null ? null : mpvIdOfSubtitleTrack(selected.id);
    final streamIndex = mpvId == null
        ? null
        : (await subtitleStreamIndices(player))[mpvId];
    return subtitleIntentBeforeSwitch(
      selected: selected,
      viewerChose: _subtitleChosenThisPlayback,
      selectedStreamIndex: streamIndex,
      serverTracks: _serverSubtitleTracks,
      // Taken, and not given back, only when the preference selected
      // something, Off included. See [_applySubtitlePreference].
      preferenceApplied: _preferenceAppliedForPlayback,
    );
  }

  /// Re-applies the choice [_switchSource] carried across, on the source
  /// that just landed.
  ///
  /// mpv loses a `sub-add`ed track when it opens a new file, and media_kit
  /// resets its own record of the selection, so neither can say what should
  /// be showing now; [_subtitleIntentAcrossSwitch] is the only record.
  /// Applied through [_applySubtitleSelection] like any pick, so a viewer
  /// pick or another switch arriving meanwhile supersedes it cleanly.
  Future<void> _restoreSubtitleIntent() async {
    final intent = _subtitleIntentAcrossSwitch;
    if (intent == null || _player == null || !mounted) return;

    // A viewer pick or a newer switch during the read below bumps this and
    // then owns the choice.
    final token = _subtitleSelectionGeneration;
    bool stillCurrent() =>
        mounted && token == _subtitleSelectionGeneration && _player != null;

    var indices = const <String, int>{};
    if (_isDirectPlay) {
      // Through the gate: a stream index has to come from the file this
      // restore is for, not from one a newer switch is opening.
      final read = await _switchGate.pass(stillCurrent, () async {
        final player = _player;
        if (player != null) indices = await subtitleStreamIndices(player);
      });
      if (!read) return;
    }
    if (!stillCurrent()) return;

    final restore = intent is IntentPreference
        ? carriedPreferenceRestore(
            pref: _subtitlePreference,
            serverTracks: _serverSubtitleTracks,
            tracks: _subtitleTracks,
            streamIndexByMpvId: indices,
          )
        : resolveSubtitleIntent(
            intent: intent,
            tracks: _subtitleTracks,
            streamIndexByMpvId: indices,
          );
    // The same wait the preference keeps on a fresh open: a switch landing
    // on direct play reaches here before mpv has listed the new file's
    // subtitles. The intent stays pending, and mpv's next revision or the
    // backstop runs this again. A preference that matches nothing yet waits
    // too, since mpv's list may still bring the match (a bitmap stream
    // direct play only offers from mpv); the toast waits for that answer.
    if (intent is IntentPreference &&
        switch (restore) {
          RestoreTrack(:final track) => _preferenceWaitsForMpv(track),
          RestoreUnavailable() => _preferenceMatchWaitsForMpv(),
          _ => false,
        }) {
      _preferenceRestoreDeferred = true;
      return;
    }
    final generation = await _applySubtitleSelection(
      restore is RestoreTrack ? restore.track : null,
      keepNudge: true,
      loadFailedNotice: intent is IntentPreference
          ? SubtitleNotice.notCarried
          : SubtitleNotice.loadFailed,
    );
    if (generation != _subtitleSelectionGeneration) return;

    if (restore is RestoreUnavailable) {
      _showToast((l10n) => l10n.subtitleNoticeText(restore.notice));
      return;
    }
    if (subtitleRestoreConsumed(
      restore: restore,
      selected: _selectedSubtitleTrack,
    )) {
      _subtitleIntentAcrossSwitch = null;
    }
  }

  /// Selects the subtitle this viewer already chose for this show, or turns
  /// subtitles off if that is what they chose.
  ///
  /// Runs off the back of a track-list revision rather than from
  /// `_initializePlayer`, because the list is what it matches against and in
  /// direct play that list is mpv's, published asynchronously after `open()`.
  ///
  /// Nothing is consumed unless a selection can actually be made. A
  /// `PreferTrack` that matches nothing does nothing at all, and shows no
  /// toast: episode transitions are frequent, and a line on every episode of
  /// a season that lacks the track is noise the viewer cannot act on. The
  /// subtitle button is already on the OSD. Neither that case nor a call
  /// arriving before there is a player spends
  /// [_preferenceAppliedForPlayback], so the next revision still gets its
  /// chance -- which is what stops a direct-play file whose track list is
  /// already complete from losing the preference for the whole playback. In
  /// native direct play it also waits for the open to pass mpv's probe, and
  /// matches on the server's tracks before translating to mpv's own (see
  /// [preferenceTarget]), so a stream the file already carries is never
  /// fetched from the server.
  Future<void> _applySubtitlePreference() async {
    final preference = _subtitlePreference;
    if (preference == null) return;

    if (!shouldApplySubtitlePreference(
      viewerChose: _subtitleChosenThisPlayback,
      switchInFlight: _switchingSource,
      intentPending: _subtitleIntentAcrossSwitch != null,
      alreadyApplied: _preferenceAppliedForPlayback,
      hasTracks: _subtitleTracks.isNotEmpty,
      awaitingPlayerTracks: _awaitingPlayerTracks,
    )) {
      return;
    }

    // A selection with no player behind it goes nowhere: the fetch and the
    // `setSubtitleTrack` are both behind `_applySubtitleSelection`'s own
    // `_player == null` bailout. Spending the one-shot here would leave the
    // preference permanently unapplied for a playback whose track list is
    // already complete, so this waits for a revision that has one.
    final player = _player;
    if (player == null) return;

    // Set before the first await, not after: a second track-list revision can
    // land while the target below is still resolving, and two concurrent
    // applies of the same preference would race each other's generation.
    // Given back below whenever nothing ends up selected.
    _preferenceAppliedForPlayback = true;

    // Null is "Off", and Off is applied like any other selection rather than
    // skipped: mpv switches on whichever track the container flagged default,
    // so leaving it alone is exactly the behaviour the viewer turned off.
    app_models.SubtitleTrack? target;
    switch (preference) {
      case PreferOff():
        target = null;
      case PreferTrack():
        target = await _preferenceTrackTarget(preference, player);
        // Nothing to select, and nothing to say about it here; see the
        // dartdoc above for why this stays quiet.
        if (target == null) {
          _preferenceAppliedForPlayback = false;
          return;
        }
        // Past the track cap with mpv still silent, an embedded match is the
        // server's copy of a stream mpv is about to list itself. Wait for
        // that list, or the backstop; both call back in here.
        if (_preferenceWaitsForMpv(target)) {
          _preferenceAppliedForPlayback = false;
          return;
        }
    }

    final generation = await _applySubtitleSelection(target);

    // A revision landed mid-apply and bumped the generation, so
    // `shouldApplySubtitleSelection` discarded the selection. Give the
    // preference back its one shot and take it now, against the list that
    // superseded it: waiting for another revision would lose the preference
    // outright when this was the last one.
    //
    // Only when the target is not what is showing, which is what separates a
    // discarded apply from a delivered one. A selection superseded after it
    // reached the player -- the Off path is the one that can be -- has already
    // been acted on, and re-sending it would double every such command. See
    // `subtitle_preference_apply_test.dart`, whose two revision cases pin the
    // two sides of that line.
    if (generation != _subtitleSelectionGeneration &&
        _selectedSubtitleTrack != target) {
      if (_preferenceApplyRetries < _maxPreferenceApplyRetries) {
        _preferenceApplyRetries++;
        _preferenceAppliedForPlayback = false;
        await _applySubtitlePreference();
      } else {
        debugPrint(
          '[PlayerScreen] Gave up re-applying the subtitle '
          'preference after $_preferenceApplyRetries retries',
        );
      }
    }

    if (generation == _subtitleSelectionGeneration &&
        _selectedSubtitleTrack?.id == target?.id) {
      debugPrint(
        target == null
            ? '[PlayerScreen] Subtitle preference applied: Off'
            : '[PlayerScreen] Subtitle preference applied: '
                  '${target.title ?? target.language} via '
                  '${isMpvNativeSubtitleTrackId(target.id) ? 'mpv' : 'server'}',
      );
    }
  }

  /// The track [preference] names on the list now on screen; see
  /// [preferenceTarget].
  ///
  /// Reads mpv's stream indices only when mpv's own tracks are on screen,
  /// and through [_switchGate] for the same reason [_restoreSubtitleIntent]
  /// does: an index has to come from the file it will be applied to. Null
  /// when nothing matches, or when the player changed or the viewer picked
  /// while the read was waiting.
  Future<app_models.SubtitleTrack?> _preferenceTrackTarget(
    PreferTrack preference,
    Player player,
  ) async {
    var indices = const <String, int>{};
    if (_subtitleTracks.any((t) => isMpvNativeSubtitleTrackId(t.id))) {
      bool stillCurrent() =>
          mounted && identical(_player, player) && !_subtitleChosenThisPlayback;
      final read = await _switchGate.pass(stillCurrent, () async {
        indices = await subtitleStreamIndices(player);
      });
      // A switch can land a new file on this same player while the read
      // waits, leaving that file's pre-probe server fallback on screen.
      // Matching it would fetch a stream mpv is about to offer natively; the
      // settle that ends the probe re-runs this against mpv's own list.
      if (!read ||
          !stillCurrent() ||
          _awaitingPlayerTracks ||
          _switchingSource) {
        return null;
      }
    }
    return preferenceTarget(
      pref: preference,
      serverTracks: _serverSubtitleTracks,
      tracks: _subtitleTracks,
      streamIndexByMpvId: indices,
    );
  }

  /// Monitors a source and lets the policy decide when to replace it.
  ///
  /// Never armed for a downloaded or offline file, which has no server to
  /// fall back to, and never for a cast session.
  void _startVerification(PlaybackPlan plan) {
    _stopVerification();
    final player = _player;
    if (player == null || _isDownloadedSource) return;

    final kind = switch (plan) {
      DirectPlayPlan() => SourceKind.direct,
      HlsPlan(strategy: HlsStrategy.copy) => SourceKind.copy,
      HlsPlan() => SourceKind.transcode,
    };
    final monitor = PlaybackMonitor(
      signals: PlayerSignals.of(player),
      sampler: frameStatsSamplerFor(player),
    );
    final policy = AdaptationPolicy(
      source: kind,
      thresholds: widget.adaptationThresholds,
      // Original asks for the file's own bytes: a slow link buffers rather
      // than being swapped for a transcode.
      reactsToBandwidth: !_selectedQuality.isOriginal,
    );
    _monitor = monitor;
    _policy = policy;
    _healthSubscription = monitor.samples.listen(
      (sample) => _onHealthSample(sample, policy),
    );
    monitor.start();
    debugPrint('[PlayerScreen] Verifying ${kind.name} source');
  }

  void _stopVerification() {
    unawaited(_healthSubscription?.cancel());
    _healthSubscription = null;
    unawaited(_monitor?.dispose());
    _monitor = null;
    _policy = null;
  }

  /// Starts, restarts or stops the collector to match the flag.
  ///
  /// Separate from `_startVerification`: that arms `AdaptationPolicy` and
  /// deliberately skips a downloaded file and a cast session, while the
  /// panel reports on whatever is playing.
  void _startStatsCollector(Player player) {
    _stopStatsCollector();
    if (!(ref.read(statsOverlayEnabledProvider).value ?? false)) return;
    final collector = PlaybackStatsCollector(
      signals: PlayerSignals.of(player),
      sampler: frameStatsSamplerFor(player, panel: true),
    );
    _statsCollector = collector;
    collector.start();
    // The headroom is read from the plugin's own stream, so the panel's
    // cadence is the collector's and no timer is added.
    _displaySubscription = _surfaceController?.display.listen((info) {
      _edrHeadroom = info.edrHeadroom;
      _edrPotentialHeadroom = info.potentialHeadroom;
      if (defaultTargetPlatform == TargetPlatform.linux) {
        _outputDescription = outputDescriptionOf(info);
      }
    }, onError: (Object e) => debugPrint('[PlayerScreen] display stream: $e'));
  }

  void _stopStatsCollector() {
    unawaited(_displaySubscription?.cancel());
    _displaySubscription = null;
    _edrHeadroom = null;
    _edrPotentialHeadroom = null;
    _outputDescription = null;
    _appliedTarget = null;
    unawaited(_statsCollector?.dispose());
    _statsCollector = null;
  }

  void _onHealthSample(HealthSample sample, AdaptationPolicy policy) {
    // A sample from a monitor that has since been replaced.
    if (!mounted || !identical(policy, _policy)) return;

    final action = policy.observe(sample);
    if (action is FallbackToTranscode) {
      final starting = _surfaceStarting;
      if (starting != null && identical(starting, _player)) {
        _fallbackAfterSurfaceStart ??= action;
        return;
      }
      unawaited(_fallbackToTranscode(action));
    }
  }

  /// Ends [player]'s surface start window and hands back the fallback the
  /// policy asked for during it, if any. A no-op for any other player.
  FallbackToTranscode? _endSurfaceStart(Player player) {
    if (!identical(_surfaceStarting, player)) return null;
    final deferred = _fallbackAfterSurfaceStart;
    _surfaceStarting = null;
    _fallbackAfterSurfaceStart = null;
    return deferred;
  }

  Future<void> _fallbackToTranscode(FallbackToTranscode action) async {
    final playback = _playback;
    final player = _player;
    final inputs = _planInputs;
    if (playback == null || player == null || inputs == null) return;
    if (_switchingSource) return;

    final position = _timeline.toReal(player.state.position);
    final throughput = action.throughputKbps ?? inputs.recentStall?.ceilingKbps;
    final plan = fallbackPlan(
      choice: QualityChoice.fromRung(_selectedQuality),
      sourceHeight: inputs.sourceHeight,
      throughputKbps: throughput,
    );
    debugPrint(
      '[PlayerScreen] Falling back to ${plan.describe()}: '
      '${action.reason.name} at ${position.inSeconds}s (${action.detail})',
    );

    final memory = _memory;
    final serverKey = _serverKey;
    if (memory != null && serverKey != null) {
      try {
        switch (action.reason) {
          case FailureReason.decodeFailed:
          case FailureReason.decodeTooSlow:
            await memory.recordFailure(
              serverKey,
              FailureKey.fromShape(inputs.shape),
              action.reason,
              now: DateTime.now(),
            );
          case FailureReason.bandwidth:
            // The path now, not at plan time: a relay switch mid-play is
            // exactly when a stall is likely. Read before the first await,
            // while `_onHealthSample`'s mounted check still holds.
            final path = _currentLinkPath();
            final ceiling = stallCeilingKbps(
              measuredKbps: action.throughputKbps,
              fileBitrateKbps: inputs.fileBitrateKbps,
            );
            if (path != null && ceiling != null) {
              await memory.recordStall(
                serverKey,
                path,
                ceiling,
                now: DateTime.now(),
              );
            }
        }
      } catch (e) {
        debugPrint('[PlayerScreen] Could not update playback memory: $e');
      }
    }

    // The memory write above awaits: another file may have loaded since,
    // and [plan] and [position] are this one's. Only the playback that asked
    // for the fallback may switch.
    if (!mounted ||
        !identical(_player, player) ||
        !identical(_playback, playback)) {
      return;
    }
    // Nor may a bandwidth fallback outlive the viewer picking Original
    // meanwhile, which asks for the file's own bytes over any transcode, as
    // the policy's `reactsToBandwidth` does. A decode failure still applies.
    if (action.reason == FailureReason.bandwidth &&
        _selectedQuality.isOriginal) {
      return;
    }

    // The choice stays the viewer's: `fallbackPlan` already honours it as
    // closely as this device allows. The stored default is never written
    // here either, since one file failing says nothing about the next.
    _showToast((l10n) => l10n.fallbackMessage(action.reason));
    try {
      final switched = await _switchSource(plan, at: position);
      // For the panel's Why row, recorded only once the switch actually
      // took effect: `_switchSource` returns false when it aborted
      // (unmounted, or `_playback` already replaced), and recording the
      // fallback anyway would leave the row reporting a switch that never
      // happened. The dropped-frame baseline is reset by `_switchSource`
      // itself (every caller keeps the same `Player`, not just this one),
      // so it is not repeated here.
      if (switched) {
        _lastFallback = StatsFallback(
          reason: action.reason,
          detail: action.detail,
        );
      }
    } catch (e) {
      debugPrint('[PlayerScreen] Fallback failed: $e');
      if (!mounted) return;
      setState(() {
        _error = (l10n) => _loadFailureText(l10n, e);
        _isLoading = false;
      });
    }
  }

  /// [message] words the toast once the State is known to be mounted, so a
  /// caller after an `await` never reads `context` for nothing.
  void _showToast(
    String Function(AppLocalizations l10n) message, {
    ToastKind kind = ToastKind.info,
  }) {
    if (!mounted) return;
    showToast(context, message(context.l10n), kind: kind);
  }

  void _setLoadingStep(LoadingStep step) {
    if (mounted) setState(() => _loadingStep = step);
  }

  /// The Original rung's subtitle: what the planner would do with the
  /// Original choice, whatever is selected now. Labels only.
  void _rememberOriginalDeliverySubtitle(PlanInputs inputs) {
    _originalDelivery = originalDeliveryForPlan(
      planPlayback(inputs.copyWith(choice: QualityChoice.original)),
    );
  }

  /// The rung stored as this install's default, for the first session of a
  /// playback.
  ///
  /// Secure storage being unreadable is no reason to fail playback, and
  /// Auto, the default, is the answer then. Matches how
  /// `_loadAutoSkipPreference` treats the same failure.
  Future<QualityRung> _storedDefaultQuality() async {
    try {
      final storedKey = await ref
          .read(settingsServiceProvider)
          .getDefaultQuality();
      return QualityRung.fromStorageKey(storedKey) ?? QualityRung.auto;
    } catch (e) {
      debugPrint('[PlayerScreen] Could not read default quality: $e');
      return QualityRung.auto;
    }
  }

  /// Bails a [_openPlayerAndStart] run out once [player] is no longer worth
  /// finishing setup on -- unmounted, `superseded` says this load's own
  /// generation is stale, or `_player` has already moved on to something
  /// else entirely. Returns whether the caller should stop and return
  /// [player] as-is. The unconditional `mounted` check is the same one the
  /// plain `identical`-only version of this check has always made; only
  /// `superseded` is new, and it is a no-op (always false) for a caller
  /// that passes none, i.e. `_attachSource`'s web continuation.
  ///
  /// Takes responsibility for [player] only when `_player` still is
  /// [player]: nulls the fields and disposes it, since nothing else has
  /// touched it yet and nothing else will. When `_player` no longer is
  /// [player], [_disposePlayer] already disposed it (the switch that
  /// superseded this load runs it before creating its own replacement) --
  /// calling `dispose()` again here would double-dispose a media_kit
  /// `Player`, which asserts. That is also why this can only be called
  /// after [player] has actually been installed into `_player`; the
  /// pre-creation check in [_openPlayerAndStart] throws instead, since it
  /// has no player yet to weigh either way.
  Future<bool> _bailIfPlayerSuperseded(
    Player player, {
    required bool Function() superseded,
  }) async {
    if (mounted && !superseded() && identical(_player, player)) return false;
    _endSurfaceStart(player);
    if (identical(_player, player)) {
      _setPlayer(null);
      _videoController = null;
      final controller = _surfaceController;
      _setSurfaceController(null);
      releaseHlsEngine(player);
      await controller?.detach();
      await player.dispose();
      // Again, for an `open()` still queued on media_kit's lock: see
      // `releaseHlsEngine`.
      releaseHlsEngine(player);
    }
    return true;
  }

  /// The video output for the playback about to start. A surface that
  /// failed in this screen pins it to the texture, ahead of a test's forced
  /// path and of storage, whose write may not have landed.
  ///
  /// `fellBack` is the stats panel's Why for a choice read from storage,
  /// null when this resolution has nothing to say about it. The caller
  /// applies it only once it knows its load is still current.
  Future<({VideoOutputPath path, bool? fellBack})> _resolveOutputPath() async {
    if (_surfaceFailed) return (path: VideoOutputPath.texture, fellBack: null);
    final forced = widget.outputPath;
    if (forced != null) return (path: forced(), fellBack: null);
    // `ref` is unusable once unmounted; the caller's supersede check then
    // throws before anything is built.
    if (!mounted) return (path: VideoOutputPath.texture, fellBack: null);
    final choice = await resolveSurfaceVideoOutput(ref);
    return (path: choice.path, fellBack: choice.failedEarlier);
  }

  /// Shared tail of _initializePlayer: create player, open the media, start
  /// playback.
  ///
  /// Reached by three paths, not just the HLS one: the HLS branch, the
  /// direct-play branch, and the "already downloaded, still online" branch.
  /// It no longer prompts — the resume decision is made once, upstream of
  /// every fork, by [resolveResumePlan] — it only executes [plan]. A windowed
  /// HLS session bakes that same decision into FFmpeg's start offset instead,
  /// the only way to resume a live-style playlist, so [plan] arrives here
  /// already neutralized to [ResumePlan.fromStart] for it. The other three —
  /// direct play, "already downloaded", and a full-playlist HLS session —
  /// hold or expose the whole file at real coordinates and have nothing to
  /// bake an offset into, so for them resuming is a plain [Player.seek] after
  /// the media opens.
  ///
  /// A fourth path reaches this too: web's `_attachSource` reopens the
  /// whole `Player` for a mid-session switch (`_switchSource`), and passes
  /// [isSourceSwitch] so this does not treat that continuation as a fresh
  /// media item.
  ///
  /// [loadGeneration] is the epoch [_initializePlayer] captured before
  /// calling this (its own `gen`). Every await below re-checks it through
  /// the local `superseded()` (in addition to the plain
  /// `identical(_player, player)` this already needed): without it, a
  /// [_switchToFile] landing on one of
  /// those awaits detaches whatever `_player` already held, and this run --
  /// unaware it has been superseded -- goes on to create and install a new
  /// `Player` for a file nobody wants anymore, which the next load then
  /// overwrites without ever disposing. `_attachSource`'s web continuation
  /// passes none: it has no generation of its own to check, so for it
  /// staleness is judged only by `identical(_player, player)`, exactly as
  /// before this parameter existed.
  ///
  /// [outputPath], when given, skips resolving the output: the texture
  /// fallback replays its own playback on the texture this way, so the
  /// override cannot outlive that playback and reach the next one.
  Future<Player> _openPlayerAndStart(
    String mediaSource,
    Map<String, String> httpHeaders, {
    required ResumePlan plan,
    PlaybackPlan? verificationPlan,
    bool isSourceSwitch = false,
    int? loadGeneration,
    VideoOutputPath? outputPath,
    bool? play,
    double? volume,
    String? audioTrack,
  }) async {
    bool superseded() =>
        loadGeneration != null && !_isCurrentLoad(loadGeneration);
    // Before any await: a pick made while this opens supersedes the remote's
    // initial one (see [_pendingInitialAudioGeneration]).
    final pickGenerationAtOpen = _audioPickGeneration;

    if (mounted) {
      setState(() {
        _loadingStep = null;
      });
    }

    // Web: put hls.js in media_kit's path before it can choose the browser's
    // own HLS engine, which cannot play a Mydia session (see
    // `core/player/hls_engine.dart`). Ahead of the `Player` below, because
    // media_kit makes that choice when the source opens and keeps it for the
    // life of the session. A no-op on native, and on web when hls.js cannot
    // run at all.
    await prepareHlsEngine();

    // Once per playback, and kept for its whole life: flipping the escape
    // hatch mid-playback applies to the next one.
    final resolved = outputPath == null ? await _resolveOutputPath() : null;

    // Superseded during the awaits above, before a `Player` exists to hand
    // back or dispose. `_disposePlayer` already detached whatever the old
    // load held; creating one here would only leak it, exactly the finding
    // this generation check exists to close (see the doc comment above).
    if (superseded()) throw const _SupersededLoad();
    final fellBack = resolved?.fellBack;
    if (fellBack != null) _videoOutputFellBack = fellBack;
    final videoOutput = outputPath ?? resolved!.path;
    debugPrint(
      '[PlayerScreen] Video output: ${videoOutput.name} '
      '(failedEarlier=$_videoOutputFellBack)',
    );

    // Create media_kit player
    final player =
        widget.createPlayer?.call() ??
        Player(configuration: playerConfigurationFor(videoOutput));
    // mpv's own messages into the app log (see mpv_log_forwarder.dart). The
    // subscription ends when the player's dispose closes its log stream.
    if (!kIsWeb) MpvLogForwarder().attach(player);
    _setPlayer(player);
    _openSource = (url: mediaSource, headers: httpHeaders);
    HdrVideoController? surfaceController;
    if (videoOutput == VideoOutputPath.surface) {
      // No `VideoController` on the surface: it would put media_kit's own
      // `vo=libmpv` output on the player, and on Linux a second render
      // context, which libmpv refuses on a handle that has one. The controller
      // mounts the view (behind the loading view) and attaches before
      // `open`.
      surfaceController =
          widget.createSurfaceController?.call(player) ??
          HdrVideoController(player);
      _surfaceStarting = player;
      _fallbackAfterSurfaceStart = null;
      if (mounted) setState(() => _setSurfaceController(surfaceController));
    } else {
      _videoController = VideoController(
        player,
        configuration: videoControllerConfigurationFor(
          defaultTargetPlatform,
          isWeb: kIsWeb,
        ),
      );
    }
    // After the surface or texture controller exists: a quit already under way
    // releases this player at once, and that release must reach them.
    _exitRegistration?.unregister();
    _exitRegistration = PlayerExitGuard.instance.register(_disposePlayer);

    // Rebuilds this playback on the texture path: same source, same
    // position, a fresh `Player`. A fresh one rather than a `VideoController`
    // on this one: the surface left its own options on this handle (`vo`,
    // mpv's colour target on Linux), and the new player starts from
    // media_kit's, with `vo`, `hwdec` and `vid=auto` set by its controller.
    // Nothing has played yet when it runs, unless [lostMidPlayback].
    //
    // [record] when mpv rejected gpu-next on macOS or Windows (it deselected
    // the video track): that failure holds for this app version. So does an
    // attach refused on Windows, where any option mpv refuses fails the
    // attach and would fail the next one the same way, or on Linux, where
    // the plugin could not build its subsurface or gpu-next render context
    // (see [surfaceAttachFailureRecords]). Anything else costs this playback
    // only, and the next one tries the surface again: a view that never
    // appeared, an attach with no reply in time, a refused attach on macOS,
    // a surface the plugin lost, an output still not up after 2 seconds, or
    // a deselected video track on Linux. On Linux the attach already built
    // the gpu-next render context, so a later deselection is this file's,
    // not the machine's.
    //
    // A transcode the policy asked for during the start check is dropped:
    // the texture player arms its own verification, which sees again
    // whatever fault survives the change of output.
    //
    // [lostMidPlayback]: the Linux plugin lost the surface after the start
    // check passed. The playback reopens whatever source the player has now
    // at its current position, as a continuation that keeps the Why message
    // and the current plan's verification.
    //
    // [reason] names the package's answer (`attach: unavailable`,
    // `start: timedOut`, ...) in the log, so a shared log says which of
    // those cases sent this playback to the texture.
    //
    // Whether this open's own start (the autoplay block below) is behind
    // it. Before then the player's paused state is the open's, not the
    // viewer's, so a recovery takes the start this open intended.
    var startupPlayDone = false;
    Future<Player> fallBackToTexture({
      required bool record,
      required String reason,
      bool lostMidPlayback = false,
    }) async {
      debugPrint(
        '[PlayerScreen] Surface did not start ($reason, records=$record); '
        'using the texture',
      );
      _endSurfaceStart(player);
      _videoOutputFellBack = true;
      if (record) {
        _surfaceFailed = true;
        unawaited(recordSurfaceFailure(ref));
      } else if (mounted) {
        // Nothing recorded, but this playback is on the texture now, and
        // anything it negotiates next has to claim what the texture renders.
        unawaited(syncSurfaceProfileOutput(ref, VideoOutputPath.texture));
      }
      _stopVerification();
      // An error the surface player raised (a downloaded file has no policy
      // to defer it to) is not the texture player's: back to loading before
      // the teardown awaits, so the error page's Retry cannot start a load
      // that supersedes this recovery. The retry reports its own errors.
      if (mounted && !superseded() && (_error != null || lostMidPlayback)) {
        setState(() {
          _error = null;
          _isLoading = true;
        });
      }
      // Read before the teardown disposes the player. A lost surface's
      // replacement continues the viewer's playback: their play or pause,
      // and their subtitle choice, which a fresh player would not have.
      var source = lostMidPlayback ? _openSource : null;
      var resumeAt = lostMidPlayback ? ResumePlan(player.state.position) : plan;
      var playing = !lostMidPlayback
          ? null
          : startupPlayDone
          ? player.state.playing
          : play ?? widget.autoplay;
      // The viewer's volume and audio track, which the fresh player would
      // otherwise reset to media_kit's and mpv's defaults. The source is the
      // same, so its track ids are too.
      var volume = lostMidPlayback ? player.state.volume : null;
      final audioTrack = lostMidPlayback ? _selectedAudioTrack?.id : null;
      SubtitleIntent? subtitleIntent;
      var selectionGeneration = _subtitleSelectionGeneration;
      if (lostMidPlayback) {
        bool stillOwned() =>
            mounted && !superseded() && identical(_player, player);
        // Through the gate, from the capture to the disposal: a switch that
        // arrives meanwhile waits for both, then finds this player gone
        // (`_runSwitchSource` checks), rather than replacing a file on a
        // player this is disposing.
        var owned = false;
        await _switchGate.pass(stillOwned, () async {
          // Again here: a switch this pass waited for moved the player on.
          source = _openSource;
          resumeAt = ResumePlan(player.state.position);
          selectionGeneration = _subtitleSelectionGeneration;
          subtitleIntent =
              _subtitleIntentAcrossSwitch ??
              await _captureSubtitleIntent(player);
          if (!stillOwned()) return;
          owned = true;
          // Last, so a volume change or a pause made during the capture
          // carries too.
          volume = player.state.volume;
          if (startupPlayDone) playing = player.state.playing;
          await _disposePlayer();
        });
        if (!owned) return player;
      } else {
        await _disposePlayer();
      }
      if (superseded() || !mounted) return player;
      // A cast that began during the teardown owns playback now; its end
      // restarts local playback (`_restartLocalPlayback`).
      if (lostMidPlayback && ref.read(isCastingProvider)) return player;
      final reopened = await _openPlayerAndStart(
        source?.url ?? mediaSource,
        source?.headers ?? httpHeaders,
        plan: resumeAt,
        verificationPlan: lostMidPlayback ? _plan : verificationPlan,
        isSourceSwitch: isSourceSwitch || lostMidPlayback,
        loadGeneration: loadGeneration,
        outputPath: VideoOutputPath.texture,
        play: playing,
        volume: volume,
        audioTrack: audioTrack,
      );
      final intent = subtitleIntent;
      if (intent != null &&
          mounted &&
          !superseded() &&
          identical(_player, reopened) &&
          // A pick since the capture is newer than the choice carried here.
          selectionGeneration == _subtitleSelectionGeneration) {
        // As a landed source switch carries it: the restore applies it to
        // the reopened file once its tracks are listed, which they are by
        // the time `_openPlayerAndStart` returns.
        _subtitleIntentAcrossSwitch = intent;
        _subtitleSelectionGeneration++;
        setState(() => _selectedSubtitleTrack = null);
        unawaited(_restoreSubtitleIntent());
      }
      return reopened;
    }

    if (surfaceController != null) {
      final outcome = await surfaceController.attach();
      if (await _bailIfPlayerSuperseded(player, superseded: superseded)) {
        return player;
      }
      if (outcome != HdrAttachResult.attached) {
        // A surface the plugin lost during the attach falls back like an
        // unavailable one, without recording. So does any outcome that
        // arrives after this screen let go of the controller: the attach can
        // still report a refusal then, and it says nothing about this
        // version.
        return fallBackToTexture(
          record:
              identical(_surfaceController, surfaceController) &&
              surfaceAttachFailureRecords(outcome, defaultTargetPlatform),
          reason: 'attach: ${outcome.name}',
        );
      }
    }
    // Hands the backend the media_kit player so the web backend can reach the
    // underlying HTMLVideoElement. A no-op on native.
    //
    // Called again for every source this screen plays, and that repetition is
    // load-bearing: each one is a fresh `Player` with a fresh element, and a
    // backend still holding the previous one would fullscreen a disposed
    // element. The backend keys on instance identity, so a repeat with the same
    // player is free.
    _fullscreen.attach(player);
    _publishFullscreenReport();

    // Bound before `open` deliberately: a source that fails to resolve at all
    // (a deleted file id, a dead HLS session) errors during the open itself,
    // which a subscription attached afterwards would miss entirely.
    //
    // This is a brand new `Player`, so nothing it does has been observed yet:
    // a previous source's progress must not vouch for this one.
    _playbackAdvanced = false;
    _furthestPosition = Duration.zero;
    await _errorSubscription?.cancel();
    _errorSubscription = player.stream.error.listen(_onPlaybackError);
    await _nowPlayingSubscription?.cancel();
    _nowPlayingSubscription = player.stream.playing.listen(
      (_) => _publishNowPlaying(),
    );

    await _cancelMediaSessionSubscriptions();
    void announce(Object? _) => _remoteTargetController.notifyChanged();
    _mediaSessionSubscriptions.addAll([
      player.stream.buffering.listen(announce),
      player.stream.completed.listen(announce),
      // A scene of a sequence, and an episode with no credits segment, move
      // on only here, at the real end of the file; see
      // [UpNextController.onPlaybackCompleted].
      player.stream.completed.listen((completed) {
        if (!completed || !mounted || _switchingSource) return;
        // Fresh from the player: a position event still queued behind this
        // one must not leave the controller judging a stale position.
        _trackEnd(player, measured: true);
        _upNext.onPlaybackCompleted(
          creditsKnown: hasCreditsSegment(_segmentSkipper.segments),
        );
      }),
      player.stream.volume.listen(announce),
      player.stream.duration.listen(announce),
    ]);

    // Re-bound whenever `_initializePlayer` runs again for this screen: a
    // source switch, a session restart, or a later episode advance that
    // reuses this screen (see [didUpdateWidget]). Only the first advance out
    // of a pushed player mounts a whole new `PlayerScreen` with its own
    // sizer; the shared `PlayerWindowSession` is what carries the window
    // across that handoff. The sizer cancels the previous subscription
    // itself.
    _windowSizer?.bindVideoParams(player.stream.videoParams);

    // A new open: its track list is not mpv's until the probe below.
    // `_openPlayerAndStart` always gets a brand new `Player` (`_attachSource`
    // is what reuses one across a switch), so the plain `identical(_player,
    // player)` check below is already enough on its own; the epoch is taken
    // anyway for consistency with `_attachSource`'s native branch, which
    // needs it.
    final tracksSettleEpoch = _beginTracksSettle();
    _subAddedSubtitles.clear();

    // Subscribe before opening. `player.stream.tracks` is a plain broadcast
    // stream with no replay, so a revision published between `open()` and the
    // detection pass below would otherwise be lost — which is the whole
    // failure this guards against.
    await _tracksSubscription?.cancel();
    _tracksSubscription = watchTracks(player.stream.tracks, _onTracksChanged);

    // Once per `Player`, before `open`, so a default bitmap track mpv picks
    // while opening is drawn too. See `subtitle_render.dart` for why mpv,
    // not media_kit's overlay, has to draw those.
    unawaited(watchSubtitleRendering(player));

    // Once per `Player`, before `open`: makes mpv's HDR to SDR tonemap
    // explicit for the transcode-free path where the server sent HDR to a
    // client that claimed it, and the display still needs mapping. No-op on
    // web. Deliberately not applied to the media probe's player.
    unawaited(applySdrTonemap(player, path: videoOutput));

    // Before `open`, deliberately: mpv chooses its audio track while loading
    // the file, so a preference applied afterwards does not reselect and the
    // viewer still starts on the wrong language. Without this, mpv falls
    // through to whatever the container flagged `default`, which on a
    // dual-language release is routinely the dub — the reason an English show
    // could open in Russian.
    await AudioLanguage.apply(player, _preferredAudioLanguages);

    // Broadcast errors and playing events can arrive during open/play.
    // Subscribe now so verification sees even a decoder's first failure.
    if (verificationPlan != null) _startVerification(verificationPlan);

    // Unconditional, unlike `_startVerification` above: the panel reports
    // on a downloaded file too, which `_startVerification` deliberately
    // skips (see its own `_isDownloadedSource` guard).
    _startStatsCollector(player);

    // A genuinely fresh media item: whatever this session last fell back
    // to says nothing about it, and without clearing it here a stale Why
    // message from a previous file would outlive the source it explained.
    // Not cleared when `isSourceSwitch`, since that is `_switchSource`'s
    // own web continuation and the one case (a fallback) where the
    // message just set must survive into the replacement source.
    if (!isSourceSwitch) _lastFallback = null;

    // Open media, already positioned at [plan] where the platform allows it.
    // These paths hold the whole file, so the player's own coordinates
    // already are the real ones and there is no session that could need
    // restarting. A full-playlist HLS session reaches this too: the call site
    // passes the real `plan` (not `ResumePlan.fromStart`) exactly when
    // `source.seekOnOpen`, so this is already its resume.
    final opening = mediaStartingAt(
      mediaSource,
      httpHeaders: httpHeaders,
      position: plan.position,
      isWeb: kIsWeb,
    );
    if (volume != null) await player.setVolume(volume);
    await player.open(opening.media, play: false);
    _playTimeline?.mark('opened');
    _armEmbeddedPreferenceBackstop(player, tracksSettleEpoch);

    // Watches for the first real frame, marks it and logs the timeline's one
    // summary line, then cancels itself -- an explicit subscription rather
    // than `firstWhere(...).timeout(...)`, which never cancels its own
    // subscription when the timeout fires and would leak one per source.
    // `_disposePlayer` cancels this (and flushes whatever marks exist) before
    // every later call to this method, so there is never more than one live.
    final firstFrameTimeline = _playTimeline;
    _firstFrameSubscription = player.stream.width.listen((width) {
      if (width == null || width <= 0) return;
      firstFrameTimeline?.mark('first_frame');
      firstFrameTimeline?.logOnce();
      unawaited(_firstFrameSubscription?.cancel());
      _firstFrameSubscription = null;
    });

    // Wait for mpv to probe the media before reading tracks, capped so a
    // source that never reports any still starts. Used to be a fixed 500 ms.
    // media_kit 1.2.6's web backend never reports a track with a real id --
    // `WebPlayer` only ever adds a bare `Tracks()`, in `stop()` -- so web
    // would otherwise burn the full cap on every open and every source
    // switch (`isSourceSwitch` only ever happens on web). Keep web at
    // exactly its old 500 ms instead.
    final tracksReady = await awaitRealTracks(
      current: player.state.tracks,
      updates: player.stream.tracks,
      timeout: kIsWeb
          ? const Duration(milliseconds: 500)
          : const Duration(seconds: 3),
    );
    // `dispose()` may have run while this was suspended: it nulls `_player`
    // and disposes both `player` and the progress service. `identical`
    // also catches a newer `_openPlayerAndStart` call (a source switch)
    // having replaced `_player` out from under this one, and `superseded`
    // catches this load having gone stale while `_player` still is `player`
    // -- the race window before whichever switch superseded it has gotten
    // as far as its own `_disposePlayer`. Bailing out here, before anything
    // below touches `player` or `_progressService` again, is what keeps
    // e.g. `player.play()` from throwing against a `PlatformPlayer` whose
    // stream controllers `dispose()` already closed.
    if (await _bailIfPlayerSuperseded(player, superseded: superseded)) {
      return player;
    }
    // Only now does mpv know whether the source has video at all, which an
    // audio-only file needs for the start check not to read as a failure.
    if (surfaceController != null) {
      final start = await surfaceController.awaitVideoOutput();
      if (await _bailIfPlayerSuperseded(player, superseded: superseded)) {
        return player;
      }
      switch (start) {
        case HdrOutputStart.started:
          // The output is up, so a fault reported meanwhile is the
          // source's, and the transcode it asked for goes ahead.
          final deferred = _endSurfaceStart(player);
          if (deferred != null) unawaited(_fallbackToTranscode(deferred));
          // Undoes an earlier unrecorded fallback's texture claim.
          if (mounted) {
            unawaited(syncSurfaceProfileOutput(ref, VideoOutputPath.surface));
          }
          _textureIfSurfaceLost(
            player,
            surfaceController,
            loadGeneration: loadGeneration,
            fallBack: () => fallBackToTexture(
              record: false,
              reason: 'lost mid-playback',
              lostMidPlayback: true,
            ),
          );
        case HdrOutputStart.failed:
          return fallBackToTexture(
            record: defaultTargetPlatform != TargetPlatform.linux,
            reason: 'start: ${start.name}',
          );
        case HdrOutputStart.timedOut:
        case HdrOutputStart.lost:
          return fallBackToTexture(
            record: false,
            reason: 'start: ${start.name}',
          );
      }
    }
    _settleTracks(tracksSettleEpoch, player);
    if (!tracksReady && !kIsWeb) {
      // Timing out on web is the expected path, not worth logging every time.
      debugPrint(
        '[PlayerScreen] No tracks reported before the cap; continuing',
      );
    }
    _playTimeline?.mark('tracks_ready');

    // Detect available tracks from media_kit. Covers whatever mpv already
    // knew before the subscription above went live; anything discovered
    // later arrives through that subscription instead.
    _detectTracks();

    // Applied through the same `selectTrack` a remote `SelectAudioTrack`/
    // `SelectSubtitleTrack` command uses, right after detection so both
    // `_audioTracks`/`_subtitleTracks` and their media_kit id maps are
    // populated. Only ever non-null for a `LoadContent`-originated screen —
    // every other call site leaves these null, which is a no-op here.
    // A continuation ([play] set) carries the viewer's own track in
    // [audioTrack] instead of replaying the remote's first pick.
    // A web source switch ([isSourceSwitch]) reopens the same playback, so
    // the remote's first pick is not replayed there either: on the web it
    // would store that language for the show and undo the viewer's pick.
    final audio = play == null && !isSourceSwitch
        ? widget.audioTrack
        : audioTrack;
    if (audio != null && kIsWeb) {
      // Applied by [_applyPendingInitialAudio] once the server's list has
      // landed and the load has reached its resume position below.
      _pendingInitialAudio = audio;
      _pendingInitialAudioGeneration = pickGenerationAtOpen;
    } else if (audio != null) {
      await selectTrack(TrackKind.audio, audio);
    }
    // Not on a continuation ([play] set, the texture after a lost surface):
    // that carries the viewer's current choice itself, and replaying the
    // remote's first pick would count as a newer selection and drop it.
    if (widget.subtitleTrack != null && play == null) {
      await selectTrack(TrackKind.subtitle, widget.subtitleTrack);
    }
    // Same race as the tracksReady check above: a switch landing during
    // either `selectTrack` await must not let this run go on to seek/play a
    // player it no longer owns.
    if (await _bailIfPlayerSuperseded(player, superseded: superseded)) {
      return player;
    }

    // Web only; see `mediaStartingAt`. A plain seek, not a `seekToReal`, for
    // the same reason as the open above.
    if (opening.seekAfterOpen) {
      await player.seek(plan.position);
      if (await _bailIfPlayerSuperseded(player, superseded: superseded)) {
        return player;
      }
    }
    if (kIsWeb) unawaited(_settleWebStart(player, plan.position));

    // The bar a position has to clear to count as playback: the plan's
    // player-local position. A windowed HLS session normally arrives with
    // `ResumePlan.fromStart`, because its offset went into FFmpeg's `-ss`,
    // so its player-local coordinates genuinely do start at zero. The
    // exception is the texture fallback after a lost Linux surface, which
    // reopens the same window at the player's own position and so arrives
    // with a nonzero player-local plan. Direct play and full-playlist HLS
    // carry the real resume position through, matching the seek above.
    _furthestPosition = plan.position;

    // Start playback, unless a remote `LoadContent` asked to load without
    // playing. Every other caller leaves `autoplay` at its default of true.
    // [play] overrides it for a playback that is already under way (the
    // texture after a lost Linux surface), which keeps the viewer's own
    // play or pause.
    if (play ?? widget.autoplay) {
      await player.play();
      if (await _bailIfPlayerSuperseded(player, superseded: superseded)) {
        return player;
      }
    }
    startupPlayDone = true;

    // Start progress tracking
    final progress = _progressService;
    if (progress != null) {
      progress.timeline = _timeline;
      progress.start(
        player,
        mediaType: widget.mediaType,
        mediaId: widget.mediaId,
      );
    }

    // Listen for playback completion
    await _positionSubscription?.cancel();
    if (await _bailIfPlayerSuperseded(player, superseded: superseded)) {
      return player;
    }
    _positionSubscription = player.stream.position.listen((_) {
      _onPlaybackProgress();
    });

    if (mounted) {
      setState(() {
        _isLoading = false;
      });
    }

    debugPrint('Loaded ${_subtitleTracks.length} subtitle tracks from GraphQL');
    return player;
  }

  /// Puts [player]'s playback on the texture if the Linux plugin loses its
  /// surface after the start check passed: a failed swap or a lost EGL
  /// context on the render thread, which costs this playback its HDR but
  /// not its picture. Nothing is recorded; the next playback tries the
  /// surface again.
  ///
  /// [fallBack] is the playback's own texture fallback. A load that throws
  /// ends on the error page, as [_initializePlayer]'s would.
  ///
  /// A loss while a source switch is in flight waits for the switch to land
  /// or fail. Falling back mid-switch would dispose the player
  /// `replaceSource` is waiting on, and reopen the incoming URL at the
  /// outgoing source's position. Once the switch settles, [_openSource] and
  /// the player's position describe the same source again.
  void _textureIfSurfaceLost(
    Player player,
    HdrVideoController controller, {
    required int? loadGeneration,
    required Future<Player> Function() fallBack,
  }) {
    bool current() =>
        mounted &&
        identical(_player, player) &&
        identical(_surfaceController, controller) &&
        (loadGeneration == null || _isCurrentLoad(loadGeneration));
    unawaited(
      controller.lost.then((_) async {
        await _switchGate.untilOpen();
        if (!current()) return;
        // The local player is idle under a cast; reopening it would start
        // it alongside the receiver. The cast's end restarts local playback
        // from scratch, on whichever output it picks then.
        if (ref.read(isCastingProvider)) {
          debugPrint('[PlayerScreen] Surface lost while casting; left alone');
          return;
        }
        debugPrint('[PlayerScreen] Surface lost mid-playback; texture');
        try {
          await fallBack();
        } on _SupersededLoad {
          return;
        } catch (e) {
          if (loadGeneration != null && !_isCurrentLoad(loadGeneration)) {
            return;
          }
          debugPrint('[PlayerScreen] Texture after a lost surface: $e');
          _stopVerification();
          await _disposePlayer();
          if (!mounted) return;
          if (loadGeneration != null && !_isCurrentLoad(loadGeneration)) {
            return;
          }
          setState(() {
            _error = (l10n) => _loadFailureText(l10n, e);
            _isLoading = false;
          });
        }
      }),
    );
  }

  /// Keeps the downloaded copy from being cleaned up while this screen may
  /// play it.
  void _holdDownload() {
    final downloads = ref.read(downloadManagerProvider).value;
    if (downloads == null) return;
    _releaseDownload();
    final item = _session.item;
    _heldDownload = (downloads: downloads, item: item);
    downloads.beginPlayback(item);
  }

  /// The downloaded copy itself is about to play, here and not on a cast
  /// target.
  void _noteDownloadOpened() {
    final held = _heldDownload;
    if (held != null) unawaited(held.downloads.markOpened(held.item));
  }

  void _releaseDownload() {
    final held = _heldDownload;
    _heldDownload = null;
    _heldDownloadWatched = false;
    held?.downloads.endPlayback(held.item);
  }

  /// Lets go of the copy load [gen] held, unless a newer load holds its own.
  void _releaseDownloadOf(int gen) {
    if (_isCurrentLoad(gen)) _releaseDownload();
  }

  /// Notes that the downloaded copy was watched to the end. Measured here and
  /// not by the progress service, which is absent while offline.
  void _noteDownloadWatched(Player player) {
    final held = _heldDownload;
    if (held == null || _heldDownloadWatched) return;
    final duration = _timeline.resolveDuration(player.state.duration);
    if (duration <= Duration.zero) return;
    final position = _timeline.toReal(player.state.position);
    if (position.inMilliseconds / duration.inMilliseconds < kWatchedThreshold) {
      return;
    }
    _heldDownloadWatched = true;
    unawaited(held.downloads.markWatched(held.item));
  }

  /// Resolve the actual file path for a downloaded media file.
  ///
  /// The stored path may not match the actual location due to a bug where
  /// the previous download backend received a full absolute path as a relative
  /// directory, causing doubled paths. This tries the stored path first,
  /// then checks alternative locations.
  Future<String?> _resolveDownloadedFilePath(String storedPath) async {
    // Try the stored path first
    if (await file_utils.fileExists(storedPath)) {
      return storedPath;
    }

    try {
      final docsDir = await getApplicationDocumentsDirectory();
      final filename = storedPath.split('/').last;

      // Try the standard downloads directory with just the filename
      final standardPath = '${docsDir.path}/downloads/$filename';
      if (standardPath != storedPath &&
          await file_utils.fileExists(standardPath)) {
        debugPrint('[PlayerScreen] Found file at standard path: $standardPath');
        return standardPath;
      }

      // Try the doubled path (legacy bug: full absolute path was passed
      // as relative directory to previous download backend)
      final doubledPath = '${docsDir.path}$storedPath';
      if (await file_utils.fileExists(doubledPath)) {
        debugPrint('[PlayerScreen] Found file at doubled path: $doubledPath');
        return doubledPath;
      }
    } catch (e) {
      debugPrint('[PlayerScreen] Error resolving download path: $e');
    }

    return null;
  }

  /// Fetches the movie or episode detail document: saved progress, runtime,
  /// and the subtitle tracks extracted from its files.
  Future<void> _fetchDetail(int gen) async {
    final detail = await _session.detail();
    if (!_isCurrentLoad(gen)) return;
    if (detail == null) return;
    try {
      _savedPositionSeconds = detail.savedPositionSeconds;
      _savedDurationSeconds = detail.savedDurationSeconds;
      _serverLastWatchedAt = detail.lastWatchedAt;
      _runtimeMinutes = detail.runtimeMinutes;
      if (widget.mediaType == 'episode') {
        _showId ??= detail.showId;
        _seasonNumber ??= detail.seasonNumber;
      }
      final tracks = detail.serverSubtitleTracks;
      if (tracks != null) {
        _serverSubtitleTracks = tracks;
        _refreshSubtitleTracks();
        debugPrint('Extracted ${tracks.length} subtitle tracks from GraphQL');
      }
      if (mounted) setState(() => _osdDetail = detail);
    } catch (e) {
      debugPrint('Error fetching progress: $e');
    }
  }

  /// Every pre-play query at once. All of them read only `widget.*` and the
  /// per-load fields, and each was already failure-isolated; they used to
  /// run one after another.
  ///
  /// The subtitle preference stays chained after the detail: applying it
  /// reads the tracks `_fetchDetail` builds from the detail.
  /// Season episodes run in parallel with everything when the route named the
  /// show and season. When it did not, they wait for the detail, which fills
  /// [_showId] and [_seasonNumber], and then start in the background: nothing
  /// here waits on them, so neither the subtitle preference nor playback is
  /// held behind a lookup Up Next only needs by the credits.
  /// [_fetchSeasonEpisodes] drops an answer for a load that is no longer
  /// current.
  Future<void> _fetchProgressAndEpisodes(int gen) {
    final isEpisode = widget.mediaType == 'episode';
    final seasonKnown = _showId != null && _seasonNumber != null;
    // In the background like the season episodes: nothing before play needs
    // the neighbours, and a slow listing query must not hold playback.
    unawaited(runIsolated({'scene sequence': () => _fetchSceneSequence(gen)}));
    return runIsolated({
      'detail and subtitle preference': () async {
        await _fetchDetail(gen);
        if (isEpisode && !seasonKnown && _isCurrentLoad(gen)) {
          unawaited(
            runIsolated({'season episodes': () => _fetchSeasonEpisodes(gen)}),
          );
        }
        await _fetchSubtitlePreference(gen);
      },
      if (isEpisode && seasonKnown)
        'season episodes': () => _fetchSeasonEpisodes(gen),
      'segments': () => _fetchSegments(gen),
      'subtitle offsets': () => _loadSubtitleOffsets(gen),
    });
  }

  /// Loads stored subtitle offsets for this media file.
  ///
  /// `subtitleTrackSettings` is a standalone root query rather than a field
  /// on `SubtitleTrack` precisely so this can fail without taking playback
  /// down with it -- see the query's own doc comment. Every failure here,
  /// including one from a server too old to know the field at all, lands on
  /// the same answer: no offsets, the controller's loaded flag stays false, and
  /// [_selectedSubtitleTrack]/mpv are never touched by this method.
  ///
  /// Resets both fields at the top, before the request: this runs again on
  /// every media file this screen loads (see [_fetchProgressAndEpisodes]),
  /// and a previous file's offsets or its "loaded" flag must never survive
  /// into a new one just because this fetch happened to fail for it.
  ///
  /// The session reads `networkOnly`, because `SubtitleDelayController.save`
  /// sends the loaded offset plus the current nudge: a cached value would
  /// silently overwrite a newer server offset with an older one. See
  /// player_screen_subtitle_offsets_cache_test.dart.
  Future<void> _loadSubtitleOffsets(int gen) async {
    if (mounted) setState(_subtitleDelay.clear);

    final offsets = await _session.subtitleOffsets();
    if (offsets == null) return;
    if (!_isCurrentLoad(gen)) return;

    try {
      setState(() => _subtitleDelay.setOffsets(offsets));
      await _subtitleDelay.sync();
    } catch (e) {
      debugPrint('[PlayerScreen] Subtitle offsets unavailable: $e');
    }
  }

  /// Drop the previous media's segments and re-arm the once-per-session skip
  /// guard, but only when the media actually changed. See
  /// [SegmentSkipper.resetIfMediaChanged].
  ///
  /// The clearing half runs on every file switch: a reused State re-enters
  /// [_initializePlayer] through [_switchToFile].
  void _resetSegmentsIfMediaChanged() {
    if (!_segmentSkipper.resetIfMediaChanged(_mediaKey)) return;
    _upNext.resetNextSeason();
  }

  /// Fetch the skippable segments for the file now playing.
  ///
  /// This is a **separate query on purpose, and has to stay that way.** An
  /// unknown field is a document-level validation error in GraphQL, not a
  /// field-level one, so a server predating the segments schema rejects the
  /// whole query the selection appears in and returns no data at all. Folded
  /// back into `MediaFileFragment` as a tidy-up, that would cost the resume
  /// position and the external subtitle list on every episode and movie detail
  /// view. Here it costs exactly one thing, the skip button.
  ///
  /// That is the common path rather than an edge case: the player auto-updates
  /// from an app store while the operator upgrades the server by hand,
  /// sometimes months later, so "newer player, older server" is the norm.
  ///
  /// Every failure lands on the same answer, no segments. Detection is
  /// additive background work and must never surface as a playback error.
  Future<void> _fetchSegments(int gen) async {
    final segments = await _session.segments();
    if (!_isCurrentLoad(gen)) return;
    if (segments == null) return;
    _segmentSkipper.setSegments(segments);
    debugPrint('[PlayerScreen] ${segments.length} skippable segment(s)');
  }

  /// Load the viewer's per-show subtitle choice for the file now playing.
  ///
  /// Its own document rather than a field on `MediaFileFragment`, for the
  /// reason `subtitle_preference.graphql` spells out: an unknown field fails
  /// the whole document, and inside the fragment that cost the resume
  /// position and the external subtitle list on every detail view against an
  /// older server.
  ///
  /// Every failure lands on the same answer, no preference. A remembered
  /// subtitle is additive and must never surface as a playback error.
  ///
  /// Applies the preference itself on success. The inline read this replaced
  /// was deliberately sequenced after `_refreshSubtitleTracks`, so it could
  /// not be consumed by a rebuild with no player behind it. Arriving later is
  /// safe, but it opens the opposite gap: if this lands after the last
  /// track-list revision, nothing else would trigger an apply.
  /// [_applySubtitlePreference] is idempotent past its own one-shot, so this
  /// costs nothing when a revision got there first.
  Future<void> _fetchSubtitlePreference(int gen) async {
    final fetched = await _session.subtitlePreference();
    if (fetched == null) return;
    if (!_isCurrentLoad(gen)) return;

    try {
      _subtitlePreference = fetched.value;

      // The track list may already be complete and settled, in which case no
      // further revision is coming to trigger this.
      await _applySubtitlePreference();
    } catch (e) {
      debugPrint('[PlayerScreen] Error fetching subtitle preference: $e');
    }
  }

  /// Sample whatever media_kit knows right now.
  ///
  /// Covers anything mpv had already published before [watchTracks] went
  /// live; every later revision arrives through that subscription instead.
  /// Both paths land in [_onTracksChanged], so there is one code path that
  /// can change the track lists.
  void _detectTracks() {
    final player = _player;
    if (player == null) return;

    _onTracksChanged(player.state.tracks);
  }

  /// Fills the audio list from the server's stream analysis, for the browser
  /// player. Leaves the list as it is when the server cannot answer.
  Future<void> _fetchServerAudio(int gen, String fileId) async {
    final streams = await _session.fileStreams(fileId);
    if (!mounted || !_isCurrentLoad(gen) || streams == null) return;
    _serverAudioStreams = streams;
    setState(_applyServerAudio);
    debugPrint(
      '[PlayerScreen] ${_audioTracks.length} audio tracks from the server',
    );
    await _applyPendingInitialAudio();
  }

  /// Marks the web load as at its resume position once the player reports
  /// it, then applies a pending initial audio pick.
  ///
  /// On the web `Player.seek` returns once it has set the element's
  /// `currentTime`; `state.position` only follows on the next `timeupdate`,
  /// after the seek has fetched. Reading the position earlier sees the
  /// pre-seek value, and a reopen from it, or the progress save before it,
  /// would send the viewer back to the start. Gives up waiting after
  /// [_webSettleCap], so a seek that never reports still lets the pick run.
  Future<void> _settleWebStart(Player player, Duration target) async {
    const slack = Duration(seconds: 1);
    if (player.state.position + slack < target) {
      try {
        await player.stream.position
            .firstWhere((p) => p + slack >= target)
            .timeout(_webSettleCap);
      } catch (_) {
        // Timed out, or the player went away; the checks below decide.
      }
    }
    if (!mounted || !identical(player, _player)) return;
    // A load asked to stay paused (`LoadContent` without autoplay) never
    // advances, and the pick's reopen waits for the new source to advance.
    // So a pending pick waits for playback to start.
    if (_pendingInitialAudio != null && !player.state.playing) {
      try {
        await player.stream.playing.firstWhere((playing) => playing);
      } catch (_) {
        // The player went away; the checks below decide.
      }
      if (!mounted || !identical(player, _player)) return;
    }
    _webStartSettled = true;
    await _applyPendingInitialAudio();
  }

  static const _webSettleCap = Duration(seconds: 10);

  /// Applies a remote `LoadContent`'s first audio pick on the web once both
  /// the server's list and the resume position are in place, whichever
  /// arrives last. Consumed once.
  Future<void> _applyPendingInitialAudio() async {
    final pending = _pendingInitialAudio;
    if (pending == null || _serverAudioStreams == null || !_webStartSettled) {
      return;
    }
    _pendingInitialAudio = null;
    // The viewer, or the controller, picked since: theirs stands.
    if (_pendingInitialAudioGeneration != _audioPickGeneration) return;
    await selectTrack(TrackKind.audio, pending);
  }

  /// Rebuilds [_audioTracks] and [_selectedAudioTrack] from
  /// [_serverAudioStreams] and the current language preferences, which is
  /// what the server's HLS session picks from. Call inside a `setState`.
  void _applyServerAudio() {
    final streams = _serverAudioStreams;
    if (streams == null) return;
    final audio = serverAudioTracks(
      streams,
      preferences: _preferredAudioLanguages,
    );
    _audioTracks = audio.tracks;
    _mediaKitAudioTrackMap = {};
    _selectedAudioTrack = audio.selected;
  }

  /// Switches audio on the web, where an HLS session carries exactly one
  /// audio stream and the server chooses it by language. Stores [selected]'s
  /// language for the show, as a native pick does, then reopens the stream
  /// at the current position so a new session starts with it.
  ///
  /// The server selects by language, so only a pick in another language can
  /// land: an untagged track, or a second track in the language already
  /// playing, is refused before anything is stored, and the sheet keeps
  /// showing the track that is really playing.
  ///
  /// Serialised behind source switches rather than racing them: a quality
  /// change in flight finishes first, and the reopen waits again for any
  /// switch that started during the preference write. That switch may have
  /// opened with either language, so the reopen runs regardless and the
  /// session ends up on the stored one. A newer pick supersedes one still
  /// waiting, and a new file supersedes both.
  Future<void> _switchServerAudio(app_models_audio.AudioTrack selected) async {
    // Navigation can reuse this State for another file while any await below
    // is pending; nothing here may then touch the new file.
    final gen = _loadGeneration;
    final pick = ++_audioPickGeneration;
    bool current() =>
        mounted && _isCurrentLoad(gen) && pick == _audioPickGeneration;

    await _switchGate.untilOpen();
    if (!current()) return;

    // Read after the wait: a switch that just landed may have changed it.
    final before = _selectedAudioTrack;
    final wanted = canonicalLanguage(selected.language);
    if (wanted.isEmpty ||
        (before != null && canonicalLanguage(before.language) == wanted)) {
      debugPrint(
        '[PlayerScreen] Audio pick ${selected.id} cannot change the '
        "server's choice; not reopening",
      );
      return;
    }
    if (_player == null || _plan == null) return;
    // What the playing session was chosen by, for the rollback.
    final preferencesBefore = _preferredAudioLanguages;

    final stored = await _rememberAudioLanguage(selected.language);
    if (!current()) return;
    if (!stored) {
      // Unlike a native pick, nothing has changed yet: the server picks by
      // the stored language, so without it there is nothing to reopen into.
      _showToast((l10n) => l10n.audioTrackSwitchFailed);
      return;
    }
    setState(_applyServerAudio);

    await _switchGate.untilOpen();
    if (!current()) return;
    final player = _player;
    final plan = _plan;
    if (player == null || plan == null) return;

    var switched = false;
    Object? failure;
    try {
      // Read now, not before the waits: playback kept going.
      switched = await _switchSource(
        plan,
        at: _timeline.toReal(player.state.position),
      );
    } catch (e) {
      failure = e;
      debugPrint('[PlayerScreen] Audio switch failed: $e');
    }
    if (switched || !mounted || !_isCurrentLoad(gen)) return;

    // Undo the stored language, or the next session opens in one that never
    // played.
    await _restoreAudioLanguage(before, preferencesBefore);
    if (!mounted || !_isCurrentLoad(gen)) return;
    if (identical(player, _player)) {
      // Refused or failed before the old player was replaced: it is still
      // playing its own language.
      setState(_applyServerAudio);
      _showToast((l10n) => l10n.audioTrackSwitchFailed);
    } else {
      // The web continuation disposed the old player before the new source
      // failed, so nothing is playing. Report it, as a failed quality change
      // does, rather than show the old track as playing.
      final error = failure ?? StateError('audio switch did not land');
      setState(() {
        _error = (l10n) => _loadFailureText(l10n, error);
        _isLoading = false;
      });
    }
  }

  /// Point [_selectedAudioTrack] at whichever detected track media_kit is
  /// actually playing, so the selector opens on the real current choice.
  void _syncSelectedAudioTrack() {
    final player = _player;
    if (player == null) return;

    final currentMkAudio = player.state.track.audio;
    if (currentMkAudio == AudioTrack.auto() ||
        currentMkAudio == AudioTrack.no()) {
      return;
    }

    for (final appTrack in _audioTracks) {
      if (_mediaKitAudioTrackMap[appTrack.id]?.id == currentMkAudio.id) {
        _selectedAudioTrack = appTrack;
        return;
      }
    }
  }

  /// Point [_selectedSubtitleTrack] at whatever the player is actually
  /// showing after [_detectTracks] rebuilt the track list, and re-arm the
  /// selection state around it.
  ///
  /// [_detectTracks] runs once per [_initializePlayer], and that includes
  /// the restarts a seek past the transcoded end or a quality change
  /// triggers. Those hand back a *new* player with no subtitle applied and
  /// an empty [_mediaKitSubtitleTrackMap], while both selection fields
  /// still pointed at the previous player's choice. The sheet then showed
  /// a track checked with nothing on screen, and re-tapping it was
  /// swallowed by [shouldStartSubtitleSelection] as a no-op against the
  /// stale [_pendingSubtitleSelection] -- the viewer's subtitles were gone
  /// with no way to get them back short of picking a different track.
  ///
  /// Resolved from the player rather than blanked to null, because in
  /// direct play mpv may have auto-enabled a default or forced track of
  /// its own, and reporting "Off" over a track that is genuinely rendering
  /// is the same lie in the other direction. Streaming has no embedded
  /// tracks in the map at all, so it lands on null either way.
  ///
  /// Adopts what the player is showing, so that a revision that lands after a
  /// viewer pick reports the pick rather than wiping it.
  ///
  /// Leaves [_subtitleSelectionGeneration] alone. That counter is bumped only
  /// where a selection is genuinely superseded: [_applySubtitleSelection]
  /// (every new attempt) and [_switchSource] (when it carries an intent). A
  /// track-list revision is neither of those. media_kit revises its list
  /// several times per playback, and a bump here used to discard whatever
  /// selection happened to be in flight at that moment -- a tap whose fetch
  /// was still resolving, or a preference apply, which could only answer by
  /// spending one of its [_maxPreferenceApplyRetries]. The bump could not even
  /// preempt anything on its own: this runs inside a `setState` body, so a
  /// continuation it "cancelled" only observes the bumped value after that
  /// callback has returned anyway. Leaving the generation alone is also what
  /// makes an apply a revision merely re-adopted distinguishable from one that
  /// was genuinely discarded, which [_applySubtitlePreference]'s retry has to
  /// tell apart.
  ///
  /// Stands down while a source switch is in flight or its restore is still
  /// pending. media_kit's `open()` resets its record of the selection to
  /// `auto`, so a sync then would wipe the choice [_switchSource] is
  /// carrying, and it would overwrite a restore still fetching a subtitle
  /// body. [_restoreSubtitleIntent] sets both fields itself once the choice is
  /// back on screen.
  void _syncSelectedSubtitleTrack() {
    final player = _player;
    if (player == null) return;

    if (!shouldSyncSubtitleSelectionFromPlayer(
      switchInFlight: _switchingSource,
      intentPending: _subtitleIntentAcrossSwitch != null,
    )) {
      return;
    }

    final currentMkSubtitle = player.state.track.subtitle;
    app_models.SubtitleTrack? applied;

    if (currentMkSubtitle != SubtitleTrack.auto() &&
        currentMkSubtitle != SubtitleTrack.no()) {
      bool showing(app_models.SubtitleTrack t) =>
          _mediaKitSubtitleTrackMap[t.id] == currentMkSubtitle ||
          _windowSubtitleTracks[currentMkSubtitle] == t.id;
      // The server's tracks first, including one this list no longer offers:
      // in direct play an embedded server track fetched before mpv listed its
      // own is still the one `sub-add`ed and showing once mpv's list replaces
      // the server's. Matching on `_subtitleTracks` alone adopted nothing,
      // and the selection was lost at the next source switch.
      applied =
          _serverSubtitleTracks.where(showing).firstOrNull ??
          _subtitleTracks.where(showing).firstOrNull;
    }

    _selectedSubtitleTrack = applied;
    // Adopting what mpv is already doing is not an attempt, so this reads as
    // idle when nothing is applied and the viewer has not chosen. The
    // generation is deliberately not touched; see the dartdoc above.
    _pendingSubtitleSelection = _appliedSubtitleTarget;
  }

  /// Adopt a track list media_kit published, whether sampled directly after
  /// `open()` by [_detectTracks] or delivered later by [watchTracks].
  void _onTracksChanged(Tracks tracks) {
    if (!mounted) return;

    final previousSubtitleId = _selectedSubtitleTrack?.id;

    setState(() {
      // The server's list stands on the web; media_kit's there is empty.
      if (_serverAudioStreams == null) {
        final audio = detectAudioTracks(tracks.audio);
        _audioTracks = audio.tracks;
        _mediaKitAudioTrackMap = audio.byId;
        _syncSelectedAudioTrack();
      }

      _applySubtitleTracks(tracks.subtitle);
    });

    // Covers the case `_showSubtitleSelector` does not: mpv auto-enabling a
    // default or forced embedded track on its own in direct play, with no
    // viewer tap involved. `_applySubtitleTracks` only reaches
    // `_syncSelectedSubtitleTrack` past its own no-op guard, so most calls
    // here leave `_selectedSubtitleTrack` untouched and this comparison is
    // a no-op too -- it must be, or a benign track-list revision mid-stream
    // would silently wipe out a nudge the viewer already made.
    if (_selectedSubtitleTrack?.id != previousSubtitleId) {
      unawaited(
        _subtitleDelay.onTrackChanged(
          bakedMs: _bakedSubtitleOffsets[_player?.state.track.subtitle],
        ),
      );
    }

    debugPrint(
      '[PlayerScreen] Detected ${_audioTracks.length} audio tracks, '
      '${_subtitleTracks.length} subtitle tracks '
      '(directPlay=$_isDirectPlay)',
    );
  }

  /// Rebuild [_subtitleTracks] from [_serverSubtitleTracks] and whatever
  /// media_kit has probed so far.
  ///
  /// Call inside a `setState`; this does not call one itself, so the audio
  /// and subtitle halves of [_onTracksChanged] share a single rebuild.
  ///
  /// Returns early from the *rebuild* when the derived list is unchanged,
  /// which is load-bearing rather than an optimisation: the rebuild rewrites
  /// [_selectedSubtitleTrack] through [_syncSelectedSubtitleTrack], and
  /// replaces the `mk_` half of [_mediaKitSubtitleTrackMap]. media_kit revises
  /// its track list more than once per playback and most of those revisions
  /// change nothing, so an unguarded rebuild would re-derive the selection
  /// against an unchanged list and drop the cached bodies of every track the
  /// viewer had already fetched. [_applySubtitlePreference] is deliberately
  /// left outside that guard; see its call site below.
  ///
  /// The comparison is by id, since `SubtitleTrack.operator ==` is
  /// id-based. That is the right granularity: the button's gate and every
  /// selection path key on id, so a revision that changes only a title
  /// genuinely does not need a rebuild.
  void _applySubtitleTracks(List<SubtitleTrack> mkTracks) {
    final mpvTracks = <app_models.SubtitleTrack>[];
    final mpvById = <String, SubtitleTrack>{};

    for (final mkTrack in mkTracks) {
      if (mkTrack == SubtitleTrack.auto() || mkTrack == SubtitleTrack.no()) {
        continue;
      }

      final appTrack = app_models.SubtitleTrack(
        id: 'mk_${mkTrack.id}',
        language: mkTrack.language ?? 'und',
        title: mkTrack.title,
        embedded: true,
      );
      mpvTracks.add(appTrack);
      mpvById[appTrack.id] = mkTrack;
    }
    _mpvListedSubtitles = mpvTracks.isNotEmpty;

    // mpv's entries for the server tracks this playback fetched and added
    // are those server tracks, selected as such, so they are listed as them.
    final derived = resolveSubtitleTracks(
      serverTracks: _serverSubtitleTracks,
      mpvTracks: presentSubAddedAsServerTracks(
        mpvTracks: mpvTracks,
        added: _subAddedSubtitles,
        serverTracks: _serverSubtitleTracks,
      ),
      isDirectPlay: _isDirectPlay,
      imageSidecars: !kIsWeb,
    );

    if (!listEquals(derived, _subtitleTracks)) {
      _subtitleTracks = derived;

      // Only the `mk_` half of this map is media_kit's to republish. The rest
      // is the lazily fetched `SubtitleTrack.data` bodies
      // [_resolveMediaKitSubtitleTrack] caches by server track id. Assigning
      // the whole map, as detection used to, would drop that cache and refetch
      // -- re-running a server-side ffmpeg extraction -- for every track the
      // viewer had already selected this session.
      _mediaKitSubtitleTrackMap
        ..removeWhere((id, _) => id.startsWith('mk_'))
        ..addAll(mpvById);

      _syncSelectedSubtitleTrack();
    }

    // Outside the rebuild above and after it, not inside: this runs on every
    // revision, including one that does not change the derived list. A
    // revision that changes nothing is still the moment media_kit may have
    // become live, and a direct-play file whose own track list is already
    // complete never produces a second changed one -- so gating this on the
    // comparison, as the rebuild is gated, is a preference that silently never
    // applies. [_applySubtitlePreference] is idempotent past its own flag.
    // A carried preference held back for mpv (see [preferenceWaitsForMpv])
    // gets its next chance here too.
    _resumePreferenceWaitingForMpv();
  }

  /// Re-derive [_subtitleTracks] after the *server's* list changed, against
  /// whatever media_kit has already published.
  ///
  /// The counterpart to [_onTracksChanged]: that one runs when media_kit
  /// revises its side, this one when [_fetchDetail] or a
  /// freshly downloaded sidecar revises the server's.
  void _refreshSubtitleTracks() {
    if (!mounted) return;

    final mkTracks = _player?.state.tracks.subtitle ?? const <SubtitleTrack>[];
    setState(() => _applySubtitleTracks(mkTracks));
  }

  Future<void> _fetchSeasonEpisodes(int gen) async {
    final seasonNumber = _seasonNumber;
    if (_showId == null || seasonNumber == null) return;
    final episodes = await _session.seasonEpisodes(seasonNumber);
    if (episodes == null || !_isCurrentLoad(gen)) return;
    setState(
      () => _upNext.setSeason(episodes, currentEpisodeId: widget.mediaId),
    );
    _publishNowPlaying();
  }

  /// The previous and next item of the listing this one was opened from.
  /// Null (no route sequence, a source that cannot answer, a failure) leaves
  /// the season mode untouched.
  Future<void> _fetchSceneSequence(int gen) async {
    final neighbours = await _session.sequenceNeighbours();
    if (neighbours == null || !_isCurrentLoad(gen)) return;
    setState(() => _upNext.setSequence(neighbours));
    _publishNowPlaying();
  }

  /// Feeds the time left to Up Next. [measured] judges the end against the
  /// player's own duration rather than the server's total: at the end of the
  /// file that is the real length, while the server's figure can come from a
  /// catalog runtime that overshoots it by more than [sceneEndTolerance] and
  /// would make a genuine end read as a dead stream.
  void _trackEnd(Player player, {bool measured = false}) {
    final playerDuration = player.state.duration;
    _upNext.trackEnd(
      position: _timeline.toReal(player.state.position),
      duration: measured && playerDuration > Duration.zero
          ? _timeline.startOffset + playerDuration
          : _timeline.resolveDuration(playerDuration),
    );
  }

  void _onPlaybackProgress() {
    final player = _player;
    if (player == null || !mounted) return;

    // Strictly greater, against a mark seeded with the resume offset, so that
    // neither a resume seek nor a position that simply stands still counts as
    // playback. See [_playbackAdvanced].
    final position = player.state.position;
    if (position > _furthestPosition) {
      _furthestPosition = position;
      _playbackAdvanced = true;
    }
    if (_playbackAdvanced && player.state.duration > Duration.zero) {
      _lastGoodPosition = _timeline.toReal(position);
    }

    _segmentSkipper.maybeAutoSkip(
      _timeline.toReal(player.state.position),
      seekToReal,
    );

    _trackEnd(player);

    // Offer the next episode once real credits are known to have started;
    // only a file with no detected credits segment falls back to a fixed
    // window before the real end, and then waits for the file to end rather
    // than counting down. See [shouldOfferUpNext].
    final segments = _segmentSkipper.segments;
    if (shouldOfferUpNext(
      segments: segments,
      position: _timeline.toReal(player.state.position),
      duration: _timeline.resolveDuration(player.state.duration),
      sequence: _upNext.hasSequence,
    )) {
      _upNext.onPositionTick(creditsKnown: hasCreditsSegment(segments));
    }

    _noteDownloadWatched(player);

    final isWatched = _progressService?.isWatched(player) == true;
    if (isWatched) {
      if (!_watchedInvalidationSent) {
        debugPrint('Content is considered watched (90% complete)');
        _watchedInvalidationSent = true;
        // Save the current position before invalidating: the server only
        // learns position/duration from a save (the periodic sync, or this
        // one), never a watched flag, so it derives "watched" the same way
        // the client does — from position. Invalidating first would refetch
        // pre-watched data and re-stamp the fetch log as freshly fetched
        // with the wrong value.
        _saveProgress().whenComplete(_invalidateAfterPlayback);
      }
    }
  }

  /// [issue] words the failure when the app itself knows the reason, [error]
  /// when a reopen threw; [message] is mpv's own text otherwise.
  void _showLostSourceError(
    String message, {
    PlaybackIssue? issue,
    Object? error,
  }) {
    setState(() {
      _error = (l10n) => issue != null
          ? l10n.playbackIssueText(issue)
          : error != null
          ? playbackErrorMessage(l10n, _loadFailureText(l10n, error))
          : playbackErrorMessage(l10n, message);
      _isLoading = false;
    });
    _remoteTargetController.notifyChanged();
  }

  void _onProxyHeal(ProxyHeal heal) {
    // The same port needs nothing: mpv's own reconnect reaches it again.
    if (heal != ProxyHeal.reboundNewPort || !mounted) return;
    if (_isDownloadedSource || _player == null) return;
    // A heal alone must never produce an error: a source that has not played
    // yet belongs to mpv and the load paths, not to this recovery.
    if (!_playbackAdvanced || _lastGoodPosition == null) return;
    if (_switchingSource) {
      _pendingProxyHeal = true;
      return;
    }
    // Only here is the player still loaded, so whether the viewer had paused
    // is reliable; a lost source cannot say.
    _reopenLostSource(
      'Media proxy moved to a new port', // l10n-ignore log text
      keepPaused: !_player!.state.playing,
      issue: PlaybackIssue.proxyMoved,
    );
  }

  /// Reopens the current file at [_lastGoodPosition] on the same plan, once
  /// per [_lostSourceWindow]; a second loss inside it shows the error page
  /// with its Retry.
  void _reopenLostSource(
    String message, {
    bool keepPaused = false,
    PlaybackIssue? issue,
  }) {
    if (_reopeningLostSource) return;
    // A file change in flight has no player to recover and owns the outcome;
    // an error here would land on the incoming file. `_player` and not
    // `_playback`: `_switchToFile` nulls it synchronously, while downloaded
    // playback never has a `_playback` yet must still reach the error path.
    if (_player == null) return;
    // The retained local player is idle while casting; reopening it would
    // start audio under the cast. `_restartLocalPlayback` resumes local
    // playback once casting stops.
    if (ref.read(isCastingProvider)) {
      debugPrint(
        '[PlayerScreen] Lost source while casting; '
        'not reopening the local player',
      );
      return;
    }
    // A quality change, seek restart or fallback is already replacing the
    // source and owns the outcome; reopening under it would race it.
    if (_switchingSource) {
      debugPrint(
        '[PlayerScreen] Lost source during a switch; '
        'leaving it to the switch',
      );
      return;
    }
    final plan = _plan;
    final at = _lastGoodPosition;
    final last = _lastLostSourceReopen;
    final now = DateTime.now();
    if (_isDownloadedSource ||
        plan == null ||
        at == null ||
        (last != null && now.difference(last) < _lostSourceWindow)) {
      // A downloaded file lands here too, on purpose: a local file has
      // nothing to reopen through, so the error page and its Retry are the
      // only recovery.
      _stopVerification();
      _showLostSourceError(message, issue: issue);
      return;
    }

    _reopeningLostSourceGeneration = _loadGeneration;
    _pendingProxyHeal = false;
    _lastLostSourceReopen = now;
    debugPrint(
      '[PlayerScreen] Reopening after lost source at '
      '${at.inSeconds}s: $message',
    );
    // Navigation can reuse this State for another file while the heal or the
    // switch is pending; nothing here may then touch the new file.
    final gen = _loadGeneration;
    unawaited(() async {
      try {
        // Never reopen against a port that is still dead: heal the listener
        // this playback reads through. An SMB file never touches the media
        // proxy, whose own failures must not stop its recovery.
        final smb = _smbNative;
        if (smb != null && playsFromSmb(_session)) {
          await smb.healListener();
        } else {
          await _mediaProxy.healListener();
        }
        if (!_isCurrentLoad(gen)) return;
        final switched = await _switchSource(plan, at: at);
        if (!_isCurrentLoad(gen)) return;
        // False means the switch did nothing, so the dead source is still
        // loaded and the viewer would be left with no error and no player.
        if (!switched) {
          _showLostSourceError(message, issue: issue);
        } else if (keepPaused) {
          // The switch waits for the position to advance, so it always
          // resumes playback; put the viewer's pause back afterwards.
          await _player?.pause();
        }
      } catch (e) {
        debugPrint('[PlayerScreen] Lost-source reopen failed: $e');
        if (!_isCurrentLoad(gen)) return;
        _showLostSourceError(e.toString(), error: e);
      } finally {
        if (_reopeningLostSourceGeneration == gen) {
          _reopeningLostSourceGeneration = null;
        }
        // A heal that arrived during this reopen's own switch is dropped, not
        // replayed: if the switch landed on the new port a replay would hit
        // the throttle and paint an error over healthy playback, and if its
        // URL went dead that failure surfaces through the switch's own
        // failure or a later lost-source error.
        if (_isCurrentLoad(gen)) _pendingProxyHeal = false;
      }
    }());
  }

  /// Surface a playback failure media_kit reported after the media opened.
  ///
  /// Only fatal-looking failures reach the UI: see [_playbackAdvanced] for why
  /// an error arriving mid-playback is logged and otherwise ignored.
  ///
  /// Clearing [_isLoading] matters as much as setting [_error]: a failure
  /// during `open` leaves the screen still loading, and `_buildBody` checks
  /// the loading state first, so an error set on its own would never be
  /// reached.
  ///
  /// A browser's autoplay refusal is routed to [_autoplayBlocked] instead of
  /// [_error], because it is the one message on this stream that does not mean
  /// the video failed. Checked after the [_playbackAdvanced] gate, not before:
  /// once playback is under way the ordinary transport controls are on screen
  /// and can start it again, and throwing a full-bleed overlay over a running
  /// video would be the worse answer.
  void _onPlaybackError(String message) {
    debugPrint('[PlayerScreen] Playback error: $message');
    if (!mounted) return;
    // mpv plays on without sound; neither a fault nor an error page.
    if (audioOutputUnavailable(message)) return;

    // mpv has given up on its URL and unloaded the file: nothing will retry,
    // and deferring to verification or the mid-playback gate below would
    // leave a dead player on screen. Typically the proxy's socket was
    // reclaimed while the app was suspended.
    if (_playbackAdvanced && sourceLost(message)) {
      _reopenLostSource(message);
      return;
    }

    // A direct or copy source reports faults to the policy so it can fall
    // back. Only a fallback that fails reaches the error page.
    final policy = _policy;
    if (policy != null &&
        policy.source != SourceKind.transcode &&
        !policy.done) {
      debugPrint('[PlayerScreen] Deferring error to verification: $message');
      return;
    }

    if (_playbackAdvanced) {
      // Already playing, so this is something the stream can survive. Killing
      // the video over it would be the regression, not the fix.
      return;
    }

    // mpv is still trying other decoders. A direct or copy source was handed
    // to the policy above, which prefers a transcode to software decoding;
    // a transcode or a downloaded file has nothing better to switch to, and
    // an error page here would cover a video that goes on to play.
    if (decoderAttemptFailed(message)) {
      debugPrint('[PlayerScreen] Waiting for another decoder: $message');
      return;
    }

    if (kIsWeb && autoplayBlocked(message)) {
      setState(() {
        _autoplayBlocked = true;
        _isLoading = false;
        // These are two mutually exclusive views of one screen and
        // `_buildBody` reads `_error` first, so a stale one left set here
        // would draw the error page over a video that only wants a tap.
        // `_initializePlayer`'s catch can set it after `play()` has already
        // been called — a throw while wiring up progress tracking, say — and
        // the refusal then arrives behind it on the error stream. The refusal
        // is the newer and better news of the two: a stream broken badly
        // enough to fail never gets as far as being declined a start. If it
        // is broken anyway, the tap raises a fresh error and the error screen
        // comes straight back.
        _error = null;
      });
      _remoteTargetController.notifyChanged();
      return;
    }

    setState(() {
      _error = (l10n) => playbackErrorMessage(l10n, message);
      _isLoading = false;
    });
    _remoteTargetController.notifyChanged();
  }

  /// Start the playback the browser declined to start on its own.
  ///
  /// The [Player.play] call has to happen inside the tap handler itself. That
  /// is the entire point: the gesture is what the browser was missing, and
  /// awaiting anything first would spend it. For the same reason this does not
  /// re-run [_initializePlayer] the way the error screen's Retry does — the
  /// media is already open, and re-initialising would abandon a perfectly good
  /// HLS session and make the server transcode the opening of the file twice.
  void _playAfterAutoplayBlock() {
    final player = _player;
    if (player == null) return;

    unawaited(player.play());
    setState(() {
      _autoplayBlocked = false;
    });
  }

  /// Seek the receiver, in the same real coordinates [seekToReal] takes.
  ///
  /// `CastSessionManager.seek` owns both the mapping onto receiver coordinates
  /// and the session restart for a target the running stream cannot reach, so
  /// nothing here needs to know which of the two a given skip requires.
  /// Skipping credits well past the start offset is squarely the second case.
  ///
  /// Never completes with an error, because neither caller can catch one. The
  /// button's `onSkip` is a void callback and auto-skip fires from a provider
  /// listener, so a rejected seek would escape into the zone as a crash rather
  /// than a failed skip. A receiver that has gone away is routine, and it
  /// already announces itself: the session goes stale, which withdraws this
  /// button and turns the placeholder to "Lost connection". Failing a skip
  /// loudly on top of that would be the second telling of one story.
  Future<void> _castSeekToReal(Duration target) async {
    try {
      final manager = await ref.read(castSessionManagerProvider.future);
      await manager.seek(target);
    } catch (e) {
      debugPrint('[PlayerScreen] Cast skip to $target failed: $e');
    }
  }

  Future<void> _navigateToEpisode(
    String episodeId,
    String fileId,
    String title, {
    required int seasonNumber,
  }) async {
    // Save current progress before navigating
    await _saveProgress();

    if (!mounted) return;

    // `seasonNumber` is the *target's*, not `widget.seasonNumber`. Passing the
    // current screen's season would tell this same PlayerScreen, reloading
    // for the next file, it is in the season it just left, so its
    // `_fetchSeasonEpisodes` would load the wrong list, the controller's
    // current index would resolve to -1, and up-next would be dead for that
    // entire season.
    context.go(
      _session.episodeLocation(
        episodeId: episodeId,
        fileId: fileId,
        title: title,
        seasonNumber: seasonNumber,
        showId: _showId,
      ),
    );
  }

  /// Counts [_navigateToSequence] calls; see the last-wins check there.
  int _sequenceNavigationRequest = 0;

  /// Same shape as [_navigateToEpisode], for a neighbour of the sequence.
  Future<void> _navigateToSequence(SequenceNeighbour neighbour) async {
    // Captured before the await: a file switch during the save rebinds
    // [_session], and the neighbour belongs to the session it came from.
    final session = _session;
    final generation = _loadGeneration;
    // Last request wins: two started close together (an end of scene and a
    // tap, or a double tap) both pass the generation check, and the one whose
    // save resolves last would otherwise decide the route.
    final request = ++_sequenceNavigationRequest;
    await _saveProgress();
    if (!mounted ||
        generation != _loadGeneration ||
        request != _sequenceNavigationRequest) {
      return;
    }
    context.go(session.sequenceLocation(neighbour));
  }

  /// Saves the current position under this widget's own identity; see
  /// [_saveProgressFor].
  Future<void> _saveProgress() =>
      _saveProgressFor(mediaType: widget.mediaType, mediaId: widget.mediaId);

  /// Saves the current position against [mediaType]/[mediaId] rather than
  /// `widget`'s own, so a caller mid-switch can still credit the file being
  /// replaced instead of the one taking over `widget`. See [_switchToFile].
  Future<void> _saveProgressFor({
    required String mediaType,
    required String mediaId,
  }) async {
    final player = _player;
    if (player == null || _handedToCast) return;

    // Downloaded media is the only source that writes locally: it is the only
    // one that can be played with no server in reach. Streaming playback
    // writes straight to the server, which is reachable by definition.
    final store = _progressStore;
    final progressService = _progressService;
    // Built from the arguments, not `_session.item`, so a save mid-switch
    // credits the file being replaced; only the source comes from the session.
    final item = ItemRef(
      sourceId: _session.item.sourceId,
      kind: mediaType == 'episode' ? ItemKind.episode : ItemKind.movie,
      externalId: mediaId,
    );
    if (_isDownloadedSource && store != null) {
      final position = player.state.position;
      // The file's own length first. `_totalDuration` can be the catalog
      // runtime, which another cut of the title does not match, and a stored
      // wrong length would be read back as the real one on every later play.
      final measured = player.state.duration;
      final duration = measured > Duration.zero
          ? measured
          : _totalDuration ?? Duration.zero;

      // With a server in reach, both writes happen together so the local
      // record can be marked synced only if the server actually took it.
      // Writing locally and saving to the server as two independent steps is
      // what left every downloaded-while-online record permanently unsynced,
      // queued behind a flush that would one day replay them over newer
      // server progress.
      if (progressService is ProgressService) {
        await saveDownloadedProgress(
          store: store,
          progressService: progressService,
          item: item,
          mediaType: mediaType,
          position: position,
          duration: duration,
          now: DateTime.now(),
        );
        return;
      }

      final now = DateTime.now();
      await recordLocalProgress(
        store: store,
        item: item,
        mediaType: mediaType,
        position: position,
        duration: duration,
        now: now,
      );
      if (progressService == null || !_session.reachable) return;
      await progressService.save(
        player,
        mediaType: mediaType,
        mediaId: mediaId,
      );
      // A third-party reporter swallows its own failures, so a save that
      // returns is the best signal there is; the flush covers the rest.
      try {
        await store.markSynced(progressKey(item), now);
      } catch (e) {
        debugPrint('Could not mark progress synced: $e');
      }
      return;
    }

    if (progressService == null) return;

    await progressService.save(player, mediaType: mediaType, mediaId: mediaId);
  }

  /// Seeks to a real media position, restarting the stream if necessary.
  ///
  /// On an HLS stream the playlist only covers what FFmpeg has transcoded so
  /// far, so a target well beyond it cannot be reached by seeking: media_kit
  /// clamps to the end of what it has and playback appears to snap back. When
  /// that happens the session is restarted at the target offset instead —
  /// but only past [kSeekRestartTolerance], since a restart is far more
  /// disruptive than the snap-back it avoids for a small skip.
  Future<void> seekToReal(Duration target) async {
    final player = _player;
    if (player == null) return;

    // A switch owns the current player, including while saving progress.
    // The next request can use the new source's real-coordinate timeline.
    if (_switchingSource) return;

    final clamped = target.isNegative ? Duration.zero : target;

    // A viewer who scrubs back into the episode is plainly not finished with
    // it. Free to read here, since every seek already routes through this.
    final current = _timeline.toReal(player.state.position);
    if (clamped < current) {
      if (_upNext.showing) {
        _upNext.cancel();
      } else {
        // An end that is still resolving its next episode must not carry the
        // viewer off once they have scrubbed back.
        _upNext.dropDeferredAdvance();
      }
    }

    final local = _timeline.toPlayer(clamped);

    // `player.state.duration` is deliberately the RAW player duration here, not
    // a timeline lookup. Everywhere else that value is the bug; here it is
    // exactly the question being asked, namely how much of the stream can
    // actually be seeked into right now.
    final seekableEnd = player.state.duration;

    if (shouldRestartForSeek(
      isDirectPlay: _isDirectPlay,
      fullPlaylist: _fullPlaylist,
      realTarget: clamped,
      localTarget: local,
      seekableEnd: seekableEnd,
      startOffset: _timeline.startOffset,
    )) {
      // A WINDOW playlist needs a fresh session for an out-of-range seek.
      final plan = _plan;
      if (plan == null) return;
      try {
        await _switchSource(plan, at: clamped);
      } catch (e) {
        debugPrint('[PlayerScreen] Seek restart failed: $e');
      }
      return;
    }

    // Within [kSeekRestartTolerance] of the transcoded end, land on the end
    // rather than past it. media_kit would clamp an out-of-range target
    // anyway; doing it here keeps the small-overshoot case explicit and
    // costs nothing when the target is already in range. Skipped when the
    // player has no duration yet (a stream that has not reported one), where
    // clamping would turn every forward skip into a seek to zero.
    final seekTarget = seekableEnd > Duration.zero && local > seekableEnd
        ? seekableEnd
        : local;

    // mpv rebuffers after a seek, which is no evidence about the link.
    _monitor?.noteInterruption();
    await player.seek(seekTarget);
    // MPRIS clients extrapolate position; a jump needs announcing.
    _remoteTargetController.notifyChanged();
  }

  /// Switches the audio track, noting the switch with the monitor first.
  ///
  /// mpv rebuffers after a track switch, which is no evidence about the link.
  /// Noting it before the call, as [seekToReal] does for seeks, puts the
  /// switch on record ahead of the stall it causes, however late media_kit's
  /// own `stream.track` event arrives.
  Future<void> _setAudioTrack(Player player, AudioTrack track) {
    _monitor?.noteInterruption();
    return player.setAudioTrack(track);
  }

  /// Switches the subtitle track, noting the switch first; see
  /// [_setAudioTrack].
  ///
  /// Goes through [_switchGate], so it never reaches a player a switch is
  /// replacing, and returns whether it ran: false when the selection issued
  /// under [generation] was superseded while it waited (see
  /// [_canApplySubtitleSelection]). Reads `_player` only once let through,
  /// since a web switch replaces the player.
  ///
  /// A data or uri track reaches mpv as a `sub-add`, which gives it an entry
  /// of its own in mpv's list; that is recorded in [_subAddedSubtitles] once
  /// the call returns, under the id mpv selected for it and [serverId], the
  /// server track it copies (null for Off and mpv's own tracks), and the list
  /// derived again in case mpv published first. When mpv cannot say which
  /// entry it is, nothing is recorded, so no listed track is ever hidden on
  /// a guess: not when `sid` did not move (media_kit only logs a failed
  /// `sub-add`, leaving whatever was selected), and not when a newer pick
  /// was issued meanwhile. [_switchGate] does not serialise two picks, so
  /// the newer one's `sub-add` can land before this reads `sid`.
  Future<bool> _setSubtitleTrack(
    int generation,
    SubtitleTrack track, {
    String? serverId,
  }) => _switchGate.pass(
    () => _canApplySubtitleSelection(generation),
    () async {
      final player = _player;
      if (player == null) return;
      bool stillThisPick() =>
          _canApplySubtitleSelection(generation) && identical(_player, player);
      final subAdd = track.data || track.uri;
      final sidBefore = subAdd ? await selectedMpvSubtitleId(player) : null;
      if (subAdd && !stillThisPick()) return;
      _monitor?.noteInterruption();
      await player.setSubtitleTrack(track);
      if (!subAdd || !stillThisPick()) return;
      final sid = await selectedMpvSubtitleId(player);
      if (sid == null || sid == sidBefore || !stillThisPick()) return;
      _subAddedSubtitles.add((mpvId: 'mk_$sid', serverId: serverId));
      _refreshSubtitleTracks();
    },
  );

  /// Hands the browser the cues of whatever was just applied, or stops it
  /// drawing when subtitles went off.
  ///
  /// Only ever called where a selection has actually taken effect on the
  /// player, so it reads `_player` directly rather than going through
  /// [_switchGate]: the gate has already let that call through, and a switch
  /// arriving now replaces the element this would have touched anyway. A
  /// no-op on native and whenever the player has gone.
  void _showSubtitleCues({required bool enabled}) {
    final player = _player;
    if (player == null) return;
    showSubtitleCues(player, enabled: enabled);
  }

  /// Refreshes everything that reflects watched state. Deliberately not called
  /// from the 10-second progress sync: that would refetch Home hundreds of
  /// times per movie over what may be a p2p relay.
  void _invalidateAfterPlayback() {
    if (!_session.features.contains(PlaybackFeature.libraryRefresh)) return;
    _invalidator.invalidate(SourceRules.watchedChanged(_session.item.sourceId));
  }

  /// Runs only when the screen really goes away (`dispose`, tab close). A
  /// file switch on a reused State ends its session through [_switchToFile]
  /// and keeps the proxy hold, since `this` still needs it. On a real route
  /// replacement the incoming screen has already started the proxy (Flutter
  /// mounts the new route before disposing the old one), so an unconditional
  /// stop here would close the server it streams from.
  ///
  /// Reads only the fields captured in [initState] ([_mediaProxy]) — never
  /// `ref` directly. This
  /// runs from `dispose()` (as well as the web beforeunload handler), and
  /// `ref.read`/`ref.watch` unconditionally throw once `dispose()` has
  /// started: `BuildContext.mounted` is already `false` throughout it, a
  /// core Flutter invariant. Before this, every call from `dispose()` threw
  /// on its very first line, before doing any of the cleanup below.
  Future<void> _terminateHlsSession() async {
    // Releases every target this screen took (home, or another instance's)
    // rather than stopping the proxy outright. On a next-episode navigation
    // the incoming screen has already started it — Flutter mounts the new
    // route before disposing the old one — so an unconditional stop here
    // closed the server the episode now playing was streaming from.
    //
    // Deliberately unconditional. This used to run only while the connection
    // was still in p2p mode, which tracked the *current* mode rather than the
    // one this screen took the proxy under — and a reconnect can move a
    // viewer between the two mid-episode. Skipping the release then stranded
    // the hold for good: it is keyed on a State that is about to stop
    // existing, so nothing could ever let go of it and the proxy stayed up
    // for the rest of the session. Releasing a hold that was never taken is
    // a no-op, so there is nothing to guard against.
    try {
      await _mediaProxy.release(this);
      debugPrint('[PlayerScreen] Media proxy released');
    } catch (e) {
      debugPrint('[PlayerScreen] Error stopping local proxy: $e');
    }

    // The controller holds its instance's client, so this is safe from dispose().
    await _playback?.endSession();
  }

  // Note: Subtitle tracks are now loaded via GraphQL in _fetchProgressAndEpisodes
  // The _loadSubtitleTracks method has been removed.

  /// Shows the subtitle sheet and applies whatever the viewer picked.
  ///
  /// The apply itself is [_applySubtitleSelection], shared with the remote
  /// `selectTrack` and the restore after a source switch. What stays here
  /// is specific to a tap on the sheet: a dismissal changes nothing, and
  /// re-picking what is already pending is a no-op (see
  /// [shouldStartSubtitleSelection]).
  Future<void> _showSubtitleSelector() async {
    // Same as the quality picker: a switch in flight carries the current
    // choice across itself, and a pick now would apply to the file it is
    // about to replace.
    if (!shouldAcceptSubtitlePick(switchInFlight: _switchingSource)) return;

    final outcome = await showSubtitleTrackSelector(
      context,
      _subtitleTracks,
      _selectedSubtitleTrack,
      onSearch: _searchSubtitles,
      onDownload: _downloadSubtitle,
      subtitleDelayMs: _subtitleDelay.display,
      canSaveDelay: canSaveSubtitleDelay(_selectedSubtitleTrack?.id),
      onNudgeSubtitleDelay: _subtitleDelay.nudge,
      onResetSubtitleDelay: _subtitleDelay.resetNudge,
      onSaveSubtitleDelay: _subtitleDelay.save,
    );

    // A dismissed sheet (barrier tap, back gesture) must leave every
    // subtitle field alone. Before [SubtitleTrackSelection] existed, the
    // sheet returned a bare `SubtitleTrack?` and a dismissal was
    // indistinguishable from choosing "Off" -- with a pick already in
    // flight, that silently cancelled it. See that sealed class for the
    // full account.
    if (outcome is SubtitleTrackSelectionCancelled) return;

    final selected = outcome is SubtitleTrackPicked ? outcome.track : null;
    final requested = selected == null
        ? const TargetOff()
        : TargetTrack(selected);

    if (!shouldStartSubtitleSelection(
      requested: requested,
      pending: _failedSwapGeneration == _subtitleSelectionGeneration
          ? null
          : _pendingSubtitleSelection,
      mounted: mounted,
    )) {
      return;
    }
    // Rechecked: a fallback can start while the sheet is open.
    if (!shouldAcceptSubtitlePick(switchInFlight: _switchingSource)) return;

    _subtitleChosenThisPlayback = true;
    _subtitleIntentAcrossSwitch = null;
    final generation = await _applySubtitleSelection(selected);
    // After the apply, not before: a pick that fails to load should not be
    // remembered as the show's preference. The generation the apply ran
    // under goes with it: a pick a later one superseded is not a choice
    // worth storing, and its write is dropped rather than sent.
    unawaited(_rememberSubtitlePreference(selected, generation: generation));
  }

  /// Applies [selected] (null for "Off") to the player, and returns the
  /// selection generation it ran under.
  ///
  /// Deliberately does not set [_selectedSubtitleTrack] until the choice has
  /// actually taken effect on the player. An earlier version committed it
  /// eagerly, before the (now-async, network-bound) work that applies it;
  /// on a failed fetch that left the sheet's checkmark pointing at a track
  /// that was not actually playing, and -- because the sheet's no-op guard
  /// used to compare against [_selectedSubtitleTrack] -- permanently wedged
  /// that track until the viewer picked something else. Committing only on
  /// success means a retry is just picking the same track again.
  ///
  /// Every point where this resumes from an `await` calls
  /// [_canApplySubtitleSelection] before doing anything further -- touching
  /// `_player`, calling `setState` -- rather than each checking its own
  /// subset of "is this still current". An earlier revision did the latter:
  /// the check after the content fetch verified generation and `mounted`
  /// but not the player, the check after the "Off" call verified generation
  /// and `mounted` too, and the final `setState` after actually applying a
  /// resolved track had no check at all -- surfacing as `setState` after
  /// `dispose()`, or media_kit's `AssertionError` on a disposed `Player`,
  /// if the viewer navigated away during that specific `await`.
  /// [shouldApplySubtitleSelection] and its tests are what replaced
  /// re-deriving this by hand at each site.
  ///
  /// Every one of those same exits, when it isn't a successful apply, also
  /// calls [_resetPendingSubtitleSelection]. [_pendingSubtitleSelection] is
  /// written once, up front, to whatever this call is requesting -- and a
  /// version that only ever wrote it and never reverted it left a failed
  /// attempt's target stuck there forever, so re-tapping the very track a
  /// "could not load" toast had just told the viewer to retry was
  /// silently swallowed by the sheet's no-op guard. See
  /// [pendingSubtitleSelectionAfterFailure]. Those calls are backstopped by
  /// a `finally` around the whole body, which is what also covers the two
  /// `setSubtitleTrack` awaits -- they can *throw* rather than return, and
  /// not every caller awaits this; see the comment on the `try` below.
  ///
  /// [keepNudge] passes through to `SubtitleDelayController.onTrackChanged`;
  /// only the restore after a source switch sets it.
  ///
  /// [loadFailedNotice] is what a failed fetch says in place of
  /// [SubtitleNotice.loadFailed]. A carried preference passes
  /// [SubtitleNotice.notCarried]: the viewer never picked that track at this
  /// quality, so "try again" offers them nothing to retry.
  ///
  /// [windowed] false skips the quick window and loads the whole track; the
  /// retry after a window that could not be applied sets it.
  ///
  /// The returned generation equals [_subtitleSelectionGeneration] afterwards
  /// exactly when nothing superseded this call, which is how
  /// [_restoreSubtitleIntent] tells a finished restore from a cancelled one.
  Future<int> _applySubtitleSelection(
    app_models.SubtitleTrack? selected, {
    bool keepNudge = false,
    SubtitleNotice loadFailedNotice = SubtitleNotice.loadFailed,
    bool windowed = true,
  }) async {
    // Recorded before anything else below, including the no-player bailout
    // right after: this is what makes a tap whose target matches an
    // in-flight request's own target (a retry, or a cancel back to
    // whatever's still displayed as current) register as a real tap
    // instead of silently matching stale state. See
    // [_pendingSubtitleSelection]'s dartdoc for why the sheet's comparison
    // uses this field and not [_selectedSubtitleTrack].
    _pendingSubtitleSelection = selected == null
        ? const TargetOff()
        : TargetTrack(selected);

    // See [_subtitleSelectionGeneration]'s dartdoc for why this is bumped
    // unconditionally, before the no-player bailout below, rather than
    // after it.
    final generation = ++_subtitleSelectionGeneration;

    // Everything past this point runs under a `finally` that resets the
    // pending target, because two of the exits below are not `return`s.
    // Both `setSubtitleTrack` calls can *throw*: media_kit 1.2.6 raises
    // `AssertionError('[Player] has been disposed')` from both its native
    // and web backends when the player is disposed during the await, which
    // is exactly what the viewer leaving playback mid-selection does. The
    // sheet's tap and the restore after a switch are fire-and-forget, so
    // such a throw escapes into a future nothing awaits and every explicit
    // reset below is skipped -- leaving [_pendingSubtitleSelection] pointed
    // at a track that was never applied (so re-tapping it is swallowed by
    // the sheet's no-op guard), or pointed at `null` while a track is still
    // applied (so re-tapping "Off" is swallowed). The `finally` covers the
    // six `return`s and both throw sites together, so "which exits reset"
    // stops being a list a later change can get wrong.
    //
    // It is a no-op on both success paths. After the content path's
    // `setState`, [_selectedSubtitleTrack] is `selected` and the request is
    // still the current generation (nothing else could have written the
    // pending target without bumping it), so the reset recomputes
    // `pending = applied = selected` -- the value already there. After the
    // "Off" path's `setState` both are `null`. The reset is idempotent
    // besides, recomputing the same value from the same inputs, so running
    // it a second time on an exit that already called it changes nothing.
    try {
      if (_player == null) {
        _resetPendingSubtitleSelection(generation);
        return generation;
      }

      if (selected == null) {
        // "Off" - disable subtitles. Nothing was sent when this was
        // superseded while waiting at the gate for a switch.
        if (!await _setSubtitleTrack(generation, SubtitleTrack.no()) ||
            !_canApplySubtitleSelection(generation)) {
          _resetPendingSubtitleSelection(generation);
          return generation;
        }
        setState(() => _selectedSubtitleTrack = null);
        _showSubtitleCues(enabled: false);
        await _subtitleDelay.onTrackChanged(keepNudge: keepNudge);
        debugPrint('[PlayerScreen] Subtitles turned off');
        return generation;
      }

      // Feedback while the extraction runs server-side: closing the sheet
      // and showing nothing further while that fetch is in flight is
      // exactly what let a viewer re-tap and reach the concurrency guard
      // [_canApplySubtitleSelection] exists to enforce. Shown for every
      // pick, existing or freshly downloaded -- both reach this same fetch.
      //
      // Checked directly in front of the `context` use below: not every
      // caller checked `mounted` before calling in, and
      // `use_build_context_synchronously` needs to see the check here
      // rather than trust a helper it cannot look inside. Routed through
      // the same reset as every other exit rather than a bare `return`.
      if (!mounted) {
        _resetPendingSubtitleSelection(generation);
        return generation;
      }
      // The handle this specific call gets back is closed by itself below,
      // never "whatever toast is current" after the await. A second pick (B)
      // started while this one (A) is still in flight passes
      // `shouldStartSubtitleSelection` (different target) and shows its own
      // indicator, replacing A's. When A's fetch then resolves, closing A's
      // handle is a no-op, so B's indicator stays up while B is still
      // running. Closing the current toast instead would leave the viewer
      // mid-fetch with nothing on screen -- precisely the blank-screen
      // condition that invites the re-tap `_canApplySubtitleSelection`
      // exists to guard against.
      // A bitmap track's first pick waits on the server copying it out of
      // the whole source, which can take minutes, so its indicator says so
      // and stays up for as long as the fetch may take.
      //
      // Only when there is something to wait for. An mpv track, or a body
      // this playback already fetched, resolves from
      // [_mediaKitSubtitleTrackMap] with no network at all, and a toast for
      // it would sit over a subtitle that is already showing.
      final preparingImage = !_isDirectPlay && isImageSubtitleTrack(selected);
      final loadingToast = _mediaKitSubtitleTrackMap.containsKey(selected.id)
          ? null
          : Toaster.of(context).show(
              preparingImage
                  ? context.l10n.subtitleNoticeText(
                      SubtitleNotice.preparingImage,
                    )
                  : context.l10n.playerLoadingSubtitle,
              kind: ToastKind.progress,
              duration: preparingImage ? kImageSidecarTimeLimit : null,
            );

      final resolved = await _resolveMediaKitSubtitleTrack(
        selected,
        generation: generation,
        windowed: windowed,
      );
      final mkTrack = resolved.track;
      final loader = resolved.loader;
      // Unconditional: `ToastHandle.close` does not use this screen's
      // context (the layer lives above the route). Gating on `mounted` was
      // leftover from `SnackBar.close` and left the indicator up after the
      // viewer left playback, until the 30s timeout. A no-op if this toast
      // was already dismissed (its own timeout, or a later pick replacing
      // it).
      loadingToast?.close();

      // Superseded while the fetch was in flight (a re-tap, "Off", or the
      // screen/player went away): drop this result silently rather than
      // reporting a failure — or applying a success — for a choice the
      // viewer has already moved past.
      if (!_canApplySubtitleSelection(generation)) {
        _resetPendingSubtitleSelection(generation);
        return generation;
      }

      if (mkTrack == null) {
        debugPrint(
          '[PlayerScreen] No media_kit track found for: ${selected.id}',
        );
        // The ordinary failure path — a dropped connection, a server error,
        // an empty extraction — and it must leave a retry possible: reset
        // the pending target back to whatever's actually applied so a
        // second tap on this same track starts a fresh attempt instead of
        // matching this one's own, now-abandoned target.
        _resetPendingSubtitleSelection(generation);
        // `_canApplySubtitleSelection` above already confirmed `mounted`,
        // but that check is behind a helper the analyzer can't see through,
        // so it cannot itself prove `context` is safe to use here. This
        // repeats the same check directly so it can.
        if (!mounted) return generation;
        final failure = resolved.failure == SubtitleNotice.loadFailed
            ? loadFailedNotice
            : resolved.failure;
        if (failure != null) {
          showToast(
            context,
            context.l10n.subtitleNoticeText(failure),
            kind: ToastKind.error,
          );
        }
        return generation;
      }

      // `_setSubtitleTrack` reads `_player` itself once the gate lets it
      // through: `_restartLocalPlayback` and a web source switch replace it
      // while a fetch can still be in flight. Nothing was sent when this
      // was superseded while waiting for a switch.
      //
      // Re-checked after the set as well: dispose() or
      // _restartLocalPlayback landing during *this specific* call is exactly
      // as possible as during the fetch above, and `setState` after unmount
      // throws just as surely as calling into a disposed `Player` does.
      final bool applied;
      try {
        applied = await _setSubtitleTrack(
          generation,
          mkTrack,
          serverId: isMpvNativeSubtitleTrackId(selected.id)
              ? null
              : selected.id,
        );
      } catch (e) {
        // A window that did not take is no start for the rest of the track,
        // so the whole of it is loaded instead.
        if (loader == null || loader.cancelled()) rethrow;
        debugPrint(
          '[PlayerScreen] Subtitle window not applied: ${e.runtimeType}',
        );
        return await _applySubtitleSelection(
          selected,
          keepNudge: keepNudge,
          loadFailedNotice: loadFailedNotice,
          windowed: false,
        );
      }
      if (!applied || !_canApplySubtitleSelection(generation)) {
        _resetPendingSubtitleSelection(generation);
        return generation;
      }
      setState(() => _selectedSubtitleTrack = selected);
      _showSubtitleCues(enabled: true);
      await _subtitleDelay.onTrackChanged(
        keepNudge: keepNudge,
        bakedMs: _bakedSubtitleOffsets[mkTrack],
      );
      debugPrint(
        '[PlayerScreen] Set subtitle track: ${selected.title ?? selected.language}',
      );
      // Only a window comes with its loader: the rest of the track is still
      // to come.
      if (loader != null) {
        unawaited(
          _followSubtitleWindow(loader, selected, generation: generation),
        );
      }
    } finally {
      _resetPendingSubtitleSelection(generation);
    }
    return generation;
  }

  /// Search every subtitle provider the server has enabled for subtitles
  /// matching this file, in [languages].
  ///
  /// Never throws. The sheet renders [SubtitleSearchOutcome.error] inline,
  /// above the (empty) result list and below the language chips that
  /// produced it, so adjusting a language and retrying stays one tap away.
  /// Throwing instead would drop the viewer onto the sheet's generic
  /// "search failed" copy and lose the server's own reason, which is
  /// usually the actionable half ("this file has no hash or metadata IDs
  /// to search with" is not a retry).
  Future<SubtitleSearchOutcome> _searchSubtitles(List<String> languages) =>
      _session.searchSubtitles(languages);

  /// Download [candidate] into this file's library entry and return the
  /// track the server created for it.
  ///
  /// Throws on failure, which is what the sheet's contract asks for: it
  /// stays open on the results list so the viewer can pick a different
  /// release. A [SubtitleActionException] is shown verbatim, which is what
  /// carries the server's "search again" through on an expired token --
  /// the generic copy would invite re-tapping the same stale token forever.
  ///
  /// The returned track has no `content`: the body is fetched lazily by
  /// [_resolveMediaKitSubtitleTrack] when the selection is applied, the
  /// same path every other sidecar takes.
  Future<app_models.SubtitleTrack> _downloadSubtitle(
    SubtitleCandidate candidate,
  ) async {
    final track = await _session.downloadSubtitle(candidate);

    // Added to the server list so it survives the sheet closing: the pick
    // that follows is applied against `_subtitleTracks`, and the controls'
    // track count and the next open of the sheet both read from it.
    // Guarded on identity because the server returns the existing row when
    // the same subtitle is downloaded twice, and a duplicate entry would
    // render the track twice in the list.
    //
    // Written to `_serverSubtitleTracks` rather than `_subtitleTracks`
    // because the latter is derived: a later media_kit revision rebuilds it
    // from this list, so an append made directly to the derived list would
    // vanish at the next revision. A downloaded sidecar is `embedded:
    // false, deliverable: true`, so every branch of `resolveSubtitleTracks`
    // keeps it.
    if (mounted && !_serverSubtitleTracks.any((t) => t.id == track.id)) {
      _serverSubtitleTracks = [..._serverSubtitleTracks, track];
      _refreshSubtitleTracks();
    }

    return track;
  }

  /// [_pendingSubtitleSelection]'s value for "no attempt is in flight, and
  /// here is what is actually on the player".
  ///
  /// The null case is the one that matters. Nothing applied is
  /// [TargetOff] only when the viewer put it there; otherwise no attempt has
  /// ever concluded and the tracker must read as idle, or the first Off tap
  /// of a playback compares equal to it and is swallowed. That distinction is
  /// exactly what [_subtitleChosenThisPlayback] exists to carry: see its own
  /// dartdoc, which names the same two states this getter separates.
  SubtitleSelectionTarget? get _appliedSubtitleTarget {
    final applied = _selectedSubtitleTrack;
    if (applied != null) return TargetTrack(applied);
    return _subtitleChosenThisPlayback ? const TargetOff() : null;
  }

  /// Whether a subtitle selection issued under [generation] is still the
  /// live one and safe to apply, right now.
  ///
  /// A thin adapter over the pure [shouldApplySubtitleSelection], reading
  /// this state's current values — see that function for what each input
  /// guards against and why the check has to be all of them together, not
  /// a subset re-derived per call site.
  bool _canApplySubtitleSelection(int generation) {
    return shouldApplySubtitleSelection(
      requestGeneration: generation,
      currentGeneration: _subtitleSelectionGeneration,
      mounted: mounted,
      hasPlayer: _player != null,
    );
  }

  /// Falls [_pendingSubtitleSelection] back to whatever is actually
  /// applied — unless a newer selection has since been requested, in which
  /// case that newer request already owns the pending value and this must
  /// not touch it.
  ///
  /// Called from a `finally` covering [_showSubtitleSelector]'s body, so it
  /// runs on every exit past the point [_pendingSubtitleSelection] was
  /// written, including the throwing ones and the two successful applies.
  /// On a successful apply it is a no-op: the apply has just made
  /// [_selectedSubtitleTrack] equal to the pending target, so this
  /// recomputes the value already there. It is idempotent for the same
  /// reason — same inputs, same result — so the explicit calls that remain
  /// at the individual failure exits are harmless alongside it.
  ///
  /// A thin adapter over the pure [pendingSubtitleSelectionAfterFailure];
  /// see that function's dartdoc for why leaving this unset was the
  /// regression a second review round caught.
  void _resetPendingSubtitleSelection(int generation) {
    _pendingSubtitleSelection = pendingSubtitleSelectionAfterFailure(
      requestGeneration: generation,
      currentGeneration: _subtitleSelectionGeneration,
      currentPending: _pendingSubtitleSelection,
      appliedTarget: _appliedSubtitleTarget,
    );
  }

  /// Resolve the media_kit track for [track], or say why it cannot be had.
  ///
  /// Embedded tracks the media_kit player already sees in the container (in
  /// direct play) are already in [_mediaKitSubtitleTrackMap] once
  /// [_detectTracks] runs, at no fetch cost. Everything else has nothing to
  /// load until this fetches it: a bitmap track on a streamed source as a
  /// sidecar file ([_fetchImageSubtitleTrack]), an embedded text track on one
  /// as the cues around the position ([_fetchSubtitleWindow]), and every
  /// other track, or one whose server has no windows, as a text body
  /// ([_fetchTextSubtitleTrack]). That fetch happens here, at
  /// selection time, rather than eagerly in [_detectTracks] for every
  /// selectable track: most tracks a file offers are never selected in a
  /// given playback, and each one costs the server an ffmpeg run.
  ///
  /// The result is cached in [_mediaKitSubtitleTrackMap] so re-selecting the
  /// same track later in the same session (or the sync in
  /// [_showSubtitleSelector] finding it already selected) does not refetch.
  /// A window is not the track, so it is not cached there.
  Future<_ResolvedSubtitle> _resolveMediaKitSubtitleTrack(
    app_models.SubtitleTrack track, {
    required int generation,
    required bool windowed,
  }) async {
    final cached = _mediaKitSubtitleTrackMap[track.id];
    if (cached != null) return (track: cached, failure: null, loader: null);

    if (isImageSubtitleTrack(track)) {
      return _fetchImageSubtitleTrack(track, generation: generation);
    }

    if (windowed && !_isDirectPlay && isWindowedSubtitleCandidate(track)) {
      final window = await _fetchSubtitleWindow(track, generation: generation);
      if (window != null) return window;
    }

    final session = _session;
    final fetched = await _fetchTextSubtitleTrack(track);
    return (
      track: fetched,
      // Nothing to report about a file the viewer has left.
      failure: identical(session, _session) ? SubtitleNotice.loadFailed : null,
      loader: null,
    );
  }

  /// Fetches the cues of [track] around the position from the HLS session,
  /// with the loader that goes on from there. Null when the session has no
  /// windows, as on an older server; see `windowed_subtitle.dart`.
  ///
  /// A window's cues are in the file's own time, like the body
  /// [_fetchSubtitleBody] gets, and are handed to the player the same way.
  Future<_ResolvedSubtitle?> _fetchSubtitleWindow(
    app_models.SubtitleTrack track, {
    required int generation,
  }) async {
    final player = _player;
    if (player == null) return null;
    final loader = WindowedSubtitleLoader(
      trackId: track.id,
      // Read on every request: the session can change under a pick.
      sessionFile: (name) => _playback?.sessionFile(name),
      position: () => _timeline.toReal(player.state.position),
      // The player too: another file gets a player of its own and leaves the
      // generation alone.
      cancelled: () =>
          !_canApplySubtitleSelection(generation) ||
          !identical(_player, player),
      storedOffset: () => _subtitleDelay.storedOffset(track.id),
      offsetRevision: () => _subtitleDelay.offsetRevision,
      get: PlayerScreen.debugSubtitleGet,
    );
    switch (await loader.first()) {
      case WindowReady(:final body):
        return (
          track: _windowSubtitleTrack(track, body),
          failure: null,
          loader: loader,
        );
      case WindowCancelled():
        return (track: null, failure: null, loader: null);
      case WindowUnavailable():
        return null;
    }
  }

  /// [body], a window of [track], for media_kit. Recorded in
  /// [_windowSubtitleTracks] before the player gets it, so a track-list
  /// revision landing meanwhile knows it.
  SubtitleTrack _windowSubtitleTrack(
    app_models.SubtitleTrack track,
    SubtitleBody body,
  ) {
    final mkTrack = _subtitleDataTrack(track, body);
    _windowSubtitleTracks[mkTrack] = track.id;
    return mkTrack;
  }

  /// Keeps the window of [selected] now showing around the position until the
  /// whole track is there, then swaps that in and caches it.
  ///
  /// Not a selection: the viewer already has this track, so nothing is
  /// announced and the pending selection stays as it is. Never throws, since
  /// nothing awaits it.
  Future<void> _followSubtitleWindow(
    WindowedSubtitleLoader loader,
    app_models.SubtitleTrack selected, {
    required int generation,
  }) async {
    Future<bool> swap(SubtitleTrack track) => _swapSubtitleTrack(
      track,
      selected,
      generation: generation,
      cancelled: loader.cancelled,
    );

    try {
      final full = await loader.follow(
        onWindow: (body) => swap(_windowSubtitleTrack(selected, body)),
      );
      if (full == null || loader.cancelled()) return;
      final track = _subtitleDataTrack(selected, full);
      _mediaKitSubtitleTrackMap[selected.id] = track;
      try {
        if (await swap(track)) {
          debugPrint(
            '[PlayerScreen] Whole subtitle track shown: ${selected.id}',
          );
        }
      } catch (_) {
        if (!loader.cancelled()) _failedSwapGeneration = generation;
        rethrow;
      }
    } catch (e) {
      // media_kit throws when the player is disposed during a call.
      debugPrint(
        '[PlayerScreen] Subtitle track not replaced: ${e.runtimeType}',
      );
    }
  }

  /// Replaces the body of the already selected [selected] with [track], and
  /// returns whether it did: false once [cancelled].
  ///
  /// On native this waits for the cue on screen to end, because the
  /// replacement would blank it (see [waitForSubtitleGap]). In the browser a
  /// swap costs a frame at most.
  Future<bool> _swapSubtitleTrack(
    SubtitleTrack track,
    app_models.SubtitleTrack selected, {
    required int generation,
    required bool Function() cancelled,
  }) async {
    final player = _player;
    if (player == null || cancelled()) return false;
    if (!kIsWeb) {
      // Again when a source switch began during the wait: it can fail and
      // leave this file playing, with another cue on screen by then.
      do {
        await _switchGate.untilOpen();
        if (!await waitForSubtitleGap(
          onScreen: () => player.state.subtitle,
          cancelled: cancelled,
        )) {
          return false;
        }
      } while (_switchGate.closed);
    }
    if (!await _setSubtitleTrack(generation, track, serverId: selected.id) ||
        cancelled()) {
      return false;
    }
    _showSubtitleCues(enabled: true);
    await _subtitleDelay.onTrackChanged(
      keepNudge: true,
      bakedMs: _bakedSubtitleOffsets[track],
    );
    return true;
  }

  /// Fetches bitmap [track] as the sidecar the server copies out of the
  /// source into the HLS session, and hands mpv the local copy.
  ///
  /// See `image_subtitle_sidecar.dart` for why mpv only ever gets a local
  /// path, and why the first pick of a track can wait minutes. The poll
  /// stops as soon as a newer pick or the screen going away makes
  /// [generation] stale.
  Future<_ResolvedSubtitle> _fetchImageSubtitleTrack(
    app_models.SubtitleTrack track, {
    required int generation,
  }) async {
    final source = _playback?.sessionFile(imageSidecarName(track.id));
    if (source == null) {
      return (
        track: null,
        failure: SubtitleNotice.imageOnlyAtOriginal,
        loader: null,
      );
    }

    final session = _session;
    final fetch = await fetchImageSidecar(
      url: Uri.parse(source.url),
      headers: source.probeHeaders ?? source.headers,
      cancelled: () =>
          !_canApplySubtitleSelection(generation) ||
          !identical(session, _session),
    );

    switch (fetch) {
      case SidecarReady(:final path):
        _imageSidecarPaths.add(path);
        final mkTrack = SubtitleTrack.uri(
          path,
          title: track.title,
          language: track.language,
        );
        _mediaKitSubtitleTrackMap[track.id] = mkTrack;
        return (track: mkTrack, failure: null, loader: null);
      case SidecarCancelled():
        return (track: null, failure: null, loader: null);
      case SidecarUnsupported() || SidecarFailed():
        debugPrint(
          '[PlayerScreen] Bitmap subtitle ${track.id} unavailable: $fetch',
        );
        return (
          track: null,
          failure: imageSidecarFailureNotice(fetch),
          loader: null,
        );
    }
  }

  /// Fetches [track]'s text body over GraphQL and wraps it for media_kit.
  ///
  /// Two callers wanting the same body while it is still fetching share one
  /// request; see [_subtitleBodyFetches].
  Future<SubtitleTrack?> _fetchTextSubtitleTrack(
    app_models.SubtitleTrack track,
  ) {
    return _subtitleBodyFetches[track.id] ??= _fetchSubtitleBody(track)
        .whenComplete(() {
          _subtitleBodyFetches.remove(track.id);
        });
  }

  /// Fetches [track]'s body over GraphQL and caches it in
  /// [_mediaKitSubtitleTrackMap]. Null on any failure, and when the screen has
  /// moved to another file meanwhile. Never throws. Called
  /// only from [_resolveMediaKitSubtitleTrack].
  Future<SubtitleTrack?> _fetchSubtitleBody(
    app_models.SubtitleTrack track,
  ) async {
    final session = _session;
    final offsetMs = _subtitleDelay.storedOffset(track.id);
    final content = await session.subtitleContent(track.id);
    if (content == null || !identical(session, _session)) return null;
    final mkTrack = _subtitleDataTrack(track, (
      text: content,
      offsetMs: offsetMs,
    ));
    _mediaKitSubtitleTrackMap[track.id] = mkTrack;
    return mkTrack;
  }

  /// [body], text of [track], as media_kit takes it, with its offset recorded
  /// in [_bakedSubtitleOffsets].
  SubtitleTrack _subtitleDataTrack(
    app_models.SubtitleTrack track,
    SubtitleBody body,
  ) {
    final mkTrack = SubtitleTrack.data(
      body.text,
      title: track.title,
      language: track.language,
    );
    _bakedSubtitleOffsets[mkTrack] = body.offsetMs;
    return mkTrack;
  }

  /// Show audio track selector and apply selection via media_kit
  Future<void> _showAudioSelector() async {
    final selected = await showAudioTrackSelector(
      context,
      _audioTracks,
      _selectedAudioTrack,
    );

    if (selected != null && selected != _selectedAudioTrack && mounted) {
      if (_serverAudioStreams != null) {
        await _switchServerAudio(selected);
        return;
      }
      setState(() {
        _selectedAudioTrack = selected;
      });

      final player = _player;
      if (player == null) return;

      final mkTrack = _mediaKitAudioTrackMap[selected.id];
      if (mkTrack != null) {
        await _setAudioTrack(player, mkTrack);
        debugPrint(
          '[PlayerScreen] Set audio track: ${selected.title ?? selected.language}',
        );
      } else {
        debugPrint(
          '[PlayerScreen] No media_kit track found for: ${selected.id}',
        );
      }

      // Applied to this playback above; remembered here so the next episode
      // opens on it too. Every other media server treats a pick as a one-off
      // and makes the viewer repeat it, which is the complaint this removes.
      await _rememberAudioLanguage(selected.language);
    }
  }

  /// Undoes a web audio pick that did not land.
  ///
  /// The stored choice from before the pick cannot be read back (the schema
  /// has no read for it), so this restores its effect on this file instead:
  /// it stores the language of the track that was [playing], which makes the
  /// server choose that track again, or forgets the choice when that track
  /// was untagged and no language can name it. The local [preferences] the
  /// playing session was chosen by are put back first, so the sheet matches
  /// what is playing even if this write fails.
  Future<void> _restoreAudioLanguage(
    app_models_audio.AudioTrack? playing,
    List<String> preferences,
  ) async {
    _preferredAudioLanguages = preferences;
    if (widget.fileId == 'offline') return;
    final language = playing == null
        ? null
        : canonicalLanguage(playing.language).isEmpty
        ? null
        : playing.language;
    final restored = await _session.rememberAudioLanguage(
      language,
      fileId: _playFileId ?? widget.fileId,
    );
    if (restored == null) {
      debugPrint('[PlayerScreen] Could not restore the audio language');
    }
  }

  /// Stores the picked language against the show or film, so later episodes
  /// open on it without another pick.
  ///
  /// Deliberately fire-and-forget from the viewer's perspective: the track
  /// has already changed by the time this runs, so a failure here costs the
  /// preference and not the playback the person is watching. It is awaited
  /// only so the debug line reports the real outcome.
  ///
  /// Skips an untagged track. `'und'` is ffprobe's "undetermined", and
  /// storing it would pin the show to a preference that can never match
  /// anything on the next file.
  ///
  /// Returns whether the server stored it. Native callers ignore that; the
  /// web switch depends on it.
  Future<bool> _rememberAudioLanguage(String language) async {
    if (language.isEmpty || language == 'und') return false;
    if (widget.fileId == 'offline') return false;

    final updated = await _session.rememberAudioLanguage(
      language,
      fileId: _playFileId ?? widget.fileId,
    );

    // Kept for the next media this State opens if it is reused (a `go`
    // between two declarative player locations), where `initState` does not
    // run again and the fresh Player built there reads this field. A pushed
    // player gets a new State instead; see
    // `test/core/router/player_route_handoff_test.dart`.
    if (updated != null) {
      _preferredAudioLanguages = updated;
    }
    return updated != null;
  }

  /// Stores the picked subtitle against the show or film, so later episodes
  /// open on it without another pick.
  ///
  /// Fire-and-forget from the viewer's perspective, the same trade
  /// [_rememberAudioLanguage] makes: the track has already changed by the
  /// time this runs, so a failure costs the preference and never the playback
  /// the person is watching. A server too old to know the mutation answers
  /// with a GraphQL validation error, which is a version gap rather than a
  /// fault and stays silent.
  ///
  /// Called only for a pick the viewer made -- the sheet's tile, or a remote
  /// `selectTrack` -- and always after [_applySubtitleSelection] has returned,
  /// so a track that never loaded is not remembered as what this show opens
  /// on. The preference applying itself from storage is deliberately not a
  /// call site: that is a choice being restored, not a new one, and writing
  /// it back would let one episode whose track list lacks the remembered
  /// title degrade what is stored for the rest of the show.
  ///
  /// An mpv-native pick has no disposition flags of its own: media_kit
  /// publishes a title and a language and nothing else. It is translated
  /// through its stream index to the server's own track, which does have
  /// them, by the same route [_captureSubtitleIntent] uses across a source
  /// switch. A track that cannot be translated stores its language and title
  /// with both flags false, which the matcher's title tiebreak still
  /// resolves on the next episode.
  ///
  /// Two picks in quick succession are queued rather than raced: see
  /// [_subtitlePreferenceWrite].
  ///
  /// [generation] is the selection generation the pick ran under, which the
  /// call sites pass straight back from [_applySubtitleSelection]. Omitted,
  /// whatever generation is live now is used, which is only correct because
  /// the call sites enqueue this immediately after their apply returned.
  /// Either way the write is bound to it: see [_writeSubtitlePreference] for
  /// why the queue cannot trust the state it reads once its turn comes.
  Future<void> _rememberSubtitlePreference(
    app_models.SubtitleTrack? track, {
    int? generation,
  }) async {
    final queued = (
      track: track,
      // Captured here, not read in the body: the queue can outlive both the
      // file this pick was made on and the attempt that made it.
      mediaKey: _mediaKey,
      fileId: widget.fileId,
      generation: generation ?? _subtitleSelectionGeneration,
    );
    // Appended rather than started, so two picks land in the order they were
    // made. `catchError` keeps a failed write from poisoning the tail: the
    // body already swallows its own errors, and a queue that stops on the
    // first exception would silently drop every later pick.
    _subtitlePreferenceWrite = _subtitlePreferenceWrite
        .then((_) => _writeSubtitlePreference(queued))
        .catchError((Object e) {
          debugPrint(
            '[PlayerScreen] Could not remember subtitle preference: $e',
          );
        });
    return _subtitlePreferenceWrite;
  }

  /// The queued body of [_rememberSubtitlePreference], which is the only
  /// caller: reaching this any other way would take the write back out of the
  /// order that method exists to keep.
  ///
  /// [queued] is the whole of what this sends. A queued write belongs to the
  /// file and the selection generation that made it, and it is dropped when
  /// either has moved on rather than rebuilt from the state now showing: the
  /// queue can outlive both. When navigating to the next episode reuses this
  /// State (see [didUpdateWidget]), a pick still waiting here when the file
  /// changes would otherwise name the *new* file with the old file's track,
  /// and a pick a later one superseded would store a choice the viewer has
  /// already moved past. Both are invisible to a call site's own "after
  /// the apply" ordering, which is why the check is here and not there.
  ///
  /// Resolving the track against the server happens after those checks, not
  /// before: [_serverSideSubtitleTrack] reads the live player and the live
  /// server track list, so running it for a pick that has already been
  /// dropped would translate one file's track against another file's list.
  Future<void> _writeSubtitlePreference(
    _QueuedSubtitlePreference queued,
  ) async {
    final track = queued.track;

    // The pick has to be the one actually showing. [_applySubtitleSelection]
    // returns normally when a body never loaded, and when a later pick
    // superseded this one, so a call site's "after the apply" ordering is only
    // half the story -- this is the other half, and it is here rather than at
    // each call site so neither can forget it. `SubtitleTrack.operator ==` is
    // id-based, and null compares equal to null, which is exactly the "Off"
    // case: an explicit Off is a selection like any other and is remembered as
    // one.
    if (_selectedSubtitleTrack != track) return;

    // The rest of the identity, and only meaningful once the pick above is
    // still what is showing: a queued write that lost its file or its
    // generation is not a choice this screen can still speak for.
    if (queued.mediaKey != _mediaKey) return;
    if (queued.generation != _subtitleSelectionGeneration) return;

    if (queued.fileId == 'offline') return;

    if (!_session.canWrite) return;

    final resolved = track == null
        ? null
        : await _serverSideSubtitleTrack(track);

    // Re-checked after the await, not only before it. By now a later pick may
    // have won, and its own queued write is behind this one: sending this
    // would store a selection that is no longer showing. The file and the
    // generation are re-checked with it, for the same reason: the await above
    // is long enough for the viewer to have moved on to another episode.
    if (_selectedSubtitleTrack != track) return;
    if (queued.mediaKey != _mediaKey) return;
    if (queued.generation != _subtitleSelectionGeneration) return;

    // A track with no usable language tag would pin the show to a preference
    // that can never match anything on the next file, exactly as an 'und'
    // audio track would. Better to remember nothing.
    if (track != null && (resolved == null || !_hasUsableLanguage(resolved))) {
      return;
    }

    await _session.writeSubtitlePreference(
      // The captured file, never a fresh read of `widget.fileId`: by now
      // this screen can be showing a different one.
      fileId: queued.fileId,
      resolved: resolved,
    );
  }

  /// [track] as the server knows it, or null when it cannot be translated.
  ///
  /// A server track is already in the server's id space and is returned as
  /// is. An mpv-native one is matched to the server's list through its
  /// stream index, which has to be read while its file is still loaded.
  Future<app_models.SubtitleTrack?> _serverSideSubtitleTrack(
    app_models.SubtitleTrack picked,
  ) async {
    if (!isMpvNativeSubtitleTrackId(picked.id)) return picked;

    final player = _player;
    if (player == null) return null;

    final mpvId = mpvIdOfSubtitleTrack(picked.id);
    if (mpvId == null) return null;

    final streamIndex = (await subtitleStreamIndices(player))[mpvId];
    final intent = subtitleIntentBeforeSwitch(
      selected: picked,
      viewerChose: true,
      selectedStreamIndex: streamIndex,
      serverTracks: _serverSubtitleTracks,
    );

    return switch (intent) {
      IntentTrack(:final track) => track,
      // Unmappable: keep what mpv told us. The language and title still
      // identify the track well enough for the next episode's list.
      _ => picked,
    };
  }

  /// Whether [track] names a language that can match a track on another file.
  ///
  /// `'und'` is ffprobe's "undetermined", which every untagged track reports,
  /// so storing it would pin the show to a preference that nothing can
  /// satisfy.
  bool _hasUsableLanguage(app_models.SubtitleTrack track) {
    final language = track.language.trim().toLowerCase();
    return language.isNotEmpty && language != 'und';
  }

  /// Shows the quality picker and switches sources at the current position.
  Future<void> _showQualitySelector() async {
    // A restart already in flight owns the player this would act on, exactly
    // as in [seekToReal]. Dropping the request beats queueing one against a
    // session on its way out.
    if (_switchingSource) return;

    final previous = _selectedQuality;

    final selected = await showQualityPicker(
      context,
      [QualityRung.auto, ..._qualityLadder],
      _selectedQuality,
      autoSubtitle: _autoDeliverySubtitle(),
      originalDelivery: _originalDelivery,
      clampNote: _qualityClampNote(),
      statsEnabled: ref.read(statsOverlayEnabledProvider).value ?? false,
      onStatsChanged: (enabled) => unawaited(
        ref.read(statsOverlayEnabledProvider.notifier).set(enabled),
      ),
    );

    // A fallback or automatic seek can start while the dialog is open.
    if (selected == null ||
        selected == _selectedQuality ||
        !mounted ||
        _switchingSource) {
      return;
    }

    // Read after the choice, not before it: playback carries on behind the
    // open dialog, so a position captured when the picker appeared would
    // rewind the viewer by however long they spent deciding.
    //
    // Real coordinates, not the player's: on a resumed session the player's
    // zero is [StreamTimeline.startOffset] into the media, and
    // [_switchSource] takes a real target.
    final position = _timeline.toReal(_player?.state.position ?? Duration.zero);

    await applyQualityChoice(
      selected: selected,
      previous: previous,
      adopt: (rung) {
        // In memory, and only in memory. This is the channel the restart
        // below reads the rung from — [_resolveQualityForFile] carries
        // `_settledQuality` forward rather than re-reading storage.
        _settledQuality = rung;
        // A pick that delivers the same bytes reopens nothing, so the policy
        // already watching the source has to follow the choice. Starting a
        // fresh one would not: media_kit's streams do not replay, and a
        // monitor created mid-playback never sees playback as started.
        _policy?.reactsToBandwidth = !rung.isOriginal;
        if (mounted) setState(() {});
      },
      remember: (rung) =>
          ref.read(settingsServiceProvider).setDefaultQuality(rung.storageKey),
      restart: (rung, {required bool isFallback}) async {
        final inputs = _planInputs;
        if (inputs == null) return false;
        final plan = planPlayback(
          inputs.copyWith(choice: QualityChoice.fromRung(rung)),
        );
        final current = _plan;
        if (!qualityPickNeedsReopen(
          next: plan,
          current: current,
          isFallback: isFallback,
        )) {
          // Auto and Original both direct play this file, say: the choice
          // changes and the bytes do not, so there is nothing to reopen. Only
          // on the viewer's first attempt: a rollback always reopens, since
          // the attempt it undoes may have already moved the player onto
          // failing media before it threw, leaving the recorded plan stale.
          debugPrint(
            '[PlayerScreen] Quality change: ${plan.describe()} '
            '(already playing)',
          );
          if (mounted) setState(() => _plan = plan);
          return true;
        }
        debugPrint('[PlayerScreen] Quality change: ${plan.describe()}');
        _showToast(
          (l10n) => isFallback
              ? l10n.playerReturningQuality(l10n.qualityName(rung))
              : l10n.playerSwitchingQuality(l10n.qualityName(rung)),
        );
        return _switchSource(plan, at: position);
      },
      stillActive: () => mounted,
      onGaveUp: (error) => setState(() {
        _error = (l10n) => _loadFailureText(l10n, error);
        _isLoading = false;
      }),
    );
  }

  /// The Auto row's subtitle: what is playing now when Auto is in effect,
  /// otherwise what Auto would do for this file.
  String _autoDeliverySubtitle() {
    final l10n = context.l10n;
    final plan = _plan;
    if (_selectedQuality.isAuto && plan != null) {
      return l10n.autoDeliverySubtitle(plan, effective: _effectiveQuality);
    }
    final inputs = _planInputs;
    if (inputs == null) return l10n.qualityAutoPreference;
    return l10n.autoDeliverySubtitle(
      planPlayback(inputs.copyWith(choice: QualityChoice.auto)),
    );
  }

  /// The picker's note when the server delivered less than was asked.
  String? _qualityClampNote() {
    final l10n = context.l10n;
    final clamped = qualityClampedTo(plan: _plan, effective: _effectiveQuality);
    return clamped == null
        ? null
        : l10n.qualityClampNote(l10n.qualityName(clamped));
  }

  /// The physical display in logical pixels. Read from the display rather
  /// than `MediaQuery` so split-screen does not shrink a tablet into a phone,
  /// and because `initState` has no inherited widgets yet.
  static Size _logicalDisplaySize() {
    final display =
        WidgetsBinding.instance.platformDispatcher.views.first.display;
    return display.size / display.devicePixelRatio;
  }

  void _onChromeVisibilityChanged() {
    if (_chromeVisibility.visible) return;
    if (_chromeFocusNode.hasFocus) _focusNode.requestFocus();
  }

  /// Handle keyboard shortcuts and remote keys. The decision is
  /// [resolvePlayerKey]'s; this only reads the screen and executes it.
  KeyEventResult _handleKeyEvent(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) {
      return KeyEventResult.ignored;
    }

    final player = _player;
    if (player != null) _upNext.noteInput();

    final command = resolvePlayerKey(
      event,
      PlayerKeyContext(
        directionalPrimary: InputCapabilities.directionalPrimary,
        chromeVisible: _chromeVisibility.visible,
        chromeHasFocus: _chromeFocusNode.hasFocus,
        hasNext: _upNext.hasNext,
        hasPrevious: _upNext.hasPrevious,
        upNextShowing: _upNext.showing,
        fullscreenAvailable: _fullscreen.available.value,
        isFullscreen: _fullscreen.isFullscreen.value,
        isDesktop: PlatformFeatures.isDesktop,
        shiftPressed: HardwareKeyboard.instance.isShiftPressed,
        volume: player?.state.volume ?? 0,
        errorShowing: _error != null && !_isLoading,
        errorHasFocus: !_focusNode.hasPrimaryFocus,
      ),
    );
    if (command == null) return KeyEventResult.ignored;
    if (command is KeyFocusRetry) {
      _retryFocus.requestFocus();
      return KeyEventResult.handled;
    }
    // Fullscreen belongs to the screen, not the player: the next episode's
    // screen is already fullscreen while its own player is still loading.
    if (command is KeyToggleFullscreen) {
      _fullscreen.toggle();
      return KeyEventResult.handled;
    }
    if (command is KeyExitFullscreen) {
      _fullscreen.exit();
      return KeyEventResult.handled;
    }
    if (player == null) return KeyEventResult.ignored;
    if (command is KeyEpisodeNav) {
      return handleEpisodeNavKey(
        event,
        hasPreviousEpisode: _upNext.hasPrevious,
        hasNextEpisode: _upNext.hasNext,
        onPreviousEpisode: _upNext.playPrevious,
        onNextEpisode: _upNext.playNext,
      );
    }
    _runKeyCommand(player, command);
    return KeyEventResult.handled;
  }

  void _runKeyCommand(Player player, PlayerKeyCommand command) {
    switch (command) {
      case KeySeekBy(:final offset):
        _skipBy(offset);
      case KeyScrub(:final forward):
        final started = _scrub.step(
          forward ? ScrubDirection.forward : ScrubDirection.backward,
          isRepeat: false,
        );
        if (started) {
          _chromeVisibility.show();
          _scrubberFocus.requestFocus();
        } else {
          // Unknown runtime: a cursor has nothing to be a fraction of.
          _skipBy(Duration(seconds: forward ? 10 : -10));
        }
      case KeySetVolume(:final volume):
        player.setVolume(volume);
      case KeyRevealChrome():
        _chromeVisibility.show();
        _osdPlayPauseFocus.requestFocus();
      case KeyTogglePlay(:final revealChrome):
        player.playOrPause();
        if (revealChrome) _chromeVisibility.show();
      case KeyPlay():
        player.play();
        _chromeVisibility.show();
      case KeyPause():
        player.pause();
        _chromeVisibility.show();
      case KeyMediaSkip(:final offset):
        // The arrows' skip, longer. Clamping against an unknown (zero)
        // runtime sent fast-forward back to the start; _skipBy does not.
        _skipBy(offset);
      case KeyNextEpisode():
        _upNext.playNext();
      case KeyPreviousEpisode():
        _upNext.playPrevious();
      case KeyEpisodeNav():
      case KeyToggleFullscreen():
      case KeyExitFullscreen():
      case KeyFocusRetry():
        // Answered by _handleKeyEvent before reaching here.
        break;
      case KeyToggleAlwaysOnTop():
        _toggleAlwaysOnTop();
      case KeyToggleScaling():
        _toggleScaling();
      case KeyNudgeSubtitle(:final deltaMs):
        _subtitleDelay.nudge(deltaMs);
      case KeyCancelUpNext():
        _upNext.cancel();
      case KeyConsumed():
        break;
    }
  }

  /// The arrow keys' plain skip: a relative seek, then the OSD.
  ///
  /// Clamps to the runtime only when the runtime is known. Clamping against
  /// an unknown (zero) runtime turned every forward skip into a seek to the
  /// start, and the scrub fallback above sends exactly that case here.
  void _skipBy(Duration offset) {
    final player = _player;
    if (player == null) return;
    final duration = _timeline.resolveDuration(player.state.duration);
    var target = _timeline.toReal(player.state.position) + offset;
    if (target < Duration.zero) target = Duration.zero;
    if (duration > Duration.zero && target > duration) target = duration;
    seekToReal(target);
    _chromeVisibility.show();
  }

  /// Points the scrub bubble at [fileId]'s trickplay frames.
  ///
  /// Direct HTTP only: the p2p local proxy forwards `/hls`, `/direct` and
  /// `/download` and nothing else, so over p2p the bubble shows the time
  /// alone. Remote tier only, the one tier that draws the bubble.
  void _attachScrubThumbnails({
    required String serverUrl,
    required String token,
    required String fileId,
    required bool isP2PMode,
  }) {
    _scrubThumbnails?.dispose();
    _scrubThumbnails = null;
    if (isP2PMode || !InputCapabilities.directionalPrimary) return;
    _scrubThumbnails = ScrubThumbnails(
      service: ThumbnailService(serverUrl: serverUrl, authToken: token),
      fileId: fileId,
    );
  }

  /// Rebuilds so the chrome's fullscreen icon follows observed state, and so
  /// the button appears and disappears with the route. Cheap: both notifiers
  /// only fire on a real transition.
  void _onFullscreenChanged() {
    _publishFullscreenReport();
    if (mounted) setState(() {});
  }

  /// Hands the current picture to `/settings/diagnostics`, which outlives this
  /// screen and is where a bug report is assembled. See
  /// `fullscreen_report_signal.dart`.
  void _publishFullscreenReport() =>
      fullscreenReportSignal.value = _fullscreen.report;

  /// Tells the viewer that a fullscreen request was refused.
  ///
  /// Only requests get a message. A capability probe that threw while the
  /// screen was opening is real and lands in `/settings/diagnostics`, but
  /// announcing it to someone who never asked for fullscreen is noise.
  ///
  /// The text stays plain on purpose: a WebKit rejection reason is not
  /// something a viewer can act on, and the detail is in the readout.
  void _onFullscreenFailure(FullscreenFailure failure) {
    _publishFullscreenReport();
    if (!failure.requestInitiated) return;
    if (!mounted) return;
    // A refused exit is also viewer-initiated, so it reaches here too. Saying
    // "could not enter" to someone trying to leave fullscreen would describe
    // the opposite of what they did.
    showToast(
      context,
      context.l10n.fullscreenFailureMessage(failure),
      kind: ToastKind.error,
    );
  }

  /// Toggle always-on-top across desktop platforms.
  ///
  /// Both call sites (the button and the `T` shortcut) are already gated on
  /// `PlatformFeatures.isDesktop`, so this only ever runs on desktop in
  /// practice. [setWindowAlwaysOnTop] gates on the same check independently,
  /// so the OS pin operation is a no-op if this were ever reached elsewhere
  /// — but `_isAlwaysOnTop` itself always flips when this method runs; it is
  /// not conditioned on platform.
  void _toggleAlwaysOnTop() {
    setState(() => _isAlwaysOnTop = !_isAlwaysOnTop);
    setWindowAlwaysOnTop(_isAlwaysOnTop);
  }

  Future<void> _loadScaling() async {
    final saved = await VideoScalingPrefs.load();
    if (_scalingTouched) return;
    if (mounted && saved != _scaling) setState(() => _scaling = saved);
  }

  /// The one entry point for the button, the `A` key and the pinch.
  /// Setting the mode already in effect does nothing, so a second pinch the
  /// same way does not toast again.
  void _setScaling(VideoScaling next) {
    if (next == _scaling) return;
    _scalingTouched = true;
    setState(() => _scaling = next);
    unawaited(VideoScalingPrefs.save(next));
    _showToast((l10n) => l10n.videoScalingToast(next));
  }

  void _toggleScaling() => _setScaling(_scaling.toggled);

  @override
  void dispose() {
    // Detached first, before anything below can run: a remote command that
    // lands mid-teardown must find no player attached rather than reach a
    // `_player` that is about to be disposed out from under it.
    //
    // Passes `this` so a newer `PlayerScreen` that already attached over
    // this one (a remote `LoadContent` mounts before the old screen
    // disposes) is never clobbered by this late detach — see
    // `detachPlayer`'s own dartdoc. That mounts before disposal only when it
    // replaces the route; one that only changes the file reuses this State
    // (see [didUpdateWidget]).
    _remoteTargetController.detachPlayer(this);
    _nowPlaying.clear(this);
    _playingSource.release(this);
    final playbackNotifier = _localPlaybackNotifier;
    final acquired = _acquiredPlayback;
    if (playbackNotifier != null && acquired) {
      Future.microtask(() {
        playbackNotifier.release();
      });
    }

    // Order matters. Stop listening *first*: on Windows
    // `exit()` reports the transition synchronously, and the resulting
    // `setState` would assert — by the time `State.dispose` runs, the element
    // is already defunct (`StatefulElement.unmount` calls `super.unmount()`
    // before `state.dispose()`), and `markNeedsBuild` asserts on exactly that.
    // The `mounted` check in `_onFullscreenChanged` is not a guard here:
    // `_element` is nulled only after dispose returns, so it still reads true.
    // Then leave the session, which exits fullscreen only when no other player
    // screen took over (the next episode does) and disposes the controller.
    _fullscreen.isFullscreen.removeListener(_onFullscreenChanged);
    _fullscreen.available.removeListener(_onFullscreenChanged);
    unawaited(_fullscreenFailures?.cancel());
    _fullscreenFailures = null;
    playerFullscreenSession.leave(_fullscreen);

    // Un-pin the window if it was pinned — never let always-on-top leak
    // into the browse/library window behind this one.
    if (_isAlwaysOnTop) {
      setWindowAlwaysOnTop(false);
    }

    // Restores the window the user was browsing in and resumes geometry
    // persistence. Fire-and-forget: `dispose` cannot await, and the sizer
    // swallows its own failures. Null only if `initState` threw before the
    // assignment ran, in which case there is nothing to detach.
    final windowSizer = _windowSizer;
    if (windowSizer != null) {
      unawaited(windowSizer.detach());
    }

    // Final release restores the system bars and normal orientations after
    // the handoff frame. A replacement PlayerScreen cancels that restore by
    // acquiring its lease.
    if (_ownsPresentationLease) {
      playerPresentationLeaseController.release(_presentationLeaseOwner);
    }

    // Save progress before disposing (fire and forget - can't await in
    // dispose), then invalidate: the second of the roughly two invalidations
    // per session. Chained, not independent fire-and-forget calls, so the
    // refetch it triggers can't race the save and pick up pre-save data.
    // `whenComplete` (not `then`) so a failing save still lets the
    // invalidation run instead of it being silently dropped.
    _saveProgress().whenComplete(_invalidateAfterPlayback);
    _releaseDownload();

    // Terminate HLS session on server to stop FFmpeg (fire and forget)
    _stopVerification();
    _stopStatsCollector();
    _terminateHlsSession();

    // Unregister beforeunload handler on web
    if (kIsWeb) {
      web_lifecycle.unregisterBeforeUnload();
    }

    // Cancel stream subscriptions to prevent memory leaks
    _positionSubscription?.cancel();
    _tracksSubscription?.cancel();
    _errorSubscription?.cancel();
    unawaited(_proxyHealSubscription?.cancel());
    unawaited(_smbHealSubscription?.cancel());
    _nowPlayingSubscription?.cancel();
    unawaited(_cancelMediaSessionSubscriptions());
    _firstFrameSubscription?.cancel();
    _cancelEmbeddedPreferenceBackstop();
    // Flush whatever marks this load reached; a no-op if a first frame (or
    // `_disposePlayer`) already logged the one summary line for this timeline.
    _playTimeline?.logOnce();

    _upNext.dispose();

    // Stop progress tracking
    _progressService?.stopSync();
    _progressService?.dispose();

    // Dispose player (VideoController is automatically disposed when player is disposed)
    //
    // Cleared first, the same way `_disposePlayer` does it. An
    // `_initializePlayer` still in flight when the screen unmounts runs its
    // own `_disposePlayer` afterwards, and with the field left set that
    // second call reached the same already-disposed `Player` and tripped
    // media_kit's own `Assertion failed: "[Player] has been disposed"`.
    // Clearing it makes the late call a no-op instead.
    _exitRegistration?.unregister();
    _exitRegistration = null;
    final player = _player;
    _setPlayer(null);
    _videoController = null;
    final surfaceController = _surfaceController;
    _surfaceController = null;
    _publishSurfaceOutput(false);
    // Before `dispose()`, or the hls.js media_kit leaks restarts playback on
    // the detached element, and again once it completes, because an `open()`
    // queued on media_kit's lock can attach a new hls.js after the first
    // release: see `releaseHlsEngine`. `dispose()` cannot be awaited here, so
    // the second release rides its future; a failure surfaces exactly as the
    // bare `dispose()` did.
    //
    // The surface detaches first: mpv must destroy its output while the
    // host view still exists, and outside the `mpv_terminate_destroy`
    // media_kit runs after dispose. `detach` never throws.
    if (player != null) {
      releaseHlsEngine(player);
      final disposed = surfaceController == null
          ? player.dispose()
          : surfaceController.detach().then((_) => player.dispose());
      // Tracked so a quit right after leaving the player waits for it.
      unawaited(
        PlayerExitGuard.instance.track(
          disposed.whenComplete(() => releaseHlsEngine(player)),
        ),
      );
    }
    _focusNode.dispose();
    _osdPlayPauseFocus.dispose();
    _retryFocus.dispose();
    _scrub.dispose();
    _scrubberFocus.dispose();
    _scrubThumbnails?.dispose();
    _chromeFocusNode.dispose();
    _chromeVisibility.removeListener(_onChromeVisibilityChanged);
    _chromeVisibility.dispose();
    _subtitleDelay.dispose();
    for (final path in _imageSidecarPaths) {
      unawaited(discardImageSidecar(path));
    }
    super.dispose();
  }

  // ---------------------------------------------------------------------
  // RemotePlayerBinding
  //
  // Forwards each command to the media_kit `Player` this screen already
  // owns. Nothing here duplicates playback logic: `seek` reuses `seekToReal`
  // (the same entry point the keyboard and gesture controls use), and
  // episode stepping reuses `UpNextController.playNext`/`playPrevious`. Track
  // selection is the one place this does less than the on-screen pickers —
  // it applies a track by id directly and skips their loading-toast and
  // remembered-language-preference side effects, which are UI concerns a
  // remote command has no use for.
  // ---------------------------------------------------------------------

  @override
  Future<void> play() async => _player?.play();

  @override
  Future<void> pause() async => _player?.pause();

  @override
  Future<void> stop() async => _player?.stop();

  @override
  Future<void> seek(Duration to) => seekToReal(to);

  /// [level] is 0.0-1.0 on the wire; media_kit's `Player.setVolume` is 0-100.
  /// See [remoteControlVolumeToPlayerVolume].
  @override
  Future<void> setVolume(double level) async =>
      _player?.setVolume(remoteControlVolumeToPlayerVolume(level));

  /// Mirrors the existing keyboard M-key handler: this player has no
  /// separate mute flag, only volume, so muting snaps to 0 and unmuting
  /// snaps to full rather than restoring whatever was set before muting. See
  /// [remoteControlMuteVolume].
  @override
  Future<void> setMuted(bool muted) async =>
      _player?.setVolume(remoteControlMuteVolume(muted));

  @override
  Future<void> selectTrack(TrackKind kind, String? id) async {
    switch (kind) {
      case TrackKind.audio:
        if (id == null) return;
        final track = findTrackById(_audioTracks, id, idOf: (t) => t.id);
        if (track != null && _serverAudioStreams != null) {
          if (track != _selectedAudioTrack) await _switchServerAudio(track);
          return;
        }
        final mkTrack = _mediaKitAudioTrackMap[id];
        final player = _player;
        if (track == null || mkTrack == null || player == null) return;
        await _setAudioTrack(player, mkTrack);
        if (mounted) setState(() => _selectedAudioTrack = track);

      case TrackKind.subtitle:
        if (!shouldAcceptSubtitlePick(switchInFlight: _switchingSource)) {
          return;
        }

        // `id` names a track a remote peer chose; one this screen does not
        // list is dropped rather than guessed at, as for audio above.
        final app_models.SubtitleTrack? track;
        if (id == null) {
          track = null;
        } else {
          track = findTrackById(_subtitleTracks, id, idOf: (t) => t.id);
          if (track == null) return;
        }
        // The same routine as the sheet, so a remote pick gets the same
        _subtitleChosenThisPlayback = true;
        _subtitleIntentAcrossSwitch = null;
        final generation = await _applySubtitleSelection(track);
        // Remotely or by hand, a pick is a pick: remembered for the show,
        // bound to the generation it ran under exactly as the sheet's is.
        unawaited(_rememberSubtitlePreference(track, generation: generation));
    }
  }

  @override
  Future<void> stepEpisode(EpisodeStep step) async {
    switch (step) {
      case EpisodeStep.next:
        _upNext.playNext();
      case EpisodeStep.previous:
        _upNext.playPrevious();
    }
  }

  @override
  FlutterPlaybackSnapshot describe(int sequence) {
    final player = _player;
    final position = player == null
        ? Duration.zero
        : _timeline.toReal(player.state.position);
    final duration = player == null
        ? (_timeline.totalDuration ?? Duration.zero)
        : _timeline.resolveDuration(player.state.duration);

    return FlutterPlaybackSnapshot(
      state: _remoteControlPlaybackState(player),
      // For an episode `widget.mediaId` is the episode's own id and
      // `widget.showId` is the underlying media item; for a movie
      // `widget.mediaId` is the media item itself and there is no episode.
      mediaItemId: widget.mediaType == 'episode' ? _showId : widget.mediaId,
      episodeId: widget.mediaType == 'episode' ? widget.mediaId : null,
      title: widget.title ?? currentAppLocalizations().playerUntitled,
      subtitle: null,
      imageUrl: null,
      positionMs: BigInt.from(position.inMilliseconds),
      durationMs: BigInt.from(duration.inMilliseconds),
      volume: player == null
          ? null
          : playerVolumeToRemoteControlVolume(player.state.volume),
      muted: isPlayerVolumeMuted(player?.state.volume),
      audioTracks: _audioTracks
          .map(
            (t) => FlutterTrackInfo(
              id: t.id,
              label: context.l10n.audioTrackName(t),
              language: t.language,
            ),
          )
          .toList(),
      subtitleTracks: _subtitleTracks
          .map(
            (t) => FlutterTrackInfo(
              id: t.id,
              label: context.l10n.subtitleTrackName(t),
              language: t.language,
            ),
          )
          .toList(),
      selectedAudio: _selectedAudioTrack?.id,
      selectedSubtitle: _selectedSubtitleTrack?.id,
      capabilities: FlutterTargetCapabilities(
        // App-level output volume through media_kit, which works on every
        // platform this ships on. System volume is a different, harder
        // problem this target does not attempt.
        volume: true,
        trackSelection: true,
        // Reported per-title rather than unconditionally: a movie, or an
        // episode with no adjacent episode in this season, has nothing for
        // Next/Previous to do, and claiming the capability anyway would show
        // a controller a button that silently does nothing.
        nextPrevious: _upNext.hasNext || _upNext.hasPrevious,
      ),
      sequence: BigInt.from(sequence),
    );
  }

  /// Sends what the Dock menu should show. The title is the same string
  /// [describe] gives remote controllers.
  void _publishNowPlaying() {
    if (!mounted) return;
    // Same moments the Dock cares about (play/pause, episode list loaded)
    // matter to the OS media session.
    _remoteTargetController.notifyChanged();
    _nowPlaying.publish(
      this,
      NowPlaying(
        title: widget.title ?? currentAppLocalizations().playerUntitled,
        isPlaying: _player?.state.playing ?? false,
        hasNext: _upNext.hasNext,
      ),
    );
  }

  /// Reads this screen's own loading/error flags and the `Player`'s state,
  /// and hands them to [remoteControlPlaybackState] for the actual mapping.
  FlutterPlaybackState _remoteControlPlaybackState(Player? player) =>
      remoteControlPlaybackState(
        hasError: _error != null,
        isLoading: _isLoading,
        hasPlayer: player != null,
        buffering: player?.state.buffering ?? false,
        completed: player?.state.completed ?? false,
        playing: player?.state.playing ?? false,
      );

  @override
  Widget build(BuildContext context) {
    // Ending a cast rebinds the local proxy on a fresh ephemeral port (and
    // drops the LAN path token), which invalidates the URL media_kit is
    // holding. Nothing else re-initialises the local player, so without this
    // the screen comes back from casting to a dead video surface.
    ref.listen<bool>(isCastingProvider, (previous, next) {
      if (previous == true && next == false) {
        unawaited(_restartLocalPlayback());
      }
      // The receiver is now the thing the viewer is watching. A fault on the
      // backgrounded local player is not theirs to see, so it must not spend
      // a fallback or a failure-memory write on a source nothing is showing.
      //
      // The collector stops for a different reason: it does not feed
      // `AdaptationPolicy` at all, so nothing it observes is wrong while
      // casting, only pointless. `_buildBody`'s `Stack` (where the panel
      // lives) is not built while `isCastingProvider` is true -- `build`
      // swaps to `CastPlaceholderView` first -- so the panel is already
      // invisible without this. Invisible is not inactive: without also
      // stopping the collector here, its `Timer.periodic` keeps sampling
      // mpv once a second against a player that is not decoding anything,
      // for the whole cast session. `_startStatsCollector`, called
      // unconditionally from `_openPlayerAndStart`, re-arms it when local
      // playback resumes (`_restartLocalPlayback` -> `_initializePlayer`).
      if (previous == false && next == true) {
        _stopVerification();
        _stopStatsCollector();
        // Let go of now, not on exit: a reporter's "stopped" carries the
        // position it last saw, which must not follow the cast's own. The
        // save still needs it, and a disposed reporter sends nothing.
        final reporter = _progressService?..stopSync();
        unawaited(_saveProgress().whenComplete(() => reporter?.dispose()));
        _progressService = null;
        _handedToCast = true;
      }
    });

    // Auto-skip while casting. Local playback rides the player's own position
    // listener, which casting never builds, so the session stream stands in
    // for it: `CastSessionManager` republishes the session on every receiver
    // position tick, already mapped into real media coordinates.
    //
    // Only as reliable as the app being awake, which is the honest limit of
    // driving this from the phone. A backgrounded player sails through the
    // intro, and fixing that properly means a custom receiver.
    ref.listen<AsyncValue<CastSession?>>(castSessionProvider, (_, next) {
      final session = next.value;
      final position = session?.mediaInfo?.position;
      if (session == null || position == null || session.isStale) return;
      _segmentSkipper.maybeAutoSkip(position, _castSeekToReal);
    });

    // Flipping the switch while a file is open must start or stop the
    // collector; without this the panel only appears on the next source.
    // Both branches call `setState`: `ref.listen`'s callback does not
    // itself trigger a rebuild, and nothing else guarantees one soon after
    // (`_onPlaybackProgress` does not `setState` every tick), so turning
    // the flag on mid-playback could otherwise leave the panel unbuilt
    // until some unrelated rebuild happened to come along.
    ref.listen<AsyncValue<bool>>(statsOverlayEnabledProvider, (_, next) {
      final player = _player;
      if (player == null) return;
      if (next.value ?? false) {
        // Guarded on casting too, not just on `_statsCollector == null`:
        // the `isCastingProvider` listener above only fires on the
        // transition into casting, so toggling this flag off then on again
        // while a cast session is already active reaches this branch with
        // no transition to intercept it. Without the guard, `_player` is
        // still the backgrounded local player -- casting hides it behind
        // the cast placeholder, it never gets torn down -- so
        // `_startStatsCollector` would rearm a `Timer.periodic` sampling
        // that hidden player for the rest of the session, the same defect
        // the transition guard above exists to prevent, reached by a
        // different path. Local playback resuming is what re-arms it
        // properly, through `_openPlayerAndStart`'s unconditional
        // `_startStatsCollector`.
        if (_statsCollector == null && !ref.read(isCastingProvider)) {
          setState(() => _startStatsCollector(player));
        }
      } else {
        setState(_stopStatsCollector);
      }
    });

    final isCasting = ref.watch(isCastingProvider);
    final castSession = ref.watch(castSessionProvider).value;
    final showsCastPlaceholder =
        _castSupported && isCasting && castSession != null;
    // `_buildBody` builds the surface while loading and playing, and the
    // error view in its place.
    final showsSurface =
        !showsCastPlaceholder && _surfaceController != null && _error == null;
    Widget body = showsCastPlaceholder
        ? CastPlaceholderView(
            session: castSession,
            title: widget.title ?? context.l10n.playerUntitled,
            segmentAt: _segmentSkipper.segmentAt,
            onSkip: (segment) => _castSeekToReal(segment.end),
          )
        : _buildBody();

    // Wrap with the key handler wherever a physical keyboard exists (native
    // desktop or web, see supportsKeyboardShortcuts' own dartdoc) or a D-pad
    // does. A remote sends the same arrow, Enter and media key codes a
    // keyboard does, so one handler serves both.
    if (PlayerScreen.wantsKeyHandling(
          supportsKeyboardShortcuts: PlatformFeatures.supportsKeyboardShortcuts,
          directionalPrimary: InputCapabilities.directionalPrimary,
        ) &&
        !isCasting) {
      body = Focus(
        focusNode: _focusNode,
        autofocus: true,
        onKeyEvent: _handleKeyEvent,
        child: body,
      );
    }

    // Android's back button, which is the remote's most-pressed key after the
    // D-pad. It arrives as a route pop rather than a key event, so it needs
    // its own guard: the first press dismisses the OSD, and only a press with
    // the OSD already hidden leaves playback. Without this, one stray press
    // during a film exits it.
    //
    // Gated on `blocksBack`, not on `!visible` alone: `_chromeVisibility`
    // reads `visible: true` while detached too, matching how the chrome
    // mounts, so a bare `!visible` check swallows every back press for as
    // long as there is no chrome to dismiss at all: the loading spinner
    // before the OSD ever mounts, the error screen, and the cast placeholder
    // (`CastPlaceholderView`, which swaps in for `_buildBody()` above and
    // never builds one either). None of those has anything on screen for a
    // back press to dismiss, and there is no other way out of them on a
    // remote, so back has to pass straight through in all three.
    //
    // Gated on the directional tier as well, because this is a remote-only
    // affordance. The chrome mounts on every platform, and it is showing far
    // more of the time on a phone than on a television: for the first seconds
    // of playback, after every tap, and for as long as playback is paused
    // (hiding requires `isPlaying`). Without the tier term, a phone viewer
    // would need two back presses to leave the player in all of those states,
    // which is a regression against the behaviour before this screen took a
    // `PopScope` at all. A remote has no gesture to dismiss the OSD with, so
    // only there does back need to do that job first. An active D-pad scrub
    // adds a layer in front of that: Back cancels the scrub first (see
    // resolveBackAction).
    //
    // Wrapped in a `ListenableBuilder` rather than reading the controller
    // once: `_chromeVisibility` changes from deep inside the chrome widget
    // tree (a timer, a tap, attaching or detaching), never through this
    // screen's own `setState`, so `canPop` has to be recomputed on every
    // notification or it goes stale and back either never exits or always
    // does.
    final frame = PlayerScreen.playerFrame(
      background: PlayerScreen.frameBackground(showsSurface: showsSurface),
      child: body,
    );

    BackAction backAction() => PlayerScreen.resolveBackAction(
      directionalPrimary: InputCapabilities.directionalPrimary,
      scrubActive: _scrub.active,
      chromeBlocksBack: _chromeVisibility.blocksBack,
    );

    return ListenableBuilder(
      listenable: Listenable.merge([_chromeVisibility, _scrub]),
      builder: (context, _) => PopScope(
        canPop: backAction() == BackAction.pop,
        onPopInvokedWithResult: (didPop, _) {
          if (didPop) return;
          // Re-resolved rather than captured: state can change between the
          // build that set `canPop` and the press that reaches here.
          switch (backAction()) {
            case BackAction.cancelScrub:
              _scrub.cancel();
            case BackAction.hideChrome:
              _chromeVisibility.hide();
            case BackAction.pop:
              break;
          }
        },
        child: frame,
      ),
    );
  }

  /// Cancels every subscription bound to the current player and disposes it.
  ///
  /// Nulls `_player`/`_videoController` at the very top, before any `await`
  /// -- not at the end, as this used to. [_switchToFile] calls this
  /// unawaited and relies on that ordering: it starts this function, does
  /// not await it immediately, and only the synchronous prefix (this
  /// null-out) is guaranteed to have run by the time control returns to it.
  /// A second switch or `dispose()` racing in right after must see `_player`
  /// already gone, never a live reference to a player a switch is mid-way
  /// through replacing. Every existing caller awaits this fully regardless,
  /// so clearing the fields sooner only makes the guarantee stricter; none
  /// of the cancellations below read `_player` (each cancels its own
  /// subscription field, or a collector/service that already captured its
  /// own reference when it started), so moving the null-out ahead of them
  /// changes nothing else about what this function does.
  ///
  /// Also stops the stats collector, covering every disposal path rather
  /// than requiring each caller to remember it -- the same reasoning that
  /// put `rebind()` inside `_switchSource` instead of at its call sites. It
  /// matters most on the init-failure path: `_startStatsCollector` runs
  /// before `player.open()` has succeeded, and `_initializePlayer`'s own
  /// catch calls `_disposePlayer` on that throw, so without this a
  /// `Timer.periodic` would keep sampling a player nothing is using.
  /// `_stopStatsCollector` is idempotent, so calling it again here on a
  /// path that already stopped the collector is a no-op.
  ///
  /// Tracked by [PlayerExitGuard], so a quit while it runs (a file switch,
  /// say) waits for it to finish.
  Future<void> _disposePlayer() {
    _exitRegistration?.unregister();
    _exitRegistration = null;
    return PlayerExitGuard.instance.track(_disposePlayerNow());
  }

  Future<void> _disposePlayerNow() async {
    _scrub.reset();
    final player = _player;
    _setPlayer(null);
    _videoController = null;
    final surfaceController = _surfaceController;
    _setSurfaceController(null);
    if (player != null) _endSurfaceStart(player);

    await _positionSubscription?.cancel();
    _positionSubscription = null;
    await _tracksSubscription?.cancel();
    _tracksSubscription = null;
    await _errorSubscription?.cancel();
    _errorSubscription = null;
    await _nowPlayingSubscription?.cancel();
    await _cancelMediaSessionSubscriptions();
    // Precedes every later `_openPlayerAndStart` call (the web source-switch
    // branch in `_attachSource`, and the error catch in `_initializePlayer`),
    // so this is where a first-frame watch that never fired gets cancelled
    // before the next one starts.
    //
    // Deliberately does *not* flush `_playTimeline` here: the web branch of
    // `_attachSource` calls this and then `_openPlayerAndStart` again for
    // the *same* timeline (an AdaptationPolicy fallback mid-load is the
    // common case), so logging here would lock in a summary missing
    // `first_frame` before the fallback source ever gets a chance to reach
    // it -- `logOnce()`'s own guard would then make the real call a no-op.
    // The timeline only genuinely ends in `State.dispose()` or at the top of
    // the next `_initializePlayer` run, and only those flush it.
    await _firstFrameSubscription?.cancel();
    _firstFrameSubscription = null;
    _cancelEmbeddedPreferenceBackstop();
    _progressService?.stopSync();
    _stopStatsCollector();

    if (player != null) releaseHlsEngine(player);
    // Detach before dispose, as `dispose()` does, for the same reason.
    await surfaceController?.detach();
    await player?.dispose();
    if (player != null) releaseHlsEngine(player);
  }

  /// The error page's Retry. A playback error can raise that page while the
  /// failed player is still installed (on the surface, still attached), so
  /// it is torn down before the reload creates the next one. A load that
  /// started meanwhile, a switch to another file say, wins. Taps while one
  /// retry is under way join it, so a second one cannot skip the teardown.
  ///
  /// The slot belongs to the load it retries: a Retry on a later load does
  /// not join an older one, and only the retry still holding the slot
  /// clears it.
  Future<void> _retry() {
    final gen = _loadGeneration;
    final current = _retrying;
    if (current != null && _retryingGen == gen) return current;
    late final Future<void> retry;
    retry = _runRetry(gen).whenComplete(() {
      if (identical(_retrying, retry)) _retrying = null;
    });
    _retrying = retry;
    _retryingGen = gen;
    return retry;
  }

  Future<void>? _retrying;
  int? _retryingGen;

  Future<void> _runRetry(int gen) async {
    _stopVerification();
    await _disposePlayer();
    if (!_isCurrentLoad(gen)) return;
    await _initializePlayer();
  }

  /// Rebuilds local playback when casting stops.
  Future<void> _restartLocalPlayback() async {
    _stopVerification();
    await _disposePlayer();
    if (mounted) {
      setState(() {
        _isLoading = true;
        _error = null;
        _autoplayBlocked = false;
      });
    }

    if (!mounted) return;
    await _initializePlayer();
  }

  /// Keep the cast affordance reachable in every state.
  ///
  /// Casting is the natural remedy for a file the local player cannot decode,
  /// so hiding the button behind "local playback is ready" removes it exactly
  /// when it is most useful.
  ///
  /// Built through `PlayerTopBarSlot`, the same seam `PlaybackChrome` places
  /// its back disc and action capsules through, so this state's cast pill lands at
  /// the exact spot the playing state's does: level with the window controls
  /// on a windowed desktop, or 16px below the safe area everywhere else. A
  /// second, independently-positioned pill here would drift from that the
  /// next time either one's placement changed.
  Widget _withCastAffordance(Widget child) {
    return Stack(
      children: [
        Positioned.fill(child: child),
        PlayerTopBarSlot(
          child: PlayerScreen.castOnlyTopBar(
            context,
            castAction: _castSupported ? castChromeActionFor(ref) : null,
            onCastTap: _showCastDevicePicker,
          ),
        ),
      ],
    );
  }

  Widget _buildBody() {
    final surfaceController = _surfaceController;
    final subtitleSize =
        ref.watch(subtitleSizeSettingProvider).value ?? SubtitleSize.medium;

    if (_isLoading) {
      final step = _loadingStep;
      final loading = _withCastAffordance(
        PlayerLoadingView(
          message: step == null ? null : context.l10n.loadingStepText(step),
        ),
      );
      // The surface's view has to exist while loading: attach waits for it,
      // and attach comes before `open`.
      if (surfaceController == null) return loading;
      return PlayerVideoSurface(
        controller: surfaceController,
        scaling: _scaling,
        subtitleSize: subtitleSize,
        overlay: loading,
      );
    }

    if (_error != null) {
      return _withCastAffordance(
        PlayerErrorView(
          message: _error!(context.l10n),
          onRetry: _retry,
          retryFocusNode: _retryFocus,
        ),
      );
    }

    final videoController = _videoController;
    if (videoController == null && surfaceController == null) {
      return _withCastAffordance(
        const Center(child: CircularProgressIndicator(color: Colors.red)),
      );
    }

    // The OSD never shows the "Untitled" fallback: with no usable route
    // title only a show title (episode) can name the block, and otherwise
    // it stays empty, as it was before the detail landed.
    final osdDetail = _osdDetail;
    final resolvedTitle = osdDetail == null
        ? null
        : PlaybackTitle.resolve(
            routeTitle: widget.title?.trim() ?? '',
            isEpisode: widget.mediaType == 'episode',
            detail: osdDetail,
            l10n: context.l10n,
          );
    final osdTitle = resolvedTitle == null || resolvedTitle.title.isEmpty
        ? null
        : resolvedTitle;
    final chrome = playbackChromeBuilder(
      timeline: _timeline,
      onSeekToReal: seekToReal,
      title: osdTitle?.title ?? widget.title,
      kicker: osdTitle?.kicker,
      chromeVisibility: _chromeVisibility,
      playPauseFocusNode: _osdPlayPauseFocus,
      chromeFocusNode: _chromeFocusNode,
      // Remote tier only. Elsewhere the bar is pointer-driven and a
      // cursor controller would only be something else to keep in sync.
      scrub: InputCapabilities.directionalPrimary ? _scrub : null,
      scrubberFocusNode: _scrubberFocus,
      scrubThumbnails: _scrubThumbnails,
      onBack: () => popOrGoHome(context),
      // The chrome's own cast pill. Null on a build that cannot cast at
      // all, which drops the pill rather than drawing an empty one.
      castAction: _castSupported ? castChromeActionFor(ref) : null,
      onCastTap: _showCastDevicePicker,
      onAudioTap: _showAudioSelector,
      onSubtitleTap: _showSubtitleSelector,
      // Hidden when Auto and Original could never differ for this file
      // (a local file, no plan yet, or a lossy source with no adaptive
      // ladder), matching how audio disables itself at zero tracks
      // rather than opening a one-item menu.
      onQualityTap:
          qualityControlAvailable(
            localFile: _isDownloadedSource,
            plan: _plan,
            sourceHeight: _planInputs?.sourceHeight,
          )
          ? _showQualitySelector
          : null,
      // Null where no fullscreen route exists, which hides the button
      // rather than leaving a dead one, matching how `onQualityTap`
      // above hides itself at a single quality rung.
      onFullscreenTap: _fullscreen.available.value ? _fullscreen.toggle : null,
      onAlwaysOnTopTap: _toggleAlwaysOnTop,
      onScalingTap: _toggleScaling,
      scaling: _scaling,
      onPreviousEpisode: _upNext.hasPrevious ? _upNext.playPrevious : null,
      onNextEpisode: _upNext.hasNext ? _upNext.playNext : null,
      onActivity: _upNext.noteInput,
      isFullscreen: _fullscreen.isFullscreen.value,
      isAlwaysOnTop: _isAlwaysOnTop,
      audioTrackCount: _audioTracks.length,
      selectedAudioLabel: _selectedAudioTrack == null
          ? null
          : context.l10n.audioTrackName(_selectedAudioTrack!),
      selectedSubtitleLabel: _selectedSubtitleTrack == null
          ? null
          : context.l10n.subtitleTrackName(_selectedSubtitleTrack!),
      selectedQualityLabel: context.l10n.qualityName(
        qualityControlRung(
          selected: _selectedQuality,
          effective: _effectiveQuality,
        ),
      ),
    );

    // Video widget fills available space with black background
    // Using SizedBox.expand ensures proper sizing on all platforms
    Widget videoPlayer = surfaceController != null
        ? PlayerVideoSurface(
            controller: surfaceController,
            scaling: _scaling,
            subtitleSize: subtitleSize,
            chrome: chrome,
          )
        : SizedBox.expand(
            child: LayoutBuilder(
              builder: (context, constraints) => Video(
                subtitleViewConfiguration: subtitleViewConfigurationFor(
                  constraints.biggest,
                  subtitleSize,
                ),
                controller: videoController!,
                controls: (state) => chrome(
                  state.widget.controller.player,
                  VideoStateSubtitleLift(state),
                ),
                fill: Colors.black,
                fit: _scaling.boxFit,
                // `_sessionPolicy` applies both, for every output.
                wakelock: false,
                pauseUponEnteringBackgroundMode: false,
              ),
            ),
          );

    // Wrap with gesture controls for mobile
    final player = _player;
    if (InputCapabilities.supportsGestureControls && player != null) {
      videoPlayer = GestureControls(
        player: player,
        timeline: _timeline,
        onSeekToReal: seekToReal,
        onPinch: _setScaling,
        verticalSwipes: ref.watch(swipeGesturesEnabledProvider).value ?? true,
        child: videoPlayer,
      );
    }

    final chromeMetrics = ChromeMetrics.resolve(
      width: MediaQuery.sizeOf(context).width,
      height: MediaQuery.sizeOf(context).height,
      touchPrimary: InputCapabilities.touchPrimary,
      remote: InputCapabilities.directionalPrimary,
    );

    return Stack(
      children: [
        videoPlayer,
        // Skip Intro / Skip Credits. Driven by its own position stream rather
        // than a setState per tick, and stood down while the up-next overlay
        // is showing so the two do not stack in the same bottom-right corner.
        if (player != null &&
            _segmentSkipper.segments.isNotEmpty &&
            !_upNext.showing)
          Positioned.fill(
            child: StreamBuilder<Duration>(
              stream: player.stream.position,
              initialData: player.state.position,
              builder: (context, snapshot) {
                final position = _timeline.toReal(
                  snapshot.data ?? Duration.zero,
                );
                final segment = _segmentSkipper.segmentAt(position);
                if (segment == null) return const SizedBox.shrink();

                return SkipSegmentButton(
                  key: ValueKey(segment.key),
                  segment: segment,
                  position: position,
                  onSkip: (target) => seekToReal(target.end),
                  metrics: chromeMetrics,
                );
              },
            ),
          ),
        // Up Next. Always interactive, independent of chrome visibility.
        if (_upNext.showing &&
            _upNext.target != null &&
            _upNext.countdown != null)
          Positioned.fill(
            child: UpNextPrompt(
              target: _upNext.target!,
              countdown: _upNext.countdown!,
              metrics: chromeMetrics,
              onPlayNow: _upNext.playNext,
              onDismiss: _upNext.cancel,
              onEngagedChanged: _upNext.setEngaged,
            ),
          ),
        // Last in the stack, so the tap that starts playback reaches this and
        // not the seek gestures underneath. Nothing below it can do anything
        // useful while the browser is still refusing to start.
        if (_autoplayBlocked) TapToPlayOverlay(onPlay: _playAfterAutoplayBlock),
        // Last, so it draws over the chrome rather than under it, and
        // outside `GestureControls` so a tap on the panel is not a seek.
        // `StatsMetrics.resolve` returns null on a viewport too short to
        // hold even the compact panel, which is when drawing nothing beats
        // drawing over the scrubber.
        if (_statsCollector case final collector?)
          PlayerStatsPanel(
            collector: collector,
            statsContext: _statsContext,
            onCopy: _copyStats,
            onClose: () => unawaited(
              ref.read(statsOverlayEnabledProvider.notifier).set(false),
            ),
          ),
      ],
    );
  }

  /// The link path playback is on right now, or null while a p2p connection
  /// has no peer path. Read at the moment of use: the path can change
  /// mid-play, and a relay switch is exactly when a stall is likely.
  ///
  /// Plain HTTP returns before reading the p2p status, so an HTTP session
  /// never builds the p2p providers just to learn it is not using them.
  LinkPath? _currentLinkPath() {
    if (!_session.features.contains(PlaybackFeature.mydiaConnection)) {
      return LinkPath.http;
    }
    if (!_streamViaP2p) return LinkPath.http;
    return linkPathFor(
      isP2P: true,
      type: ref.read(p2pStatusNotifierProvider).peerConnectionType,
    );
  }

  /// Whether this session can hand playback to a cast device.
  bool get _castSupported => _session.features.contains(PlaybackFeature.cast);

  /// Reads the target the Linux plugin applied, for the panel's next
  /// reading: the plugin answers over a channel, and the context is built
  /// synchronously. One read in flight at a time.
  void _refreshAppliedTarget() {
    final controller = _surfaceController;
    if (controller == null ||
        defaultTargetPlatform != TargetPlatform.linux ||
        _refreshingAppliedTarget) {
      return;
    }
    _refreshingAppliedTarget = true;
    controller
        .appliedTarget()
        .then((target) {
          if (mounted && identical(controller, _surfaceController)) {
            _appliedTarget = target;
          }
        })
        .whenComplete(() => _refreshingAppliedTarget = false);
  }

  StatsContext _statsContext() {
    _refreshAppliedTarget();
    final player = _player;
    // A session without a Mydia connection is plain HTTP: do not read the
    // p2p providers just to describe a link it is not using.
    final usesMydia = _session.features.contains(
      PlaybackFeature.mydiaConnection,
    );
    final status = usesMydia ? ref.read(p2pStatusNotifierProvider) : null;
    final isP2P = usesMydia && _streamViaP2p;
    final summary = ConnectionSummary.from(
      isP2P: isP2P,
      type: status?.peerConnectionType ?? P2pConnectionType.none,
      isInitialized: status?.isInitialized ?? false,
    );
    return buildStatsContext(
      plan: _plan,
      isDownloadedSource: _isDownloadedSource,
      selectedQuality: _selectedQuality,
      effectiveQuality: _effectiveQuality,
      duration: _timeline.resolveDuration(
        player?.state.duration ?? Duration.zero,
      ),
      lastFallback: _lastFallback,
      knownFailures: _planInputs?.knownFailures ?? const {},
      sourceHeight: _planInputs?.sourceHeight,
      sourceCodec: sourceCodecOf(_planInputs),
      sourceHdr: sourceHdrOf(_planInputs),
      sourceBitrateKbps: _planInputs?.fileBitrateKbps,
      sourceContainer: sourceContainerOf(_planInputs),
      videoTrack: player?.state.track.video,
      audioTrack: player?.state.track.audio,
      linkLabel: status == null
          ? context.l10n.connectionLabel(summary)
          : context.l10n.statsLinkPeers(
              context.l10n.connectionLabel(summary),
              status.connectedPeersCount,
            ),
      linkHealthy: status == null || !status.isRelayConnected,
      recentStall: _planInputs?.recentStall,
      now: DateTime.now(),
      videoOutputFellBack: _videoOutputFellBack,
      // Null until the plugin reports the screen: an unmeasured headroom is
      // not SDR, and the row keeps its plain wording until it is known.
      outputHeadroom: _surfaceController == null ? null : _edrHeadroom,
      outputPotentialHeadroom: _surfaceController == null
          ? null
          : _edrPotentialHeadroom,
      outputDescription: _surfaceController == null ? null : _outputDescription,
      appliedTransfer: _surfaceController == null
          ? null
          : _appliedTarget?.transfer,
      appliedOutputColor: _surfaceController == null
          ? null
          : appliedOutputColorOf(_appliedTarget),
      // Only the texture path has something to explain.
      surfaceIneligibleReason: _surfaceController == null
          ? ref.read(surfaceEligibilityProvider).value?.reason
          : null,
    );
  }

  Future<void> _copyStats(StatsSample sample, StatsContext stats) async {
    final version = ref.read(updateProvider).currentVersion;
    try {
      await Clipboard.setData(
        ClipboardData(
          text: statsClipboardText(sample, stats, appVersion: version),
        ),
      );
    } catch (e) {
      // `onPressed` is fire-and-forget, so an uncaught failure here would
      // reach nothing the viewer can see.
      debugPrint('[PlayerScreen] Could not copy stats: $e');
      _showToast((l10n) => l10n.playerStatsCopyFailed, kind: ToastKind.error);
      return;
    }
    _showToast((l10n) => l10n.playerStatsCopied, kind: ToastKind.success);
  }

  /// What a cast of the current item plays. A third-party item carries no
  /// Mydia ids; its receiver subtitles come from the source, not from the
  /// local track list.
  CastContent _castContent(String fileId) => switch (_session) {
    final SourcePlaybackSession s => SourceCastContent(
      item: s.item,
      versionId: s.fileId,
    ),
    _ => MydiaCastContent(
      sourceId: _session.item.sourceId,
      fileId: fileId,
      mediaId: widget.mediaId,
      mediaType: widget.mediaType,
      showId: _showId,
    ),
  };

  /// Show the cast device picker dialog, then hand the selected device to
  /// [CastSessionManager] to resolve a route and start playback.
  Future<void> _showCastDevicePicker() async {
    if (!_castSupported) return;
    final device = await showCastDevicePicker(context);
    if (device == null || !mounted) return;

    try {
      final manager = await ref.read(castSessionManagerProvider.future);
      final player = _player;
      final startPosition = player == null
          ? null
          : _timeline.toReal(player.state.position);

      final offeredSubtitles = _castSubtitleTracks();
      final localSelection = _selectedSubtitleTrack;
      // The one entry point that pre-selects: a viewer watching with
      // subtitles on and tapping cast keeps them on — but only when that
      // track is actually among the ones being offered. `_castSubtitleTracks`
      // drops undeliverable tracks (PGS, VobSub); a viewer watching one of
      // those locally and then casting must not send an id for a track the
      // receiver was never offered. `CastSessionManager` already treats an
      // unmatched id as off, but sending one we know won't match is
      // incoherent regardless of what the manager does with it.
      final selectedSubtitleTrackId =
          localSelection != null &&
              offeredSubtitles.any((t) => t.trackId == localSelection.id)
          ? localSelection.id
          : null;
      // An embedded track is an mpv track whose id no source stream shares, so
      // a source cast matches it by language instead.
      final session = _session;
      final receiverSubtitleId = session is SourcePlaybackSession
          ? await session.receiverSubtitleIdFor(localSelection)
          : selectedSubtitleTrackId;
      if (!mounted) return;

      await pushToRemoteTarget(
        startCast: () => manager.startCast(
          device: device,
          request: CastLaunchRequest.forContent(
            content: _castContent(widget.fileId),
            title: widget.title ?? currentAppLocalizations().playerUntitled,
            startPosition: startPosition,
            // The receiver cannot work this out for itself: Mydia's HLS
            // playlists carry no `#EXT-X-ENDLIST` until FFmpeg finishes, so a
            // Chromecast reports `duration: -1` for the whole session. Hand it
            // the runtime the server already told us (`_totalDuration`, set
            // from the candidates metadata), falling back to whatever the
            // local player managed to work out.
            duration: _knownCastDuration(),
            subtitles: _session is SourcePlaybackSession
                ? const []
                : offeredSubtitles,
            selectedSubtitleTrackId: receiverSubtitleId,
          ),
        ),
        stopLocal: () async => await _player?.pause(),
      );

      if (mounted) {
        showToast(context, context.l10n.castBarCastingStatus(device.name));
      }
    } on CastBackendException catch (e) {
      if (!mounted) return;
      showCastErrorToast(
        context,
        e,
        ref: ref,
        isMydiaTarget: device.protocol == CastProtocolKind.mydia,
      );
    } catch (e) {
      // Anything that isn't a CastBackendException: the session manager
      // itself resolving (Hive, GraphQL client), or a non-typed failure from
      // _setLanAccess/_store.save inside startCast. Without this, those
      // failures would close the picker with no toast and no log.
      debugPrint('[PlayerScreen] Unexpected error starting cast: $e');
      if (!mounted) return;
      showToast(
        context,
        context.l10n.castStartFailed('$e'),
        kind: ToastKind.error,
      );
    }
  }

  /// The item's runtime, from the most trustworthy source available.
  ///
  /// A Chromecast reports `duration: -1` for a Mydia HLS session, because the
  /// playlist carries no `#EXT-X-ENDLIST` until FFmpeg finishes. Hand it the
  /// figure the server gave us instead.
  Duration? _knownCastDuration() {
    final player = _player;
    if (player == null) return _timeline.totalDuration;

    final resolved = _timeline.resolveDuration(player.state.duration);
    return resolved > Duration.zero ? resolved : null;
  }
}

/// A picked subtitle track made loadable, or null with the line to show the
/// viewer instead. [loader] comes with a track that is only a window, and
/// loads the rest of it. See `_resolveMediaKitSubtitleTrack`.
typedef _ResolvedSubtitle = ({
  SubtitleTrack? track,
  SubtitleNotice? failure,
  WindowedSubtitleLoader? loader,
});

/// A viewer pick waiting in [_PlayerScreenState._subtitlePreferenceWrite] to
/// be written back, together with everything that identifies the choice it
/// is.
///
/// The track alone is not enough, because the queue can outlive the attempt
/// that filled it. [mediaKey] is the file the pick was made on, [fileId] is
/// the file the mutation has to name, and [generation] is the selection
/// generation that pick ran under -- see `_writeSubtitlePreference`, which
/// sends this only while all three still describe what is on screen.
typedef _QueuedSubtitlePreference = ({
  app_models.SubtitleTrack? track,
  String mediaKey,
  String fileId,
  int generation,
});
