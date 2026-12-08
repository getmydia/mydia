# Player Offline Mode Follow-Ups (#1601) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix all nine follow-ups from #1596 tracked in #1601: address refetch on backoff, Mydia missing-credentials stop, bounded check timeout, single `ConnectionRefreshBus` ownership, `connecting` backoff continuation, flaky-link cooldown, lazy source attachment at startup, `OfflineBanner` spinner isolation, and source-aware banner copy.

**Architecture:** `MediaSource.checkConnection({bool refetch = false})` returns a `ConnectionCheckResult` (`completed` or `stopRetrying`) so Plex/Jellyfin can rediscover addresses on demand and Mydia can halt retries when credentials are missing. `SourceReconnector` becomes the sole `ConnectionRefreshBus` listener for server sources, enforces a 20s check timeout, continues backoff on `connecting`, and protects against flaky-link refetch storms with a 10s leading-edge cooldown + trailing refresh. `mediaSourceProvider` push-registers built instances into `SourceReconnector` lazily (with identity-guarded `detach` and deletion-only `forget`), eliminating eager source construction at startup. `OfflineBanner` isolates spinner state by source ID + token and branches copy on `SourceKind.files`.

**Tech Stack:** Flutter / Dart, Riverpod, `fake_async`, Flutter `gen_l10n` (ARB catalogs).

**Spec:** `design/specs/2026-12-07-player-offline-mode-followups-design.md`

## Global Constraints

- Worktree: `/home/arosenfeld/Code/mydia/.claude/worktrees/player-offline-mode-followups` on branch `fix/player-offline-mode-followups` (stacked on `origin/fix/player-offline-mode`).
- Run Dart/Flutter commands from the worktree root via `./dev flutter test --concurrency=1 <paths>`, `./dev flutter analyze`, and `./dev player test`.
- Run git commits inside devenv via `devenv shell -- git commit -F <msgfile>` (never `./dev shell -- ...`, which discards arguments) and verify each commit with `git show --stat` and `git status --porcelain`.
- Keep all five ARB catalogs (`app_en.arb`, `app_es.arb`, `app_pt_BR.arb`, `app_sr.arb`, `app_cnr.arb`) in key order with `@key` descriptions in `app_en.arb` so `test/l10n/arb_consistency_test.dart` passes.
- Exact English banner copy from spec:
  - Server (`offlineBannerMessage`): `"Can't reach the server. Showing cached content where available."`
  - Files (`offlineBannerFilesMessage`): `"Can't reach this library. Showing saved index."`
- Exact defaults from spec: `kReconnectCheckTimeout = Duration(seconds: 20)`, `kReconnectCooldown = Duration(seconds: 10)`, `kReconnectBackoff = [2s, 5s, 15s, 30s, 60s]`.

---

## File Structure

- `player/lib/core/sources/media_source.dart` — Define `ConnectionCheckResult` and update `MediaSource.checkConnection({bool refetch = false})`.
- `player/lib/core/sources/plex/plex_media_source.dart` — Forward `refetch` in `checkConnection` and return `ConnectionCheckResult.completed`.
- `player/lib/core/sources/jellyfin/jellyfin_media_source.dart` — Forward `refetch` in `checkConnection` and return `ConnectionCheckResult.completed`.
- `player/lib/core/sources/stash/stash_media_source.dart` — Update `checkConnection` signature and return `ConnectionCheckResult.completed`.
- `player/lib/core/sources/files/files_media_source.dart` — Update `checkConnection` signature and return `ConnectionCheckResult.completed`.
- `player/lib/core/sources/mydia/mydia_client.dart` — Add optional `isCredentialsAbsent` predicate; resolve `credentials()` first in `checkConnection()` and return `ConnectionCheckResult.stopRetrying` on unauthorized/absent credentials.
- `player/lib/core/sources/mydia/mydia_source.dart` — Update `checkConnection` signature forwarding to `client.checkConnection()`.
- `player/lib/core/sources/source_factories.dart` — Add confirmed-absent keychain latch in `buildMydiaSource` (Task 1); remove per-source `connectionRefreshBusProvider` listeners from `_plex`, `_stash`, `_jellyfin`, `buildMydiaSource` (Task 3).
- `player/lib/core/sources/connection/source_reconnector.dart` — State machine upgrades: `refetch` on last tier / `retryNow` / `onRefreshBus`, `stopRetrying`, `checkTimeout`, `connecting` continuation, leading-edge cooldown + trailing refresh, identity-guarded `detach` + `forget` (Task 2); lazy `sourceReconnectorProvider` (Task 3).
- `player/lib/core/sources/sources_providers.dart` — Push-register built `MediaSource` into `sourceReconnectorProvider` inside `mediaSourceProvider`, detach on dispose, and expose `mediaSourceBuilderProvider` for deterministic provider testing (Task 3).
- `player/lib/presentation/widgets/offline_banner.dart` — Isolate retry spinner with `_retryingFor` + `_retryToken` and branch copy on `SourceKind.files` (Task 4).
- `player/lib/l10n/app_{en,es,pt_BR,sr,cnr}.arb` — Soften `offlineBannerMessage` and add `offlineBannerFilesMessage` (Task 4).
- Tests:
  - `player/test/core/sources/plex/plex_media_source_test.dart`
  - `player/test/core/sources/jellyfin/jellyfin_media_source_test.dart`
  - `player/test/core/sources/mydia/mydia_client_test.dart`
  - `player/test/core/sources/mydia/mydia_lazy_transport_test.dart`
  - `player/test/core/sources/connection/source_reconnector_test.dart`
  - `player/test/core/sources/source_factories_test.dart`
  - `player/test/presentation/widgets/offline_banner_test.dart`

