import 'dart:async';

import 'package:fake_async/fake_async.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/cache/fetch_log.dart';
import 'package:player/core/cache/invalidation_target.dart';
import 'package:player/core/cache/watcher_registry.dart';
import 'package:player/core/sources/cache/source_rules.dart';
import 'package:player/core/sources/connection/connection_refresh_bus.dart';
import 'package:player/core/sources/connection/source_reconnector.dart';
import 'package:player/core/sources/media_source.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';

import '../../../presentation/screens/sources/fake_media_source.dart';

const _id = SourceId('acc1:owner:aa11');

/// A source whose connection checks are scripted: each check records itself
/// and, unless [answer] says otherwise, leaves the source unreachable.
class _Scripted extends FakeMediaSource {
  _Scripted({
    SourceConnectionStatus status = SourceConnectionStatus.unreachable,
  }) : super(id: _id) {
    setStatus(status);
  }

  int checks = 0;

  /// What the next check finds. Null leaves the status alone.
  SourceConnectionStatus? answer;

  /// When set, a check waits for it before answering.
  Completer<void>? hold;

  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async {
    checks++;
    final gate = hold;
    if (gate != null) await gate.future;
    final next = answer;
    if (next != null) setStatus(next);
    return ConnectionCheckResult.completed;
  }
}

class _RecordingInvalidator extends Invalidator {
  _RecordingInvalidator()
    : super(registry: WatcherRegistry(), fetchLog: _NoFetchLog());

  final calls = <Set<InvalidationTarget>>[];

  @override
  Future<void> invalidate(Iterable<InvalidationTarget> targets) async {
    calls.add(targets.toSet());
  }
}

class _NoFetchLog implements FetchLog {
  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

void main() {
  group('SourceReconnector', () {
    late List<Set<InvalidationTarget>> invalidated;
    late SourceReconnector reconnector;

    setUp(() {
      invalidated = [];
    });

    SourceReconnector build() => reconnector = SourceReconnector(
      invalidate: (targets) async => invalidated.add(targets.toSet()),
    );

    test('checks on the 2s, 5s, 15s, 30s, 60s schedule then every 60s', () {
      fakeAsync((async) {
        final source = _Scripted();
        build().attach(_id, source);
        final expected = {2: 1, 7: 2, 22: 3, 52: 4, 112: 5, 172: 6};
        var elapsed = 0;
        for (final MapEntry(key: at, value: count) in expected.entries) {
          async.elapse(Duration(seconds: at - elapsed));
          elapsed = at;
          expect(source.checks, count, reason: 'at ${at}s');
        }
        async.elapse(const Duration(seconds: 59));
        expect(source.checks, 6);
        reconnector.dispose();
      });
    });

    test('stops once the source is reachable and refreshes its screens', () {
      fakeAsync((async) {
        final source = _Scripted();
        build().attach(_id, source);
        async.elapse(const Duration(seconds: 2));
        source.answer = SourceConnectionStatus.remote;
        async.elapse(const Duration(seconds: 5));
        expect(source.checks, 2);
        async.elapse(const Duration(minutes: 10));
        expect(source.checks, 2);
        expect(invalidated, [SourceRules.reconnected(_id)]);
        expect(async.pendingTimers, isEmpty);
        reconnector.dispose();
      });
    });

    test('a refresh event checks now and restarts the backoff', () {
      fakeAsync((async) {
        final source = _Scripted();
        build().attach(_id, source);
        async.elapse(const Duration(seconds: 20));
        expect(source.checks, 2); // at 2s and 7s
        reconnector.checkAllNow();
        async.flushMicrotasks();
        expect(source.checks, 3);
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 4);
        reconnector.dispose();
      });
    });

    test('an event during an in-flight check does not start another', () {
      fakeAsync((async) {
        final source = _Scripted()..hold = Completer<void>();
        build().attach(_id, source);
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 1);
        reconnector.checkAllNow();
        reconnector.checkAllNow();
        async.flushMicrotasks();
        expect(source.checks, 1);
        final gate = source.hold!;
        source.hold = null;
        gate.complete();
        async.flushMicrotasks();
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 2);
        reconnector.dispose();
      });
    });

    test('no timer for a reachable source', () {
      fakeAsync((async) {
        final source = _Scripted(status: SourceConnectionStatus.local);
        build().attach(_id, source);
        expect(async.pendingTimers, isEmpty);
        async.elapse(const Duration(minutes: 5));
        expect(source.checks, 0);
        reconnector.dispose();
      });
    });

