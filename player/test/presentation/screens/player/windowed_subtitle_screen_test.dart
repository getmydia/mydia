// An embedded text subtitle track picked while streaming: the cues around the
// position show first, and the whole track replaces them when the server has
// it.
//
// The session files are answered through `PlayerScreen.debugSubtitleGet`, and
// what the viewer would see is read from the tracks handed to the player.

import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/remote/remote_control_intent.dart';
import 'package:player/core/remote/remote_target_controller.dart';
import 'package:player/domain/models/subtitle_candidate.dart';
import 'package:player/domain/models/subtitle_track.dart' as app_models;
import 'package:player/presentation/screens/player/player_screen.dart';
import 'package:player/presentation/widgets/subtitle_track_selector.dart';
import 'package:player/presentation/widgets/video_controls/panel_controls.dart';

import '../../../test_utils/in_memory_subtitle_prefs.dart';
import '../../../test_utils/mock_network_images.dart';
import '../../../test_utils/probed_player.dart';
import '../../../test_utils/scripted_mydia_transport.dart';
import 'player_screen_test_harness.dart';

const _window = 'WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nwindow\n';
const _full = 'WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nfull\n';
const _graphql = 'WEBVTT\n\n00:00:01.000 --> 00:00:02.000\ngraphql\n';

typedef _Answer = ({int status, String body});

const _Answer _missing = (status: 404, body: '');
const _Answer _pending = (status: 503, body: '');

/// The session files of one server: `subs_<track>.at_<seconds>.vtt` and
/// `subs_<track>.full.vtt`.
class _SessionFiles {
  /// Every request as `<session>/<name>`, in order.
  final requests = <String>[];

  Iterable<String> get windows => requests.where((r) => r.contains('.at_'));

  FutureOr<_Answer> Function(String request) onWindow = (_) =>
      (status: 200, body: _window);
  FutureOr<_Answer> Function(String request) onFull = (_) => _pending;

  Future<_Answer> get(Uri url, Map<String, String> headers) async {
    final request = url.pathSegments.skip(url.pathSegments.length - 2);
    final name = request.join('/');
    requests.add(name);
    return name.endsWith('.full.vtt') ? onFull(name) : onWindow(name);
  }
}

Map<String, dynamic> _file(String fileId, {String trackId = '3'}) {
  Map<String, dynamic> file(String id, String language, String title) =>
      mediaFileWithSubtitle(
        fileId: fileId,
        trackId: id,
        language: language,
        title: title,
        url: null,
        embedded: true,
      );
  final first = file(trackId, 'eng', 'English');
  final second = file('4', 'fra', 'French');
  return {
    ...first,
    'subtitles': [
      ...first['subtitles'] as List<Object?>,
      ...second['subtitles'] as List<Object?>,
    ],
  };
}

ScriptedMydiaTransport _link({
  int startPosition = 0,
  bool withPreference = false,
  String secondFileTrackId = '7',
  Completer<void>? holdContent,
}) => ScriptedMydiaTransport((request, index) {
  switch (request.operation) {
    case 'SubtitleContent':
      const content = {
        '__typename': 'RootQueryType',
        'subtitleContent': _graphql,
      };
      return holdContent?.future.then((_) => content) ?? content;
    case 'MovieDetail':
      return movieDetailResponse(
        files: [
          _file('file-1'),
          _file('file-2', trackId: secondFileTrackId),
        ],
      );
    case 'MovieSubtitlePreference':
      return subtitlePreferenceResponse(
        preferences: {
          'file-1': withPreference
              ? preferredSubtitleObject(mode: 'TRACK', language: 'eng')
              : null,
          'file-2': null,
        },
      );
    case 'MovieSegments':
      return movieSegmentsResponse();
    case 'SubtitleTrackSettings':
      return subtitleTrackSettingsResponse();
    case 'StreamingCandidates':
      return streamingCandidatesResponse(duration: 5400);
    case 'DownloadSubtitle':
      return {
        '__typename': 'RootMutationType',
        'downloadSubtitle': {
          '__typename': 'SubtitleTrack',
          'trackId': 'downloaded-1',
          'language': 'deu',
          'title': 'German',
          'format': 'srt',
          'embedded': false,
          'deliverable': true,
          'forced': false,
          'hearingImpaired': false,
        },
      };
  }
  final variables = request.variables;
  if (variables.containsKey('strategy')) {
    return startStreamingSessionResponse(
      sessionId: 'sess-$index',
      startPosition: variables['startPosition'] as int? ?? startPosition,
      duration: 5400,
    );
  }
  if (variables.containsKey('sessionId')) return endStreamingSessionResponse();
  return <String, dynamic>{
    '__typename': 'RootMutationType',
    'updateMovieProgress': null,
  };
});