---

### Task 1: `MediaSource.checkConnection` contract & Mydia missing-credentials guard

**Files:**
- Modify: `player/lib/core/sources/media_source.dart:37-98`
- Modify: `player/lib/core/sources/plex/plex_media_source.dart:86-94`
- Modify: `player/lib/core/sources/jellyfin/jellyfin_media_source.dart:95-103`
- Modify: `player/lib/core/sources/stash/stash_media_source.dart:98-106`
- Modify: `player/lib/core/sources/files/files_media_source.dart:217-220`
- Modify: `player/lib/core/sources/mydia/mydia_client.dart:28-46,182-190`
- Modify: `player/lib/core/sources/mydia/mydia_source.dart:178-180`
- Modify: `player/lib/core/sources/source_factories.dart:290-344`
- Test: `player/test/core/sources/plex/plex_media_source_test.dart:83-91`
- Test: `player/test/core/sources/jellyfin/jellyfin_media_source_test.dart:51-100`
- Test: `player/test/core/sources/mydia/mydia_client_test.dart:825-923`
- Test: `player/test/core/sources/mydia/mydia_lazy_transport_test.dart:148-200`
- Test: `player/test/core/sources/connection/source_reconnector_test.dart:37-45`

**Interfaces:**
- Consumes: `RacingConnection.refresh({bool refetch = true})`, `SourceSecrets.hasAccountToken(ProviderAccount)`
- Produces:
  - `enum ConnectionCheckResult { completed, stopRetrying }` in `media_source.dart`
  - `Future<ConnectionCheckResult> MediaSource.checkConnection({bool refetch = false})`
  - `MydiaClient({..., bool Function()? isCredentialsAbsent})` and `Future<ConnectionCheckResult> MydiaClient.checkConnection()`
  - `buildMydiaClient(..., bool Function()? isCredentialsAbsent)`

- [ ] **Step 1: Write failing tests for `refetch` forwarding and Mydia missing-credentials handling**

In `player/test/core/sources/plex/plex_media_source_test.dart`, right after `'a connection check retries the known addresses only'` (around line 89), add:
```dart
  test('a connection check forwards refetch when asked', () async {
    final b = build();
    expect(
      await b.source.checkConnection(refetch: true),
      ConnectionCheckResult.completed,
    );
    expect(b.connection.refetches, [true]);
  });
```

In `player/test/core/sources/jellyfin/jellyfin_media_source_test.dart`, update `build()` to also return `FixedConnection connection` (`final connection = FixedConnection(FakeJellyfinServer.base);`), and add:
```dart
  test('checkConnection defaults refetch to false and forwards true', () async {
    final b = build();
    expect(await b.source.checkConnection(), ConnectionCheckResult.completed);
    expect(
      await b.source.checkConnection(refetch: true),
      ConnectionCheckResult.completed,
    );
    expect(b.connection.refetches, [false, true]);
  });
```

In `player/test/core/sources/mydia/mydia_client_test.dart`, inside `group('checkConnection', ...)`, add:
```dart
    test('returns stopRetrying when credentials fail with unauthorized', () async {
      var loads = 0;
      final client = MydiaClient(
        transport: transport,
        load: () async {
          loads++;
          throw const SourceException.unauthorized();
        },
        save: (_) async {},
        onUnauthorized: () => unauthorized++,
      );
      expect(
        await client.checkConnection(),
        ConnectionCheckResult.stopRetrying,
      );
      expect(client.status.value, SourceConnectionStatus.connecting);
      expect(loads, 1);
    });

    test('skips load when isCredentialsAbsent reports true', () async {
      var loads = 0;
      final client = MydiaClient(
        transport: transport,
        load: () async {
          loads++;
          throw const SourceException.unauthorized();
        },
        save: (_) async {},
        onUnauthorized: () => unauthorized++,
        isCredentialsAbsent: () => true,
      );
      expect(
        await client.checkConnection(),
        ConnectionCheckResult.stopRetrying,
      );
      expect(loads, 0);
    });
```

In `player/test/core/sources/mydia/mydia_lazy_transport_test.dart`, import `package:player/core/sources/media_source.dart`, add helper `_LockedThenUnlockedStorage`:
```dart
class _LockedThenUnlockedStorage extends _CountingStorage {
  bool locked = true;
  @override
  Future<String?> read(String key) async {
    if (locked) {
      reads++;
      return null;
    }
    return super.read(key);
  }

  @override
  Future<String?> readStrict(String key) async {
    if (locked) {
      reads++;
      throw StateError('keychain locked');
    }
    return super.readStrict(key);
  }
}
```
And add two tests in `main()`:
```dart
  test('absent credentials latch stops further keychain reads on checkConnection', () async {
    final storage = _CountingStorage();
    final source = _container(storage).read(_sourceProvider);
    expect(
      await source.checkConnection(),
      ConnectionCheckResult.stopRetrying,
    );
    final readsAfterFirst = storage.reads;
    expect(readsAfterFirst, greaterThan(0));

    expect(
      await source.checkConnection(),
      ConnectionCheckResult.stopRetrying,
    );
    expect(storage.reads, readsAfterFirst);
  });

  test('locked keychain returns stopRetrying without latching permanently', () async {
    final storage = _LockedThenUnlockedStorage()..locked = false;
    final p2p = _RecordingP2p();
    await writeMydiaCredentials(
      SourceSecrets(storage),
      guest.account,
      const MydiaCredentials(
        instanceId: 'inst-2',
        accessToken: 'at',
        nodeAddr: '{"id":"n1"}',
      ),
    );
    storage
      ..locked = true
      ..reads = 0;
    final source = _container(storage, p2p: p2p).read(_sourceProvider);
    expect(
      await source.checkConnection(),
      ConnectionCheckResult.stopRetrying,
    );
    final readsWhileLocked = storage.reads;

    storage.locked = false;
    expect(
      await source.checkConnection(),
      ConnectionCheckResult.completed,
    );
    expect(storage.reads, greaterThan(readsWhileLocked));
    expect(source.connection, SourceConnectionStatus.remote);
  });
```

