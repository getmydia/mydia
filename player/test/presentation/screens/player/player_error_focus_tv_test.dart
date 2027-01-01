// The reported defect: on a television, no remote press reached Retry on the
// playback error page. Focus stayed on the player's own full-screen node, which
// has nothing beyond its edges for traversal to find, and OK was taken as
// "reveal the OSD" even with Retry focused.
//
// Requires --dart-define=MYDIA_FORCE_TV=true.

import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/presentation/screens/player/player_screen_views.dart';
import 'package:player/presentation/widgets/video_controls/playback_chrome.dart';

import '../../../test_utils/probed_tracks.dart';
import '../../../test_utils/scripted_mydia_transport.dart';
import '../../../test_utils/tv_shell_harness.dart' show tvSkipReason;
import 'player_screen_test_harness.dart';

/// A [PlatformPlayer] that never touches native mpv/web bindings, so the real
/// `PlayerScreen` can be mounted under `flutter test`. Mirrors
/// `player_screen_source_switch_test.dart`'s `_Decoder` — which is private to
/// that file, and this repo's convention is a local fake per file rather than
/// a shared test-only export.
class _FakePlatformPlayer extends PlatformPlayer {
  _FakePlatformPlayer() : super(configuration: const PlayerConfiguration());

  final opened = <Media>[];

  // `VideoController` waits for a native output this test does not render.
  // Keeping the handle unresolved avoids reaching native texture/FFI calls.
  final _handle = Completer<int>();

  @override
  Future<int> get handle => _handle.future;

  @override
  Future<void> open(Playable playable, {bool play = true}) async {
    opened.add(playable as Media);
    state = state.copyWith(
      duration: const Duration(seconds: 90),
      position: Duration.zero,
      playing: play,
    );
    durationController.add(state.duration);
    positionController.add(state.position);
    playingController.add(play);
    // What mpv publishes as soon as it has probed the file. Without this,
    // `awaitRealTracks` (see `tracks_ready.dart`) never sees a real track and
    // every open waits out its full timeout.
    state = state.copyWith(tracks: probedTracks());
    tracksController.add(state.tracks);
  }

  void advanceTo(Duration position) {
    state = state.copyWith(position: position, playing: true);
    positionController.add(position);
  }

  /// What mpv does once it has run out of connection retries: report the
  /// open failure and unload the file.
  void loseSource() {
    errorController.add(
      'Failed to open http://127.0.0.1:12345/direct/f/stream.',
    );
    state = state.copyWith(position: Duration.zero, duration: Duration.zero);
    positionController.add(Duration.zero);
    durationController.add(Duration.zero);
  }

  // The real one waits on [handle], which never completes here, and Retry
  // disposes the failed player before it loads again.
  @override
  // ignore: must_call_super -- super closes the controllers Retry reuses
  Future<void> dispose() async {}

  @override
  Future<void> play() async {
    state = state.copyWith(playing: true);
    playingController.add(true);
  }

  @override
  Future<void> pause() async {
    state = state.copyWith(playing: false);
    playingController.add(false);
  }

  @override
  Future<void> playOrPause() async {
    state = state.copyWith(playing: !state.playing);
    playingController.add(state.playing);
  }

  @override
  Future<void> setVolume(double volume) async {}

  @override
  Future<void> seek(Duration duration) async {
    state = state.copyWith(position: duration);
    positionController.add(duration);
  }
}

/// The node the screen installs on its own `Focus` — the one focus returns to
/// when the OSD hides. It has no debug label, so it is reached through the
/// widget that carries the screen's key handler.
FocusNode _playerSurfaceNode(WidgetTester tester) => tester
    .widget<Focus>(
      find.byWidgetPredicate(
        (w) => w is Focus && w.autofocus && w.onKeyEvent != null,
      ),
    )
    .focusNode!;

/// Mounts the real `PlayerScreen` on a fake platform player and a stubbed
/// transport, and waits until its chrome is in the tree.
///
/// Mirrors `player_screen_source_switch_test.dart`'s setup: p2p because the
/// non-p2p branch resolves a media token from a provider the harness does not
/// override (it never completes under `flutter test`), and a stub that keeps
/// answering so a start/end-session request does not get a candidates payload.
Future<_FakePlatformPlayer> _mountPlayingScreen(WidgetTester tester) async {
  final fake = _FakePlatformPlayer();
  final container = buildPlayerScreenContainer(
    // The pre-play queries now fire concurrently (see `runIsolated`), so an
    // index-keyed dispatch can no longer script them -- dispatch on the
    // operation instead.
    server: ScriptedMydiaTransport((request, index) {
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
        return streamingCandidatesResponse(directPlay: true, duration: 5400);
      }
      final variables = request.variables;
      if (variables.containsKey('strategy')) {
        return startStreamingSessionResponse(
          sessionId: 'sess-$index',
          duration: 5400,
        );
      }
      if (variables.containsKey('sessionId')) {
        return endStreamingSessionResponse();
      }
      return <String, dynamic>{
        '__typename': 'RootMutationType',
        'updateMovieProgress': null,
      };
    }),
    connectionState: HarnessLink.p2p(serverNodeAddr: 'test-node'),
    castManager: CapturingCastSessionManager(),
    proxyService: TrackingLocalProxyService(),
  );
  addTearDown(container.dispose);

  await pumpPlayerScreen(
    tester,
    container,
    createPlayer: () => Player(platformPlayer: fake),
  );
  // `pumpUntil`, not `pumpAndSettle`: the loading spinner never settles.
  await pumpUntil(
    tester,
    () => find.byType(PlaybackChrome).evaluate().isNotEmpty,
  );
  return fake;
}

