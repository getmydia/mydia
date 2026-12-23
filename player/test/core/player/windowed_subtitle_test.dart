import 'dart:async';
import 'dart:convert';

import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:player/core/playback/stream_urls.dart';
import 'package:player/core/player/windowed_subtitle.dart';
import 'package:player/domain/models/subtitle_track.dart';

typedef _Answer = ({int status, String body});

const _pending = (status: 503, body: '');
const _missing = (status: 404, body: '');
const _full = 'subs_7.full.vtt';

/// A server, a clock that moves only when the loader waits, and the player's
/// position, all scripted by the test.
class _Rig {
  _Rig({this.position = Duration.zero}) {
    loader = WindowedSubtitleLoader(
      trackId: '7',
      sessionFile: (name) => hasSession
          ? ResolvedSource(url: 'http://127.0.0.1:1/$name', headers: const {})
          : null,
      position: () => position,
      cancelled: () => cancelled,
      storedOffset: () => offset,
      offsetRevision: () => revision,
      get: (url, headers) async {
        final name = url.pathSegments.last;
        requests.add((name: name, at: clock));
        return name == _full ? onFull() : onWindowRequest(name);
      },
      wait: (delay) async {
        // Answers that are ready arrive before the clock moves on.
        await Future<void>.delayed(Duration.zero);
        clock += delay;
        script[clock]?.call();
        if (clock >= limit) cancelled = true;
      },
    );
  }

  late final WindowedSubtitleLoader loader;
  Duration position;
  Duration clock = Duration.zero;
  bool cancelled = false;
  bool hasSession = true;

  /// The offset stored for the track.
  int? offset;
  int? revision = 0;

  /// Ends a `follow` that would otherwise run forever.
  Duration limit = const Duration(seconds: 10);

  /// What happens once the clock reaches each time.
  final script = <Duration, void Function()>{};
  final requests = <({String name, Duration at})>[];
  final applied = <String>[];

  FutureOr<_Answer> Function() onFull = () => _pending;
  FutureOr<_Answer> Function(String name) onWindowRequest = (name) =>
      (status: 200, body: name);

  void at(int milliseconds, void Function() action) =>
      script[Duration(milliseconds: milliseconds)] = action;

  Future<SubtitleBody?> follow({
    Future<void> Function(SubtitleBody body)? onWindow,
  }) => loader.follow(
    onWindow: onWindow ?? (body) async => applied.add(body.text),
  );

  List<String> get windows => [
    for (final r in requests)
      if (r.name != _full) r.name,
  ];

  List<int> timesOf(bool Function(String name) which) => [
    for (final r in requests)
      if (which(r.name)) r.at.inMilliseconds,
  ];

  List<int> get fullTimes => timesOf((name) => name == _full);
  List<int> get windowTimes => timesOf((name) => name != _full);
}