- [ ] **Step 2: Run targeted tests to verify they fail**

Run from `.claude/worktrees/player-offline-mode-followups`:
```bash
./dev flutter test --concurrency=1 \
  test/core/sources/plex/plex_media_source_test.dart \
  test/core/sources/jellyfin/jellyfin_media_source_test.dart \
  test/core/sources/mydia/mydia_client_test.dart \
  test/core/sources/mydia/mydia_lazy_transport_test.dart
```
Expected: FAIL (compile error: `ConnectionCheckResult` undefined, `refetch` parameter undefined, `isCredentialsAbsent` undefined).

- [ ] **Step 3: Implement `ConnectionCheckResult`, updated `checkConnection`, and Mydia missing-credentials guard**

1. In `player/lib/core/sources/media_source.dart`, add right after `enum SourceConnectionStatus`:
```dart
/// Whether a connection check may be scheduled again if the source is still
/// unreachable. [stopRetrying] tells the reconnector to pause backoff (for
/// example when a Mydia account has no stored credentials to reach it with).
enum ConnectionCheckResult { completed, stopRetrying }
```
And update `MediaSource.checkConnection`:
```dart
  /// Looks once for the server and updates [statusListenable]. Never throws.
  /// With [refetch] true, sources whose addresses come from elsewhere (Plex,
  /// Jellyfin) re-fetch their candidate list before probing.
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async =>
      ConnectionCheckResult.completed;
```

2. In `player/lib/core/sources/plex/plex_media_source.dart`:
```dart
  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async {
    try {
      await client.connection.refresh(refetch: refetch);
    } catch (e) {
      debugPrint('[${source.kind.name}] Connection check failed: $e');
    }
    return ConnectionCheckResult.completed;
  }
```

3. In `player/lib/core/sources/jellyfin/jellyfin_media_source.dart`:
```dart
  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async {
    try {
      await client.connection.refresh(refetch: refetch);
    } catch (e) {
      debugPrint('[${source.kind.name}] Connection check failed: $e');
    }
    return ConnectionCheckResult.completed;
  }
```

4. In `player/lib/core/sources/stash/stash_media_source.dart`:
```dart
  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async {
    try {
      await client.connection.refresh();
    } catch (e) {
      debugPrint('[${source.kind.name}] Connection check failed: $e');
    }
    return ConnectionCheckResult.completed;
  }
```

5. In `player/lib/core/sources/files/files_media_source.dart`:
```dart
  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async {
    await probe();
    return ConnectionCheckResult.completed;
  }
```

6. In `player/lib/core/sources/mydia/mydia_client.dart`:
   Add `bool Function()? isCredentialsAbsent` -> `final bool Function()? _isCredentialsAbsent;` to `MydiaClient`, and update `checkConnection()`:
```dart
  /// Looks once for the server and updates [status]. Never throws.
  /// Returns [ConnectionCheckResult.stopRetrying] when stored credentials are
  /// unavailable so the reconnector does not poll the keychain indefinitely.
  Future<ConnectionCheckResult> checkConnection() async {
    if (_credentials == null && (_isCredentialsAbsent?.call() ?? false)) {
      return ConnectionCheckResult.stopRetrying;
    }
    try {
      await credentials();
    } on SourceException catch (e) {
      if (e.kind == SourceErrorKind.unauthorized) {
        return ConnectionCheckResult.stopRetrying;
      }
      return ConnectionCheckResult.completed;
    } catch (_) {
      return ConnectionCheckResult.completed;
    }
    try {
      await request(documentNodeQueryServerCompatibility);
    } catch (_) {
      // [_send] has already recorded what the attempt proved.
    }
    return ConnectionCheckResult.completed;
  }
```

7. In `player/lib/core/sources/mydia/mydia_source.dart`:
```dart
  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) =>
      client.checkConnection();
```

8. In `player/lib/core/sources/source_factories.dart`:
   - Add optional `bool Function()? isCredentialsAbsent` parameter to `buildMydiaClient` and forward to `MydiaClient`.
   - In `buildMydiaSource`:
```dart
  var credentialsAbsent = false;
  Future<MydiaCredentials> load() async {
    final stored = await readMydiaCredentials(secrets, source.account);
    if (stored != null) {
      credentialsAbsent = false;
      return stored;
    }
    if (await secrets.hasAccountToken(source.account) == false) {
      credentialsAbsent = true;
      _flagReauth(ref, source);
    }
    throw const SourceException.unauthorized();
  }
```
   Pass `isCredentialsAbsent: () => credentialsAbsent` to `buildMydiaClient`.

9. In `player/test/core/sources/connection/source_reconnector_test.dart`:
   Update `_Scripted.checkConnection` signature so the suite compiles:
```dart
  @override
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async {
    checks++;
    final gate = hold;
    if (gate != null) await gate.future;
    final next = answer;
    if (next != null) setStatus(next);
    return ConnectionCheckResult.completed;
  }
```

- [ ] **Step 4: Run targeted tests and verify they pass**

Run:
```bash
./dev flutter test --concurrency=1 \
  test/core/sources/plex/plex_media_source_test.dart \
  test/core/sources/jellyfin/jellyfin_media_source_test.dart \
  test/core/sources/mydia/mydia_client_test.dart \
  test/core/sources/mydia/mydia_lazy_transport_test.dart \
  test/core/sources/files/files_media_source_test.dart \
  test/core/sources/connection/source_reconnector_test.dart
```
Expected: All tests PASS.

