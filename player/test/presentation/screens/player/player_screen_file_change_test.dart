// Does a PlayerScreen whose fileId changes under a reused State notice?
//
// go_router 18.0.1 keys a plain GoRoute's page off the route pattern
// (match.dart:231), so /player/episode/A and /player/episode/B share a page
// key, the Navigator updates the route in place, and this State survives the
// navigation. These tests pump that shape directly rather than driving
// go_router, so they assert the State's own behaviour with nothing else in
// the way.

import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/core/cast/cast_content.dart';
import 'package:player/core/cast/cast_target.dart';
import 'package:player/core/p2p/media_proxy_factory.dart';
import 'package:player/core/playback/local_playback_progress.dart';
import 'package:player/core/playback/playback_progress_store.dart';
import 'package:player/core/player/player_exit_guard.dart';
import 'package:player/core/sources/mydia/mydia_source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/domain/models/cast_device.dart';
import 'package:player/domain/models/download.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/presentation/screens/player/player_screen.dart';
import 'package:player/presentation/screens/player/session/mydia_playback_session.dart';
import 'package:player/presentation/screens/player/subtitle_preference.dart';

import '../../../test_utils/mydia_test_source.dart';
import '../../../test_utils/probed_tracks.dart';
import '../../../test_utils/scripted_mydia_transport.dart';
import '../../../test_utils/toast_harness.dart';
import 'player_screen_test_harness.dart';

/// The server's own subtitle track on the one media file below.
const _trackTitle = 'English (Signs & Songs)';

/// The mpv-native track the fake player publishes.
const _mpvSubtitleTrack = SubtitleTrack('1', 'Japanese', 'jpn');

/// The session the route would build for [fileId] of [mediaId].
MydiaPlaybackSession _sessionFor(String fileId, String mediaId) {
  final container = _container!;
  return MydiaPlaybackSession(
    source:
        container.read(mediaSourceProvider(testMydiaSourceId)) as MydiaSource,
    item: ItemRef(
      sourceId: testMydiaSourceId,
      kind: ItemKind.movie,
      externalId: mediaId,
    ),
    fileId: fileId,
    proxy: () => container.read(mediaProxyProvider),
  );
}

/// A media_kit player with no decoder behind it, carrying mpv's own track
/// list and recording what it was asked to show.
class _ProbedPlayer extends PlatformPlayer {
  _ProbedPlayer() : super(configuration: const PlayerConfiguration());

  final _handle = Completer<int>();

  @override
  Future<int> get handle => _handle.future;

  final selectedSubtitleTracks = <SubtitleTrack>[];

  bool opened = false;

  /// Every source URI the screen opened on this player, in order.
  final openedUris = <String>[];

  bool disposed = false;

  /// How many times [dispose] actually ran. The real native platform player
  /// asserts (`AssertionError('[Player] has been disposed')`) on a second
  /// call; this fake does not, so a test that cares about a double dispose
  /// has to count for itself.
  int disposeCallCount = 0;

  /// How many times [play] actually ran, so a test can capture a baseline
  /// and assert it never grows -- i.e. this player was never told to play
  /// again after some later point (a switch superseding its load).
  int playCallCount = 0;

  /// Set by a test that wants to suspend this player's [open] partway
  /// through, the way a slow network open would. `open` sets [openStarted]
  /// synchronously before awaiting it, then waits for it to complete before
  /// doing anything else -- in particular, before [opened] or [openedUris]
  /// reflect anything. Null (the default) makes [open] complete immediately,
  /// as before this field existed.
  Completer<void>? openGate;

  /// Set synchronously at the top of [open], before it awaits [openGate] --
  /// unlike [opened], which [openGate] holds back. A test parking a load
  /// inside [open] polls this to know the parked call has actually been
  /// entered, rather than guessing a duration.
  bool openStarted = false;

  /// When set, [open] throws this instead of completing -- simulating a
  /// decoder rejecting the file, so `_initializePlayer`'s outer catch has
  /// something to actually catch. `_player` is already this player by the
  /// time this throws (`_openPlayerAndStart` assigns it before calling
  /// `open`), which is what lets [disposeGate] hold that catch open.
  Exception? openError;

  /// Set by a test that wants to suspend [dispose] partway through, the way
  /// a slow platform teardown would -- in particular, holding
  /// `_initializePlayer`'s catch block inside its own `await
  /// _disposePlayer()` so a later switch can supersede it before `setState`
  /// runs. Null (the default) makes [dispose] complete immediately.
  Completer<void>? disposeGate;

  @override
  Future<void> open(Playable playable, {bool play = true}) async {
    openStarted = true;
    final gate = openGate;
    if (gate != null) await gate.future;
    final error = openError;
    if (error != null) throw error;
    opened = true;
    if (playable is Media) {
      openedUris.add(playable.uri);
    }
    state = state.copyWith(
      duration: const Duration(seconds: 90),
      position: Duration.zero,
      playing: false,
    );
    durationController.add(state.duration);
    positionController.add(state.position);
    playingController.add(false);
    // `probedTracks` adds the video/audio tracks `awaitRealTracks` (see
    // `tracks_ready.dart`) actually looks at; a subtitle-only `Tracks` never
    // reads as probed and burns the full timeout on every open.
    state = state.copyWith(tracks: probedTracks(subtitle: [_mpvSubtitleTrack]));
    tracksController.add(state.tracks);
  }

