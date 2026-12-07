// The Windows surface path end to end: the real `PlayerScreen`, a real
// media_kit `Player`, media_kit_hdr's real Windows plugin and the app's
// libmpv (gpu-next on Direct3D 11, drawing into a host window behind the
// transparent Flutter window), playing local files.
//
// Run on Windows, with clips from `scripts/generate-hdr-fixtures.sh`:
//
//   flutter test integration_test/windows_surface_test.dart -d windows \
//     --dart-define=MYDIA_HDR_FIXTURES=C:/path/to/fixtures \
//     --dart-define=MYDIA_MPV_LOG=C:/path/to/mpv-logs
//
// The fixtures directory defaults to `%USERPROFILE%/mydia-hdr/fixtures`. It
// needs `levels_hdr10.mp4` and `sdr_testsrc.mp4`.
//
// The whole file skips anywhere but Windows, and on the default fixtures
// path when a clip is missing. With `MYDIA_HDR_FIXTURES` given, a missing
// clip fails the run instead, naming it: a wrong path must not pass as a
// skip. The HDR10 case checks PQ output only when the window's monitor has
// Windows HDR on (the plugin's `display` stream reports headroom above 1);
// on an SDR monitor it checks that the output is not PQ.
//
// `MYDIA_MPV_LOG` names a directory: every player writes mpv's verbose log
// to `<dir>/mpv-<handle>.log` before its output starts, so the swapchain
// lines (format, colorspace) are in it. CI uploads that directory.
//
// CI runs this on a hosted Windows runner (ci-player.yml,
// `test-windows-native`), which has no GPU: Direct3D 11 there is WARP, the
// software rasterizer.

import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart';
// The package's test seam: HdrVideoController(platform:) takes a fake.
// ignore: implementation_imports
import 'package:media_kit_hdr/src/surface_platform.dart'
    show HdrSurfaceChannel, HdrSurfacePlatform;
import 'package:media_kit_video/media_kit_video.dart' show Video;
import 'package:player/core/playback/loading_step.dart';
import 'package:player/core/playback/playback_controller.dart';
import 'package:player/core/playback/playback_plan.dart';
import 'package:player/core/player/stream_timeline.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/settings/stats_overlay_setting.dart';
import 'package:player/core/update/update_provider.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/l10n/locale_aliases.dart';
import 'package:player/presentation/screens/player/player_screen.dart';
import 'package:player/presentation/screens/player/session/playback_session_types.dart';
import 'package:player/presentation/widgets/video_surface/player_video_surface.dart';

import '../test/presentation/screens/player/player_screen_test_harness.dart';
import '../test/presentation/screens/player/session/fake_playback_session.dart';
import '../test/test_utils/mock_auth_storage.dart';
import '../test/test_utils/scripted_mydia_transport.dart';
import '../test/test_utils/toast_harness.dart';
import 'helpers/playback_rig.dart' show pumpBounded, waitFor;
import 'helpers/test_bootstrap.dart';

const _appVersion = '0.0.0-surface-it';

const _definedFixtures = String.fromEnvironment('MYDIA_HDR_FIXTURES');

final _fixtures = _definedFixtures.isNotEmpty
    ? _definedFixtures
    : '${Platform.environment['USERPROFILE']}/mydia-hdr/fixtures';

String _clip(String name) => '$_fixtures/$name';

/// When set, the directory every player writes mpv's verbose log to, as
/// `mpv-<handle>.log`. Test only: the app never sets `log-file`.
const _mpvLogDir = String.fromEnvironment('MYDIA_MPV_LOG');

/// Each case's bound. A wedged mpv blocks the UI isolate in a synchronous
/// property read, so without one a hang holds the CI job until it times
/// out.
const _caseTimeout = Timeout(Duration(minutes: 3));

const _hdr10 = 'levels_hdr10.mp4';
const _sdr = 'sdr_testsrc.mp4';

/// The fixtures that are not where the run looks for them.
List<String> _missingFixtures() => [
  for (final name in [_hdr10, _sdr])
    if (!File(_clip(name)).existsSync()) _clip(name),
];

/// Why the file cannot run here, or null. Only for the default fixtures
/// path: an explicit one with clips missing fails instead (see `main`).
String? _skipReason() {
  if (!Platform.isWindows) return 'this surface test is Windows only';
  final missing = _missingFixtures();
  if (missing.isNotEmpty) return 'missing fixture ${missing.first}';
  return null;
}