- [ ] **Step 5: Commit**

```bash
git add \
  player/lib/core/sources/media_source.dart \
  player/lib/core/sources/plex/plex_media_source.dart \
  player/lib/core/sources/jellyfin/jellyfin_media_source.dart \
  player/lib/core/sources/stash/stash_media_source.dart \
  player/lib/core/sources/files/files_media_source.dart \
  player/lib/core/sources/mydia/mydia_client.dart \
  player/lib/core/sources/mydia/mydia_source.dart \
  player/lib/core/sources/source_factories.dart \
  player/test/core/sources/plex/plex_media_source_test.dart \
  player/test/core/sources/jellyfin/jellyfin_media_source_test.dart \
  player/test/core/sources/mydia/mydia_client_test.dart \
  player/test/core/sources/mydia/mydia_lazy_transport_test.dart \
  player/test/core/sources/connection/source_reconnector_test.dart
printf 'feat(player): add refetch flag and stopRetrying result to checkConnection\n' > /tmp/commit-msg-1601-1.txt
devenv shell -- git commit -F /tmp/commit-msg-1601-1.txt
git show --stat
```

---

### Task 2: `SourceReconnector` state machine upgrades

**Files:**
- Modify: `player/lib/core/sources/connection/source_reconnector.dart:1-165`
- Test: `player/test/core/sources/connection/source_reconnector_test.dart:20-195`
- Test: `player/test/presentation/widgets/offline_banner_test.dart:43-54`

**Interfaces:**
- Consumes: `ConnectionCheckResult`, `MediaSource.checkConnection({bool refetch = false})` from Task 1
- Produces:
  - `const kReconnectCheckTimeout = Duration(seconds: 20)`
  - `const kReconnectCooldown = Duration(seconds: 10)`
  - `SourceReconnector({required invalidate, backoff, checkTimeout, reconnectCooldown, DateTime Function()? now})`
  - `void attach(SourceId id, MediaSource? media)` (deferring invalidation to microtask if already reachable)
  - `void detach(SourceId id, [MediaSource? media])` (identity-guarded, preserves `_wasUnreachable` and cooldown state)
  - `void forget(SourceId id)` (full cleanup for deleted sources)
  - `Iterable<SourceId> get knownIds`
  - `void onRefreshBus()`
  - `Future<void> retryNow(SourceId id, {bool refetch = true})`

- [ ] **Step 1: Write failing unit tests in `source_reconnector_test.dart`**

Extend `_Scripted` in `player/test/core/sources/connection/source_reconnector_test.dart`:
```dart
class _Scripted extends FakeMediaSource {
  _Scripted({
    SourceConnectionStatus status = SourceConnectionStatus.unreachable,
    SourceKind kind = SourceKind.plex,
    SourceId id = _id,
  }) : _kind = kind,
       super(id: id) {
    setStatus(status);
  }

  final SourceKind _kind;
  int checks = 0;
  final refetches = <bool>[];
  SourceConnectionStatus? answer;
  ConnectionCheckResult result = ConnectionCheckResult.completed;
  Completer<void>? hold;
  final holds = <Completer<void>>[];

  @override
  SourceKind get kind => _kind;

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
```

Update existing `checkAllNow()` calls in `source_reconnector_test.dart` to `onRefreshBus()` and add unit tests inside `group('SourceReconnector', ...)`:
```dart
    test('refetches addresses on the last backoff tier and on retryNow/bus', () {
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
    });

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

    test('times out a hung check, unblocks retryNow, and reschedules backoff', () {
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
    });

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
        final down = _Scripted(id: _id, status: SourceConnectionStatus.unreachable);
        final up = _Scripted(id: idReachable, status: SourceConnectionStatus.remote);
        final idle = _Scripted(id: idIdle, status: SourceConnectionStatus.connecting);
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

    test('forget(id) clears remembered wasUnreachable and cancels cooldown timer', () {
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
        async.elapse(const Duration(seconds: 2));
        source.setStatus(SourceConnectionStatus.unreachable);
        source.setStatus(SourceConnectionStatus.remote);
        expect(async.pendingTimers, hasLength(1));

        reconnector.forget(_id);
        expect(async.pendingTimers, isEmpty);
        reconnector.dispose();
      });
    });
```

- [ ] **Step 2: Run test to verify it fails**

Run:
```bash
./dev flutter test --concurrency=1 test/core/sources/connection/source_reconnector_test.dart
```
Expected: FAIL (compile error: `onRefreshBus`, `checkTimeout`, `reconnectCooldown`, `now`, `forget` undefined).

- [ ] **Step 3: Implement `SourceReconnector` upgrades**

