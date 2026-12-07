// The player screen on the macOS surface path: mpv draws through gpu-next
// into a platform view, so no `VideoController` exists, and the screen owns
// attach, detach, panscan and the fall back to the texture path.
//
// The path is forced through `PlayerScreen.outputPath`, so these run on the
// Linux test host. `AppKitView` asks the engine for a view over
// `SystemChannels.platform_views`, which is mocked here to accept it.

import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hive_ce/hive.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart';
// The package's test seam: HdrVideoController(platform:) takes a fake.
import 'package:media_kit_hdr/testing.dart' show HdrSurfacePlatform;
import 'package:media_kit_video/media_kit_video.dart' show Video;
import 'package:player/core/cast/cast_providers.dart';
import 'package:player/core/player/device_profile.dart';
import 'package:player/core/player/hdr_claims.dart';
import 'package:player/core/player/surface_hdr_claims.dart';
import 'package:player/core/player/video_output.dart';
import 'package:player/core/player/video_scaling.dart';
import 'package:player/core/p2p/media_proxy_factory.dart';
import 'package:player/core/remote/remote_control_intent.dart';
import 'package:player/core/remote/remote_target_controller.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/settings/stats_overlay_setting.dart';
import 'package:player/core/sources/mydia/mydia_source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/domain/models/cast_device.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/presentation/screens/player/player_screen.dart';
import 'package:player/presentation/screens/player/player_screen_views.dart'
    show PlayerStatsPanel;
import 'package:player/presentation/screens/player/session/mydia_playback_session.dart';
import 'package:player/presentation/widgets/glass/osd_glass.dart';
import 'package:player/presentation/widgets/video_controls/playback_chrome.dart';
import 'package:player/presentation/widgets/video_surface/player_video_surface.dart';

import '../../../test_utils/mock_auth_storage.dart';
import '../../../test_utils/mydia_test_source.dart';
import '../../../test_utils/probed_tracks.dart';
import '../../../test_utils/scripted_mydia_transport.dart';
import '../../../test_utils/toast_harness.dart';
import 'player_screen_test_harness.dart';

const _appVersion = '1.7.0';

/// One ordered record of what the screen asked the surface and the players
/// to do, so ordering across them can be asserted.
final _log = <String>[];

/// Handles whose player has listed its tracks, which the fake plugin needs
/// before it can answer a start check.
final _listedTracks = <int>{};

class _FakeSurface implements HdrSurfacePlatform {
  _FakeSurface({
    this.start = HdrOutputStart.started,
    this.attachError,
    this.startByHandle = const {},
  });

  /// What [awaitVideoOutput] answers.
  HdrOutputStart start;

  /// Per-handle answers that take precedence over [start].
  final Map<int, HdrOutputStart> startByHandle;

  /// Holds every [detach] until completed, when set.
  Completer<void>? detachGate;

  /// Thrown by [attach] when set, the way the plugin fails one.
  final PlatformException? attachError;

  final setOptions = <(int, String, String)>[];

  @override
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
    List<(String, String)>? options,
  }) async {
    _log.add('attach $handle');
    await attachGate?.future;
    _log.add('attached $handle');
    final error = attachError;
    if (error != null) throw error;
  }

  /// Holds every [attach] reply until completed, when set.
  Completer<void>? attachGate;

  /// Holds [awaitVideoOutput]'s answer until completed, when set.
  Completer<void>? startGate;

  @override
  Future<HdrOutputStart> awaitVideoOutput(int handle) async {
    _log.add('awaitVideoOutput $handle');
    // The plugin can tell an audio-only source from a video one only once
    // mpv has listed the tracks; a probe before that is a check that could
    // not run.
    if (!_listedTracks.contains(handle)) return HdrOutputStart.timedOut;
    await startGate?.future;
    return startByHandle[handle] ?? start;
  }

  @override
  Future<void> setOption(int handle, String name, String value) async {
    setOptions.add((handle, name, value));
  }

  @override
  Future<void> detach(int handle) async {
    _log.add('detach $handle');
    await detachGate?.future;
  }

  // ignore: close_sinks
  final displays = StreamController<HdrDisplayInfo>.broadcast();

  @override
  Future<HdrEligibility> eligibility() async => HdrEligibility.unsupported;

  @override
  Stream<HdrDisplayInfo> get display => displays.stream;

  @override
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio) async {
    rects.add((handle, rect, devicePixelRatio));
  }

  final rects = <(int, Rect, double)>[];

  @override
  Future<HdrAppliedTarget?> appliedTarget(int handle) async => null;

  /// Emits the Linux plugin's `surfaceLost` for a handle.
  // ignore: close_sinks
  final lost = StreamController<int>.broadcast();

  @override
  Stream<int> get surfaceLost => lost.stream;
}

/// A media_kit player with no decoder. [handleValue] null keeps the handle
/// unresolved, which is what a texture-path player needs under test so
/// `VideoController` never reaches native code.
class _FakePlayer extends PlatformPlayer {
  _FakePlayer({
    this.handleValue,
    this.withVideo = true,
    this.tracksOnOpen = true,
    this.subtitles = const [],
    this.audios = const [],
  }) : super(configuration: const PlayerConfiguration()) {
    final value = handleValue;
    if (value != null) _handle.complete(value);
  }