/// A mounted player screen streaming one file, and what the test drives.
class _Rig {
  _Rig(this.tester, {ScriptedMydiaTransport? link}) : link = link ?? _link() {
    PlayerScreen.debugSubtitleGet = files.get;
    container = buildPlayerScreenContainer(
      server: this.link,
      connectionState: HarnessLink.p2p(serverNodeAddr: 'node-addr'),
      castManager: CapturingCastSessionManager(),
      proxyService: TrackingLocalProxyService(),
    );
    addTearDown(container.dispose);
  }

  final WidgetTester tester;
  final ScriptedMydiaTransport link;
  final files = _SessionFiles();
  late final ProviderContainer container;

  /// One per file opened, the last one playing.
  final players = <ProbedPlayer>[];
  ProbedPlayer get player => players.last;

  /// The bodies handed to the player now playing, `no` for Off.
  List<String> get shown => [
    for (final track in player.selectedSubtitleTracks) track.id,
  ];

  int get contentRequests => link.of('SubtitleContent').length;
  int get preferenceWrites => link.of('SetSubtitlePreference').length;

  Future<void> mount({String fileId = 'file-1'}) async {
    final opens = players.length;
    await pumpPlayerScreen(
      tester,
      container,
      fileId: fileId,
      createPlayer: () {
        players.add(ProbedPlayer());
        return Player(platformPlayer: player);
      },
    );
    bool playing() => players.length > opens && player.state.playing;
    // Leaving a file before this one completes partly outside the test's
    // clock.
    for (var i = 0; i < 100 && !playing(); i++) {
      await tester.runAsync(() => Future<void>.delayed(Duration.zero));
      await tester.pump(const Duration(milliseconds: 20));
    }
    expect(playing(), isTrue);
    await tester.pump(const Duration(seconds: 1));
  }

  /// Picks as the remote control does. Null is Off.
  Future<void> pick(String? trackId) async {
    container
        .read(remoteTargetControllerProvider)
        .submit(
          TrackSelectionIntent(kind: TrackKind.subtitle, trackId: trackId),
        );
    await tester.pump();
  }

  Future<void> pickAndShowWindow([String trackId = '3']) async {
    await pick(trackId);
    await pumpUntil(tester, () => shown.isNotEmpty);
    expect(shown, [_window]);
  }

  /// Lets every poll and every wait of the loader run several times over.
  Future<void> settle() async {
    for (var i = 0; i < 60; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
  }

  Future<SubtitleTrackSelectorSheet> openSheet() async {
    // The controls hide themselves while the test waits.
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: const Offset(200, 200));
    await mouse.moveTo(const Offset(240, 240));
    await tester.pump(const Duration(milliseconds: 500));
    await mouse.removePointer();
    await tester.tap(find.byKey(SecondaryCluster.subtitlesKey));
    await pumpUntil(
      tester,
      () => find.byType(SubtitleTrackSelectorSheet).evaluate().isNotEmpty,
    );
    return tester.widget(find.byType(SubtitleTrackSelectorSheet));
  }

  /// Nudges the delay by [deltaMs] and saves it, on the sheet.
  Future<void> saveDelay(int deltaMs) async {
    final sheet = await openSheet();
    await sheet.onNudgeSubtitleDelay(deltaMs);
    await sheet.onSaveSubtitleDelay();
    await closeSheet();
  }

  Future<void> closeSheet() async {
    Navigator.of(tester.element(find.byType(SubtitleTrackSelectorSheet))).pop();
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
  }

  /// Unmounts, then outlasts the loader's last tick.
  Future<void> unmount() async {
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 1));
  }
}

void _test(
  String description,
  Future<void> Function(_Rig rig) body, {
  ScriptedMydiaTransport Function()? link,
}) {
  testWidgets(description, (tester) async {
    await mockHttpResponse(() async {
      final rig = _Rig(tester, link: link?.call());
      await body(rig);
      await rig.unmount();
    }, responseBody: 'a.ts\nb.ts\nc.ts\n'.codeUnits);
  });
}