bool _focusIn(Type button) {
  final context = FocusManager.instance.primaryFocus?.context;
  var found = false;
  context?.visitAncestorElements((e) {
    found = e.widget.runtimeType == button;
    return !found;
  });
  return found;
}

bool get _onRetry => _focusIn(ElevatedButton);
bool get _onGoBack => _focusIn(TextButton);

/// Loses the source twice. The screen reopens it once by itself; the second
/// loss shows the error page with the failed player still loaded.
Future<void> _failToErrorPage(
  WidgetTester tester,
  _FakePlatformPlayer fake,
) async {
  Future<void> advance(List<int> seconds) async {
    for (final second in seconds) {
      fake.advanceTo(Duration(seconds: second));
      await tester.pump();
    }
  }

  await advance([60, 75]);
  fake.loseSource();
  await tester.pump();
  await pumpUntil(tester, () => fake.opened.length == 2);
  await advance([76, 77]);
  await tester.runAsync(() => Future<void>.delayed(Duration.zero));
  await tester.pump();
  fake.loseSource();
  await tester.pump();
  await tester.pump();
  expect(find.byType(PlayerErrorView), findsOneWidget);
  await tester.pump();
}

/// Unmounts the screen and lets its timers run out.
Future<void> _unmount(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump(const Duration(seconds: 1));
}

Future<void> _press(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyEvent(key);
  await tester.pump();
}

void main() {
  group('error page focus (requires MYDIA_FORCE_TV=true)', () {
    testWidgets('lands on Retry, and the arrows walk its buttons', (
      tester,
    ) async {
      final fake = await _mountPlayingScreen(tester);
      await _failToErrorPage(tester, fake);

      expect(_onRetry, isTrue);
      await _press(tester, LogicalKeyboardKey.arrowDown);
      expect(_onGoBack, isTrue);
      await _press(tester, LogicalKeyboardKey.arrowUp);
      expect(_onRetry, isTrue);
      await _unmount(tester);
    });

    testWidgets('OK presses Retry with the failed player still loaded', (
      tester,
    ) async {
      final fake = await _mountPlayingScreen(tester);
      await _failToErrorPage(tester, fake);
      final opens = fake.opened.length;

      await _press(tester, LogicalKeyboardKey.select);
      // Tearing the failed player down takes real event-loop turns.
      for (var i = 0; i < 50 && fake.opened.length == opens; i++) {
        await tester.runAsync(() => Future<void>.delayed(Duration.zero));
        await tester.pump(const Duration(milliseconds: 20));
      }

      expect(find.byType(PlayerErrorView), findsNothing);
      expect(fake.opened.length, greaterThan(opens));
      // Back on the player, where the next press can reveal the OSD.
      await pumpUntil(
        tester,
        () => find.byType(PlaybackChrome).evaluate().isNotEmpty,
      );
      expect(find.byType(PlaybackChrome), findsOneWidget);
      expect(_playerSurfaceNode(tester).hasPrimaryFocus, isTrue);
      await _unmount(tester);
    });

    testWidgets('an error behind a dialog leaves the dialog focused, and the '
        'next press after it closes goes to Retry', (tester) async {
      final fake = await _mountPlayingScreen(tester);
      final context = tester.element(find.byType(PlaybackChrome));
      unawaited(
        showDialog<void>(
          context: context,
          builder: (context) => Center(
            child: FilledButton(
              autofocus: true,
              onPressed: () => Navigator.of(context).pop(),
              child: const Text('Close'),
            ),
          ),
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(_focusIn(FilledButton), isTrue);

      await _failToErrorPage(tester, fake);
      expect(_focusIn(FilledButton), isTrue);

      await _press(tester, LogicalKeyboardKey.select);
      await tester.pump(const Duration(milliseconds: 300));
      await tester.pump();
      await _press(tester, LogicalKeyboardKey.arrowDown);
      expect(_onRetry, isTrue);
      await _unmount(tester);
    });
  }, skip: tvSkipReason);
}