void main() {
  test('names a window and the full track after the stream index', () {
    expect(subtitleWindowName('7', 764), 'subs_7.at_764.vtt');
    expect(subtitleFullName('7'), 'subs_7.full.vtt');
  });

  group('isWindowedSubtitleCandidate', () {
    SubtitleTrack track({
      String id = '7',
      bool embedded = true,
      String format = 'srt',
      bool deliverable = true,
    }) => SubtitleTrack(
      id: id,
      language: 'eng',
      embedded: embedded,
      format: format,
      deliverable: deliverable,
    );

    test('takes an embedded text track', () {
      expect(isWindowedSubtitleCandidate(track()), isTrue);
      expect(isWindowedSubtitleCandidate(track(format: 'ass')), isTrue);
    });

    test('refuses an external track', () {
      expect(isWindowedSubtitleCandidate(track(embedded: false)), isFalse);
    });

    test('refuses an id that is not a stream index', () {
      expect(isWindowedSubtitleCandidate(track(id: 'a1b2-c3')), isFalse);
    });

    test('refuses an image track, by format or by the server flag', () {
      expect(isWindowedSubtitleCandidate(track(format: 'pgs')), isFalse);
      expect(isWindowedSubtitleCandidate(track(deliverable: false)), isFalse);
    });
  });

  group('first', () {
    test('first asks for the window at the position', () async {
      final rig = _Rig(position: const Duration(milliseconds: 764900));
      final result = await rig.loader.first();

      expect(rig.requests.map((r) => r.name), ['subs_7.at_764.vtt']);
      expect(
        result,
        isA<WindowReady>().having(
          (r) => r.body.text,
          'body',
          'subs_7.at_764.vtt',
        ),
      );
    });

    test('a position before the start asks for second 0', () async {
      final rig = _Rig(position: const Duration(seconds: -3));
      await rig.loader.first();
      expect(rig.windows, ['subs_7.at_0.vtt']);
    });

    for (final status in [404, 415, 500, 503]) {
      test('a $status is WindowUnavailable', () async {
        final rig = _Rig()
          ..onWindowRequest = (_) => (status: status, body: 'no');
        expect(await rig.loader.first(), isA<WindowUnavailable>());
      });
    }

    test('an error is WindowUnavailable', () async {
      final rig = _Rig()..onWindowRequest = (_) => throw StateError('offline');
      expect(await rig.loader.first(), isA<WindowUnavailable>());
    });

    test('a missing session is WindowUnavailable', () async {
      final rig = _Rig()..hasSession = false;
      expect(await rig.loader.first(), isA<WindowUnavailable>());
      expect(rig.requests, isEmpty);
    });

    test('an empty window is ready', () async {
      final rig = _Rig()
        ..onWindowRequest = (_) => (status: 200, body: 'WEBVTT\n');
      expect(
        await rig.loader.first(),
        isA<WindowReady>().having((r) => r.body.text, 'body', 'WEBVTT\n'),
      );
    });

    test('cancelled before the request asks for nothing', () async {
      final rig = _Rig()..cancelled = true;
      expect(await rig.loader.first(), isA<WindowCancelled>());
      expect(rig.requests, isEmpty);
    });

    test('cancelled during the request is WindowCancelled', () async {
      final rig = _Rig();
      rig.onWindowRequest = (_) {
        rig.cancelled = true;
        return (status: 200, body: 'late');
      };
      expect(await rig.loader.first(), isA<WindowCancelled>());

      final failing = _Rig();
      failing.onWindowRequest = (_) {
        failing.cancelled = true;
        throw StateError('offline');
      };
      expect(await failing.loader.first(), isA<WindowCancelled>());
    });
  });

  group('the full track', () {
    test('polls the full track every 2 s and returns it', () async {
      final rig = _Rig();
      final answers = [_pending, _pending, (status: 200, body: 'whole')];
      rig.onFull = () => answers.removeAt(0);
      await rig.loader.first();

      expect((await rig.follow())?.text, 'whole');
      expect(rig.fullTimes, [0, 2000, 4000]);
      // Seen at the first tick after the answer.
      expect(rig.clock, const Duration(milliseconds: 4500));
      expect(rig.applied, isEmpty);
    });

    test('an error or another status polls again after 2 s', () async {
      final rig = _Rig();
      var calls = 0;
      rig.onFull = () => switch (++calls) {
        1 => throw StateError('offline'),
        2 => (status: 502, body: ''),
        _ => (status: 200, body: 'whole'),
      };
      expect((await rig.follow())?.text, 'whole');
      expect(rig.fullTimes, [0, 2000, 4000]);
    });

    test('a 415 for the full track polls again after 60 s while windows '
        'continue', () async {
      final rig = _Rig()
        ..limit = const Duration(seconds: 61)
        ..onFull = () => (status: 415, body: '');
      await rig.loader.first();
      rig.at(10000, () => rig.position = const Duration(seconds: 2000));

      expect(await rig.follow(), isNull);
      expect(rig.fullTimes, [0, 60000]);
      expect(rig.applied, ['subs_7.at_2000.vtt']);
    });

    test('a 404 for the full track polls again after 60 s while windows '
        'continue', () async {
      final rig = _Rig()
        ..limit = const Duration(seconds: 61)
        ..onFull = () => _missing;
      await rig.loader.first();
      rig.at(10000, () => rig.position = const Duration(seconds: 2000));

      expect(await rig.follow(), isNull);
      expect(rig.fullTimes, [0, 60000]);
      expect(rig.applied, ['subs_7.at_2000.vtt']);
    });

    test('a full track asked for across a save is asked for again', () async {
      final rig = _Rig()..offset = 0;
      await rig.loader.first();
      var calls = 0;
      rig.onFull = () {
        if (++calls == 1) rig.revision = null;
        return (status: 200, body: 'whole $calls');
      };
      rig.at(3000, () {
        rig
          ..offset = 250
          ..revision = 1;
      });

      expect(await rig.follow(), (text: 'whole 3', offsetMs: 250));
      expect(rig.fullTimes, [0, 2000, 4000]);
    });

    test('one request at a time, however slow', () async {
      final rig = _Rig();
      final slow = Completer<_Answer>();
      rig.onFull = () => slow.future;
      rig.at(7000, () => slow.complete((status: 200, body: 'whole')));
      expect((await rig.follow())?.text, 'whole');
      expect(rig.fullTimes, [0]);
    });
  });

  group('windows', () {
    test('without a first window the first tick fetches one', () async {
      final rig = _Rig(position: const Duration(seconds: 40));
      await rig.follow();
      expect(rig.applied, ['subs_7.at_40.vtt']);
      expect(rig.windowTimes, [0]);
    });

    test('a position far from the first window fetches another', () async {
      final rig = _Rig();
      await rig.loader.first();
      rig.at(1000, () => rig.position = const Duration(seconds: 2000));
      await rig.follow();
      expect(rig.windows, ['subs_7.at_0.vtt', 'subs_7.at_2000.vtt']);
      expect(rig.windowTimes, [0, 1000]);
      expect(rig.applied, ['subs_7.at_2000.vtt']);
    });

    test('refreshes within 30 s of the end', () async {
      final rig = _Rig(position: const Duration(seconds: 100));
      await rig.loader.first();
      rig
        ..at(1000, () => rig.position = const Duration(seconds: 189))
        ..at(3000, () => rig.position = const Duration(seconds: 191));
      await rig.follow();
      expect(rig.windows, ['subs_7.at_100.vtt', 'subs_7.at_191.vtt']);
      expect(rig.windowTimes, [0, 3000]);
    });

    test('a seek inside the window fetches nothing', () async {
      final rig = _Rig(position: const Duration(seconds: 100));
      await rig.loader.first();
      rig
        ..at(1000, () => rig.position = const Duration(seconds: 160))
        ..at(3000, () => rig.position = const Duration(seconds: 90));
      await rig.follow();
      expect(rig.windows, ['subs_7.at_100.vtt']);
    });

    test('a seek back past the start of the window fetches another', () async {
      final rig = _Rig(position: const Duration(seconds: 100));
      await rig.loader.first();
      rig.at(1000, () => rig.position = const Duration(seconds: 89));
      await rig.follow();
      expect(rig.applied, ['subs_7.at_89.vtt']);
    });

    test('a window asked for across a save is asked for again', () async {
      final rig = _Rig();
      var calls = 0;
      rig.onWindowRequest = (name) {
        if (++calls == 1) rig.revision = 1;
        return (status: 200, body: 'window $calls');
      };
      await rig.follow();
      expect(rig.applied, ['window 2']);
    });

    test('a failed refresh waits 5 s before trying again', () async {
      final rig = _Rig()..limit = const Duration(seconds: 14);
      var calls = 0;
      rig.onWindowRequest = (name) => switch (++calls) {
        1 => _missing,
        2 => throw StateError('offline'),
        _ => (status: 200, body: name),
      };
      await rig.follow();
      expect(rig.windowTimes, [0, 5000, 10000]);
      expect(rig.applied, ['subs_7.at_0.vtt']);
    });

    test('a failed swap is tried again after 5 s, wherever playback is, and '
        'does not end follow', () async {
      final rig = _Rig()..limit = const Duration(seconds: 9);
      await rig.loader.first();
      rig
        ..at(1000, () => rig.position = const Duration(seconds: 2000))
        // Back inside the first window, which the failed swap may have
        // taken off the screen.
        ..at(2000, () => rig.position = const Duration(seconds: 5));
      final bodies = <String>[];
      final result = await rig.follow(
        onWindow: (body) async {
          bodies.add(body.text);
          if (bodies.length == 1) throw StateError('player gone');
        },
      );
      expect(result, isNull);
      expect(bodies, ['subs_7.at_2000.vtt', 'subs_7.at_5.vtt']);
      expect(rig.windowTimes, [0, 1000, 6000]);
      expect(rig.fullTimes, [0, 2000, 4000, 6000, 8000]);
    });

    test('a window the position has left is applied, then replaced', () async {
      final rig = _Rig();
      final slow = Completer<_Answer>();
      rig.onWindowRequest = (name) =>
          name == 'subs_7.at_0.vtt' ? slow.future : (status: 200, body: name);
      rig
        ..at(1000, () => rig.position = const Duration(seconds: 2000))
        ..at(3000, () => slow.complete((status: 200, body: 'slow')));
      await rig.follow();
      expect(rig.applied, ['slow', 'subs_7.at_2000.vtt']);
    });

    test('the next window waits for the swap while the full poll goes '
        'on', () async {
      final rig = _Rig();
      final swap = Completer<void>();
      final done = rig.follow(
        onWindow: (body) {
          rig.applied.add(body.text);
          return rig.applied.length == 1 ? swap.future : Future.value();
        },
      );
      rig
        ..at(1000, () => rig.position = const Duration(seconds: 2000))
        ..at(5000, swap.complete);
      await done;
      expect(rig.applied, ['subs_7.at_0.vtt', 'subs_7.at_2000.vtt']);
      expect(rig.windowTimes, [0, 5500]);
      expect(rig.fullTimes, [0, 2000, 4000, 6000, 8000]);
    });

    test('the full body waits for a swap under way', () async {
      final rig = _Rig();
      final whole = Completer<_Answer>();
      final swap = Completer<void>();
      rig
        ..onFull = (() => whole.future)
        ..at(1000, () => whole.complete((status: 200, body: 'whole')))
        ..at(3000, swap.complete);
      final full = await rig.follow(onWindow: (_) => swap.future);
      expect(full?.text, 'whole');
      expect(rig.clock, const Duration(milliseconds: 3500));
      expect(rig.fullTimes, [0]);
      expect(rig.windowTimes, [0]);
    });

    test('a window answered after the full body is dropped', () async {
      final rig = _Rig()..onFull = () => (status: 200, body: 'whole');
      final slow = Completer<_Answer>();
      rig.onWindowRequest = (_) => slow.future;
      expect((await rig.follow())?.text, 'whole');
      slow.complete((status: 200, body: 'late'));
      await pumpEventQueue();
      expect(rig.applied, isEmpty);
    });

    test('a window answered between the full body and the next tick is '
        'dropped', () async {
      final rig = _Rig();
      final whole = Completer<_Answer>();
      final slow = Completer<_Answer>();
      rig
        ..onFull = (() => whole.future)
        ..onWindowRequest = ((_) => slow.future)
        ..at(1000, () {
          whole.complete((status: 200, body: 'whole'));
          slow.complete((status: 200, body: 'late'));
        });
      expect((await rig.follow())?.text, 'whole');
      expect(rig.applied, isEmpty);
    });
  });

  group('the stored offset', () {
    test(
      'comes with each body as it was when the body was asked for',
      () async {
        final rig = _Rig()..offset = 100;
        final window = Completer<_Answer>();
        final whole = Completer<_Answer>();
        final bodies = <SubtitleBody?>[];

        final first = await rig.loader.first();
        bodies.add((first as WindowReady).body);
        rig
          ..offset = 200
          ..position = const Duration(seconds: 2000)
          ..onWindowRequest = ((_) => window.future)
          ..onFull = (() => whole.future)
          ..at(1000, () {
            rig.offset = 300;
            window.complete((status: 200, body: 'next'));
          })
          ..at(2000, () => whole.complete((status: 200, body: 'whole')));
        bodies.add(
          await rig.follow(onWindow: (body) async => bodies.add(body)),
        );

        expect(bodies, [
          (text: 'subs_7.at_0.vtt', offsetMs: 100),
          (text: 'next', offsetMs: 200),
          (text: 'whole', offsetMs: 200),
        ]);
      },
    );

    test('is null while it is not known', () async {
      final result = await _Rig().loader.first();
      expect((result as WindowReady).body.offsetMs, isNull);
    });
  });

  test('without a session nothing is asked until there is one', () async {
    final rig = _Rig()..hasSession = false;
    rig.at(1500, () => rig.hasSession = true);
    await rig.follow();
    expect(rig.windowTimes, [1500]);
    expect(rig.fullTimes.first, 1500);
  });

  group('cancelling ends follow with null and applies nothing', () {
    test('before it starts', () async {
      final rig = _Rig()..cancelled = true;
      expect(await rig.follow(), isNull);
      expect(rig.requests, isEmpty);
    });

    test('while requests are in flight', () async {
      final rig = _Rig();
      final window = Completer<_Answer>();
      final full = Completer<_Answer>();
      rig
        ..onWindowRequest = ((_) => window.future)
        ..onFull = (() => full.future)
        ..at(1000, () => rig.cancelled = true);
      expect(await rig.follow(), isNull);
      expect(rig.clock, const Duration(seconds: 1));

      window.complete((status: 200, body: 'late'));
      full.completeError(StateError('late'));
      await pumpEventQueue();
      expect(rig.applied, isEmpty);
      expect(rig.requests, hasLength(2));
    });

    test('when the answers arrive just after it', () async {
      final rig = _Rig();
      final window = Completer<_Answer>();
      final full = Completer<_Answer>();
      rig
        ..onWindowRequest = ((_) => window.future)
        ..onFull = (() => full.future)
        ..at(1000, () {
          window.complete((status: 200, body: 'late'));
          full.complete((status: 200, body: 'late'));
          rig.cancelled = true;
        });
      expect(await rig.follow(), isNull);
      await pumpEventQueue();
      expect(rig.applied, isEmpty);
    });

    test('while a swap never finishes', () async {
      final rig = _Rig();
      rig.at(1000, () => rig.cancelled = true);
      expect(
        await rig.follow(onWindow: (_) => Completer<void>().future),
        isNull,
      );
    });

    test('with no timer or request left on the real clock', () {
      fakeAsync((async) {
        var cancelled = false;
        var requests = 0;
        var ended = false;
        final loader = WindowedSubtitleLoader(
          trackId: '7',
          sessionFile: (name) =>
              ResolvedSource(url: 'http://127.0.0.1:1/$name', headers: {}),
          position: () => Duration.zero,
          cancelled: () => cancelled,
          get: (_, _) async {
            requests++;
            return _pending;
          },
        );
        unawaited(
          loader.follow(onWindow: (_) async {}).then((_) => ended = true),
        );
        async.elapse(const Duration(seconds: 6));
        final before = requests;
        expect(before, greaterThan(2));

        cancelled = true;
        async.elapse(const Duration(milliseconds: 500));
        expect(ended, isTrue);
        expect(async.pendingTimers, isEmpty);
        async.elapse(const Duration(minutes: 2));
        expect(requests, before);
      });
    });
  });

  group('the default get', () {
    WindowedSubtitleLoader loader({
      Map<String, String>? probeHeaders,
      bool Function()? cancelled,
    }) => WindowedSubtitleLoader(
      trackId: '7',
      sessionFile: (name) => ResolvedSource(
        url: 'http://127.0.0.1:1/$name',
        headers: const {'x-from': 'headers'},
        probeHeaders: probeHeaders,
      ),
      position: () => Duration.zero,
      cancelled: cancelled ?? () => false,
      wait: (_) => Future<void>.delayed(Duration.zero),
    );

    test('decodes UTF-8 and prefers the probe headers', () async {
      final seen = <String?>[];
      await http.runWithClient(
        () async {
          for (final probe in [
            {'x-from': 'probe'},
            null,
          ]) {
            expect(
              await loader(probeHeaders: probe).first(),
              isA<WindowReady>().having(
                (r) => r.body.text,
                'body',
                'Olá, você',
              ),
            );
          }
        },
        () => MockClient((request) async {
          seen.add(request.headers['x-from']);
          // No charset, which package:http would read as Latin-1.
          return http.Response.bytes(utf8.encode('Olá, você'), 200);
        }),
      );
      expect(seen, ['probe', 'headers']);
    });

    test('gives up after 25 s', () {
      fakeAsync((async) {
        WindowResult? result;
        final client = _HangingClient();
        http.runWithClient(() {
          unawaited(loader().first().then((r) => result = r));
        }, () => client);
        async.elapse(const Duration(seconds: 24));
        expect(result, isNull);
        async.elapse(const Duration(seconds: 1));
        expect(result, isA<WindowUnavailable>());
        expect(client.closed, isTrue);
      });
    });

    test('drops the requests under way when follow ends', () async {
      final clients = <_HangingClient>[];
      var cancelled = false;
      await http.runWithClient(
        () async {
          final done = loader(cancelled: () => cancelled)
              .follow(onWindow: (_) async {});
          await pumpEventQueue();
          expect(clients.map((c) => c.closed), [false, false]);
          cancelled = true;
          expect(await done, isNull);
        },
        () {
          final client = _HangingClient();
          clients.add(client);
          return client;
        },
      );
      expect(clients.map((c) => c.closed), [true, true]);
    });
  });
}

/// Never answers; closing it fails the request, as a real client's does.
class _HangingClient extends http.BaseClient {
  final _answer = Completer<http.StreamedResponse>();
  bool closed = false;

  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) =>
      _answer.future;

  @override
  void close() {
    closed = true;
    if (!_answer.isCompleted) {
      _answer.completeError(http.ClientException('closed'));
    }
  }
}