void main() {
  useInMemorySubtitlePrefs();
  tearDown(() => PlayerScreen.debugSubtitleGet = null);

  _test('shows the window, then the full track', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    expect(rig.files.windows.single, endsWith('/subs_3.at_0.vtt'));

    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.settle();

    expect(rig.shown, [_window, _full]);
    expect(rig.contentRequests, 0);
  });

  _test('a remembered track shows its window without a pick', (rig) async {
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.mount();
    await rig.settle();

    expect(rig.shown, [_window, _full]);
    expect(rig.contentRequests, 0);
  }, link: () => _link(withPreference: true));

  _test('asks for the window at the real position', (rig) async {
    await rig.mount();
    await rig.player.seek(const Duration(seconds: 12));
    await rig.pickAndShowWindow();

    expect(rig.files.windows.single, endsWith('/subs_3.at_612.vtt'));
  }, link: () => _link(startPosition: 600));

  _test('leaving a window shows the one at the new position', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    const next = 'WEBVTT\n\n00:01:31.000 --> 00:01:32.000\nnext\n';
    rig.files.onWindow = (_) => (status: 200, body: next);

    await rig.player.seek(const Duration(seconds: 91));
    await rig.settle();

    expect(rig.shown, [_window, next]);
    expect(rig.files.windows.last, endsWith('/subs_3.at_91.vtt'));
  });

  _test('an older server uses SubtitleContent', (rig) async {
    rig.files.onWindow = (_) => _missing;
    rig.files.onFull = (_) => _missing;
    await rig.mount();

    await rig.pick('3');
    await rig.settle();

    expect(rig.shown, [_graphql]);
    expect(rig.contentRequests, 1);
    expect(rig.files.requests, hasLength(1), reason: 'and nothing polls');
  });

  _test('a window that cannot be applied uses SubtitleContent', (rig) async {
    await rig.mount();
    rig.player.failSubtitleTracks = 1;

    await rig.pick('3');
    await rig.settle();

    expect(rig.shown, [_window, _graphql]);
    expect(rig.contentRequests, 1);
    expect(rig.files.requests, hasLength(1), reason: 'and nothing polls');
  });

  _test('the swap keeps the nudge and stores no preference', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    await pumpUntil(rig.tester, () => rig.preferenceWrites > 0);
    expect(rig.preferenceWrites, 1);

    final sheet = await rig.openSheet();
    await sheet.onNudgeSubtitleDelay(250);
    expect(sheet.subtitleDelayMs.value, 250);

    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.settle();

    expect(rig.shown, [_window, _full]);
    expect(sheet.subtitleDelayMs.value, 250);
    expect(rig.player.subtitleDelays.last, 250);
    expect(rig.preferenceWrites, 1);
    await rig.closeSheet();
  });

  // The server shifts every body it sends by the offset stored at that time,
  // so what mpv still has to add depends on when the body was asked for.
  group('a delay saved', () {
    _test('while the full body waits for a cue to end stays', (rig) async {
      await rig.mount();
      await rig.pickAndShowWindow();
      rig.player.showCue('Mind the kettle.');
      rig.files.onFull = (_) => (status: 200, body: _full);
      await rig.settle();

      await rig.saveDelay(250);
      expect(rig.player.subtitleDelays.last, 250);
      rig.player.showCue('');
      await rig.settle();

      expect(rig.shown, [_window, _full]);
      expect(rig.player.subtitleDelays.last, 250);
    });

    _test('while the full body waits behind a window stays', (rig) async {
      const next = 'WEBVTT\n\n00:01:31.000 --> 00:01:32.000\nnext\n';
      await rig.mount();
      await rig.pickAndShowWindow();
      rig.player.showCue('Mind the kettle.');
      rig.files.onWindow = (_) => (status: 200, body: next);
      await rig.player.seek(const Duration(seconds: 91));
      await rig.settle();
      rig.files.onFull = (_) => (status: 200, body: _full);
      await rig.settle();

      await rig.saveDelay(250);
      rig.player.showCue('');
      await rig.settle();

      expect(rig.shown, [_window, next, _full]);
      expect(rig.player.subtitleDelays.last, 250);
    });

    // That body may carry either offset, so it is asked for again.
    _test('while the full body is on its way is in the next one', (rig) async {
      const shifted = 'WEBVTT\n\n00:00:01.250 --> 00:00:02.250\nshifted\n';
      await rig.mount();
      await rig.pickAndShowWindow();
      final held = Completer<_Answer>();
      rig.files.onFull = (_) => held.future;
      await rig.settle();

      await rig.saveDelay(250);
      expect(rig.player.subtitleDelays.last, 250);
      rig.files.onFull = (_) => (status: 200, body: shifted);
      held.complete((status: 200, body: _full));
      await rig.settle();

      expect(rig.shown, [_window, shifted]);
      expect(rig.player.subtitleDelays.last, 0);
    });

    _test('before the full body is asked for is in that body', (rig) async {
      await rig.mount();
      await rig.pickAndShowWindow();
      await rig.saveDelay(250);
      expect(rig.player.subtitleDelays.last, 250);

      rig.files.onFull = (_) => (status: 200, body: _full);
      await rig.settle();

      expect(rig.shown, [_window, _full]);
      expect(rig.player.subtitleDelays.last, 0);
    });

    _test('stays when a cached full body is picked again', (rig) async {
      rig.files.onFull = (_) => (status: 200, body: _full);
      await rig.mount();
      await rig.pickAndShowWindow();
      await rig.settle();
      await rig.saveDelay(250);

      await rig.pick(null);
      await rig.pick('3');
      await rig.settle();

      expect(rig.shown, [_window, _full, 'no', _full]);
      expect(rig.player.subtitleDelays.last, 250);
    });

    _test('stays when a cached SubtitleContent body is picked again', (
      rig,
    ) async {
      rig.files.onWindow = (_) => _missing;
      await rig.mount();
      await rig.pick('3');
      await rig.settle();
      await rig.saveDelay(250);

      await rig.pick(null);
      await rig.pick('3');
      await rig.settle();

      expect(rig.shown, [_graphql, 'no', _graphql]);
      expect(rig.contentRequests, 1);
      expect(rig.player.subtitleDelays.last, 250);
    });
  });

  _test('a full body that did not take can be picked again', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    rig.files.onFull = (_) => (status: 200, body: _full);
    rig.player.failSubtitleTracks = 1;
    await rig.settle();
    expect(rig.shown, [_window, _full]);

    final sheet = await rig.openSheet();
    expect(sheet.currentTrack?.id, '3');
    await rig.tester.pump(const Duration(milliseconds: 400));
    await rig.tester.tap(
      find.descendant(
        of: find.byType(SubtitleTrackSelectorSheet),
        matching: find.text('English').first,
      ),
    );
    await rig.settle();

    expect(rig.shown, [_window, _full, _full]);
  });

  _test('Off during the poll applies nothing more', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();

    await rig.pick(null);
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.settle();

    expect(rig.shown, [_window, 'no']);
  });

  _test('a second pick during the poll applies nothing more of the first', (
    rig,
  ) async {
    const second = 'WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nsecond\n';
    await rig.mount();
    await rig.pickAndShowWindow();
    // The first track's full body is asked for and answered late.
    final late = Completer<_Answer>();
    rig.files.onFull = (name) =>
        name.contains('subs_3') ? late.future : _pending;
    await pumpUntil(
      rig.tester,
      () => rig.files.requests.last.endsWith('subs_3.full.vtt'),
    );
    rig.files.onWindow = (_) => (status: 200, body: second);

    await rig.pick('4');
    late.complete((status: 200, body: _full));
    await rig.settle();

    expect(rig.shown, [_window, second]);
  });

  _test('a pick does not wait for the one it replaces', (rig) async {
    await rig.mount();
    final held = Completer<_Answer>();
    rig.files.onWindow = (name) =>
        name.contains('subs_3') ? held.future : (status: 200, body: _window);

    await rig.pick('3');
    await rig.pick('4');
    await rig.tester.pump();
    expect(rig.shown, [_window]);

    held.complete((status: 200, body: 'WEBVTT\n\nlate'));
    await rig.settle();
    expect(rig.shown, [_window]);
  });

  _test('a source switch ends the old poll and follows the new session', (
    rig,
  ) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    final oldSession = rig.files.requests.first.split('/').first;
    final held = Completer<_Answer>();
    rig.files.onFull = (name) =>
        name.startsWith(oldSession) ? held.future : _pending;
    await rig.settle();
    const next = 'WEBVTT\n\n00:10:01.000 --> 00:10:02.000\nnext\n';
    rig.files.onWindow = (_) => (status: 200, body: next);

    // Past the transcoded window, so the seek starts a new session.
    final binding =
        rig.tester.state(find.byType(PlayerScreen)) as RemotePlayerBinding;
    unawaited(binding.seek(const Duration(seconds: 600)));
    await pumpUntil(rig.tester, () => rig.player.openedMedia.length == 2);
    await rig.player.seek(const Duration(seconds: 1));
    await rig.tester.pump();
    await rig.player.seek(const Duration(seconds: 2));
    await rig.tester.pump();
    await rig.tester.runAsync(() => Future<void>.delayed(Duration.zero));
    await rig.settle();
    held.complete((status: 200, body: _full));
    await rig.settle();

    expect(rig.shown, [_window, next], reason: 'nothing of the old session');
    expect(
      rig.files.requests.last,
      allOf(isNot(startsWith(oldSession)), endsWith('subs_3.full.vtt')),
    );
  });

  _test('another file ends the poll of the one before', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();

    await rig.mount(fileId: 'file-2');
    expect(rig.players, hasLength(2));
    final asked = rig.files.requests.length;
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.settle();

    expect(rig.shown, isEmpty);
    expect(rig.files.requests, hasLength(asked));
  });

  _test('a track of another file is not shown the body of the one with its '
      'number', (rig) async {
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.mount();
    await rig.pickAndShowWindow();
    await rig.settle();
    expect(rig.shown, [_window, _full]);

    const other = 'WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nother file\n';
    rig.files.onFull = (_) => (status: 200, body: other);
    await rig.mount(fileId: 'file-2');
    await rig.pick('3');
    await rig.settle();

    expect(rig.shown, [_window, other]);
  }, link: () => _link(secondFileTrackId: '3'));

  // Made inside the test, whose clock its listeners then run on.
  late Completer<void> content;
  _test(
    'a body that arrives after its file was left is not used',
    (rig) async {
      rig.files.onWindow = (_) => _missing;
      await rig.mount();
      await rig.pick('3');
      await pumpUntil(rig.tester, () => rig.contentRequests == 1);

      await rig.mount(fileId: 'file-2');
      content.complete();
      await rig.settle();
      expect(rig.shown, isEmpty);
      expect(find.textContaining('Could not load'), findsNothing);

      rig.files.onWindow = (_) => (status: 200, body: _window);
      await rig.pickAndShowWindow();
    },
    link: () =>
        _link(secondFileTrackId: '3', holdContent: content = Completer()),
  );

  _test('a track-list revision keeps the pick selected while a window shows', (
    rig,
  ) async {
    await rig.mount();
    await rig.pickAndShowWindow();

    // A subtitle downloaded while its sheet closes: the offered list changes
    // and the pick does not.
    final sheet = await rig.openSheet();
    expect(sheet.currentTrack?.id, '3');
    final app_models.SubtitleTrack added = await sheet.onDownload(
      const SubtitleCandidate(
        token: 'token',
        language: 'de',
        format: 'srt',
        hearingImpaired: false,
        hashMatch: false,
        score: 1,
        providerName: 'Provider',
      ),
    );
    await rig.closeSheet();

    final revised = await rig.openSheet();
    expect(revised.tracks, contains(added));
    expect(revised.currentTrack?.id, '3');
    await rig.closeSheet();
  });

  _test('picking the track again after the full body arrived makes no '
      'request', (rig) async {
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.mount();
    await rig.pickAndShowWindow();
    await rig.settle();
    await rig.pick(null);
    await rig.tester.pump();
    final asked = rig.files.requests.length;

    await rig.pick('3');
    await rig.settle();

    expect(rig.shown, [_window, _full, 'no', _full]);
    expect(rig.files.requests, hasLength(asked));
    expect(rig.contentRequests, 0);
  });

  _test('a swap waits for the cue on screen to end', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    rig.player.showCue('Mind the kettle.');
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.settle();
    expect(rig.files.requests.last, endsWith('.full.vtt'));
    expect(rig.shown, [_window]);

    rig.player.showCue('');
    await rig.settle();
    expect(rig.shown, [_window, _full]);
  });

  _test('Off while a swap waits applies nothing', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    rig.player.showCue('Mind the kettle.');
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.settle();

    await rig.pick(null);
    rig.player.showCue('');
    await rig.settle();

    expect(rig.shown, [_window, 'no']);
  });

  _test('the first window of a pick does not wait for the cue on screen', (
    rig,
  ) async {
    await rig.mount();
    rig.player.showCue('Mind the kettle.');
    await rig.pickAndShowWindow();
  });

  _test('leaving while a swap waits applies nothing', (rig) async {
    await rig.mount();
    await rig.pickAndShowWindow();
    rig.player.showCue('Mind the kettle.');
    rig.files.onFull = (_) => (status: 200, body: _full);
    await rig.settle();

    await rig.unmount();
    expect(rig.shown, [_window]);
  });
}
