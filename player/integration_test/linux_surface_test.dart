// The Linux surface path end to end: the real `PlayerScreen`, a real
// media_kit `Player`, media_kit_hdr's real Linux plugin and the app's libmpv rendering gpu-next into
// a colour-managed Wayland subsurface, playing local files.
//
// Run on a Wayland session whose compositor offers `wp_color_management_v1`,
// with a libmpv at the pinned mpv commit (client API 2.7 or newer), and clips
// from `scripts/generate-hdr-fixtures.sh`:
//
//   flutter test integration_test/linux_surface_test.dart -d linux \
//     --dart-define=MYDIA_HDR_FIXTURES=/path/to/fixtures
//
// The fixtures directory defaults to `~/mydia-hdr/fixtures`. Besides the
// generator's `levels_hdr10.mp4`, `levels_hlg.mp4`, `levels_dv81.mp4` and
// `sdr_testsrc.mp4` it needs:
//
// - `jf_1080p_dv_P5.mp4`: Jellyfin's public Dolby Vision profile 5 test clip
//   (the generator cannot author profile 5).
// - `sdr_subs.mkv`: the SDR clip with one English SRT track. In the fixtures
//   directory:
//
//     printf '1\n00:00:00,000 --> 00:00:10,000\nMydia surface subtitle check\n' > subs.srt
//     ffmpeg -i sdr_testsrc.mp4 -i subs.srt -map 0:v -map 1:s -c:v copy \
//       -c:s srt -metadata:s:s:0 language=eng sdr_subs.mkv
//
// The whole file skips anywhere but Linux, and on the default fixtures path
// when a clip is missing. With `MYDIA_HDR_FIXTURES` given, a missing clip
// fails the run instead, naming it: a wrong path must not pass as a skip.
// Every case skips when the plugin's probe says the surface cannot run here
// (X11, Xvfb, a compositor without colour management), so CI's Xvfb run
// cannot use this file; the HDR cases also skip their PQ checks on an output
// in SDR mode. It is not in `all_tests.dart`.
//
// Run with `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL=1` in the environment (debug builds
// only: the plugin's attach then fails before it creates anything), only
// the fallback case runs, and every other case skips.
//
// `MYDIA_SURFACE_TEST_HOLD=<seconds>` pauses each case once its picture is
// up, after printing `[linux_surface_test] PHASE <name>`, so a screen
// capture can be taken from outside.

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
import 'package:player/core/playback/stats/stats_report.dart' show StatsRowId;
import 'package:player/core/settings/stats_overlay_setting.dart';
import 'package:player/core/update/update_provider.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/l10n/locale_aliases.dart';
import 'package:player/presentation/screens/player/player_screen.dart';
import 'package:player/presentation/screens/player/session/playback_session_types.dart';
import 'package:player/presentation/widgets/playback_stats/stats_panel.dart';
import 'package:player/presentation/widgets/video_surface/mydia_subtitle_view.dart';
import 'package:player/presentation/widgets/video_surface/player_video_surface.dart';

import '../test/presentation/screens/player/player_screen_test_harness.dart';
import '../test/presentation/screens/player/session/fake_playback_session.dart';
import '../test/test_utils/mock_auth_storage.dart';
import '../test/test_utils/scripted_mydia_transport.dart';
import '../test/test_utils/toast_harness.dart';
import 'helpers/test_bootstrap.dart';

const _appVersion = '0.0.0-linux-surface-it';

const _definedFixtures = String.fromEnvironment('MYDIA_HDR_FIXTURES');

final _fixtures = _definedFixtures.isNotEmpty
    ? _definedFixtures
    : '${Platform.environment['HOME']}/mydia-hdr/fixtures';

String _clip(String name) => '$_fixtures/$name';

/// When set, every player writes mpv's verbose log to
/// `<dir>/mpv-<handle>.log`.
const _mpvLogDir = String.fromEnvironment('MYDIA_MPV_LOG_DIR');

const _hdr10 = 'levels_hdr10.mp4';
const _hlg = 'levels_hlg.mp4';
const _dv81 = 'levels_dv81.mp4';
const _dv5 = 'jf_1080p_dv_P5.mp4';
const _sdr = 'sdr_testsrc.mp4';
const _subs = 'sdr_subs.mkv';
const _subtitleText = 'Mydia surface subtitle check';