Update `player/lib/core/sources/connection/source_reconnector.dart` (lines 1-165, plus line 208 calling `reconnector.onRefreshBus()`):
- Add constants:
```dart
/// Bounds a single connection check so a half-open p2p stream cannot stall
/// backoff or the Retry spinner indefinitely. Slightly above
/// `SourceHttp.defaultTimeout` (15s) so normal HTTP timeouts fire first.
const kReconnectCheckTimeout = Duration(seconds: 20);

/// Minimum interval between `SourceRules.reconnected` invalidations for the
/// same source, preventing refetch storms on a flapping link.
const kReconnectCooldown = Duration(seconds: 10);
```
- Implement `SourceReconnector` with:
  - Constructor params: `required this._invalidate`, `this._backoff = kReconnectBackoff`, `this._checkTimeout = kReconnectCheckTimeout`, `this._reconnectCooldown = kReconnectCooldown`, `DateTime Function()? now` (`: _now = now ?? DateTime.now`).
  - `_tracked = <SourceId, _Tracked>{}`, `_wasUnreachable = <SourceId>{}`, `_cooldowns = <SourceId, _Cooldown>{}`.
  - `Iterable<SourceId> get knownIds => {..._tracked.keys, ..._wasUnreachable, ..._cooldowns.keys};`.
  - `static bool _isReachable(SourceConnectionStatus? s) => s == SourceConnectionStatus.local || s == SourceConnectionStatus.remote || s == SourceConnectionStatus.relay;`.
  - `attach(SourceId id, MediaSource? media)`: identity guard, closes previous `_Tracked`, registers listener, calls `_onStatus(id, deferInvalidate: true)`.
  - `detach(SourceId id, [MediaSource? media])`: if `media != null && !identical(_tracked[id]?.media, media)` return; `_tracked.remove(id)?.close();` (keeps `_wasUnreachable` and `_cooldowns`).
  - `forget(SourceId id)`: `_tracked.remove(id)?.close(); _wasUnreachable.remove(id); _cooldowns.remove(id)?.cancel();`.
  - `onRefreshBus()`: iterates `_tracked.entries.toList()`; skips `SourceKind.files`; retries `unreachable` or `(connecting && _wasUnreachable.contains(id))` with `retryNow(id, refetch: true)`; refreshes `_isReachable(t.status)` with `_refreshConnected(id, t)`; skips idle `connecting`.
  - `retryNow(SourceId id, {bool refetch = true})`: cancels timer, resets `attempt = 0`, returns `t.inFlight ?? _check(id, t, refetch: refetch)`.
  - `_refreshConnected(SourceId id, _Tracked t)`: returns `t.inFlight ?? _check(id, t, refetch: true)`.
  - `_scheduleNext(SourceId id, _Tracked t)`: skips `SourceKind.files`; computes `tierIndex = t.attempt.clamp(0, _backoff.length - 1)`, `delay = _backoff[tierIndex]`, `refetch = tierIndex >= _backoff.length - 1`, increments `t.attempt`, schedules timer calling `_check(id, t, refetch: refetch)`.
  - `_check(SourceId id, _Tracked t, {required bool refetch})`: awaits `t.media.checkConnection(refetch: refetch).timeout(_checkTimeout)`, catches `TimeoutException` (logs via `debugPrint`, keeps `ConnectionCheckResult.completed`) and general exceptions, clears `t.inFlight` only if `identical(t.inFlight, running)`, skips rescheduling if `result == ConnectionCheckResult.stopRetrying`, otherwise reschedules if `t.timer == null` and `(t.status == SourceConnectionStatus.unreachable || (t.status == SourceConnectionStatus.connecting && _wasUnreachable.contains(id)))`.
  - `_scheduleReconnectInvalidation(SourceId id, {required bool defer})`: leading-edge cooldown using `_now()`, zero timers on normal first recovery, single trailing `Timer(remaining, ...)` on rapid flaps within `_reconnectCooldown`. If `defer` is `true` (inside `attach`), schedules the immediate invalidation in `scheduleMicrotask` instead of synchronously during provider build.
  - `dispose()`: closes all `_tracked`, clears `_tracked` and `_wasUnreachable`, cancels and clears `_cooldowns`.
- Update `_FakeReconnector.retryNow` in `player/test/presentation/widgets/offline_banner_test.dart`:
```dart
  @override
  Future<void> retryNow(SourceId id, {bool refetch = true}) {
    retried.add(id);
    return pending.future;
  }
```

- [ ] **Step 4: Run tests to verify they pass**

Run:
```bash
./dev flutter test --concurrency=1 \
  test/core/sources/connection/source_reconnector_test.dart \
  test/presentation/widgets/offline_banner_test.dart
```
Expected: All tests PASS.

- [ ] **Step 5: Commit**

```bash
git add \
  player/lib/core/sources/connection/source_reconnector.dart \
  player/test/core/sources/connection/source_reconnector_test.dart \
  player/test/presentation/widgets/offline_banner_test.dart
printf 'feat(player): add backoff refetch, timeout, cooldown and stopRetrying to SourceReconnector\n' > /tmp/commit-msg-1601-2.txt
devenv shell -- git commit -F /tmp/commit-msg-1601-2.txt
git show --stat
```

---

### Task 3: Lazy push-registration in `mediaSourceProvider` & single `ConnectionRefreshBus` ownership

**Files:**
- Modify: `player/lib/core/sources/connection/source_reconnector.dart:165-225`
- Modify: `player/lib/core/sources/sources_providers.dart:582-605`
- Modify: `player/lib/core/sources/source_factories.dart:92-345`
- Test: `player/test/core/sources/connection/source_reconnector_test.dart:196-330`
- Test: `player/test/core/sources/source_factories_test.dart:223-395`
- Test: `player/test/core/sources/mydia/mydia_lazy_transport_test.dart:182-200`

**Interfaces:**
- Consumes: `SourceReconnector.attach`, `detach`, `forget`, `knownIds`, `onRefreshBus` from Task 2
- Produces:
  - `final mediaSourceBuilderProvider = Provider<MediaSource Function(Ref, Source)>((_) => buildThirdPartySource);` in `sources_providers.dart`
  - Lazy `sourceReconnectorProvider` (never reads `mediaSourceProvider(id)`)
  - `mediaSourceProvider(id)` attaches/detaches itself on build/dispose

- [ ] **Step 1: Write failing tests for lazy attachment and single bus ownership**

In `player/test/core/sources/connection/source_reconnector_test.dart`, replace `group('sourceReconnectorProvider', ...)` so it tests the real `mediaSourceProvider` via `mediaSourceBuilderProvider`:
```dart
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
```