/// One ordered record of surface calls and player disposals across every
/// player a test creates.
final _log = <String>[];

/// Each player's `log-file` write, by mpv handle. The surface awaits it
/// before attaching, so the log covers the output's creation.
final _logReady = <int, Future<void>>{};

/// The plugin, with every call logged when it starts and when it returns
/// or throws.
class _RecordingSurface implements HdrSurfacePlatform {
  _RecordingSurface([this._inner = const HdrSurfaceChannel()]);

  final HdrSurfaceChannel _inner;

  Future<T> _traced<T>(String what, Future<T> Function() call) async {
    _log.add('$what start');
    try {
      final result = await call();
      _log.add('$what end');
      return result;
    } catch (e) {
      _log.add('$what threw');
      debugPrint('[windows_surface_test] $what threw: $e');
      rethrow;
    }
  }

  @override
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
    List<(String, String)>? options,
  }) async {
    await _logReady[handle];
    return _traced(
      'attach $handle',
      () => _inner.attach(handle, viewId, options: options),
    );
  }

  @override
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio) =>
      _inner.setRect(handle, rect, devicePixelRatio);

  @override
  Future<HdrOutputStart> awaitVideoOutput(int handle) =>
      _traced('awaitVideoOutput $handle', () async {
        final start = await _inner.awaitVideoOutput(handle);
        _log.add('awaitVideoOutput $handle = ${start.name}');
        return start;
      });

  @override
  Future<void> setOption(int handle, String name, String value) => _traced(
    'setOption $handle $name=$value',
    () => _inner.setOption(handle, name, value),
  );

  @override
  Future<void> detach(int handle) =>
      _traced('detach $handle', () => _inner.detach(handle));

  @override
  Future<HdrEligibility> eligibility() => _inner.eligibility();

  @override
  Future<HdrAppliedTarget?> appliedTarget(int handle) =>
      _inner.appliedTarget(handle);

  @override
  Stream<HdrDisplayInfo> get display =>
      _inner.display.map((info) => _lastDisplay = info);

  @override
  Stream<int> get surfaceLost => _inner.surfaceLost;
}

/// The plugin's latest display report, as the screen received it.
HdrDisplayInfo? _lastDisplay;

/// A real player that logs its disposal under its mpv handle.
class _TracedPlayer extends Player {
  _TracedPlayer();

  int? handleValue;
  bool disposed = false;

  NativePlayer get native => platform! as NativePlayer;

  @override
  Future<void> dispose() async {
    final h = handleValue ?? await handle;
    // What mpv still outputs as disposal begins: empty once a detach did
    // its job, still `gpu-next` when it only timed out.
    String vo;
    try {
      vo = (await native.getProperty('current-vo')).trim();
    } catch (e) {
      vo = 'unreadable';
    }
    _log.add('dispose $h current-vo=$vo');
    _log.add('dispose $h start');
    await super.dispose();
    disposed = true;
    _log.add('dispose $h end');
  }
}

/// Plays one local file: the path goes to mpv as is.
class _LocalTransport extends FakeTransport {
  _LocalTransport(this.path);
  final String path;

  @override
  Future<PlaybackSource> open(
    PlaybackPlan plan, {
    required String fileId,
    required Duration startAt,
    Duration? totalDuration,
    void Function(LoadingStep step)? onProgress,
  }) async {
    opened.add(plan);
    return PlaybackSource(
      url: path,
      headers: const {},
      timeline: StreamTimeline(totalDuration: totalDuration),
      fullPlaylist: false,
      seekOnOpen: true,
    );
  }
}

class _LocalSession extends FakePlaybackSession {
  _LocalSession(String path) : _transport = _LocalTransport(path);
  final _LocalTransport _transport;

  @override
  Future<CandidatesFetch> candidates(CandidateScope scope) async => (
    offer: const PlaybackOffer(
      fileId: 'part-1',
      candidates: [
        CandidateStrategy(strategy: 'DIRECT_PLAY', mime: 'video/mp4'),
      ],
      durationSeconds: 12,
    ),
    serverRejected: false,
  );