/// Whether the plugin was told to fail every attach (debug builds only).
final _forceFail = (() {
  final v = Platform.environment['MEDIA_KIT_HDR_FORCE_ATTACH_FAIL'] ?? '';
  return v.isNotEmpty && v != '0';
})();

final _hold = Duration(
  seconds:
      int.tryParse(Platform.environment['MYDIA_SURFACE_TEST_HOLD'] ?? '') ?? 0,
);

/// The fixtures that are not where the run looks for them.
List<String> _missingFixtures() => [
  for (final name in [_hdr10, _hlg, _dv81, _dv5, _sdr, _subs])
    if (!File(_clip(name)).existsSync()) _clip(name),
];

/// Why the file cannot run here, or null. Only for the default fixtures
/// path: an explicit one with clips missing fails instead (see `main`).
String? _skipReason() {
  if (!Platform.isLinux) return 'the Wayland surface path is Linux only';
  final missing = _missingFixtures();
  if (missing.isNotEmpty) return 'missing fixture ${missing.first}';
  return null;
}

/// One ordered record of surface calls and player disposals across every
/// player a test creates.
final _log = <String>[];

/// The plugin, with every call logged when it starts, when it returns, and
/// when it throws.
class _RecordingSurface implements HdrSurfacePlatform {
  final _inner = const HdrSurfaceChannel();

  Future<T> _traced<T>(String what, Future<T> Function() call) async {
    _log.add('$what start');
    try {
      return await call();
    } catch (e) {
      _log.add('$what error $e');
      rethrow;
    } finally {
      _log.add('$what end');
    }
  }

  @override
  Future<HdrEligibility> eligibility() => _inner.eligibility();