In `player/test/core/sources/source_factories_test.dart`:
- Update the three Plex rediscovery tests (`'the servers of one account share a single plex.tv re-read'`, `'a Home user re-reads plex.tv with their own token'`, `'a re-read begun before a switch does not touch the new profile'`) so they prime/connect the source first (calling `await media.libraries()` or `checkConnection(refetch: true)` for the two-server dedup test) instead of expecting an idle `connecting` source to wake on resume.
- Add a test proving an unreachable Plex source is probed once (not twice) on a `ConnectionRefreshBus` resume ping:
```dart
  test('a resume ping checks an unreachable Plex source once, not twice', () async {
    final media = container.read(mediaSourceProvider(atticId))!;
    plex.status = 500;
    await media.checkConnection();
    expect(media.connection, SourceConnectionStatus.unreachable);
    int probes() =>
        plex.requests.where((r) => r.url.path == '/identity').length;
    final before = probes();
    container
        .read(connectionRefreshBusProvider)
        .ping(ConnectionRefreshReason.resume);
    await settle();
    expect(probes() - before, 1);
  });
```

In `player/test/core/sources/mydia/mydia_lazy_transport_test.dart`, import `package:player/core/sources/connection/source_reconnector.dart` and replace `'a resume ping makes a Mydia source check its connection'` with:
```dart
  test('a resume ping does not read credentials of an idle Mydia source', () async {
    final storage = _CountingStorage();
    final p2p = _RecordingP2p();
    await writeMydiaCredentials(
      SourceSecrets(storage),
      guest.account,
      const MydiaCredentials(
        instanceId: 'inst-2',
        accessToken: 'at',
        nodeAddr: '{"id":"n1"}',
      ),
    );
    storage.reads = 0;
    final c = _container(storage, p2p: p2p);
    final source = c.read(_sourceProvider);
    c.read(sourceReconnectorProvider).attach(guest.id, source);
    c.read(connectionRefreshBusProvider).ping(ConnectionRefreshReason.resume);
    await pumpEventQueue();
    expect(storage.reads, 0);
    expect(p2p.queries, isEmpty);
  });

  test('a resume ping checks an already-used Mydia source once', () async {
    final storage = _CountingStorage();
    final p2p = _RecordingP2p();
    await writeMydiaCredentials(
      SourceSecrets(storage),
      guest.account,
      const MydiaCredentials(
        instanceId: 'inst-2',
        accessToken: 'at',
        nodeAddr: '{"id":"n1"}',
      ),
    );
    final c = _container(storage, p2p: p2p);
    final source = c.read(_sourceProvider);
    c.read(sourceReconnectorProvider).attach(guest.id, source);
    await source.client.request(_ping);
    p2p.queries.clear();

    c.read(connectionRefreshBusProvider).ping(ConnectionRefreshReason.resume);
    await pumpEventQueue();
    expect(
      p2p.queries.where((q) => q.contains('query ServerCompatibility')),
      hasLength(1),
    );
  });
```

- [ ] **Step 2: Run targeted tests to verify they fail**

Run:
```bash
./dev flutter test --concurrency=1 \
  test/core/sources/connection/source_reconnector_test.dart \
  test/core/sources/source_factories_test.dart \
  test/core/sources/mydia/mydia_lazy_transport_test.dart
```
Expected: FAIL (`mediaSourceBuilderProvider` undefined, double-check count 2 instead of 1, idle Mydia source reads storage on resume).

- [ ] **Step 3: Implement lazy push-registration and single bus ownership**

1. In `player/lib/core/sources/connection/source_reconnector.dart`, simplify `sourceReconnectorProvider`:
```dart
/// The app's one reconnector. Built sources attach lazily from
/// [mediaSourceProvider]; `app.dart` reads this once at start so it stays
/// subscribed to [connectionRefreshBusProvider] and [sourcesProvider].
final sourceReconnectorProvider = Provider<SourceReconnector>((ref) {
  final reconnector = SourceReconnector(
    invalidate: (targets) => ref.read(invalidatorProvider).invalidate(targets),
  );
  ref.listen(sourcesProvider, (_, next) {
    final ids = {for (final s in next) s.id};
    for (final id in reconnector.knownIds.toList()) {
      if (!ids.contains(id)) reconnector.forget(id);
    }
  });
  final events = ref
      .read(connectionRefreshBusProvider)
      .events
      .listen((_) => reconnector.onRefreshBus());
  ref.onDispose(() {
    unawaited(events.cancel());
    reconnector.dispose();
  });
  return reconnector;
});
```

2. In `player/lib/core/sources/sources_providers.dart`:
   Import `connection/source_reconnector.dart` (`show sourceReconnectorProvider`), define `mediaSourceBuilderProvider`, and update `mediaSourceProvider`:
```dart
/// Builds a [MediaSource] for a stored [Source]. Overridable in tests.
final mediaSourceBuilderProvider = Provider<MediaSource Function(Ref, Source)>(
  (_) => buildThirdPartySource,
);

final mediaSourceProvider = Provider.family<MediaSource?, SourceId>((ref, id) {
  final exists = ref.watch(
    sourcesProvider.select((all) => all.any((s) => s.id == id)),
  );
  if (!exists) return null;
  final source = ref.read(sourcesProvider).firstWhere((s) => s.id == id);
  if (!canBuildSource(ref, source)) return null;
  final MediaSource media = ref.read(mediaSourceBuilderProvider)(ref, source);
  final reconnector = ref.read(sourceReconnectorProvider);
  reconnector.attach(id, media);
  ref.onDispose(() {
    reconnector.detach(id, media);
    media.dispose();
  });
  return media;
});
```