  @override
  Future<StreamingPreparation> prepareStreaming({
    required Object owner,
    required void Function(LoadingStep step) onProgress,
    required bool Function() isCurrent,
  }) async => StreamingReady(
    StreamingSetup(
      memoryKey: 'source:local',
      progress: progress,
      createTransport: ({required bool relayed}) => _transport,
    ),
  );
}

class _Rig {
  _Rig(this.container, this.settings, this.surface);
  final ProviderContainer container;
  final SettingsService settings;
  final _RecordingSurface surface;
  final players = <_TracedPlayer>[];

  _TracedPlayer get last => players.last;

  Player create() {
    final p = _TracedPlayer();
    players.add(p);
    unawaited(
      p.handle.then((h) {
        p.handleValue = h;
        if (_mpvLogDir.isEmpty) return;
        _logReady[h] = p.native
            .setProperty('log-file', '$_mpvLogDir/mpv-$h.log')
            .onError(
              (e, _) => debugPrint('[windows_surface_test] log-file: $e'),
            );
      }),
    );
    return p;
  }
}

/// A fresh screen's world: in-memory settings (so a recorded failure never
/// outlives the rig), the stats overlay on (the screen only listens to the
/// plugin's `display` stream for it), and [surface].
Future<_Rig> _rig({_RecordingSurface? surface}) async {
  final settings = SettingsService(storage: MockAuthStorage());
  final container = buildPlayerScreenContainer(
    server: ScriptedMydiaTransport((request, index) => <String, dynamic>{}),
    connectionState: HarnessLink.p2p(serverNodeAddr: 'test-node'),
    castManager: CapturingCastSessionManager(),
    proxyService: TrackingLocalProxyService(),
    coreSettingsService: settings,
    appVersion: _appVersion,
  );
  addTearDown(container.dispose);
  // The version a failure is recorded under, read before any playback.
  container.read(updateProvider);
  for (
    var i = 0;
    i < 50 && container.read(updateProvider).currentVersion.isEmpty;
    i++
  ) {
    await Future<void>.delayed(const Duration(milliseconds: 20));
  }
  expect(container.read(updateProvider).currentVersion, _appVersion);
  await container.read(statsOverlayEnabledProvider.future);
  await container.read(statsOverlayEnabledProvider.notifier).set(true);
  return _Rig(container, settings, surface ?? _RecordingSurface());
}

Future<void> _mount(WidgetTester tester, _Rig rig, String clip) async {
  await pumpBounded(
    tester,
    'mounting the player screen',
    () => tester.pumpWidget(
      UncontrolledProviderScope(
        container: rig.container,
        child: MaterialApp(
          localizationsDelegates: appLocalizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          builder: toastLayerBuilder,
          home: PlayerScreen(
            mediaId: 'movie-1',
            mediaType: 'movie',
            fileId: 'file-1',
            title: 'The Lantern Field',
            session: _LocalSession(_clip(clip)),
            createPlayer: rig.create,
            createSurfaceController: (player) =>
                HdrVideoController(player, platform: rig.surface),
          ),
        ),
      ),
    ),
  );
  await pumpBounded(
    tester,
    'the first frame after mounting',
    () => tester.pump(),
  );
}

bool _hasVideoTrack(Player p) =>
    p.state.tracks.video.any((t) => t.id != 'auto' && t.id != 'no');

/// The newest player's source opened, its tracks are known, and the screen
/// has checked that its output started.
bool _playing(_Rig rig) {
  if (rig.players.isEmpty) return false;
  final p = rig.last;
  return p.handleValue != null &&
      _hasVideoTrack(p) &&
      _log.contains('awaitVideoOutput ${p.handleValue} end');
}

Future<String> _prop(_TracedPlayer p, String name) =>
    p.native.getProperty(name);

/// [name] once it reads anything but empty: `video-target-params` stays
/// empty until the output has drawn a frame. WARP draws slowly, hence the
/// generous timeout.
Future<String> _settledProp(
  WidgetTester tester,
  _TracedPlayer p,
  String name,
) async {
  await waitFor(
    tester,
    '$name to be set',
    () async => (await _prop(p, name)).isNotEmpty,
    timeout: const Duration(seconds: 10),
  );
  return _prop(p, name);
}

