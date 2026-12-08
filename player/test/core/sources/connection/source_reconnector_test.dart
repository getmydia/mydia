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
    this.kind = SourceKind.plex,
    super.id = _id,
  }) {
    setStatus(status);
  }

  @override
  final SourceKind kind;
  int checks = 0;
  final refetches = <bool>[];

  /// What the next check finds. Null leaves the status alone.
  SourceConnectionStatus? answer;
  ConnectionCheckResult result = ConnectionCheckResult.completed;

  /// When set, a check waits for it before answering.
  Completer<void>? hold;
  final holds = <Completer<void>>[];

  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async {
    checks++;
    refetches.add(refetch);
    final gate = holds.isNotEmpty ? holds.removeAt(0) : hold;
    if (gate != null) await gate.future;
    final next = answer;
    if (next != null) setStatus(next);
    return result;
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
        reconnector.onRefreshBus();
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
        unawaited(reconnector.retryNow(_id));
        async.flushMicrotasks();
        expect(source.checks, 1);
        reconnector.onRefreshBus();
        reconnector.onRefreshBus();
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

    test(
      'refetches addresses on the last backoff tier and on retryNow/bus',
      () {
        fakeAsync((async) {
          final source = _Scripted();
          build().attach(_id, source);
          // 2s, 5s, 15s, 30s -> refetch: false; 60s, 60s -> refetch: true
          async.elapse(const Duration(seconds: 172));
          expect(source.refetches, [false, false, false, false, true, true]);
          reconnector.retryNow(_id);
          async.flushMicrotasks();
          expect(source.refetches.last, isTrue);
          reconnector.onRefreshBus();
          async.flushMicrotasks();
          expect(source.refetches.last, isTrue);
          reconnector.dispose();
        });
      },
    );

    test('stopRetrying halts backoff until retryNow or rebuild', () {
      fakeAsync((async) {
        final source = _Scripted()..result = ConnectionCheckResult.stopRetrying;
        build().attach(_id, source);
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 1);
        async.elapse(const Duration(minutes: 10));
        expect(source.checks, 1);
        expect(async.pendingTimers, isEmpty);

        // Explicit retry runs once and stops again if still stopRetrying.
        unawaited(reconnector.retryNow(_id));
        async.flushMicrotasks();
        expect(source.checks, 2);
        async.elapse(const Duration(minutes: 5));
        expect(source.checks, 2);
        reconnector.dispose();
      });
    });

    test(
      'times out a hung check, unblocks retryNow, and reschedules backoff',
      () {
        fakeAsync((async) {
          final hung = Completer<void>();
          final second = Completer<void>();
          final source = _Scripted()..holds.addAll([hung, second]);
          reconnector = SourceReconnector(
            invalidate: (targets) async => invalidated.add(targets.toSet()),
            checkTimeout: const Duration(seconds: 10),
          );
          reconnector.attach(_id, source);

          var retryDone = false;
          unawaited(reconnector.retryNow(_id).then((_) => retryDone = true));
          async.flushMicrotasks();
          expect(source.checks, 1);
          expect(retryDone, isFalse);

          // Timeout fires at 10s -> retryNow completes and 2s backoff starts.
          async.elapse(const Duration(seconds: 10));
          expect(retryDone, isTrue);

          // 2s later, second check starts.
          async.elapse(const Duration(seconds: 2));
          expect(source.checks, 2);

          // Completing the earlier hung check must not clear the second check's
          // inFlight slot.
          hung.complete();
          async.flushMicrotasks();
          unawaited(reconnector.retryNow(_id));
          async.flushMicrotasks();
          expect(source.checks, 2);

          second.complete();
          async.flushMicrotasks();
          reconnector.dispose();
        });
      },
    );

    test('a check ending in connecting continues backoff', () {
      fakeAsync((async) {
        final source = _Scripted()..answer = SourceConnectionStatus.connecting;
        build().attach(_id, source);
        async.elapse(const Duration(seconds: 2));
        expect(source.checks, 1);
        expect(source.connection, SourceConnectionStatus.connecting);
        async.elapse(const Duration(seconds: 5));
        expect(source.checks, 2);
        reconnector.dispose();
      });
    });

    test('flaky link: first reconnect invalidates immediately with no timer, flaps coalesce into one trailing refresh', () {
      fakeAsync((async) {
        final clock = async.getClock(DateTime(2026, 12, 7, 12));
        final source = _Scripted();
        reconnector = SourceReconnector(
          invalidate: (targets) async => invalidated.add(targets.toSet()),
          reconnectCooldown: const Duration(seconds: 10),
          now: clock.now,
        );
        reconnector.attach(_id, source);

        // First recovery: immediate invalidation, zero pending timers.
        source.setStatus(SourceConnectionStatus.remote);
        expect(invalidated, [SourceRules.reconnected(_id)]);
        expect(async.pendingTimers, isEmpty);

        // Flap twice within cooldown window (at t=2s and t=5s).
        async.elapse(const Duration(seconds: 2));
        source.setStatus(SourceConnectionStatus.unreachable);
        source.setStatus(SourceConnectionStatus.remote);
        expect(invalidated, hasLength(1));

        async.elapse(const Duration(seconds: 3));
        source.setStatus(SourceConnectionStatus.unreachable);
        source.setStatus(SourceConnectionStatus.remote);
        expect(invalidated, hasLength(1));

        // Cooldown expires at t=10s -> single trailing invalidation.
        async.elapse(const Duration(seconds: 5));
        expect(invalidated, hasLength(2));
        expect(async.pendingTimers, isEmpty);
        reconnector.dispose();
      });
    });

    test('trailing cooldown invalidation is skipped if source drops back to unreachable', () {
      fakeAsync((async) {
        final clock = async.getClock(DateTime(2026, 12, 7, 12));
        final source = _Scripted();
        reconnector = SourceReconnector(
          invalidate: (targets) async => invalidated.add(targets.toSet()),
          reconnectCooldown: const Duration(seconds: 10),
          now: clock.now,
        );
        reconnector.attach(_id, source);
        source.setStatus(SourceConnectionStatus.remote);
        expect(invalidated, hasLength(1));

        async.elapse(const Duration(seconds: 2));
        source.setStatus(SourceConnectionStatus.unreachable);
        source.setStatus(SourceConnectionStatus.remote);
        async.elapse(const Duration(seconds: 2));
        source.setStatus(SourceConnectionStatus.unreachable);

        // Cooldown expires while unreachable -> no trailing invalidation.
        async.elapse(const Duration(seconds: 6));
        expect(invalidated, hasLength(1));
        reconnector.dispose();
      });
    });

    test('onRefreshBus refreshes reachable, retries unreachable, skips idle connecting and files', () {
      fakeAsync((async) {
        const idReachable = SourceId('acc1:owner:r1');
        const idIdle = SourceId('acc1:owner:i1');
        const idFiles = SourceId('files:owner:f1');
        final down = _Scripted(
          id: _id,
          status: SourceConnectionStatus.unreachable,
        );
        final up = _Scripted(
          id: idReachable,
          status: SourceConnectionStatus.remote,
        );
        final idle = _Scripted(
          id: idIdle,
          status: SourceConnectionStatus.connecting,
        );
        final files = _Scripted(
          id: idFiles,
          kind: SourceKind.files,
          status: SourceConnectionStatus.unreachable,
        );
        build()
          ..attach(_id, down)
          ..attach(idReachable, up)
          ..attach(idIdle, idle)
          ..attach(idFiles, files);

        reconnector.onRefreshBus();
        async.flushMicrotasks();
        expect(down.checks, 1);
        expect(down.refetches, [true]);
        expect(up.checks, 1);
        expect(up.refetches, [true]);
        expect(idle.checks, 0);
        expect(files.checks, 0);
        reconnector.dispose();
      });
    });

    test('onRefreshBus retries connecting source remembered as unreachable, and refreshes reachable into backoff if dropped', () {
      fakeAsync((async) {
        const idReachable = SourceId('acc1:owner:r1');
        final recoveredConnecting = _Scripted(
          id: _id,
          status: SourceConnectionStatus.unreachable,
        );
        final rebuiltConnecting = _Scripted(
          id: _id,
          status: SourceConnectionStatus.connecting,
        );
        final up = _Scripted(
          id: idReachable,
          status: SourceConnectionStatus.remote,
        )..answer = SourceConnectionStatus.unreachable;

        build()
          ..attach(_id, recoveredConnecting)
          ..detach(_id, recoveredConnecting)
          ..attach(_id, rebuiltConnecting)
          ..attach(idReachable, up);

        reconnector.onRefreshBus();
        async.flushMicrotasks();
        expect(rebuiltConnecting.checks, 1);
        expect(rebuiltConnecting.refetches, [true]);
        expect(up.checks, 1);
        expect(up.refetches, [true]);
        // Reachable source that failed its refresh now schedules 2s backoff.
        async.elapse(const Duration(seconds: 2));
        expect(up.checks, 2);
        reconnector.dispose();
      });
    });

    test('detach(id, media) is identity-guarded and preserves wasUnreachable across rebuild', () {
      fakeAsync((async) {
        final first = _Scripted(status: SourceConnectionStatus.unreachable);
        final second = _Scripted(status: SourceConnectionStatus.connecting);
        build().attach(_id, first);

        // Detaching the first instance preserves wasUnreachable.
        reconnector.detach(_id, first);
        async.elapse(const Duration(minutes: 1));
        expect(first.checks, 0);

        reconnector.attach(_id, second);
        // Late detach of first must not detach second.
        reconnector.detach(_id, first);
        second.setStatus(SourceConnectionStatus.remote);
        expect(invalidated, [SourceRules.reconnected(_id)]);
        reconnector.dispose();
      });
    });

    test('attaching a previously-unreachable source in connecting schedules backoff', () {
      fakeAsync((async) {
        final first = _Scripted(status: SourceConnectionStatus.unreachable);
        final second = _Scripted(status: SourceConnectionStatus.connecting);
        build().attach(_id, first);
        reconnector.detach(_id, first);

        reconnector.attach(_id, second);
        async.elapse(const Duration(seconds: 2));
        expect(second.checks, 1);
        reconnector.dispose();
      });
    });

    test('retryNow(refetch: true) runs a follow-up refetch after a non-refetch check', () {
      fakeAsync((async) {
        final gate = Completer<void>();
        final second = Completer<void>();
        final source = _Scripted()..holds.addAll([gate, second]);
        build().attach(_id, source);

        // Trigger the 2s scheduled check (refetch: false).
        async.elapse(const Duration(seconds: 2));
        expect(source.refetches, [false]);

        var retryDone = false;
        unawaited(reconnector.retryNow(_id).then((_) => retryDone = true));
        reconnector.onRefreshBus();
        async.flushMicrotasks();
        expect(retryDone, isFalse);

        // First check finishes still unreachable -> follow-up refetch: true runs.
        gate.complete();
        async.flushMicrotasks();
        expect(source.refetches, [false, true]);
        expect(retryDone, isFalse);

        second.complete();
        async.flushMicrotasks();
        expect(retryDone, isTrue);
        reconnector.dispose();
      });
    });

    test('retryNow skips follow-up refetch when in-flight non-refetch check recovers', () {
      fakeAsync((async) {
        final gate = Completer<void>();
        final source = _Scripted()
          ..hold = gate
          ..answer = SourceConnectionStatus.remote;
        build().attach(_id, source);

        async.elapse(const Duration(seconds: 2));
        var retryDone = false;
        unawaited(reconnector.retryNow(_id).then((_) => retryDone = true));
        gate.complete();
        async.flushMicrotasks();
        expect(retryDone, isTrue);
        expect(source.refetches, [false]);
        reconnector.dispose();
      });
    });

    test(
      'connecting source that stopped on stopRetrying retries on onRefreshBus',
      () {
        fakeAsync((async) {
          const idIdle = SourceId('acc1:owner:idle');
          final locked = _Scripted(status: SourceConnectionStatus.connecting)
            ..result = ConnectionCheckResult.stopRetrying;
          final idle = _Scripted(
            id: idIdle,
            status: SourceConnectionStatus.connecting,
          );
          build()
            ..attach(_id, locked)
            ..attach(idIdle, idle);

          unawaited(reconnector.retryNow(_id));
          async.flushMicrotasks();
          expect(locked.checks, 1);

          locked
            ..result = ConnectionCheckResult.completed
            ..answer = SourceConnectionStatus.remote;
          reconnector.onRefreshBus();
          async.flushMicrotasks();
          expect(locked.checks, 2);
          expect(idle.checks, 0);
          reconnector.dispose();
        });
      },
    );

    test('attach defers invalidation to microtask when already reachable after unreachable', () {
      fakeAsync((async) {
        final first = _Scripted(status: SourceConnectionStatus.unreachable);
        final second = _Scripted(status: SourceConnectionStatus.remote);
        build().attach(_id, first);
        reconnector.detach(_id, first);

        reconnector.attach(_id, second);
        // Synchronous build has not invalidated yet.
        expect(invalidated, isEmpty);
        async.flushMicrotasks();
        expect(invalidated, [SourceRules.reconnected(_id)]);
        reconnector.dispose();
      });
    });

    test('forget(id) clears remembered wasUnreachable, knownIds, and cancels cooldown timer', () {
      fakeAsync((async) {
        final clock = async.getClock(DateTime(2026, 12, 7, 12));
        final source = _Scripted();
        reconnector = SourceReconnector(
          invalidate: (targets) async => invalidated.add(targets.toSet()),
          reconnectCooldown: const Duration(seconds: 10),
          now: clock.now,
        );
        reconnector.attach(_id, source);
        expect(reconnector.knownIds, contains(_id));
        source.setStatus(SourceConnectionStatus.remote);
        async.elapse(const Duration(seconds: 2));
        source.setStatus(SourceConnectionStatus.unreachable);
        source.setStatus(SourceConnectionStatus.remote);
        expect(async.pendingTimers, hasLength(1));

        reconnector.forget(_id);
        expect(async.pendingTimers, isEmpty);
        expect(reconnector.knownIds, isEmpty);
        reconnector.dispose();
      });
    });
  });

  group('sourceReconnectorProvider', () {
    late List<Source> sources;
    late Map<SourceId, MediaSource> built;
    late List<SourceId> buildCalls;
    late _RecordingInvalidator invalidator;

    ProviderContainer container() {
      final c = ProviderContainer(
        overrides: [
          sourcesProvider.overrideWith((ref) => sources),
          mediaSourceBuilderProvider.overrideWithValue((ref, source) {
            buildCalls.add(source.id);
            return built[source.id]!;
          }),
          invalidatorProvider.overrideWithValue(invalidator),
        ],
      );
      c.read(sourceReconnectorProvider);
      return c;
    }

    setUp(() {
      invalidator = _RecordingInvalidator();
      buildCalls = [];
    });

    test('reading sourceReconnectorProvider builds zero saved sources', () {
      fakeAsync((async) {
        final source = _Scripted();
        sources = [source.source];
        built = {_id: source};
        final c = container();
        async.elapse(const Duration(minutes: 5));
        expect(buildCalls, isEmpty);
        expect(source.checks, 0);
        expect(async.pendingTimers, isEmpty);
        c.dispose();
      });
    });

    test('building mediaSourceProvider attaches it and removal forgets it', () {
      fakeAsync((async) {
        final source = _Scripted();
        sources = [source.source];
        built = {_id: source};
        final c = container();
        c.read(mediaSourceProvider(_id));
        expect(buildCalls, [_id]);
        async.elapse(const Duration(seconds: 1));
        sources = [];
        c.invalidate(sourcesProvider);
        c.read(sourcesProvider);
        async.elapse(const Duration(minutes: 10));
        expect(source.checks, 0);
        expect(async.pendingTimers, isEmpty);
        c.dispose();
      });
    });

    test('follows a rebuilt source instance and preserves wasUnreachable', () {
      fakeAsync((async) {
        final first = _Scripted(status: SourceConnectionStatus.unreachable);
        sources = [first.source];
        built = {_id: first};
        final c = container();
        c.read(mediaSourceProvider(_id));

        final second = _Scripted(status: SourceConnectionStatus.remote);
        built = {_id: second};
        c.invalidate(mediaSourceProvider(_id));
        c.read(mediaSourceProvider(_id));
        async.flushMicrotasks();
        expect(invalidator.calls, [SourceRules.reconnected(_id)]);
        async.elapse(const Duration(seconds: 10));
        expect(first.checks, 0);
        expect(second.checks, 0);
        c.dispose();
      });
    });

    test('a resume ping checks attached unreachable sources once', () {
      fakeAsync((async) {
        final source = _Scripted();
        sources = [source.source];
        built = {_id: source};
        final c = container();
        c.read(mediaSourceProvider(_id));
        c
            .read(connectionRefreshBusProvider)
            .ping(ConnectionRefreshReason.resume);
        async.flushMicrotasks();
        expect(source.checks, 1);
        expect(source.refetches, [true]);
        c.dispose();
      });
    });

    test('a source that comes back refreshes its screens', () {
      fakeAsync((async) {
        final source = _Scripted()..answer = SourceConnectionStatus.remote;
        sources = [source.source];
        built = {_id: source};
        final c = container();
        c.read(mediaSourceProvider(_id));
        async.elapse(const Duration(seconds: 2));
        expect(invalidator.calls, [SourceRules.reconnected(_id)]);
        c.dispose();
      });
    });
  });
}