3. In `player/lib/core/sources/source_factories.dart`:
   - Remove unused `import 'connection/connection_refresh_bus.dart';` if no longer referenced.
   - Remove the `connectionRefreshBusProvider` listener and `onDispose: events.cancel` from `_plex`, `_stash`, `_jellyfin`, and `buildMydiaSource`.
   - Do not modify `files_providers.dart` (files keeps its probe + `_scanIfDue` bus listener).

- [ ] **Step 4: Run targeted tests to verify they pass**

Run:
```bash
./dev flutter test --concurrency=1 \
  test/core/sources/connection/source_reconnector_test.dart \
  test/core/sources/source_factories_test.dart \
  test/core/sources/mydia/mydia_lazy_transport_test.dart \
  test/core/sources/files/files_scan_controller_test.dart
```
Expected: All tests PASS.

- [ ] **Step 5: Commit**

```bash
git add \
  player/lib/core/sources/connection/source_reconnector.dart \
  player/lib/core/sources/sources_providers.dart \
  player/lib/core/sources/source_factories.dart \
  player/test/core/sources/connection/source_reconnector_test.dart \
  player/test/core/sources/source_factories_test.dart \
  player/test/core/sources/mydia/mydia_lazy_transport_test.dart
printf 'fix(player): attach sources lazily to reconnector and deduplicate bus listeners\n' > /tmp/commit-msg-1601-3.txt
devenv shell -- git commit -F /tmp/commit-msg-1601-3.txt
git show --stat
```

---

### Task 4: `OfflineBanner` spinner isolation, source-aware copy, & ARB updates

**Files:**
- Modify: `player/lib/presentation/widgets/offline_banner.dart:1-94`
- Modify: `player/lib/l10n/app_en.arb:1078-1082`
- Modify: `player/lib/l10n/app_es.arb:333-336`
- Modify: `player/lib/l10n/app_pt_BR.arb:333-336`
- Modify: `player/lib/l10n/app_sr.arb:1621-1627`
- Modify: `player/lib/l10n/app_cnr.arb:1621-1627`
- Test: `player/test/presentation/widgets/offline_banner_test.dart:43-178`

**Interfaces:**
- Consumes: `statusSourceIdFor`, `activeSourceIdProvider`, `mediaSourceProvider`, `sourceReconnectorProvider`, `SourceKind.files`
- Produces:
  - `AppLocalizations.offlineBannerMessage` (updated text)
  - `AppLocalizations.offlineBannerFilesMessage` (new key)
  - `OfflineBanner` with per-source spinner isolation and files-vs-server copy

- [ ] **Step 1: Write failing tests in `offline_banner_test.dart`**

Update `_FakeReconnector` in `player/test/presentation/widgets/offline_banner_test.dart` to track a separate `Completer<void>` per retried source so tests can complete source A after source B starts, and add `_FilesFakeMediaSource`:
```dart
class _FilesFakeMediaSource extends FakeMediaSource {
  _FilesFakeMediaSource({super.id = _idA});

  @override
  SourceKind get kind => SourceKind.files;
}

class _FakeReconnector extends SourceReconnector {
  _FakeReconnector() : super(invalidate: (_) async {});

  final retried = <SourceId>[];
  final pendingById = <SourceId, Completer<void>>{};

  Completer<void> pendingFor(SourceId id) =>
      pendingById.putIfAbsent(id, Completer<void>.new);

  Completer<void> get pending => pendingFor(retried.last);

  @override
  Future<void> retryNow(SourceId id, {bool refetch = true}) {
    retried.add(id);
    return pendingFor(id).future;
  }
}
```
Update line 110's expected string to `"Can't reach the server. Showing cached content where available."`, and add two new widget tests:
```dart
  testWidgets('Retry spinner does not carry over to another unreachable source', (
    tester,
  ) async {
    a.setStatus(SourceConnectionStatus.unreachable);
    b.setStatus(SourceConnectionStatus.unreachable);
    await pump(tester);

    // Tap Retry on source A -> spinner shows.
    await tester.tap(find.widgetWithText(BannerButton, 'Retry'));
    await tester.pump();
    expect(
      tester.widget<BannerButton>(find.byType(BannerButton)).isLoading,
      isTrue,
    );

    // Switch active source to unreachable source B -> spinner clears.
    container.read(selectedSourceIdProvider.notifier).select(_idB);
    await tester.pump();
    expect(
      tester.widget<BannerButton>(find.byType(BannerButton)).isLoading,
      isFalse,
    );

    // Start Retry on source B, then complete source A's earlier retry:
    // source B's spinner must remain active until B completes.
    await tester.tap(find.widgetWithText(BannerButton, 'Retry'));
    await tester.pump();
    expect(
      tester.widget<BannerButton>(find.byType(BannerButton)).isLoading,
      isTrue,
    );

    reconnector.pendingFor(_idA).complete();
    await tester.pump();
    await tester.pump();
    expect(
      tester.widget<BannerButton>(find.byType(BannerButton)).isLoading,
      isTrue,
    );

    reconnector.pendingFor(_idB).complete();
    await tester.pump();
    await tester.pump();
    expect(
      tester.widget<BannerButton>(find.byType(BannerButton)).isLoading,
      isFalse,
    );
  });

  testWidgets('shows files-specific copy for a files library', (tester) async {
    a = _FilesFakeMediaSource()..setStatus(SourceConnectionStatus.unreachable);
    await pump(tester);

    expect(
      find.text("Can't reach this library. Showing saved index."),
      findsOneWidget,
    );
  });
```

- [ ] **Step 2: Run test to verify it fails**

Run:
```bash
./dev flutter test --concurrency=1 test/presentation/widgets/offline_banner_test.dart
```
Expected: FAIL (old banner copy, spinner carries over to B, no files copy).