  final int? handleValue;
  final bool withVideo;

  /// Real mpv subtitle tracks the file carries, next to `auto` and `no`.
  final List<SubtitleTrack> subtitles;

  /// Every subtitle track id [setSubtitleTrack] was given, in order.
  final subtitleCalls = <String>[];

  /// Real audio tracks in place of the probed single one, when not empty.
  final List<AudioTrack> audios;

  /// Every audio track id [setAudioTrack] was given, in order.
  final audioCalls = <String>[];

  /// Whether [open] lists the tracks; otherwise [publishTracks] does.
  final bool tracksOnOpen;
  final _handle = Completer<int>();
  bool opened = false;
  bool disposed = false;

  /// What [open] was given.
  Playable? openedWith;

  @override
  Future<int> get handle => _handle.future;

  @override
  Future<void> open(Playable playable, {bool play = true}) async {
    _log.add('open ${handleValue ?? 'texture'}');
    opened = true;
    openedWith = playable;
    state = state.copyWith(
      duration: const Duration(seconds: 90),
      position: Duration.zero,
      playing: play,
    );
    durationController.add(state.duration);
    positionController.add(state.position);
    playingController.add(play);
    if (tracksOnOpen) publishTracks();
  }

  /// Lists the source's tracks, as mpv does once it has probed the file.
  void publishTracks() {
    var probed = probedTracks(
      subtitle: [
        const SubtitleTrack('auto', null, null),
        const SubtitleTrack('no', null, null),
        ...subtitles,
      ],
    );
    if (audios.isNotEmpty) {
      probed = Tracks(
        video: probed.video,
        audio: [AudioTrack.auto(), AudioTrack.no(), ...audios],
        subtitle: probed.subtitle,
      );
    }
    state = state.copyWith(
      tracks: withVideo
          ? probed
          : Tracks(
              video: const [],
              audio: probed.audio,
              subtitle: probed.subtitle,
            ),
    );
    final value = handleValue;
    if (value != null) _listedTracks.add(value);
    tracksController.add(state.tracks);
  }

  /// How many times [play] ran.
  int plays = 0;

  @override
  Future<void> play() async {
    plays++;
    state = state.copyWith(playing: true);
    playingController.add(true);
  }

  @override
  Future<void> setSubtitleTrack(SubtitleTrack track) async {
    subtitleCalls.add(track.id);
  }

  @override
  Future<void> setAudioTrack(AudioTrack track) async {
    audioCalls.add(track.id);
    state = state.copyWith(track: state.track.copyWith(audio: track));
  }

  @override
  Future<void> setVolume(double volume) async {
    _log.add('setVolume ${handleValue ?? 'texture'} $volume');
    state = state.copyWith(volume: volume);
  }

  /// Reports a playback error, as mpv does for a decoder fault.
  void fail(String message) => errorController.add(message);

  @override
  // ignore: must_call_super
  Future<void> dispose() async {
    _log.add('dispose ${handleValue ?? 'texture'}');
    disposed = true;
  }
}

ScriptedMydiaTransport _server() {
  return ScriptedMydiaTransport((request, index) {
    if (request.operation == 'MovieDetail') {
      return movieDetailResponse(positionSeconds: 0);
    }
    if (request.operation == 'MovieSegments') return movieSegmentsResponse();
    if (request.operation == 'SubtitleTrackSettings') {
      return subtitleTrackSettingsResponse();
    }
    if (request.operation == 'MovieSubtitlePreference') {
      return subtitlePreferenceResponse();
    }
    if (request.operation == 'StreamingCandidates') {
      final id = request.variables['id'] as String? ?? 'file-1';
      return streamingCandidatesResponse(
        directPlay: true,
        duration: 5400,
        fileId: id,
      );
    }
    return <String, dynamic>{
      '__typename': 'RootMutationType',
      'updateMovieProgress': null,
    };
  });
}

/// Accepts every platform view the screen creates.
/// Builds a desktop surface: [HdrVideo] renders no platform view on
/// Android, which the test host reports unless a test or its variant picks a
/// platform, so it defaults to macOS.
void _mockPlatformViews(WidgetTester tester) {
  if (debugDefaultTargetPlatformOverride == null) {
    debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
  }
  tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
    SystemChannels.platform_views,
    (call) async => null,
  );
  addTearDown(
    () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform_views,
      null,
    ),
  );
}

class _Rig {
  _Rig(this.container, this.settings, this.server);
  final ProviderContainer container;
  final SettingsService settings;
  final ScriptedMydiaTransport server;
}

_Rig _rig({Stream<CastSession?>? castSessions}) {
  final settings = SettingsService(storage: MockAuthStorage());
  final server = _server();
  final container = buildPlayerScreenContainer(
    server: server,
    connectionState: HarnessLink.p2p(serverNodeAddr: 'test-node'),
    castManager: CapturingCastSessionManager(),
    proxyService: TrackingLocalProxyService(),
    coreSettingsService: settings,
    appVersion: _appVersion,
    castSessionStream: castSessions,
  );
  addTearDown(container.dispose);
  // `updateProvider` is deliberately not read: its version is still empty
  // until its own read lands, and the screen must not depend on that.
  return _Rig(container, settings, server);
}