  @override
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
    List<(String, String)>? options,
  }) => _traced(
    'attach $handle',
    () => _inner.attach(
      handle,
      viewId,
      rect: rect,
      devicePixelRatio: devicePixelRatio,
      options: options,
    ),
  );

  @override
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio) =>
      _inner.setRect(handle, rect, devicePixelRatio);

  @override
  Future<HdrAppliedTarget?> appliedTarget(int handle) =>
      _inner.appliedTarget(handle);

  @override
  Stream<int> get surfaceLost => _inner.surfaceLost;

  @override
  Future<HdrOutputStart> awaitVideoOutput(int handle) =>
      _traced('awaitVideoOutput $handle', () async {
        final start = await _inner.awaitVideoOutput(handle);
        _log.add('awaitVideoOutput $handle ${start.name}');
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
  Stream<HdrDisplayInfo> get display =>
      _inner.display.map((info) => _lastDisplay = info);
}

/// The plugin's latest display report, as the screen received it.
HdrDisplayInfo? _lastDisplay;

/// The plugin's probe, asked once.
Future<HdrEligibility> _eligibility() =>
    _eligibilityProbe ??= hdrSurfaceEligibility().then((e) {
      debugPrint(
        '[linux_surface_test] eligibility eligible=${e.eligible} '
        'reason=${e.reason}',
      );
      return e;
    });
Future<HdrEligibility>? _eligibilityProbe;

/// False, with the test marked skipped, when the surface cannot run here, or
/// when the plugin was told to fail and this case is not the fallback one.
Future<bool> _surfaceRuns({bool forcedFailureCase = false}) async {
  if (_forceFail != forcedFailureCase) {
    markTestSkipped(
      _forceFail
          ? 'MEDIA_KIT_HDR_FORCE_ATTACH_FAIL is set: only the fallback case runs'
          : 'needs MEDIA_KIT_HDR_FORCE_ATTACH_FAIL=1 and a debug build',
    );
    return false;
  }
  final e = await _eligibility();
  if (e.eligible) return true;
  markTestSkipped('the surface cannot run here: reason=${e.reason}');
  return false;
}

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
    // its job.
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

/// What the server would say about each clip's HDR, so the stats HDR row
/// has a format to word.
const _clipHdr = <String, (String, int?)>{
  _hdr10: ('HDR10', null),
  _hlg: ('HLG', null),
  _dv81: ('Dolby Vision', 8),
  _dv5: ('Dolby Vision', 5),
};

class _LocalSession extends FakePlaybackSession {
  _LocalSession(String clip)
    : _hdr = _clipHdr[clip],
      _transport = _LocalTransport(_clip(clip));
  final (String, int?)? _hdr;
  final _LocalTransport _transport;

  @override
  Future<CandidatesFetch> candidates(CandidateScope scope) async => (
    offer: PlaybackOffer(
      fileId: 'part-1',
      candidates: const [
        CandidateStrategy(strategy: 'DIRECT_PLAY', mime: 'video/mp4'),
      ],
      durationSeconds: 12,
      hdrFormat: _hdr?.$1,
      dolbyVisionProfile: _hdr?.$2,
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
  _Rig(this.container, this.settings);
  final ProviderContainer container;
  final SettingsService settings;
  final players = <_TracedPlayer>[];
  final surface = _RecordingSurface();

  _TracedPlayer get last => players.last;

  Player create() {
    final p = _TracedPlayer();
    players.add(p);
    unawaited(
      p.handle.then((h) async {
        p.handleValue = h;
        if (_mpvLogDir.isNotEmpty) {
          await p.native.setProperty('log-file', '$_mpvLogDir/mpv-$h.log');
        }
      }),
    );
    return p;
  }
}

Future<_Rig> _rig() async {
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
  container.read(updateProvider);
  for (
    var i = 0;
    i < 50 && container.read(updateProvider).currentVersion.isEmpty;
    i++
  ) {
    await Future<void>.delayed(const Duration(milliseconds: 20));
  }
  await container.read(statsOverlayEnabledProvider.future);
  await container.read(statsOverlayEnabledProvider.notifier).set(true);
  return _Rig(container, settings);
}

Future<void> _mount(
  WidgetTester tester,
  _Rig rig,
  String clip, {
  String fileId = 'file-1',
}) async {
  await _pump(
    tester,
    'mount',
    () => tester.pumpWidget(
      UncontrolledProviderScope(
        container: rig.container,
        child: MaterialApp(
          // The HDR and Display rows are asserted in English, whatever the
          // host's language.
          locale: const Locale('en'),
          localizationsDelegates: appLocalizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          builder: toastLayerBuilder,
          home: PlayerScreen(
            mediaId: 'movie-1',
            mediaType: 'movie',
            fileId: fileId,
            title: 'The Lantern Field',
            session: _LocalSession(clip),
            createPlayer: rig.create,
            createSurfaceController: (player) =>
                HdrVideoController(player, platform: rig.surface),
          ),
        ),
      ),
    ),
  );
  await _pump(tester, 'first frame');
}

/// One pump, from an event-loop turn of its own, failing with [what] if no
/// frame arrives. The playback E2E's `pumpBounded`
/// (`helpers/playback_rig.dart`, which explains the stall it closes) without
/// that rig's mpv log: under the live binding a pump issued between a
/// skipped frame's beginFrame and drawFrame can leave no frame ever
/// scheduled again, and a zero delay is a timer, which never runs there.
Future<void> _pump(
  WidgetTester tester,
  String what, [
  Future<void> Function()? pump,
]) async {
  await Future<void>.delayed(Duration.zero);
  final stalled = Completer<void>();
  final timer = Timer(const Duration(seconds: 10), stalled.complete);
  try {
    await Future.any([(pump ?? tester.pump)(), stalled.future]);
  } finally {
    timer.cancel();
  }
  if (stalled.isCompleted) {
    fail('no frame within 10s for $what; log: $_log');
  }
}

/// [_pump] after [duration] of real time.
Future<void> _pumpFor(WidgetTester tester, String what, Duration duration) =>
    _pump(tester, what, () => tester.pump(duration));

/// Pumps real frames until [condition] holds; fails after [timeout].
Future<void> _waitFor(
  WidgetTester tester,
  String what,
  FutureOr<bool> Function() condition, {
  Duration timeout = const Duration(seconds: 20),
}) async {
  final deadline = DateTime.now().add(timeout);
  while (!await condition()) {
    if (DateTime.now().isAfter(deadline)) {
      fail('timed out after $timeout waiting for $what; log: $_log');
    }
    await _pumpFor(tester, what, const Duration(milliseconds: 100));
  }
}

/// The newest player's source opened, its tracks are known, and the screen
/// has checked that its output started.
bool _playing(_Rig rig) {
  if (rig.players.isEmpty) return false;
  final p = rig.last;
  return p.handleValue != null &&
      p.state.tracks.video.any((t) => t.id != 'auto' && t.id != 'no') &&
      _log.contains('awaitVideoOutput ${p.handleValue} end');
}

/// Every text drawn in the stats panel's [id] row, or empty when it is
/// absent.
String _rowText(WidgetTester tester, StatsRowId id) => tester
    .widgetList<Text>(
      find.descendant(
        of: find.byKey(StatsPanel.rowKey(id)),
        matching: find.byType(Text),
      ),
    )
    .map((t) => t.data ?? t.textSpan?.toPlainText() ?? '')
    .join(' ');

Future<String> _prop(_TracedPlayer p, String name) =>
    p.native.getProperty(name);

/// [name] once mpv reports it: `video-out-params` stays empty until the
/// filter chain has produced a frame.
Future<String> _settledProp(
  WidgetTester tester,
  _TracedPlayer p,
  String name,
) async {
  await _waitFor(
    tester,
    '$name to be set',
    () async => (await _prop(p, name)).isNotEmpty,
    timeout: const Duration(seconds: 5),
  );
  return _prop(p, name);
}

Future<HdrAppliedTarget?> _target(_Rig rig) =>
    rig.surface.appliedTarget(rig.last.handleValue!);

/// Prints a phase marker and holds the picture for an outside capture, when
/// `MYDIA_SURFACE_TEST_HOLD` asks for it.
Future<void> _phase(WidgetTester tester, String name) async {
  debugPrint('[linux_surface_test] PHASE $name');
  // Frame by frame: the texture path only shows a new video frame when
  // Flutter draws one.
  final until = DateTime.now().add(_hold);
  while (DateTime.now().isBefore(until)) {
    await _pumpFor(tester, 'phase $name', const Duration(milliseconds: 16));
  }
}

/// Unmounts the screen, and returns how long until every player it made was
/// disposed.
Future<Duration> _close(WidgetTester tester, _Rig rig) async {
  final watch = Stopwatch()..start();
  await _pump(tester, 'unmount', () => tester.pumpWidget(const SizedBox()));
  await _waitFor(
    tester,
    'players disposed',
    () => rig.players.every((p) => p.disposed),
    timeout: const Duration(seconds: 15),
  );
  return watch.elapsed;
}

/// The surface path is the one playing: no texture, and no failure recorded.
Future<void> _expectSurfacePath(_Rig rig) async {
  expect(find.byType(Video), findsNothing);
  expect(find.byType(PlayerVideoSurface), findsOneWidget);
  expect(await rig.settings.getSurfaceFailedVersion(), isNull);
  expect(_log.where((e) => e.contains(' error ')), isEmpty);
}

/// Plays [clip], an HDR source, and checks the target the plugin applied:
/// PQ, BT.2020 in mpv's spelling, the output's peak on libplacebo's 203-nit
/// scale, and a tagged surface, on an output in HDR mode. Returns the rig,
/// still playing.
Future<_Rig?> _playHdr(WidgetTester tester, String clip, String label) async {
  final rig = await _rig();
  await _mount(tester, rig, clip);
  await _waitFor(tester, '$label tracks', () => _playing(rig));
  await _pumpFor(tester, '$label playing', const Duration(seconds: 1));
  final p = rig.last;
  final vo = await _prop(p, 'current-vo');
  expect(vo, isNotEmpty, reason: 'the render context is the video output');
  await _expectSurfacePath(rig);

  final display = _lastDisplay;
  debugPrint(
    '[linux_surface_test] $label current-vo=$vo display hdr=${display?.hdr} '
    'transfer=${display?.transfer} primaries=${display?.primaries} '
    'max=${display?.maxLuminance} ref=${display?.referenceLuminance}',
  );
  expect(display, isNotNull, reason: 'the plugin reported the output');
  if (!display!.hdr) {
    markTestSkipped('the output is in SDR mode: no PQ target to check');
    await _close(tester, rig);
    return null;
  }
  // The screen turns the hint on once mpv reports the source's transfer.
  await _waitFor(
    tester,
    '$label PQ target',
    () async => (await _target(rig))?.transfer == 'pq',
    timeout: const Duration(seconds: 5),
  );
  final target = (await _target(rig))!;
  debugPrint(
    '[linux_surface_test] $label applied primaries=${target.primaries} '
    'transfer=${target.transfer} peak=${target.peak} tagged=${target.tagged}',
  );
  expect(target.transfer, 'pq');
  expect(target.primaries, 'bt.2020');
  expect(target.tagged, isTrue);
  expect(target.peak, isNotNull);
  // A whole number: mpv's target-peak is an int option.
  expect(target.peak, target.peak!.roundToDouble());
  expect(target.peak!, inInclusiveRange(10, 10000));
  return rig;
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  if (Platform.isLinux && _definedFixtures.isNotEmpty) {
    final missing = _missingFixtures();
    if (missing.isNotEmpty) {
      test('Linux surface fixtures', () {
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
    test('Linux surface', () {}, skip: skip);
    return;
  }

  setUpAll(ensureTestBootstrap);
  setUp(_log.clear);

  testWidgets('HDR10 plays with a PQ target', (tester) async {
    if (!await _surfaceRuns()) return;
    final rig = await _playHdr(tester, _hdr10, 'hdr10');
    if (rig == null) return;
    // The panel's rows, as the viewer reads them.
    await _pumpFor(tester, 'settle', const Duration(seconds: 2));
    final hdr = _rowText(tester, StatsRowId.hdr);
    final color = _rowText(tester, StatsRowId.color);
    final shown = _rowText(tester, StatsRowId.display);
    debugPrint(
      '[linux_surface_test] stats HDR: $hdr | Color: $color | '
      'Display: $shown',
    );
    expect(hdr, contains('HDR output, PQ'));
    expect(color, contains('bt.2020'));
    expect(color, contains('pq'));
    expect(shown, contains('PQ'));
    await _phase(tester, 'hdr10');
    await _close(tester, rig);
  });

  testWidgets('HLG plays with a PQ target', (tester) async {
    if (!await _surfaceRuns()) return;
    final rig = await _playHdr(tester, _hlg, 'hlg');
    if (rig == null) return;
    await _phase(tester, 'hlg');
    await _close(tester, rig);
  });

  for (final (clip, label) in [(_dv81, 'dv81'), (_dv5, 'dv5')]) {
    testWidgets('$label keeps the RPU through the filter chain', (
      tester,
    ) async {
      if (!await _surfaceRuns()) return;
      final rig = await _playHdr(tester, clip, label);
      if (rig == null) return;
      final matrix = await _settledProp(
        tester,
        rig.last,
        'video-out-params/colormatrix',
      );
      debugPrint('[linux_surface_test] $label out colormatrix=$matrix');
      expect(matrix, 'dolbyvision');
      await _pumpFor(tester, 'settle', const Duration(seconds: 2));
      final hdr = _rowText(tester, StatsRowId.hdr);
      debugPrint('[linux_surface_test] $label stats HDR: $hdr');
      expect(hdr, contains('RPU applied'));
      await _phase(tester, label);
      await _close(tester, rig);
    });
  }

  testWidgets('SDR is not PQ', (tester) async {
    if (!await _surfaceRuns()) return;
    final rig = await _rig();
    await _mount(tester, rig, _sdr);
    await _waitFor(tester, 'SDR tracks', () => _playing(rig));
    await _pumpFor(tester, 'settle', const Duration(seconds: 1));
    expect(await _prop(rig.last, 'current-vo'), isNotEmpty);
    await _expectSurfacePath(rig);
    final target = (await _target(rig))!;
    debugPrint(
      '[linux_surface_test] sdr applied primaries=${target.primaries} '
      'transfer=${target.transfer} peak=${target.peak} tagged=${target.tagged}',
    );
    expect(target.tagged, isFalse);
    expect(target.transfer, 'auto');
    expect(target.primaries, 'auto');
    expect(target.peak, isNull);
    await _phase(tester, 'sdr');
    await _close(tester, rig);
  });

  testWidgets('a text subtitle shows in MydiaSubtitleView', (tester) async {
    if (!await _surfaceRuns()) return;
    final rig = await _rig();
    await _mount(tester, rig, _subs);
    await _waitFor(tester, 'subtitle clip tracks', () => _playing(rig));
    final p = rig.last;
    final track = p.state.tracks.subtitle.firstWhere(
      (t) => t.id != 'auto' && t.id != 'no',
    );
    if (p.state.track.subtitle.id != track.id) {
      await p.setSubtitleTrack(track);
    }
    await _waitFor(
      tester,
      'subtitle text',
      () => find
          .descendant(
            of: find.byType(MydiaSubtitleView),
            matching: find.textContaining(_subtitleText),
          )
          .evaluate()
          .isNotEmpty,
    );
    // Flutter draws a text track; mpv drawing it too would double it.
    expect(await _prop(p, 'sub-visibility'), 'no');
    await _close(tester, rig);
  });

  testWidgets('closing mid-playback detaches first and does not hang', (
    tester,
  ) async {
    if (!await _surfaceRuns()) return;
    final rig = await _rig();
    await _mount(tester, rig, _hdr10);
    await _waitFor(tester, 'tracks', () => _playing(rig));
    await _pumpFor(tester, 'settle', const Duration(seconds: 1));
    final h = rig.last.handleValue;
    // Closing has to interrupt a surface that is really playing.
    expect(_log, contains('awaitVideoOutput $h started'));
    expect(find.byType(PlayerVideoSurface), findsOneWidget);
    expect(await _prop(rig.last, 'current-vo'), isNotEmpty);

    final took = await _close(tester, rig);
    debugPrint('[linux_surface_test] close took $took; log: $_log');
    expect(took, lessThan(const Duration(seconds: 6)));
    expect(tester.takeException(), isNull);
    expect(_log.where((e) => e.contains(' error ')), isEmpty);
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
  });

  testWidgets('the next source detaches the old handle before attaching', (
    tester,
  ) async {
    if (!await _surfaceRuns()) return;
    final rig = await _rig();
    await _mount(tester, rig, _sdr, fileId: 'file-a');
    await _waitFor(tester, 'first source', () => _playing(rig));
    final h1 = rig.last.handleValue;

    await _mount(tester, rig, _hdr10, fileId: 'file-b');
    await _waitFor(
      tester,
      'second source',
      () => rig.players.length == 2 && _playing(rig),
    );
    final second = rig.last;
    final h2 = second.handleValue;
    debugPrint('[linux_surface_test] next source log: $_log');

    expect(h2, isNot(h1));
    expect(
      _log,
      containsAllInOrder([
        'detach $h1 start',
        'detach $h1 end',
        'dispose $h1 start',
        'attach $h2 start',
      ]),
    );
    expect(await _prop(second, 'current-vo'), isNotEmpty);
    if (_lastDisplay?.hdr ?? false) {
      await _waitFor(
        tester,
        'the second source PQ target',
        () async => (await _target(rig))?.transfer == 'pq',
        timeout: const Duration(seconds: 5),
      );
    }

    await _close(tester, rig);
  });

  testWidgets('the escape hatch puts a new playback on the texture path', (
    tester,
  ) async {
    if (!await _surfaceRuns()) return;
    final rig = await _rig();
    await rig.settings.setLegacyVideoOutput(true);
    await _mount(tester, rig, _sdr);
    await _waitFor(
      tester,
      'texture playback',
      () =>
          rig.players.isNotEmpty &&
          rig.last.state.tracks.video.any(
            (t) => t.id != 'auto' && t.id != 'no',
          ) &&
          find.byType(Video).evaluate().isNotEmpty,
    );
    expect(find.byType(PlayerVideoSurface), findsNothing);
    expect(_log.where((e) => e.startsWith('attach')), isEmpty);
    await _waitFor(
      tester,
      'texture output',
      () async => (await _prop(rig.last, 'current-vo')).isNotEmpty,
    );
    await _phase(tester, 'legacy');
    await _close(tester, rig);
  });

  testWidgets('a forced attach failure falls back and records the version', (
    tester,
  ) async {
    if (!await _surfaceRuns(forcedFailureCase: true)) return;
    final rig = await _rig();
    await _mount(tester, rig, _sdr);
    await _waitFor(
      tester,
      'texture fallback',
      () =>
          rig.players.isNotEmpty &&
          find.byType(Video).evaluate().isNotEmpty &&
          rig.last.state.tracks.video.any(
            (t) => t.id != 'auto' && t.id != 'no',
          ),
    );
    debugPrint('[linux_surface_test] forced failure log: $_log');
    // The surface's player is detached and disposed; the texture playback
    // is a new one, with no attach of its own.
    final attempts = _log.where((e) => e.contains(' error '));
    expect(
      attempts.single,
      startsWith('attach ${rig.players.first.handleValue}'),
    );
    expect(attempts.single, contains('attach-failed'));
    expect(rig.players.first.disposed, isTrue);
    expect(find.byType(PlayerVideoSurface), findsNothing);
    await _waitFor(
      tester,
      'the failure record',
      () async => await rig.settings.getSurfaceFailedVersion() == _appVersion,
      timeout: const Duration(seconds: 5),
    );
    await _waitFor(
      tester,
      'texture output',
      () async => (await _prop(rig.last, 'current-vo')).isNotEmpty,
    );
    await _phase(tester, 'forced-failure');
    await _close(tester, rig);
  });
}