- [ ] **Step 3: Update ARB catalogs and `offline_banner.dart`**

1. Update ARB files in exact key order (immediately following `offlineBannerMessage`):
   - `player/lib/l10n/app_en.arb`:
     ```json
       "offlineBannerMessage": "Can't reach the server. Showing cached content where available.",
       "@offlineBannerMessage": {"description": "Banner shown at the top of the screen when the server cannot be reached."},
       "offlineBannerFilesMessage": "Can't reach this library. Showing saved index.",
       "@offlineBannerFilesMessage": {"description": "Banner shown at the top of the screen when a files library's folder, share or lending device cannot be reached."},
     ```
   - `player/lib/l10n/app_es.arb`:
     ```json
       "offlineBannerMessage": "No se puede conectar con el servidor. Mostrando el contenido en caché disponible.",
       "offlineBannerFilesMessage": "No se puede acceder a esta biblioteca. Mostrando el índice guardado.",
     ```
   - `player/lib/l10n/app_pt_BR.arb`:
     ```json
       "offlineBannerMessage": "Não foi possível acessar o servidor. Mostrando o conteúdo em cache disponível.",
       "offlineBannerFilesMessage": "Não foi possível acessar esta biblioteca. Mostrando o índice salvo.",
     ```
   - `player/lib/l10n/app_sr.arb`:
     ```json
         "offlineBannerMessage": "Сервер није доступан. Приказује се кеширани садржај где је доступан.",
         "@offlineBannerMessage": {
             "description": "Banner shown at the top of the screen when the server cannot be reached."
         },
         "offlineBannerFilesMessage": "Ова библиотека није доступна. Приказује се сачувани индекс.",
         "@offlineBannerFilesMessage": {
             "description": "Banner shown at the top of the screen when a files library's folder, share or lending device cannot be reached."
         },
     ```
   - `player/lib/l10n/app_cnr.arb`:
     ```json
         "offlineBannerMessage": "Server nije dostupan. Prikazuje se keširani sadržaj gdje je dostupan.",
         "@offlineBannerMessage": {
             "description": "Banner shown at the top of the screen when the server cannot be reached."
         },
         "offlineBannerFilesMessage": "Ova biblioteka nije dostupna. Prikazuje se sačuvani indeks.",
         "@offlineBannerFilesMessage": {
             "description": "Banner shown at the top of the screen when a files library's folder, share or lending device cannot be reached."
         },
     ```

2. Update `player/lib/presentation/widgets/offline_banner.dart`:
   Import `../../core/sources/source.dart`.
   Replace `_OfflineBannerState`:
```dart
class _OfflineBannerState extends ConsumerState<OfflineBanner> {
  SourceId? _retryingFor;
  int _retryToken = 0;

  Future<void> _retryConnection(SourceId? id) async {
    if (id == null) return;
    final token = ++_retryToken;
    setState(() => _retryingFor = id);

    try {
      // A check, not a rebuild: a rebuilt source starts at "connecting",
      // which lifts the banner until its first request fails again.
      await ref.read(sourceReconnectorProvider).retryNow(id);
    } finally {
      if (mounted && _retryToken == token) {
        setState(() => _retryingFor = null);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final currentId = statusSourceIdFor(
      widget.location,
      active: ref.watch(activeSourceIdProvider),
    );
    final isFiles =
        currentId != null &&
        ref.watch(mediaSourceProvider(currentId))?.kind == SourceKind.files;
    final isRetrying = _retryingFor != null && _retryingFor == currentId;
    final message = isFiles
        ? context.l10n.offlineBannerFilesMessage
        : context.l10n.offlineBannerMessage;
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
      decoration: BoxDecoration(
        color: AppColors.warning.withValues(alpha: 0.15),
        border: Border(
          bottom: BorderSide(
            color: AppColors.warning.withValues(alpha: 0.3),
            width: 1,
          ),
        ),
      ),
      child: SafeArea(
        bottom: false,
        child: Row(
          children: [
            const Icon(
              Icons.cloud_off_rounded,
              size: 18,
              color: AppColors.warning,
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                message,
                style: const TextStyle(
                  fontSize: 13,
                  fontWeight: FontWeight.w500,
                  color: AppColors.warning,
                ),
              ),
            ),
            const SizedBox(width: 12),
            BannerButton(
              label: context.l10n.commonRetry,
              color: AppColors.warning,
              isLoading: isRetrying,
              onPressed: () => _retryConnection(currentId),
            ),
          ],
        ),
      ),
    );
  }
}
```

- [ ] **Step 4: Regenerate l10n, run targeted tests, analyze, and full player suite**

Run:
```bash
./dev flutter pub get
./dev flutter test --concurrency=1 \
  test/presentation/widgets/offline_banner_test.dart \
  test/l10n/arb_consistency_test.dart
./dev flutter analyze
./dev player test
```
Expected: `arb_consistency_test.dart` PASS, `offline_banner_test.dart` PASS, `flutter analyze` zero issues, full `./dev player test` PASS.

- [ ] **Step 5: Commit**

```bash
git add \
  player/lib/presentation/widgets/offline_banner.dart \
  player/lib/l10n/app_en.arb \
  player/lib/l10n/app_es.arb \
  player/lib/l10n/app_pt_BR.arb \
  player/lib/l10n/app_sr.arb \
  player/lib/l10n/app_cnr.arb \
  player/test/presentation/widgets/offline_banner_test.dart
printf 'fix(player): isolate offline banner retry spinner and refine copy\n' > /tmp/commit-msg-1601-4.txt
devenv shell -- git commit -F /tmp/commit-msg-1601-4.txt
git show --stat
```