  @override
  Future<void> setSubtitleTrack(SubtitleTrack track) async {
    selectedSubtitleTracks.add(track);
  }

  @override
  Future<void> play() async {
    playCallCount++;
    state = state.copyWith(playing: true);
    playingController.add(true);
  }

  @override
  Future<void> pause() async {
    state = state.copyWith(playing: false);
    playingController.add(false);
  }

  @override
  Future<void> seek(Duration position) async {
    state = state.copyWith(position: position);
    positionController.add(position);
  }

  /// Set synchronously at the top of [dispose], before it awaits
  /// [disposeGate] -- unlike [disposed], which the gate holds back. A test
  /// parking a switch's catch block inside [dispose] polls this to know the
  /// parked call has actually been entered, rather than guessing a duration.
  bool disposeStarted = false;

  @override
  // ignore: must_call_super
  Future<void> dispose() async {
    disposeStarted = true;
    final gate = disposeGate;
    if (gate != null) await gate.future;
    disposeCallCount++;
    disposed = true;
    // Deliberately does not call `super.dispose()`: the base implementation
    // closes every controller on this instance, including
    // `positionController`, and `_mount` reuses the same `_ProbedPlayer`
    // across a switch so a test can seek and read back across it. A closed
    // controller makes the *second* `open()` throw
    // ("Cannot add new events after calling close"), which every real
    // platform player avoids simply by being a fresh instance per load (see
    // `_openPlayerAndStart`'s `widget.createPlayer?.call() ?? Player()`).
    // `disposed` is what every test here actually asserts on.
  }
}

/// Holds one download, for [mediaId] only.
class _OneDownload extends FakeDownloadService {
  _OneDownload(this.mediaId, DownloadedMedia item) : super(downloaded: item);

  final String mediaId;

  @override
  DownloadedMedia? getDownloaded(ItemRef ref) =>
      ref.externalId == mediaId ? downloaded : null;
}

/// The scripted responses a direct-play movie load consumes, with distinct
/// per-file preferences so a stale one is observable after a fileId change.
///
/// [onPreference], when it returns non-null, answers the subtitle-preference
/// query in its place; used by tests that need to shape that one response
/// differently from the shared default.
///
/// [onMovieProgress], when it returns non-null, answers `UpdateMovieProgress`
/// in its place -- used to hold one movie id's save back on a `Completer` so
/// a test can park a switch inside it. Answers any movie/file id already:
/// none of the branches below key off the requested id (streaming candidates
/// keys off the file id in the request instead of the fixed movie id these
/// fixtures carry).
///
/// [onMovieDetail], when it returns non-null, answers `MovieDetail` in its
/// place -- used to make one file's detail query fail (or answer something
/// distinct) without touching the other queries every load also makes.
ScriptedMydiaTransport _link({
  Object? Function(ScriptedRequest request)? onPreference,
  Object? Function(ScriptedRequest request)? onMovieProgress,
  Object? Function(ScriptedRequest request)? onMovieDetail,
}) {
  return ScriptedMydiaTransport((request, index) {
    if (request.operation == 'SubtitleContent') {
      return {
        '__typename': 'RootQueryType',
        'subtitleContent': 'WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nhi\n',
      };
    }
    if (request.operation == 'MovieDetail') {
      final hooked = onMovieDetail?.call(request);
      if (hooked != null) return hooked;
      return movieDetailResponse(
        files: [
          mediaFileWithSubtitle(fileId: 'file-a'),
          mediaFileWithSubtitle(fileId: 'file-b'),
        ],
      );
    }
    if (request.operation == 'MovieSubtitlePreference') {
      final hooked = onPreference?.call(request);
      if (hooked != null) return hooked;
      return subtitlePreferenceResponse(
        root: 'movie',
        id: 'movie-1',
        preferences: {
          'file-a': preferredSubtitleObject(
            mode: 'TRACK',
            language: 'eng',
            trackTitle: _trackTitle,
          ),
          'file-b': preferredSubtitleObject(mode: 'TRACK', language: 'jpn'),
        },
      );
    }
    if (request.operation == 'MovieSegments') {
      return movieSegmentsResponse();
    }
    if (request.operation == 'SubtitleTrackSettings') {
      return subtitleTrackSettingsResponse();
    }
    if (request.operation == 'StreamingCandidates') {
      final id = request.variables['id'] as String? ?? 'file-1';
      return streamingCandidatesResponse(
        duration: 5400,
        directPlay: true,
        fileId: id,
      );
    }
    if (request.operation == 'UpdateMovieProgress') {
      final hooked = onMovieProgress?.call(request);
      if (hooked != null) return hooked;
    }
    // The fallback already answers UpdateMovieProgress; tests read those
    // requests back from `link.requests`.
    return <String, dynamic>{
      '__typename': 'RootMutationType',
      'updateMovieProgress': null,
    };
  });
}

ProviderContainer? _container;
var _containerTearDownRegistered = false;