/// How long a case leaves playback on screen for CI's screen capture
/// (ci-player.yml, `test-windows-native`), which saves the composed desktop
/// every 2 seconds: long enough for at least two frames with the video and
/// the Flutter chrome both up.
const _onScreenHold = Duration(seconds: 6);

/// Keeps pumping frames for [_onScreenHold] of wall-clock time, logging the
/// window so the capture's timestamps can be matched to [what].
Future<void> _holdOnScreen(WidgetTester tester, String what) async {
  debugPrint(
    '[windows_surface_test] on screen from ${DateTime.now().toUtc()}: $what',
  );
  final watch = Stopwatch()..start();
  while (watch.elapsed < _onScreenHold) {
    await pumpBounded(
      tester,
      'holding $what on screen',
      () => tester.pump(const Duration(milliseconds: 200)),
    );
  }
  debugPrint(
    '[windows_surface_test] on screen until ${DateTime.now().toUtc()}: $what',
  );
}

/// Unmounts the screen, and returns how long until every player it made was
/// disposed.
Future<Duration> _close(WidgetTester tester, _Rig rig) async {
  final watch = Stopwatch()..start();
  await pumpBounded(
    tester,
    'unmounting the player screen',
    () => tester.pumpWidget(const SizedBox()),
  );
  await waitFor(
    tester,
    'players disposed',
    () => rig.players.every((p) => p.disposed),
    timeout: const Duration(seconds: 15),
  );
  return watch.elapsed;
}