Future<void> _mount(
  WidgetTester tester,
  _Rig rig, {
  required Player Function() createPlayer,
  required HdrSurfacePlatform surface,
  VideoOutputPath Function()? outputPath,
  String fileId = 'file-1',
  String? subtitleTrack,
}) async {
  final container = rig.container;
  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: toastLayerBuilder,
        home: PlayerScreen(
          mediaId: 'movie-1',
          mediaType: 'movie',
          fileId: fileId,
          title: 'The Long Aurora',
          session: MydiaPlaybackSession(
            source: container.read(
              mediaSourceProvider(testMydiaSourceId),
            ) as MydiaSource,
            item: const ItemRef(
              sourceId: testMydiaSourceId,
              kind: ItemKind.movie,
              externalId: 'movie-1',
            ),
            fileId: fileId,
            proxy: () => container.read(mediaProxyProvider),
          ),
          createPlayer: createPlayer,
          createSurfaceController: (player) =>
              HdrVideoController(player, platform: surface),
          outputPath: outputPath ?? () => VideoOutputPath.surface,
          subtitleTrack: subtitleTrack,
        ),
      ),
    ),
  );
  await tester.pump();
}

Future<void> _unmount(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

bool _playing() => find.byType(PlaybackChrome).evaluate().isNotEmpty;

void main() {
  late ScreenWakelockCounter wakelock;
  late ScreenWakelockCounter appWakelock;

  setUp(() {
    _log.clear();
    _listedTracks.clear();
    appWakelock = ScreenWakelockCounter.shared;
    wakelock = ScreenWakelockCounter(toggle: (_) async {});
    ScreenWakelockCounter.shared = wakelock;
  });

  tearDown(() => ScreenWakelockCounter.shared = appWakelock);

  testWidgets('surface playback holds the wakelock until the screen closes', (
    tester,
  ) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 41);

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: _FakeSurface(),
    );
    await pumpUntil(tester, _playing);
    expect(wakelock.held, isTrue, reason: 'the surface plays without Video');
    // The screen's own policy holds it: the surface's would double it.
    final video = tester.widget<HdrVideo>(find.byType(HdrVideo));
    expect(video.wakelock, isFalse);
    expect(video.pauseUponEnteringBackgroundMode, isFalse);

    await _unmount(tester);
    await tester.runAsync(() => pumpUntilReal(tester, () => fake.disposed));
    expect(wakelock.held, isFalse);
  });

  testWidgets('the texture Video applies neither of its own playback rules', (
    tester,
  ) async {
    _mockPlatformViews(tester);
    final rig = _rig();

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: _FakePlayer()),
      surface: _FakeSurface(),
      outputPath: () => VideoOutputPath.texture,
    );
    await pumpUntil(tester, _playing);

    final video = tester.widget<Video>(find.byType(Video));
    expect(video.wakelock, isFalse);
    expect(video.pauseUponEnteringBackgroundMode, isFalse);
    expect(wakelock.held, isTrue, reason: 'the policy holds it instead');

    await _unmount(tester);
  });

  testWidgets('a source switch keeps the screen awake', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final players = <_FakePlayer>[];
    Player next() {
      final p = _FakePlayer(handleValue: 50 + players.length);
      players.add(p);
      return Player(platformPlayer: p);
    }

    final surface = _FakeSurface();
    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: surface,
      fileId: 'file-a',
    );
    await pumpUntil(tester, _playing);
    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: surface,
      fileId: 'file-b',
    );
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );
    await pumpUntil(tester, _playing);
    expect(wakelock.held, isTrue);

    await _unmount(tester);
    await tester.runAsync(
      () => pumpUntilReal(tester, () => players.every((p) => p.disposed)),
    );
    expect(wakelock.held, isFalse, reason: 'neither player keeps a hold');
  });

  testWidgets('the player opens only once attach has replied', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 13);
    final surface = _FakeSurface()..attachGate = Completer<void>();

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: surface,
    );
    await pumpUntil(tester, () => _log.contains('attach 13'));
    expect(_log, contains('attach 13'));
    await tester.pump(const Duration(milliseconds: 200));
    expect(fake.opened, isFalse, reason: 'attach has not replied yet');

    surface.attachGate!.complete();
    await pumpUntil(tester, _playing);
    expect(_log, containsAllInOrder(['attached 13', 'open 13']));

    await _unmount(tester);
  });

  testWidgets('the start check waits for the track list, not just open', (
    tester,
  ) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(
      handleValue: 14,
      withVideo: false,
      tracksOnOpen: false,
    );

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: _FakeSurface(),
    );
    await pumpUntil(tester, () => fake.opened);
    await tester.pump(const Duration(milliseconds: 500));
    expect(
      _log,
      isNot(contains('awaitVideoOutput 14')),
      reason: 'mpv has not listed the tracks yet',
    );

    fake.publishTracks();
    await pumpUntil(tester, _playing);

    expect(_log, contains('awaitVideoOutput 14'));
    expect(
      find.byType(PlayerVideoSurface),
      findsOneWidget,
      reason: 'an audio-only source is no surface failure',
    );
    await tester.runAsync(() async {
      expect(await rig.settings.getSurfaceFailedVersion(), isNull);
    });

    await _unmount(tester);
  });

  testWidgets('the surface path builds no VideoController and attaches '
      'before open', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 11);
    final surface = _FakeSurface();

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: surface,
    );
    await pumpUntil(tester, _playing);

    expect(find.byType(PlayerVideoSurface), findsOneWidget);
    expect(find.byType(Video), findsNothing);
    expect(
      fake.isVideoControllerAttached,
      isFalse,
      reason: 'constructing a VideoController marks the player attached',
    );
    expect(
      _log,
      containsAllInOrder(['attach 11', 'open 11', 'awaitVideoOutput 11']),
    );

    await _unmount(tester);
  });

  testWidgets('the OSD is told while the surface holds the video', (
    tester,
  ) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 13);
    expect(rig.container.read(videoSurfaceOutputProvider), isFalse);

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: _FakeSurface(),
    );
    await pumpUntil(tester, _playing);
    expect(rig.container.read(videoSurfaceOutputProvider), isTrue);

    await _unmount(tester);
    await tester.runAsync(() => pumpUntilReal(tester, () => fake.disposed));
    expect(rig.container.read(videoSurfaceOutputProvider), isFalse);
  });

  testWidgets('the OSD is told the surface is gone after a fallback', (
    tester,
  ) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final players = <_FakePlayer>[];
    Player next() {
      final p = _FakePlayer(handleValue: players.isEmpty ? 32 : null);
      players.add(p);
      return Player(platformPlayer: p);
    }

    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: _FakeSurface(start: HdrOutputStart.failed),
    );
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );
    await pumpUntil(tester, _playing);
    await tester.pump(const Duration(seconds: 1));

    expect(find.byType(Video), findsOneWidget);
    expect(rig.container.read(videoSurfaceOutputProvider), isFalse);

    await _unmount(tester);
  });

  testWidgets('dispose detaches the surface before disposing the player', (
    tester,
  ) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 12);

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: _FakeSurface(),
    );
    await pumpUntil(tester, _playing);
    await _unmount(tester);
    await tester.runAsync(() => pumpUntilReal(tester, () => fake.disposed));

    expect(_log, containsAllInOrder(['detach 12', 'dispose 12']));
  });

  testWidgets('nextSourceDetachesOldHandleBeforeAttachingNew', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final players = <_FakePlayer>[];
    Player next() {
      final p = _FakePlayer(handleValue: 20 + players.length);
      players.add(p);
      return Player(platformPlayer: p);
    }

    final surface = _FakeSurface();
    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: surface,
      fileId: 'file-a',
    );
    await pumpUntil(tester, _playing);
    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: surface,
      fileId: 'file-b',
    );
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );

    expect(
      _log,
      containsAllInOrder(['detach 20', 'dispose 20', 'attach 21', 'open 21']),
    );

    await _unmount(tester);
  });

  testWidgets('the stats context carries the surface display headroom', (
    tester,
  ) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    await rig.container.read(statsOverlayEnabledProvider.future);
    await rig.container.read(statsOverlayEnabledProvider.notifier).set(true);
    final fake = _FakePlayer(handleValue: 41);
    final surface = _FakeSurface();
    addTearDown(surface.displays.close);

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: surface,
    );
    await pumpUntil(tester, _playing);
    await tester.pump(const Duration(seconds: 1));

    final panel = find.byType(PlayerStatsPanel);
    expect(panel, findsOneWidget);
    expect(surface.displays.hasListener, isTrue);
    PlayerStatsPanel widget() => tester.widget<PlayerStatsPanel>(panel);
    expect(
      widget().statsContext().outputHeadroom,
      isNull,
      reason: 'no display reading yet is not a headroom of 1',
    );

    surface.displays.add(
      const HdrDisplayInfo(
        edrHeadroom: 4.0,
        potentialHeadroom: 8.0,
        screenName: 'Test',
      ),
    );
    await tester.pump();
    expect(widget().statsContext().outputHeadroom, 4.0);

    await _unmount(tester);
  });

  testWidgets('surfaceStartFailureFallsBackToTexture', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    await rig.container.read(statsOverlayEnabledProvider.future);
    await rig.container.read(statsOverlayEnabledProvider.notifier).set(true);
    final players = <_FakePlayer>[];
    Player next() {
      // Only the surface player resolves its handle; the texture player's
      // stays pending so `VideoController` never reaches native code.
      final p = _FakePlayer(handleValue: players.isEmpty ? 31 : null);
      players.add(p);
      return Player(platformPlayer: p);
    }

    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: _FakeSurface(start: HdrOutputStart.failed),
    );
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );
    await pumpUntil(tester, _playing);
    await tester.pump(const Duration(seconds: 1));

    expect(find.byType(Video), findsOneWidget);
    expect(find.byType(PlayerVideoSurface), findsNothing);
    expect(_log, containsAllInOrder(['detach 31', 'dispose 31']));
    expect(players[1].isVideoControllerAttached, isTrue);
    await tester.runAsync(() async {
      expect(await rig.settings.getSurfaceFailedVersion(), _appVersion);
    });
    expect(
      find.text(
        'Using the standard video output: the HDR renderer could '
        'not start on this device',
      ),
      findsOneWidget,
    );

    await _unmount(tester);
  });

  testWidgets(
    'a slow start falls back to texture for this playback and records '
    'nothing',
    (tester) async {
      _mockPlatformViews(tester);
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 61 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      await _mount(
        tester,
        rig,
        createPlayer: next,
        surface: _FakeSurface(start: HdrOutputStart.timedOut),
      );
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(find.byType(PlayerVideoSurface), findsNothing);
      expect(_log, containsAllInOrder(['detach 61', 'dispose 61']));
      await tester.runAsync(() async {
        expect(
          await rig.settings.getSurfaceFailedVersion(),
          isNull,
          reason: 'an output that is only slow to start is no failure',
        );
      });

      await _unmount(tester);
    },
  );

  testWidgets('an unrecorded fallback claims the texture, and a later surface '
      'start claims the surface again', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
    addTearDown(() => debugDefaultTargetPlatformOverride = null);
    final holder = DeviceProfileHolder.instance;
    final before = holder.profile;
    addTearDown(() => holder.profile = before);
    holder.profile = DeviceProfile(
      containers: const ['mkv'],
      videoCodecs: const ['hevc'],
      audioCodecs: const ['aac'],
      hdrFormats: macHdrFormats(VideoOutputPath.surface),
    );
    _mockPlatformViews(tester);
    final rig = _rig();
    final players = <_FakePlayer>[];
    Player next() {
      final p = _FakePlayer(handleValue: players.isEmpty ? 63 : null);
      players.add(p);
      return Player(platformPlayer: p);
    }

    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: _FakeSurface(start: HdrOutputStart.timedOut),
    );
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );
    await pumpUntil(tester, _playing);
    await tester.runAsync(
      () => pumpUntilReal(
        tester,
        () => !holder.profile!.hdrFormats.contains('dolby_vision'),
      ),
    );
    expect(holder.profile!.hdrFormats, nativeHdrFormats);
    await tester.runAsync(() async {
      expect(await rig.settings.getSurfaceFailedVersion(), isNull);
    });
    await _unmount(tester);

    // The next playback's surface starts: Dolby Vision is claimed again.
    Player again() => Player(platformPlayer: _FakePlayer(handleValue: 64));
    await _mount(tester, rig, createPlayer: again, surface: _FakeSurface());
    await pumpUntil(tester, _playing);
    await tester.runAsync(
      () => pumpUntilReal(
        tester,
        () => holder.profile!.hdrFormats.contains('dolby_vision'),
      ),
    );
    expect(holder.profile!.hdrFormats, macHdrFormats(VideoOutputPath.surface));

    await _unmount(tester);
  });

  Future<void> attachFailureFallsBack(
    WidgetTester tester, {
    required String code,
    required bool records,
  }) async {
    final windows = defaultTargetPlatform == TargetPlatform.windows;
    _mockPlatformViews(tester);
    final rig = _rig();
    final players = <_FakePlayer>[];
    Player next() {
      final p = _FakePlayer(handleValue: players.isEmpty ? 71 : null);
      players.add(p);
      return Player(platformPlayer: p);
    }

    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: _FakeSurface(attachError: PlatformException(code: code)),
    );
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );
    await pumpUntil(tester, _playing);

    expect(find.byType(Video), findsOneWidget);
    expect(find.byType(PlayerVideoSurface), findsNothing);
    expect(
      players[0].opened,
      isFalse,
      reason: 'the fallback happens before the surface player opens',
    );
    expect(_log, containsAllInOrder(['attach 71', 'detach 71', 'dispose 71']));
    expect(_log, isNot(contains('awaitVideoOutput 71')));
    await tester.runAsync(() async {
      expect(
        await rig.settings.getSurfaceFailedVersion(),
        records && windows ? _appVersion : isNull,
        reason: '$code on ${windows ? 'Windows' : 'macOS'}',
      );
    });

    await _unmount(tester);
  }

  testWidgets(
    'an attach mpv refused falls back to texture, and records the failure '
    'only on Windows',
    variant: const TargetPlatformVariant({
      TargetPlatform.macOS,
      TargetPlatform.windows,
    }),
    // On Windows any refused attach option fails every attach on this
    // libmpv; on macOS only gpu-next not starting is version-wide.
    (tester) =>
        attachFailureFallsBack(tester, code: 'attach-failed', records: true),
  );

  testWidgets(
    'an attach that failed outside mpv falls back for this playback only',
    variant: const TargetPlatformVariant({
      TargetPlatform.macOS,
      TargetPlatform.windows,
    }),
    // A host window that could not be created says nothing about the
    // libmpv, so it must not pin the texture path until the next update.
    (tester) =>
        attachFailureFallsBack(tester, code: 'host-failed', records: false),
  );

  testWidgets(
    'on Windows an attach with no reply falls back without recording',
    variant: TargetPlatformVariant.only(TargetPlatform.windows),
    (tester) async {
      _mockPlatformViews(tester);
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 72 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      // Never completed: the plugin's queue is stuck behind something else.
      final surface = _FakeSurface()..attachGate = Completer<void>();
      await _mount(tester, rig, createPlayer: next, surface: surface);
      await tester.runAsync(
        () => pumpUntilReal(tester, () => _log.contains('attach 72')),
      );
      // Past the binding's 5 second attach reply timeout.
      await tester.pump(const Duration(seconds: 6));
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(_log, containsAllInOrder(['attach 72', 'detach 72']));
      await tester.runAsync(() async {
        expect(
          await rig.settings.getSurfaceFailedVersion(),
          isNull,
          reason: 'a busy queue says nothing about this libmpv',
        );
      });

      await _unmount(tester);
    },
  );

  testWidgets('a slow start superseded during its detach leaves the next file '
      'on the surface', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final players = <_FakePlayer>[];
    Player next() {
      final p = _FakePlayer(handleValue: 81 + players.length);
      players.add(p);
      return Player(platformPlayer: p);
    }

    final surface = _FakeSurface(
      startByHandle: const {81: HdrOutputStart.timedOut},
    )..detachGate = Completer<void>();
    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: surface,
      fileId: 'file-a',
    );
    await tester.runAsync(
      () => pumpUntilReal(tester, () => _log.contains('detach 81')),
    );
    expect(_log, contains('detach 81'));

    // The viewer moves on while the slow playback is still tearing down.
    await _mount(
      tester,
      rig,
      createPlayer: next,
      surface: surface,
      fileId: 'file-b',
    );
    surface.detachGate!.complete();
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );
    await pumpUntil(tester, _playing);

    expect(
      _log,
      containsAllInOrder(['attach 82', 'open 82']),
      reason: 'the texture retry belonged to the playback that timed out',
    );
    expect(find.byType(PlayerVideoSurface), findsOneWidget);

    await _unmount(tester);
  });

  testWidgets('a fault during the start check does not start a transcode '
      'when the surface falls back', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final players = <_FakePlayer>[];
    Player next() {
      final p = _FakePlayer(handleValue: players.isEmpty ? 91 : null);
      players.add(p);
      return Player(platformPlayer: p);
    }

    final surface = _FakeSurface(start: HdrOutputStart.failed)
      ..startGate = Completer<void>();
    await _mount(tester, rig, createPlayer: next, surface: surface);
    await pumpUntil(tester, () => _log.contains('awaitVideoOutput 91'));
    expect(_log, contains('awaitVideoOutput 91'));

    // The output failing to come up can surface as a playback error too.
    players[0].fail('vo: failed to initialize');
    await tester.pump(const Duration(seconds: 2));
    surface.startGate!.complete();
    await tester.runAsync(
      () =>
          pumpUntilReal(tester, () => players.length == 2 && players[1].opened),
    );
    await pumpUntil(tester, _playing);

    expect(find.byType(Video), findsOneWidget);
    expect(
      rig.server.requests.where((r) => r.variables.containsKey('strategy')),
      isEmpty,
      reason: 'the texture fallback decides; no transcode on top of it',
    );

    await _unmount(tester);
  });

  testWidgets('audioOnlySourceNeverReportsSurfaceFailure', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 41, withVideo: false);

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: _FakeSurface(),
    );
    await pumpUntil(tester, _playing);

    expect(find.byType(PlayerVideoSurface), findsOneWidget);
    expect(
      _log,
      containsAllInOrder(['open 41', 'awaitVideoOutput 41']),
      reason: 'the start check runs once mpv has listed the tracks',
    );
    await tester.runAsync(() async {
      expect(await rig.settings.getSurfaceFailedVersion(), isNull);
    });

    await _unmount(tester);
  });

  testWidgets('pathIsFixedPerPlayback', (tester) async {
    _mockPlatformViews(tester);
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 51);
    var hatch = false;

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: _FakeSurface(),
      outputPath: () =>
          hatch ? VideoOutputPath.texture : VideoOutputPath.surface,
    );
    await pumpUntil(tester, _playing);

    hatch = true;
    await tester.pump(const Duration(seconds: 1));

    expect(find.byType(PlayerVideoSurface), findsOneWidget);
    expect(find.byType(Video), findsNothing);
    expect(_log, isNot(contains('detach 51')));

    await _unmount(tester);
  });

  testWidgets('fit and fill set panscan on the surface', (tester) async {
    _mockPlatformViews(tester);
    // The screen loads the saved scaling and the taps save it: an empty
    // in-memory box keeps both off disk and starts from Fit.
    final box = (await tester.runAsync(
      () =>
          Hive.openBox<String>(VideoScalingPrefs.boxName, bytes: Uint8List(0)),
    ))!;
    addTearDown(() => tester.runAsync(box.close));
    final rig = _rig();
    final fake = _FakePlayer(handleValue: 61);
    final surface = _FakeSurface();

    await _mount(
      tester,
      rig,
      createPlayer: () => Player(platformPlayer: fake),
      surface: surface,
    );
    await pumpUntil(tester, _playing);
    await tester.pump(const Duration(milliseconds: 100));

    expect(
      surface.setOptions,
      contains((61, 'panscan', '0.0')),
      reason: 'the initial scaling is sent once attached',
    );

    final chrome = tester.widget<PlaybackChrome>(find.byType(PlaybackChrome));
    chrome.onScalingTap!();
    await tester.pump();
    expect(surface.setOptions.last, (61, 'panscan', '1.0'));

    chrome.onScalingTap!();
    await tester.pump();
    expect(surface.setOptions.last, (61, 'panscan', '0.0'));

    await _unmount(tester);
  });

  group('on Linux', () {
    // The Linux branch builds a transparent box, not a platform view: its
    // first rect stands in for the view's creation. Reset through
    // `addTearDown`, before the binding checks no debug variable is set.
    void onLinux() {
      debugDefaultTargetPlatformOverride = TargetPlatform.linux;
      addTearDown(() => debugDefaultTargetPlatformOverride = null);
    }

    testWidgets('the Scaffold is transparent while the surface plays', (
      tester,
    ) async {
      onLinux();
      final rig = _rig();
      final fake = _FakePlayer(handleValue: 71);

      await _mount(
        tester,
        rig,
        createPlayer: () => Player(platformPlayer: fake),
        surface: _FakeSurface(),
      );
      await pumpUntil(tester, _playing);

      final scaffold = tester.widget<Scaffold>(
        find.ancestor(
          of: find.byType(PlayerVideoSurface),
          matching: find.byType(Scaffold),
        ),
      );
      expect(scaffold.backgroundColor, Colors.transparent);
      expect(fake.isVideoControllerAttached, isFalse);

      await _unmount(tester);
    });

    testWidgets('a refused attach falls back and records this version', (
      tester,
    ) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 73 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      // What the Linux plugin answers when it could not build the subsurface,
      // the EGL surface or the gpu-next render context.
      await _mount(
        tester,
        rig,
        createPlayer: next,
        surface: _FakeSurface(
          attachError: PlatformException(code: 'attach-failed'),
        ),
      );
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(find.byType(PlayerVideoSurface), findsNothing);
      expect(
        _log,
        containsAllInOrder(['attach 73', 'detach 73', 'dispose 73']),
      );
      // The record is written without awaiting the fallback.
      await tester.runAsync(() async {
        String? recorded;
        for (var i = 0; i < 50 && recorded == null; i++) {
          recorded = await rig.settings.getSurfaceFailedVersion();
          if (recorded == null) {
            await Future<void>.delayed(const Duration(milliseconds: 20));
          }
        }
        expect(recorded, _appVersion);
      });

      await _unmount(tester);
    });

    testWidgets('a deselected video track falls back without recording', (
      tester,
    ) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 74 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      // On Linux the attach already built the gpu-next render context, so a
      // deselected track is the file's: unlike macOS, nothing is recorded.
      await _mount(
        tester,
        rig,
        createPlayer: next,
        surface: _FakeSurface(start: HdrOutputStart.failed),
      );
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(find.byType(PlayerVideoSurface), findsNothing);
      expect(_log, containsAllInOrder(['detach 74', 'dispose 74']));
      await tester.runAsync(() async {
        expect(await rig.settings.getSurfaceFailedVersion(), isNull);
      });

      await _unmount(tester);
    });

    testWidgets('an attach after the window went falls back without '
        'recording', (tester) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 75 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      await _mount(
        tester,
        rig,
        createPlayer: next,
        surface: _FakeSurface(
          attachError: PlatformException(code: 'window-gone'),
        ),
      );
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(_log, containsAllInOrder(['attach 75', 'detach 75']));
      await tester.runAsync(() async {
        expect(await rig.settings.getSurfaceFailedVersion(), isNull);
      });

      await _unmount(tester);
    });

    testWidgets('a surface lost during the attach falls back without '
        'recording', (tester) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 76 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      // The plugin lost the surface between its writes and their reply, then
      // refused: media_kit_hdr reads that as lost, not as a refusal.
      final surface = _FakeSurface(
        attachError: PlatformException(code: 'attach-failed'),
      )..attachGate = Completer<void>();
      await _mount(tester, rig, createPlayer: next, surface: surface);
      await pumpUntil(tester, () => _log.contains('attach 76'));
      surface.lost.add(76);
      await tester.pump();
      surface.attachGate!.complete();

      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(find.byType(PlayerVideoSurface), findsNothing);
      expect(_log, contains('dispose 76'));
      expect(
        _log,
        isNot(contains('detach 76')),
        reason: 'the plugin already tore the lost surface down',
      );
      await tester.runAsync(() async {
        expect(await rig.settings.getSurfaceFailedVersion(), isNull);
      });

      await _unmount(tester);
    });

    testWidgets('a surface lost during the start check falls back without '
        'recording', (tester) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 72 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      // With nothing attached the plugin answers the check with `failed`.
      final surface = _FakeSurface(start: HdrOutputStart.failed)
        ..startGate = Completer<void>();
      await _mount(tester, rig, createPlayer: next, surface: surface);
      await pumpUntil(tester, () => _log.contains('awaitVideoOutput 72'));
      surface.lost.add(72);
      await tester.pump();
      surface.startGate!.complete();

      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(find.byType(PlayerVideoSurface), findsNothing);
      // media_kit_hdr sends no detach for a lost surface: the plugin has
      // already torn it down, and leaves mpv alone.
      expect(_log, contains('dispose 72'));
      expect(_log, isNot(contains('detach 72')));
      await tester.runAsync(() async {
        expect(await rig.settings.getSurfaceFailedVersion(), isNull);
      });

      await _unmount(tester);
    });

    testWidgets('a surface lost mid-playback reopens on the texture at the '
        'position, without recording', (tester) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 73 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      final surface = _FakeSurface();
      await _mount(tester, rig, createPlayer: next, surface: surface);
      await pumpUntil(tester, _playing);
      expect(find.byType(PlayerVideoSurface), findsOneWidget);

      final first = players.single;
      first.state = first.state.copyWith(position: const Duration(seconds: 42));
      surface.lost.add(73);
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(find.byType(PlayerVideoSurface), findsNothing);
      // media_kit_hdr sends no detach for a lost surface: the plugin has
      // already torn it down, and leaves mpv alone.
      expect(_log, contains('dispose 73'));
      expect(_log, isNot(contains('detach 73')));
      final reopened = players[1].openedWith! as Media;
      expect(reopened.uri, (first.openedWith! as Media).uri);
      expect(reopened.start, const Duration(seconds: 42));
      await tester.runAsync(() async {
        expect(await rig.settings.getSurfaceFailedVersion(), isNull);
      });

      await _unmount(tester);
    });

    testWidgets('a surface lost while paused reopens on the texture paused', (
      tester,
    ) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 76 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      final surface = _FakeSurface();
      await _mount(tester, rig, createPlayer: next, surface: surface);
      await pumpUntil(tester, _playing);

      final first = players.single;
      first.state = first.state.copyWith(
        position: const Duration(seconds: 42),
        playing: false,
      );
      surface.lost.add(76);
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      expect(find.byType(Video), findsOneWidget);
      expect(players[1].plays, 0);
      expect(players[1].state.playing, isFalse);

      await _unmount(tester);
    });

    testWidgets('a surface lost while casting leaves the local player alone', (
      tester,
    ) async {
      onLinux();
      final sessions = StreamController<CastSession?>();
      addTearDown(sessions.close);
      final rig = _rig(castSessions: sessions.stream);
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(handleValue: players.isEmpty ? 77 : null);
        players.add(p);
        return Player(platformPlayer: p);
      }

      final surface = _FakeSurface();
      await _mount(tester, rig, createPlayer: next, surface: surface);
      await pumpUntil(tester, _playing);

      sessions.add(
        const CastSession(
          device: testDevice,
          mediaInfo: CastMediaInfo(
            title: 'The Long Aurora',
            duration: Duration(seconds: 5400),
            position: Duration.zero,
          ),
          playbackState: CastPlaybackState.playing,
          connectionState: CastConnectionState.connected,
        ),
      );
      await tester.pump();
      expect(rig.container.read(isCastingProvider), isTrue);

      surface.lost.add(77);
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));

      expect(players, hasLength(1));
      expect(_log, isNot(contains('dispose 77')));

      await _unmount(tester);
    });

    testWidgets('a surface lost after the viewer turned off a remote\'s '
        'subtitle keeps it off', (tester) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(
          handleValue: players.isEmpty ? 78 : null,
          subtitles: const [SubtitleTrack('1', 'English', 'eng')],
        );
        players.add(p);
        return Player(platformPlayer: p);
      }

      final surface = _FakeSurface();
      // A remote LoadContent opened the file with its English subtitle.
      await _mount(
        tester,
        rig,
        createPlayer: next,
        surface: surface,
        subtitleTrack: 'mk_1',
      );
      await pumpUntil(tester, _playing);
      expect(players.single.subtitleCalls, contains('1'));

      final binding =
          tester.state(find.byType(PlayerScreen)) as RemotePlayerBinding;
      await binding.selectTrack(TrackKind.subtitle, null);
      await tester.pump();
      expect(players.single.subtitleCalls.last, 'no');

      surface.lost.add(78);
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);
      await pumpUntil(tester, () => players[1].subtitleCalls.isNotEmpty);
      await tester.pump(const Duration(seconds: 1));

      // The remote's first pick is not replayed over the viewer's Off.
      expect(players[1].subtitleCalls, isNot(contains('1')));
      expect(players[1].subtitleCalls.last, 'no');

      await _unmount(tester);
    });

    testWidgets('a surface lost mid-playback keeps the viewer\'s volume and '
        'audio track', (tester) async {
      onLinux();
      final rig = _rig();
      final players = <_FakePlayer>[];
      Player next() {
        final p = _FakePlayer(
          handleValue: players.isEmpty ? 79 : null,
          audios: const [
            AudioTrack('1', null, 'eng'),
            AudioTrack('2', null, 'fre'),
          ],
        );
        players.add(p);
        return Player(platformPlayer: p);
      }

      final surface = _FakeSurface();
      await _mount(tester, rig, createPlayer: next, surface: surface);
      await pumpUntil(tester, _playing);

      final binding =
          tester.state(find.byType(PlayerScreen)) as RemotePlayerBinding;
      await binding.selectTrack(TrackKind.audio, '2');
      await binding.setVolume(0.4);
      await tester.pump();
      final first = players.single;
      expect(first.audioCalls.last, '2');
      final volume = first.state.volume;

      surface.lost.add(79);
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].opened,
        ),
      );
      await pumpUntil(tester, _playing);

      // Set before the replacement opens, so nothing plays at the default.
      expect(
        _log,
        containsAllInOrder(['setVolume texture $volume', 'open texture']),
      );
      expect(players[1].state.volume, volume);
      expect(players[1].audioCalls.last, '2');

      await _unmount(tester);
    });
  });
}