/// Mounts or updates the screen against [link] on [player].
///
/// The first call builds the provider tree. Later calls with a different
/// [fileId] re-pump the same slot, reusing the State the way a same-page-key
/// navigation does.
Future<void> _mount(
  WidgetTester tester,
  ScriptedMydiaTransport link,
  _ProbedPlayer player, {
  required String fileId,
  String mediaId = 'movie-1',
  bool waitForOpen = true,
}) async {
  final firstMount = _container == null;
  _container ??= buildPlayerScreenContainer(
    server: link,
    connectionState: HarnessLink.p2p(serverNodeAddr: 'node-addr'),
    castManager: CapturingCastSessionManager(),
    proxyService: TrackingLocalProxyService(),
  );
  if (!_containerTearDownRegistered) {
    addTearDown(_container!.dispose);
    _containerTearDownRegistered = true;
  }

  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: _container!,
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: toastLayerBuilder,
        home: PlayerScreen(
          mediaId: mediaId,
          mediaType: 'movie',
          fileId: fileId,
          title: 'The Long Aurora',
          session: _sessionFor(fileId, mediaId),
          createPlayer: () => Player(platformPlayer: player),
        ),
      ),
    ),
  );
  await tester.pump();

  if (firstMount && waitForOpen) {
    await pumpUntil(tester, () => player.opened);
    await tester.pump(const Duration(seconds: 1));
  }
}

/// Like [_mount], but builds a fresh platform player from [next] for every
/// `createPlayer` call, so a test can tell one file's player from the next.
Future<void> _mountWithFactory(
  WidgetTester tester,
  ScriptedMydiaTransport link,
  _ProbedPlayer Function() next, {
  required String fileId,
}) async {
  _container ??= buildPlayerScreenContainer(
    server: link,
    connectionState: HarnessLink.p2p(serverNodeAddr: 'node-addr'),
    castManager: CapturingCastSessionManager(),
    proxyService: TrackingLocalProxyService(),
  );
  if (!_containerTearDownRegistered) {
    addTearDown(_container!.dispose);
    _containerTearDownRegistered = true;
  }
  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: _container!,
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: toastLayerBuilder,
        home: PlayerScreen(
          mediaId: 'movie-1',
          mediaType: 'movie',
          fileId: fileId,
          title: 'The Long Aurora',
          session: _sessionFor(fileId, 'movie-1'),
          createPlayer: () => Player(platformPlayer: next()),
        ),
      ),
    ),
  );
  await tester.pump(const Duration(seconds: 1));
}

/// Reads the subtitle-preference fields through the mounted State.
///
/// `@visibleForTesting` getters on `_PlayerScreenState` are the only way to
/// observe these across libraries; the brief's bare `_field` dynamic access
/// cannot reach library-private members in Dart.
({SubtitlePreference? preference, bool appliedForPlayback}) _preferenceStateOf(
  WidgetTester tester,
) {
  final state = tester.state(find.byType(PlayerScreen));
  final binding = state as dynamic;
  return (
    // ignore: avoid_dynamic_calls, private State class cannot be named from here
    preference: binding.subtitlePreferenceForTesting as SubtitlePreference?,
    // ignore: avoid_dynamic_calls, private State class cannot be named from here
    appliedForPlayback: binding.preferenceAppliedForTesting as bool,
  );
}

/// Which file's preference load has finished, or null while still loading.
String? _preferenceLoadedFor(WidgetTester tester) {
  final finder = find.byType(PlayerScreen);
  if (finder.evaluate().isEmpty) return null;
  if (find.byType(CircularProgressIndicator).evaluate().isNotEmpty) {
    return null;
  }
  return tester.widget<PlayerScreen>(finder).fileId;
}

/// The file id in the last source the screen opened on [player].
String? _playingFileId(_ProbedPlayer player) {
  if (player.openedUris.isEmpty) return null;
  final uri = player.openedUris.last;
  return RegExp(r'/direct/([^/]+)/stream').firstMatch(uri)?.group(1);
}

/// Waits for whatever a file switch on a reused State is doing, the way
/// [pumpUntilReal] does.
///
/// A switch re-runs the same real asynchronous I/O the first load does (see
/// `player_screen_test_harness.dart`'s `pumpUntilReal` doc comment), so
/// plain `pumpUntil` -- fake-clock pumps with no real event-loop turn --
/// can leave [condition] stuck forever even though the switch itself is not
/// stuck at all.
Future<void> _pumpUntilSwitched(
  WidgetTester tester,
  bool Function() condition,
) => tester.runAsync(() => pumpUntilReal(tester, condition));

