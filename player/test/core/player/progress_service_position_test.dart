import 'dart:async';

import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/progress_service.dart';
import 'package:player/core/player/stream_timeline.dart';

import '../sources/mydia/fake_mydia_client.dart';
import '../sources/mydia/fake_mydia_transport.dart';

class _StaticPlatformPlayer extends PlatformPlayer {
  _StaticPlatformPlayer() : super(configuration: const PlayerConfiguration());
  final _handle = Completer<int>();
  @override
  Future<int> get handle => _handle.future;

  void at(int seconds, {bool playing = true}) {
    state = state.copyWith(
      position: Duration(seconds: seconds),
      duration: const Duration(minutes: 100),
      playing: playing,
    );
  }
}

void main() {
  late FakeMydiaTransport server;
  late ProgressService service;

  List<String> sent() => [
    for (final c in server.calls)
      if (c.operation.startsWith('Update')) c.operation,
  ];

  setUp(() {
    server = FakeMydiaTransport();
    server.handlers['UpdateMovieProgress'] = (_) => {};
    server.handlers['UpdateEpisodeProgress'] = (_) => {};
    service = ProgressService(fakeMydiaClient(server));
  });

  group('syncMoviePosition', () {
    test('sends a mutation for a valid position', () async {
      final ok = await service.syncMoviePosition(
        'movie-1',
        const Duration(seconds: 30),
        const Duration(seconds: 120),
      );

      expect(ok, isTrue);
      expect(sent(), ['UpdateMovieProgress']);
      expect(server.calls.single.vars['movieId'], 'movie-1');
    });

    test('skips the mutation when duration is zero', () async {
      await service.syncMoviePosition('movie-1', Duration.zero, Duration.zero);

      expect(sent(), isEmpty);
    });

    test('skips the mutation when position exceeds duration', () async {
      await service.syncMoviePosition(
        'movie-1',
        const Duration(seconds: 500),
        const Duration(seconds: 120),
      );

      expect(sent(), isEmpty);
    });

    test('is false, not thrown, when the server is unreachable', () async {
      server.unreachable = true;

      final ok = await service.syncMoviePosition(
        'movie-1',
        const Duration(seconds: 30),
        const Duration(seconds: 120),
      );

      expect(ok, isFalse);
    });

    test('is false when the server answers with an error', () async {
      server.handlers['UpdateMovieProgress'] = (_) => throw Exception('boom');

      final ok = await service.syncMoviePosition(
        'movie-1',
        const Duration(seconds: 30),
        const Duration(seconds: 120),
      );

      expect(ok, isFalse);
    });
  });

  group('syncEpisodePosition', () {
    test('sends a mutation for a valid position', () async {
      await service.syncEpisodePosition(
        'ep-1',
        const Duration(seconds: 30),
        const Duration(seconds: 120),
      );

      expect(sent(), ['UpdateEpisodeProgress']);
    });
  });

  group('isWatchedAt', () {
    test('is true at or past 90 percent', () {
      expect(
        ProgressService.isWatchedAt(
          const Duration(seconds: 90),
          const Duration(seconds: 100),
          StreamTimeline.zero,
        ),
        isTrue,
      );
    });

    test('is false below 90 percent', () {
      expect(
        ProgressService.isWatchedAt(
          const Duration(seconds: 50),
          const Duration(seconds: 100),
          StreamTimeline.zero,
        ),
        isFalse,
      );
    });

    test('is false for zero duration', () {
      expect(
        ProgressService.isWatchedAt(
          Duration.zero,
          Duration.zero,
          StreamTimeline.zero,
        ),
        isFalse,
      );
    });
  });

  group('a local player', () {
    late _StaticPlatformPlayer platform;
    late Player player;

    setUp(() {
      platform = _StaticPlatformPlayer();
      player = Player(platformPlayer: platform);
    });

    List<Object?> positions() => [
      for (final c in server.calls) c.vars['positionSeconds'],
    ];

    for (final type in ['movie', 'episode']) {
      test('saves a $type right after a periodic sync', () {
        fakeAsync((async) {
          platform.at(300);
          service.start(player, mediaType: type, mediaId: 'x');
          async.elapse(const Duration(seconds: 10));
          expect(positions(), [300]);

          platform.at(3000);
          unawaited(service.save(player, mediaType: type, mediaId: 'x'));
          async.flushMicrotasks();

          expect(positions(), [300, 3000]);
          service.dispose();
        });
      });

      test('reports a paused $type position once', () {
        fakeAsync((async) {
          platform.at(300);
          service.start(player, mediaType: type, mediaId: 'x');
          async.elapse(const Duration(seconds: 10));
          platform.at(305, playing: false);
          async.elapse(const Duration(minutes: 5));
          expect(positions(), [300, 305]);

          // Leaving must not write it again either: another device may have
          // moved the item on since.
          unawaited(service.save(player, mediaType: type, mediaId: 'x'));
          async.flushMicrotasks();
          expect(positions(), [300, 305]);

          platform.at(320);
          async.elapse(const Duration(seconds: 10));
          expect(positions(), [300, 305, 320]);
          service.dispose();
        });
      });
    }

    test('tries a paused position again after a failed write', () {
      fakeAsync((async) {
        server.unreachable = true;
        platform.at(300, playing: false);
        service.start(player, mediaType: 'movie', mediaId: 'x');
        async.elapse(const Duration(seconds: 10));
        final failed = positions().length;
        server.unreachable = false;
        async.elapse(const Duration(seconds: 10));
        expect(positions().length, greaterThan(failed));
        expect(positions().last, 300);
        final sentAfterRecovery = positions().length;
        async.elapse(const Duration(seconds: 30));
        expect(positions(), hasLength(sentAfterRecovery));
        service.dispose();
      });
    });

    test('the same position on another item is still saved', () async {
      platform.at(300, playing: false);
      await service.save(player, mediaType: 'movie', mediaId: 'a');
      await service.save(player, mediaType: 'movie', mediaId: 'b');
      expect([for (final c in server.calls) c.vars['movieId']], ['a', 'b']);
    });
  });
}