    test('unreachable from the start still reconnects and refreshes', () {
      fakeAsync((async) {
        final source = _Scripted()..answer = SourceConnectionStatus.local;
        build().attach(_id, source);
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 1);
        expect(invalidated, [SourceRules.reconnected(_id)]);
        reconnector.dispose();
      });
    });

    test('retryNow checks immediately and restarts the backoff', () {
      fakeAsync((async) {
        final source = _Scripted();
        build().attach(_id, source);
        async.elapse(const Duration(seconds: 10)); // checks at 2s, 7s
        var done = false;
        reconnector.retryNow(_id).then((_) => done = true);
        async.flushMicrotasks();
        expect(source.checks, 3);
        expect(done, isTrue);
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 4);
        reconnector.dispose();
      });
    });

    test('connecting does not count as reconnected', () {
      fakeAsync((async) {
        final source = _Scripted();
        build().attach(_id, source);
        source.setStatus(SourceConnectionStatus.connecting);
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 1);
        expect(invalidated, isEmpty);
        reconnector.dispose();
      });
    });
  });

  group('sourceReconnectorProvider', () {
    late List<Source> sources;
    late Map<SourceId, MediaSource> built;
    late _RecordingInvalidator invalidator;

    ProviderContainer container() {
      final c = ProviderContainer(
        overrides: [
          sourcesProvider.overrideWith((ref) => sources),
          mediaSourceProvider.overrideWith((ref, id) => built[id]),
          invalidatorProvider.overrideWithValue(invalidator),
        ],
      );
      c.read(sourceReconnectorProvider);
      return c;
    }

    setUp(() {
      invalidator = _RecordingInvalidator();
    });

    test('removing the source cancels its timer', () {
      fakeAsync((async) {
        final source = _Scripted();
        sources = [source.source];
        built = {_id: source};
        final c = container();
        async.elapse(const Duration(seconds: 1));
        sources = [];
        c.invalidate(sourcesProvider);
        c.read(sourceReconnectorProvider);
        async.flushMicrotasks();
        async.elapse(const Duration(minutes: 10));
        expect(source.checks, 0);
        expect(async.pendingTimers, isEmpty);
        c.dispose();
      });
    });

    test('follows a rebuilt source instance', () {
      fakeAsync((async) {
        final first = _Scripted();
        sources = [first.source];
        built = {_id: first};
        final c = container();
        final second = _Scripted();
        built = {_id: second};
        c.invalidate(mediaSourceProvider(_id));
        c.read(sourceReconnectorProvider);
        async.flushMicrotasks();
        async.elapse(const Duration(seconds: 2));
        expect(first.checks, 0);
        expect(second.checks, 1);
        c.dispose();
      });
    });

    test('a resume ping checks unreachable sources now', () {
      fakeAsync((async) {
        final source = _Scripted();
        sources = [source.source];
        built = {_id: source};
        final c = container();
        c
            .read(connectionRefreshBusProvider)
            .ping(ConnectionRefreshReason.resume);
        async.flushMicrotasks();
        expect(source.checks, 1);
        c.dispose();
      });
    });

    test('a source that comes back refreshes its screens', () {
      fakeAsync((async) {
        final source = _Scripted()..answer = SourceConnectionStatus.remote;
        sources = [source.source];
        built = {_id: source};
        final c = container();
        async.elapse(const Duration(seconds: 2));
        expect(invalidator.calls, [SourceRules.reconnected(_id)]);
        c.dispose();
      });
    });

    test('a source that arrives while another provider builds it', () {
      // The app's cold start: the store loads after the reconnector is up,
      // and the first read of the new source comes from elsewhere (node
      // registrations), so sourcesProvider flushes inside that build.
      fakeAsync((async) {
        final source = _Scripted();
        final upstream = _Upstream([]);
        final c = ProviderContainer(
          overrides: [
            sourcesProvider.overrideWith((ref) => ref.watch(upstream.provider)),
            mediaSourceProvider.overrideWith((ref, id) {
              // As the real provider does.
              final exists = ref.watch(
                sourcesProvider.select((all) => all.any((s) => s.id == id)),
              );
              return exists ? source : null;
            }),
            invalidatorProvider.overrideWithValue(invalidator),
          ],
        );
        addTearDown(c.dispose);
        c.read(sourceReconnectorProvider);

        c.read(upstream.provider.notifier).set([source.source]);
        expect(c.read(mediaSourceProvider(_id)), same(source));
        async.flushMicrotasks();
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 1);
      });
    });
  });
}

class _UpstreamNotifier extends Notifier<List<Source>> {
  _UpstreamNotifier(this._initial);
  final List<Source> _initial;

  @override
  List<Source> build() => _initial;

  void set(List<Source> next) => state = next;
}

class _Upstream {
  _Upstream(List<Source> initial)
    : provider = NotifierProvider<_UpstreamNotifier, List<Source>>(
        () => _UpstreamNotifier(initial),
      );
  final NotifierProvider<_UpstreamNotifier, List<Source>> provider;
}