void main() {
  setUp(() {
    _container = null;
    _containerTearDownRegistered = false;
  });

  testWidgets('a changed fileId on a reused State', (tester) async {
    final link = _link();
    final player = _ProbedPlayer();

    await _mount(tester, link, player, fileId: 'file-a');
    await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');

    // Same widget type, same position in the tree, new parameters: exactly
    // what a same-page-key navigation produces.
    await _mount(tester, link, player, fileId: 'file-b');
    await _pumpUntilSwitched(tester, () => _playingFileId(player) == 'file-b');

    final preference = _preferenceStateOf(tester);
    final playing = _playingFileId(player);

    // Verdict first so a preference failure does not hide it.
    expect(playing, 'file-b', reason: 'a reused State must load the new file');

    // file-b carries its own preference in `_link()`'s fixture (Japanese, no
    // track title) -- distinct from file-a's (English, with one) -- so this
    // fails if the old file's preference leaked, not merely if none loaded.
    final loaded = preference.preference;
    expect(
      loaded,
      isA<PreferTrack>(),
      reason: 'file-b must load its own preference',
    );
    expect(
      (loaded as PreferTrack?)?.language,
      'jpn',
      reason: 'the previous file\'s preference must not survive into this one',
    );
    expect(
      preference.appliedForPlayback,
      isTrue,
      reason: 'the one-shot must be re-armed and applied for the new file',
    );
  });

  testWidgets('quitting the app disposes the playing player first', (
    tester,
  ) async {
    // On quit the engine frees media_kit's mpv wakeup callback; a player
    // still alive then crashes on mpv's core thread. The exit request must
    // dispose it, which clears that callback, before the app exits.
    final link = _link();
    final player = _ProbedPlayer();

    await _mount(tester, link, player, fileId: 'file-a');
    await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');
    expect(player.disposed, isFalse);

    final exit = PlayerExitGuard.instance.onExitRequested();
    await _pumpUntilSwitched(tester, () => player.disposed);

    expect(player.disposed, isTrue);
    expect(player.disposeCallCount, 1);
    await tester.runAsync(() => exit);
  });

  testWidgets('quitting just after leaving the player waits for its dispose', (
    tester,
  ) async {
    // Leaving the player starts a dispose that runs on after the screen is
    // gone. A quit in that window must still wait for it.
    final link = _link();
    final player = _ProbedPlayer();

    await _mount(tester, link, player, fileId: 'file-a');
    await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');

    final gate = player.disposeGate = Completer<void>();
    await tester.pumpWidget(const SizedBox());
    await _pumpUntilSwitched(tester, () => player.disposeStarted);

    var answered = false;
    final exit = PlayerExitGuard.instance.onExitRequested().then((r) {
      answered = true;
      return r;
    });
    await tester.runAsync(pumpEventQueue);
    expect(answered, isFalse, reason: 'the dispose is still running');

    gate.complete();
    await tester.runAsync(() => exit);
    expect(player.disposed, isTrue);
  });

  testWidgets('the old player is disposed when the file changes', (
    tester,
  ) async {
    final link = _link();
    final players = <_ProbedPlayer>[];
    // A fresh platform player per `createPlayer` call, so the first file's
    // player can be told apart from the second's.
    _ProbedPlayer next() {
      final p = _ProbedPlayer();
      players.add(p);
      return p;
    }

    await _mountWithFactory(tester, link, next, fileId: 'file-a');
    await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');
    await _mountWithFactory(tester, link, next, fileId: 'file-b');
    await _pumpUntilSwitched(
      tester,
      () => players.length == 2 && players[1].opened,
    );

    expect(
      players.first.disposed,
      isTrue,
      reason: 'the first file\'s player must be torn down',
    );
    expect(players.last.disposed, isFalse);
    expect(_playingFileId(players.last), 'file-b');
  });

  testWidgets(
    'a load parked inside the media player\'s own open() cannot play or '
    'double-dispose after the switch',
    (tester) async {
      // File A's own `player.open()` -- not any GraphQL step ahead of it --
      // is what parks here, so this exercises the checks `_openPlayerAndStart`
      // makes with a `Player` already built and installed into `_player`,
      // distinct from the `prepareHlsEngine` window ahead of player creation
      // (no seam reaches that from a widget test: `prepareHlsEngine` is a
      // no-op `async {}` off the web, see `hls_engine_stub.dart`, so it never
      // actually suspends here regardless of any gate).
      final link = _link();
      final players = <_ProbedPlayer>[];
      final openGate = Completer<void>();

      // Only the first created player (file A's) parks; file B's opens
      // normally, the same shape `_mountWithFactory`'s other callers use to
      // tell one file's player from the next.
      _ProbedPlayer next() {
        final p = _ProbedPlayer();
        if (players.isEmpty) p.openGate = openGate;
        players.add(p);
        return p;
      }

      await _mountWithFactory(tester, link, next, fileId: 'file-a');
      await pumpUntil(
        tester,
        () => players.isNotEmpty && players.first.openStarted,
      );
      expect(
        players.first.opened,
        isFalse,
        reason: 'sanity: file A\'s open must still be parked',
      );

      await _mountWithFactory(tester, link, next, fileId: 'file-b');
      await _pumpUntilSwitched(
        tester,
        () => players.length == 2 && players[1].opened,
      );
      expect(
        _playingFileId(players.last),
        'file-b',
        reason:
            'sanity: the switch must land normally while file A '
            'is still parked',
      );

      final playCallsAtSwitch = players.first.playCallCount;

      // Release file A's parked open and let its now-superseded tail drain.
      openGate.complete();
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 300)),
      );
      await tester.pump();

      expect(
        players.first.disposeCallCount,
        1,
        reason:
            'the superseded load must leave its own player disposed '
            'exactly once -- never twice (media_kit asserts on that) and '
            'never zero times (which is the leak this guards against)',
      );
      expect(
        players.first.playCallCount,
        playCallsAtSwitch,
        reason:
            'the superseded load must never play the player it built '
            'for a file nobody wants anymore',
      );
      expect(
        players.last.disposed,
        isFalse,
        reason: 'the current player must survive the drain untouched',
      );
      expect(_playingFileId(players.last), 'file-b');
    },
  );

  testWidgets('progress for the old file is saved under the old id', (
    tester,
  ) async {
    final link = _link();
    final player = _ProbedPlayer();

    await _mount(tester, link, player, fileId: 'file-a', mediaId: 'movie-1');
    await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');
    await player.seek(const Duration(seconds: 30));
    await tester.pump();

    await _mount(tester, link, player, fileId: 'file-b', mediaId: 'movie-2');
    await _pumpUntilSwitched(tester, () => _playingFileId(player) == 'file-b');

    final saves = link
        .of('UpdateMovieProgress')
        .map((r) => r.variables)
        .toList();
    expect(
      saves.where(
        (v) => v['movieId'] == 'movie-1' && v['positionSeconds'] == 30,
      ),
      isNotEmpty,
      reason: 'the switch must save file A\'s position against movie-1',
    );
    expect(
      saves.where(
        (v) => v['movieId'] == 'movie-2' && v['positionSeconds'] == 30,
      ),
      isEmpty,
      reason: 'file A\'s position must never be written to movie-2',
    );
  });

  testWidgets('the watched flag is re-armed for the new file', (tester) async {
    final link = _link();
    final player = _ProbedPlayer();

    await _mount(tester, link, player, fileId: 'file-a');
    await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');
    // `isWatched` measures against the server-reported duration
    // (`streamingCandidatesResponse`'s 5400s, in the shared `_link()`), not
    // this fake player's own 90s `duration` field: `StreamTimeline.
    // resolveDuration` prefers the server's figure whenever it is known. 4900
    // of 5400s is past the 90% watched threshold.
    await player.seek(const Duration(seconds: 4900));
    await tester.pump();
    final state = tester.state(find.byType(PlayerScreen)) as dynamic;
    expect(
      // ignore: avoid_dynamic_calls, private State class cannot be named from here
      state.watchedInvalidationSentForTesting as bool,
      isTrue,
      reason: 'sanity: file A must have crossed the watched threshold',
    );

    await _mount(tester, link, player, fileId: 'file-b');
    await _pumpUntilSwitched(tester, () => _playingFileId(player) == 'file-b');

    // ignore: avoid_dynamic_calls, private State class cannot be named from here
    expect(state.watchedInvalidationSentForTesting as bool, isFalse);
    // ignore: avoid_dynamic_calls, private State class cannot be named from here
    expect(state.isDownloadedSourceForTesting as bool, isFalse);
  });

  testWidgets('a load for the old file cannot land after the switch', (
    tester,
  ) async {
    // movie-1's preference is held back, which parks file A's whole load:
    // `_fetchProgressAndEpisodes` is awaited before the player is opened.
    final held = Completer<Object>();
    final link = _link(
      onPreference: (request) {
        if (request.variables['id'] != 'movie-1') return null;
        return held.future;
      },
    );
    final player = _ProbedPlayer();

    await _mount(
      tester,
      link,
      player,
      fileId: 'file-a',
      mediaId: 'movie-1',
      waitForOpen: false,
    );
    await tester.pump(const Duration(milliseconds: 200));
    expect(player.openedUris, isEmpty, reason: 'sanity: file A is parked');

    await _mount(tester, link, player, fileId: 'file-b', mediaId: 'movie-2');
    await _pumpUntilSwitched(tester, () => _playingFileId(player) == 'file-b');

    // Release file A's parked load. Its answer carries a file-b entry with a
    // language no other response uses, so a stale write is observable.
    held.complete(
      subtitlePreferenceResponse(
        root: 'movie',
        id: 'movie-1',
        preferences: {
          'file-b': preferredSubtitleObject(mode: 'TRACK', language: 'fre'),
        },
      ),
    );
    // A plain fake-clock pump cannot resume the parked run: releasing the
    // completer only schedules a microtask, and reaching the rest of the
    // load past it depends on real asynchronous I/O the same way the second
    // `_initializePlayer` does (see `_pumpUntilSwitched`).
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 300)),
    );
    await tester.pump();

    expect(
      player.openedUris.where((u) => u.contains('/file-a/')),
      isEmpty,
      reason: 'the superseded load must not go on to open file A',
    );
    expect(_playingFileId(player), 'file-b');
    expect(
      (_preferenceStateOf(tester).preference as PreferTrack?)?.language,
      isNot('fre'),
      reason: 'movie-1\'s late answer must not overwrite file B\'s',
    );
  });

  testWidgets(
    'a second switch while the first still awaits its save never credits '
    'the file in between',
    (tester) async {
      // Holds movie-1's own save back, so the movie-1 -> movie-2 switch parks
      // inside it -- the same shape as the "load cannot land" test above, but
      // for the save step instead of the load step.
      final held = Completer<Object>();
      final link = _link(
        onMovieProgress: (request) {
          if (request.variables['movieId'] != 'movie-1') return null;
          return held.future;
        },
      );
      final player = _ProbedPlayer();

      await _mount(tester, link, player, fileId: 'file-a', mediaId: 'movie-1');
      await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');
      await player.seek(const Duration(seconds: 30));
      await tester.pump();

      // Switch A (movie-1 -> movie-2) starts and parks inside its own save for
      // movie-1 (held above). `_player` must already be detached by the time
      // this returns, or switch B below would read movie-1's still-live player
      // as movie-2's.
      await _mount(tester, link, player, fileId: 'file-b', mediaId: 'movie-2');

      // Switch B (movie-2 -> movie-3) starts immediately, before A resumes.
      await _mount(tester, link, player, fileId: 'file-c', mediaId: 'movie-3');
      await _pumpUntilSwitched(
        tester,
        () => _playingFileId(player) == 'file-c',
      );

      // Release A's held save and let its now-superseded tail drain.
      held.complete(<String, dynamic>{
        '__typename': 'RootMutationType',
        'updateMovieProgress': null,
      });
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 300)),
      );
      await tester.pump();

      final saves = link
          .of('UpdateMovieProgress')
          .map((r) => r.variables)
          .toList();
      expect(
        saves.where(
          (v) => v['movieId'] == 'movie-2' && v['positionSeconds'] == 30,
        ),
        isEmpty,
        reason:
            'movie-1\'s position must never be written under movie-2, '
            'the file it was never actually playing',
      );
      expect(
        _playingFileId(player),
        'file-c',
        reason: 'the most recent switch must win',
      );
      expect(
        player.openedUris.where((u) => u.contains('/file-b/')),
        isEmpty,
        reason:
            'a switch superseded before it reloads must never open the '
            'file it was replacing',
      );
    },
  );

  testWidgets(
    'disposing mid-switch never saves the old file\'s position under the '
    'new id',
    (tester) async {
      // Same hold as above, but this time the screen goes away entirely while
      // parked, instead of a second switch arriving.
      final held = Completer<Object>();
      final link = _link(
        onMovieProgress: (request) {
          if (request.variables['movieId'] != 'movie-1') return null;
          return held.future;
        },
      );
      final player = _ProbedPlayer();

      await _mount(tester, link, player, fileId: 'file-a', mediaId: 'movie-1');
      await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');
      // An odd value nothing else in this test produces, so a stale write is
      // unambiguous.
      await player.seek(const Duration(seconds: 37));
      await tester.pump();

      // The switch (movie-1 -> movie-2) starts and parks inside its own save
      // for movie-1 (held above).
      await _mount(tester, link, player, fileId: 'file-b', mediaId: 'movie-2');

      // The screen is torn down while the switch is still parked.
      await tester.pumpWidget(const SizedBox());

      // Release the held save and let the (now-orphaned) switch drain.
      held.complete(<String, dynamic>{
        '__typename': 'RootMutationType',
        'updateMovieProgress': null,
      });
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 300)),
      );
      await tester.pump();

      final saves = link
          .of('UpdateMovieProgress')
          .map((r) => r.variables)
          .toList();
      expect(
        saves.where(
          (v) => v['movieId'] == 'movie-2' && v['positionSeconds'] == 37,
        ),
        isEmpty,
        reason:
            'dispose() must not find a live player to credit to movie-2, '
            'the file the switch never actually reached',
      );
    },
  );

  testWidgets('a failed detail query for the new file must not surface the old '
      'file\'s resume position or subtitle tracks', (tester) async {
    // File A's detail query answers normally, with its own saved position
    // and subtitle track. File B's answers a plain GraphQL error -- `result
    // .data` comes back null, so `_fetchDetail` never reaches the
    // assignments that would otherwise overwrite what file A left behind.
    var movieDetailCalls = 0;
    final link = _link(
      onMovieDetail: (request) {
        movieDetailCalls++;
        if (movieDetailCalls == 1) {
          return movieDetailResponse(
            positionSeconds: 4200,
            files: [mediaFileWithSubtitle(fileId: 'file-a')],
          );
        }
        return graphqlError('detail unavailable');
      },
    );
    final player = _ProbedPlayer();

    await _mount(tester, link, player, fileId: 'file-a');
    await _pumpUntilSwitched(tester, () => _playingFileId(player) == 'file-a');

    final state = tester.state(find.byType(PlayerScreen)) as dynamic;
    expect(
      // ignore: avoid_dynamic_calls, private State class cannot be named from here
      state.savedPositionSecondsForTesting as int?,
      4200,
      reason: 'sanity: file A carries its own saved position',
    );
    expect(
      // ignore: avoid_dynamic_calls, private State class cannot be named from here
      (state.serverSubtitleTracksForTesting as List<Object?>).isNotEmpty,
      isTrue,
      reason: 'sanity: file A carries its own subtitle track',
    );

    await _mount(tester, link, player, fileId: 'file-b');
    await _pumpUntilSwitched(tester, () => _playingFileId(player) == 'file-b');

    expect(
      // ignore: avoid_dynamic_calls, private State class cannot be named from here
      state.savedPositionSecondsForTesting as int?,
      isNull,
      reason:
          'file A\'s resume position must not survive a failed '
          'detail query for file B',
    );
    expect(
      // ignore: avoid_dynamic_calls, private State class cannot be named from here
      (state.serverSubtitleTracksForTesting as List<Object?>).isEmpty,
      isTrue,
      reason:
          'file A\'s subtitle tracks must not survive a failed detail '
          'query for file B',
    );
  });

  testWidgets(
    'a superseded load must not start a cast for the file it left behind',
    (tester) async {
      final link = _link();
      final player = _ProbedPlayer();
      final castManager = CapturingCastSessionManager();
      final castManagerGate = Completer<void>();
      final castManagerRequested = Completer<void>();

      // Built directly, not through `_mount`'s shared container, so the gate
      // can be threaded onto `castSessionManagerProvider`.
      _container = buildPlayerScreenContainer(
        server: link,
        connectionState: HarnessLink.p2p(serverNodeAddr: 'node-addr'),
        castManager: castManager,
        proxyService: TrackingLocalProxyService(),
        castManagerGate: castManagerGate,
        castManagerRequested: castManagerRequested,
      );
      _containerTearDownRegistered = true;
      addTearDown(_container!.dispose);

      await _mount(tester, link, player, fileId: 'file-a');
      await _pumpUntilSwitched(
        tester,
        () => _playingFileId(player) == 'file-a',
      );

      // Choosing a cast target now means every later load tries to start a
      // cast instead of opening a local player.
      _container!.read(castTargetProvider.notifier).set(testDevice);

      // Switch to file B: its own `_castToTargetIfSet` reaches
      // `castSessionManagerProvider.future` and parks there. Polled for
      // directly (not a fixed pump duration): the same real asynchronous I/O
      // `_pumpUntilSwitched` waits out stands between this mount and file B
      // even reaching that read.
      await _mount(tester, link, player, fileId: 'file-b');
      await tester.runAsync(
        () => pumpUntilReal(tester, () => castManagerRequested.isCompleted),
      );
      expect(
        castManager.capturedRequests,
        isEmpty,
        reason:
            'sanity: file B\'s cast attempt is parked on the gate, '
            'before it ever reaches startCast',
      );

      // Switch again, to file C, while file B's cast attempt is still parked.
      // `castSessionManagerProvider` caches its one Future, so file C's own
      // `_castToTargetIfSet` call reads the same still-pending future and
      // parks on it too (or will, once its own load reaches that point --
      // either way nothing has called startCast yet).
      await _mount(tester, link, player, fileId: 'file-c');
      expect(
        castManager.capturedRequests,
        isEmpty,
        reason:
            'sanity: nothing has started a cast while the gate is '
            'still closed',
      );

      // Release the cast manager. Both parked calls resume from the same
      // future: file B's (superseded) and file C's (current).
      castManagerGate.complete();
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => castManager.capturedRequests.isNotEmpty,
        ),
      );
      await tester.pump();

      expect(
        castManager.capturedRequests.length,
        1,
        reason:
            'the superseded load (file B) must never reach startCast; '
            'only the current load may',
      );
      expect(
        (castManager.capturedRequests.single.content as MydiaCastContent)
            .fileId,
        'file-c',
      );
    },
  );

  testWidgets(
    'a superseded load\'s error must not overwrite the current file\'s '
    'view',
    (tester) async {
      final link = _link();
      final players = <_ProbedPlayer>[];
      final disposeGate = Completer<void>();

      // Only file B's player (the second created) fails to open and parks on
      // dispose; file A's and file C's open normally.
      _ProbedPlayer next() {
        final p = _ProbedPlayer();
        if (players.length == 1) {
          p.openError = Exception('decoder rejected the file');
          p.disposeGate = disposeGate;
        }
        players.add(p);
        return p;
      }

      await _mountWithFactory(tester, link, next, fileId: 'file-a');
      await pumpUntil(tester, () => _preferenceLoadedFor(tester) == 'file-a');

      // Switch to file B: its player opens, throws, and `_initializePlayer`'s
      // catch calls `_disposePlayer()`, which parks on `disposeGate` before it
      // can reach `setState`. Polls for the parked call itself (not a fixed
      // delay): the same real asynchronous I/O `_pumpUntilSwitched` waits out
      // stands between this mount and file B's player even reaching `open()`.
      await _mountWithFactory(tester, link, next, fileId: 'file-b');
      await tester.runAsync(
        () => pumpUntilReal(
          tester,
          () => players.length == 2 && players[1].disposeStarted,
        ),
      );
      expect(
        players[1].disposeStarted,
        isTrue,
        reason: 'sanity: file B\'s catch reached its parked dispose call',
      );
      expect(
        find.text('Failed to load video'),
        findsNothing,
        reason:
            'sanity: file B\'s catch is parked on disposeGate, before '
            'it ever reaches setState',
      );

      // Switch again, to file C, while file B's catch is still parked.
      await _mountWithFactory(tester, link, next, fileId: 'file-c');
      await _pumpUntilSwitched(
        tester,
        () => players.length == 3 && players[2].opened,
      );
      expect(_playingFileId(players.last), 'file-c');

      // Release file B's parked dispose and let its now-superseded catch
      // drain.
      disposeGate.complete();
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 300)),
      );
      await tester.pump();

      expect(
        find.text('Failed to load video'),
        findsNothing,
        reason:
            'file B\'s stale error must not replace file C\'s working '
            'view',
      );
      expect(_playingFileId(players.last), 'file-c');
    },
  );

  group('a downloaded file', () {
    late Directory dir;
    late File file;
    late _OneDownload downloads;

    setUp(() {
      dir = Directory.systemTemp.createTempSync('mydia_file_change_test_');
      file = File('${dir.path}/movie.mkv')..writeAsBytesSync(const [0]);
      addTearDown(() => dir.deleteSync(recursive: true));
    });

    /// Plays downloaded movie-2, after streaming movie-1 on the same State
    /// when [afterStream] is set, leaves at [position] and returns what the
    /// server was told.
    Future<Map<String, dynamic>> leaveAt(
      WidgetTester tester,
      Duration position, {
      required bool afterStream,
      required PlaybackProgressStore store,
    }) async {
      // The server knows the title at 90 minutes, so a length the screen took
      // from it cannot pass for the file's own.
      final link = _link(
        onMovieDetail: (_) =>
            movieDetailResponse(positionSeconds: 12, durationSeconds: 5400),
      );
      final player = _ProbedPlayer();
      _container = buildPlayerScreenContainer(
        server: link,
        connectionState: HarnessLink.p2p(serverNodeAddr: 'node-addr'),
        castManager: CapturingCastSessionManager(),
        proxyService: TrackingLocalProxyService(),
        progressStore: store,
        downloadService: downloads = _OneDownload(
          'movie-2',
          downloadedItem(filePath: file.path, runtimeMinutes: 90),
        ),
      );
      if (afterStream) {
        await _mount(
          tester,
          link,
          player,
          fileId: 'file-a',
          mediaId: 'movie-1',
        );
        await _pumpUntilSwitched(
          tester,
          () => _playingFileId(player) == 'file-a',
        );
      }
      await _mount(tester, link, player, fileId: 'file-b', mediaId: 'movie-2');
      await _pumpUntilSwitched(
        tester,
        () =>
            player.openedUris.lastOrNull?.contains(file.path) == true &&
            _preferenceLoadedFor(tester) == 'file-b',
      );
      await player.seek(position);
      await tester.pumpWidget(const SizedBox());
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)),
      );
      return link
          .of('UpdateMovieProgress')
          .map((r) => r.variables)
          .lastWhere((v) => v['movieId'] == 'movie-2');
    }

    testWidgets('is held from cleanup while open, watched only at its end', (
      tester,
    ) async {
      await leaveAt(
        tester,
        const Duration(seconds: 30),
        afterStream: true,
        store: InMemoryPlaybackProgressStore(),
      );
      expect(downloads.playback, [
        'begin movie-2',
        'opened movie-2',
        'end movie-2',
      ]);

      _container = null;
      _containerTearDownRegistered = false;
      await leaveAt(
        tester,
        const Duration(seconds: 85),
        afterStream: false,
        store: InMemoryPlaybackProgressStore(),
      );
      expect(downloads.playback, [
        'begin movie-2',
        'opened movie-2',
        'watched movie-2',
        'end movie-2',
      ]);
    });

    testWidgets('does not inherit the length of the stream before it', (
      tester,
    ) async {
      final sent = await leaveAt(
        tester,
        const Duration(seconds: 30),
        afterStream: true,
        store: InMemoryPlaybackProgressStore(),
      );
      expect(sent['positionSeconds'], 30);
      expect(sent['durationSeconds'], 90, reason: 'the file is 90 s long');
    });

    testWidgets('is saved with its own length, not the catalog runtime', (
      tester,
    ) async {
      final store = InMemoryPlaybackProgressStore();
      final sent = await leaveAt(
        tester,
        const Duration(seconds: 30),
        afterStream: false,
        store: store,
      );
      expect(sent['durationSeconds'], 90);
      expect(
        store
            .get(
              progressKey(
                const ItemRef(
                  sourceId: testMydiaSourceId,
                  kind: ItemKind.movie,
                  externalId: 'movie-2',
                ),
              ),
            )
            ?.durationSeconds,
        90,
      );
    });
  });

  testWidgets('a cast takes over progress from the paused local player', (
    tester,
  ) async {
    final link = _link();
    final player = _ProbedPlayer();
    final casts = StreamController<CastSession?>();
    addTearDown(casts.close);
    _container = buildPlayerScreenContainer(
      server: link,
      connectionState: HarnessLink.p2p(serverNodeAddr: 'node-addr'),
      castManager: CapturingCastSessionManager(),
      proxyService: TrackingLocalProxyService(),
      castSessionStream: casts.stream,
    );
    casts.add(null);
    await _mount(tester, link, player, fileId: 'file-a');
    await _pumpUntilSwitched(tester, () => _playingFileId(player) == 'file-a');
    await tester.pump(const Duration(seconds: 1));
    await player.seek(const Duration(seconds: 30));

    casts.add(
      const CastSession(
        device: testDevice,
        mediaInfo: CastMediaInfo(
          title: 'The Long Aurora',
          duration: Duration(seconds: 5400),
          position: Duration(seconds: 30),
        ),
        playbackState: CastPlaybackState.playing,
      ),
    );
    await tester.pump();
    await tester.pump();
    List<Object?> positions() => link
        .of('UpdateMovieProgress')
        .map((r) => r.variables['positionSeconds'])
        .toList();
    expect(positions(), [30], reason: 'where the local player left off');

    // A late position event from the paused player must not count either.
    await player.seek(const Duration(seconds: 31));
    await tester.pump(const Duration(minutes: 1));
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 1));
    expect(positions(), [30]);
  });
}