/// The Windows attach options with `gpu-api` replaced by a value mpv
/// refuses. `vo=gpu-next` goes first and is accepted; the refusal stops the
/// plugin's sequence before `vid=auto`.
List<(String, String)> _refusedAttachOptions() => [
  for (final (name, value) in defaultHdrAttachOptions(
    platform: TargetPlatform.windows,
  ))
    name == 'gpu-api' ? (name, 'nonexistent') : (name, value),
];

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  if (Platform.isWindows && _definedFixtures.isNotEmpty) {
    final missing = _missingFixtures();
    if (missing.isNotEmpty) {
      test('Windows surface fixtures', () {
        fail(
          'MYDIA_HDR_FIXTURES is set but these are missing: '
          '${missing.join(', ')}',
        );
      });
      return;
    }
  }
  final skip = _skipReason();
  if (skip != null) {
    test('Windows surface', () {}, skip: skip);
    return;
  }

  setUpAll(() async {
    await ensureTestBootstrap();
    if (_mpvLogDir.isNotEmpty) {
      Directory(_mpvLogDir).createSync(recursive: true);
    }
  });
  setUp(() {
    _log.clear();
    _lastDisplay = null;
  });

  testWidgets('SDR plays through gpu-next on the surface', (tester) async {
    final rig = await _rig();
    await _mount(tester, rig, _sdr);
    await waitFor(tester, 'SDR tracks', () => _playing(rig));
    final p = rig.last;

    final vo = await _prop(p, 'current-vo');
    final api = await _prop(p, 'gpu-api');
    final hwdec = await _prop(p, 'hwdec-current');
    debugPrint(
      '[windows_surface_test] sdr current-vo=$vo gpu-api=$api '
      'hwdec-current=$hwdec; log: $_log',
    );
    expect(_log, contains('awaitVideoOutput ${p.handleValue} = started'));
    expect(vo, 'gpu-next');
    // The playback's path is the surface: no media_kit `Video`, which only
    // the texture path builds.
    expect(find.byType(PlayerVideoSurface), findsOneWidget);
    expect(find.byType(Video), findsNothing);
    expect(await rig.settings.getSurfaceFailedVersion(), isNull);
    // SDR keeps the hint off.
    expect(await _prop(p, 'target-colorspace-hint'), 'no');

    await _holdOnScreen(tester, 'SDR on the surface');
    await _close(tester, rig);
  }, timeout: _caseTimeout);

  testWidgets('HDR10 sets the colorspace hint, and outputs PQ on an HDR '
      'monitor', (tester) async {
    final rig = await _rig();
    await _mount(tester, rig, _hdr10);
    await waitFor(tester, 'HDR10 tracks', () => _playing(rig));
    final p = rig.last;
    expect(await _prop(p, 'current-vo'), 'gpu-next');

    // The binding turns the hint on once mpv knows the source's gamma.
    expect(await _settledProp(tester, p, 'video-params/gamma'), 'pq');
    await waitFor(
      tester,
      'target-colorspace-hint=yes',
      () async => await _prop(p, 'target-colorspace-hint') == 'yes',
      timeout: const Duration(seconds: 5),
    );

    // No report at all fails: without one, an SDR monitor and a plugin
    // that stopped reporting look the same.
    await waitFor(
      tester,
      'a display report',
      () => _lastDisplay != null,
      timeout: const Duration(seconds: 5),
    );
    final display = _lastDisplay!;
    final hdrMonitor = display.edrHeadroom > 1;
    // Gives the output time to rebuild its swapchain for the hint.
    await pumpBounded(
      tester,
      'the display hint to apply',
      () => tester.pump(const Duration(seconds: 2)),
    );
    final gamma = await _settledProp(tester, p, 'video-target-params/gamma');
    final prim = await _prop(p, 'video-target-params/primaries');
    debugPrint(
      '[windows_surface_test] hdr10 screen "${display.screenName}" headroom '
      '${display.edrHeadroom} (potential ${display.potentialHeadroom}); '
      'target gamma=$gamma primaries=$prim',
    );
    if (hdrMonitor) {
      expect(gamma, 'pq');
    } else {
      expect(gamma, isNot('pq'));
    }

    await _holdOnScreen(tester, 'HDR10 on the surface');
    await _close(tester, rig);
  }, timeout: _caseTimeout);

  testWidgets('closing detaches, and the output is gone before disposal', (
    tester,
  ) async {
    final rig = await _rig();
    await _mount(tester, rig, _sdr);
    await waitFor(tester, 'tracks', () => _playing(rig));
    await pumpBounded(
      tester,
      'the first seconds of playback',
      () => tester.pump(const Duration(seconds: 1)),
    );
    final h = rig.last.handleValue;

    final took = await _close(tester, rig);
    debugPrint('[windows_surface_test] close took $took; log: $_log');
    expect(took, lessThan(const Duration(seconds: 5)));
    expect(
      _log,
      containsAllInOrder([
        'detach $h start',
        'detach $h end',
        'dispose $h start',
      ]),
    );
    expect(
      _log,
      contains('dispose $h current-vo='),
      reason: 'the output was gone before disposal, not just timed out',
    );
  }, timeout: _caseTimeout);

  testWidgets('a refused attach option falls back to the texture path', (
    tester,
  ) async {
    final rig = await _rig(
      surface: _RecordingSurface(
        HdrSurfaceChannel(attachOptions: _refusedAttachOptions()),
      ),
    );
    await _mount(tester, rig, _sdr);
    await waitFor(
      tester,
      'texture playback',
      () =>
          rig.players.length >= 2 &&
          _hasVideoTrack(rig.last) &&
          find.byType(Video).evaluate().isNotEmpty,
    );
    final surfacePlayer = rig.players.first;
    final h = surfacePlayer.handleValue;
    debugPrint('[windows_surface_test] refused attach log: $_log');

    expect(find.byType(PlayerVideoSurface), findsNothing);
    expect(surfacePlayer.disposed, isTrue);
    // mpv validates `gpu-api` when it is set, so the plugin's attach should
    // throw at that write. Should this libmpv accept the value instead, the
    // output fails when `vid=auto` creates it. On Windows both fall back and
    // record the failure against the app version.
    final refused = _log.contains('attach $h threw');
    final rejected = _log.contains('awaitVideoOutput $h = failed');
    debugPrint(
      '[windows_surface_test] gpu-api=nonexistent: '
      '${refused ? 'attach refused it' : 'the output failed to start'}',
    );
    expect(refused || rejected, isTrue, reason: 'log: $_log');
    // Written without being awaited, as the screen falls back.
    await waitFor(
      tester,
      'the failure recorded',
      () async => await rig.settings.getSurfaceFailedVersion() == _appVersion,
      timeout: const Duration(seconds: 5),
    );

    await waitFor(
      tester,
      'texture output',
      () async => (await _prop(rig.last, 'current-vo')).isNotEmpty,
    );
    final vo = await _prop(rig.last, 'current-vo');
    debugPrint('[windows_surface_test] fallback current-vo=$vo');
    expect(vo, isNot('gpu-next'));

    await _close(tester, rig);
  }, timeout: _caseTimeout);
}
