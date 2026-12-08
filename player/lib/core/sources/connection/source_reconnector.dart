/// Brings unreachable sources back without the viewer doing anything: checks
/// each one on a backoff, checks again at once when the app returns to the
/// foreground or the network changes, and refreshes what its screens show
/// when it answers again.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../cache/invalidation_target.dart';
import '../../cache/watcher_registry.dart';
import '../cache/source_rules.dart';
import '../media_source.dart';
import '../source.dart';
import '../sources_providers.dart';
import 'connection_refresh_bus.dart';

/// The wait before each check while a source stays unreachable. The last
/// entry repeats.
const kReconnectBackoff = [
  Duration(seconds: 2),
  Duration(seconds: 5),
  Duration(seconds: 15),
  Duration(seconds: 30),
  Duration(seconds: 60),
];

/// Bounds a single connection check so a half-open p2p stream cannot stall
/// backoff or the Retry spinner indefinitely. Slightly above
/// `SourceHttp.defaultTimeout` (15s) so normal HTTP timeouts fire first.
const kReconnectCheckTimeout = Duration(seconds: 20);

/// Minimum interval between `SourceRules.reconnected` invalidations for the
/// same source, preventing refetch storms on a flapping link.
const kReconnectCooldown = Duration(seconds: 10);

class SourceReconnector {
  SourceReconnector({
    required this._invalidate,
    this._backoff = kReconnectBackoff,
    this._checkTimeout = kReconnectCheckTimeout,
    this._reconnectCooldown = kReconnectCooldown,
    DateTime Function()? now,
  }) : _now = now ?? DateTime.now;

  final Future<void> Function(Set<InvalidationTarget> targets) _invalidate;
  final List<Duration> _backoff;
  final Duration _checkTimeout;
  final Duration _reconnectCooldown;
  final DateTime Function() _now;
  final _tracked = <SourceId, _Tracked>{};
  final _wasUnreachable = <SourceId>{};
  final _cooldowns = <SourceId, _Cooldown>{};

  Iterable<SourceId> get knownIds => {
    ..._tracked.keys,
    ..._wasUnreachable,
    ..._cooldowns.keys,
  };

  static bool _isReachable(SourceConnectionStatus? s) =>
      s == SourceConnectionStatus.local ||
      s == SourceConnectionStatus.remote ||
      s == SourceConnectionStatus.relay;

  bool _shouldRetry(SourceId id, _Tracked t) =>
      t.status == SourceConnectionStatus.unreachable ||
      (t.status == SourceConnectionStatus.connecting &&
          _wasUnreachable.contains(id));

  /// Follows [media] as source [id]'s instance, replacing any earlier one.
  /// Null stops following [id].
  void attach(SourceId id, MediaSource? media) {
    final previous = _tracked[id];
    if (identical(previous?.media, media)) return;
    if (media == null) {
      detach(id);
      return;
    }
    previous?.close();
    final tracked = _Tracked(media, () => _onStatus(id));
    _tracked[id] = tracked;
    media.statusListenable.addListener(tracked.listener);
    _onStatus(id, deferInvalidate: true);
  }

  /// Stops following source [id]. When [media] is given, does nothing if [id]
  /// is already bound to a different instance (so a late `onDispose` from an
  /// earlier provider cannot detach the replacement).
  ///
  /// Preserves remembered unreachable and cooldown state across rebuilds; use
  /// [forget] when a source is removed.
  void detach(SourceId id, [MediaSource? media]) {
    if (media != null && !identical(_tracked[id]?.media, media)) return;
    _tracked.remove(id)?.close();
  }

  /// Clears all tracking, remembered unreachable state, and cooldown timers
  /// for a removed source.
  void forget(SourceId id) {
    _tracked.remove(id)?.close();
    _wasUnreachable.remove(id);
    _cooldowns.remove(id)?.cancel();
  }

  /// Reacts to a foreground resume or network change: retries unreachable
  /// (and previously-unreachable connecting) sources now, refreshes reachable
  /// sources once, and skips idle connecting and files sources.
  void onRefreshBus() {
    for (final MapEntry(key: id, value: t) in _tracked.entries.toList()) {
      if (t.media.kind == SourceKind.files) continue;
      if (_shouldRetry(id, t) || t.needsResumeRetry) {
        unawaited(retryNow(id, refetch: true));
      } else if (_isReachable(t.status)) {
        unawaited(_refreshConnected(id, t));
      }
    }
  }

  /// Checks source [id] now and restarts its backoff. Completes when the
  /// check returns; joins one already running unless [refetch] is true and the
  /// running check did not refetch, in which case one follow-up refetch runs.
  Future<void> retryNow(SourceId id, {bool refetch = true}) {
    final t = _tracked[id];
    if (t == null) return Future.value();
    t.timer?.cancel();
    t.timer = null;
    t.attempt = 0;
    final existing = t.inFlight;
    if (existing == null) return _check(id, t, refetch: refetch);
    if (!refetch || t.inFlightRefetch) return existing;
    return t.pendingRefetch ??= () async {
      await existing;
      if (!identical(_tracked[id], t) ||
          (!_shouldRetry(id, t) && !t.needsResumeRetry)) {
        return;
      }
      t.timer?.cancel();
      t.timer = null;
      t.attempt = 0;
      await (t.inFlight ?? _check(id, t, refetch: true));
    }().whenComplete(() => t.pendingRefetch = null);
  }

  Future<void> _refreshConnected(SourceId id, _Tracked t) =>
      t.inFlight ?? _check(id, t, refetch: true);

  void dispose() {
    for (final t in _tracked.values) {
      t.close();
    }
    _tracked.clear();
    _wasUnreachable.clear();
    for (final c in _cooldowns.values) {
      c.cancel();
    }
    _cooldowns.clear();
  }

  void _onStatus(SourceId id, {bool deferInvalidate = false}) {
    final t = _tracked[id];
    if (t == null) return;
    switch (t.status) {
      case SourceConnectionStatus.unreachable:
        _wasUnreachable.add(id);
        if (t.timer == null && t.inFlight == null) _scheduleNext(id, t);
      case SourceConnectionStatus.local ||
          SourceConnectionStatus.remote ||
          SourceConnectionStatus.relay:
        t.timer?.cancel();
        t.timer = null;
        t.attempt = 0;
        t.needsResumeRetry = false;
        if (_wasUnreachable.remove(id)) {
          _scheduleReconnectInvalidation(id, defer: deferInvalidate);
        }
      case SourceConnectionStatus.connecting:
        if (_wasUnreachable.contains(id) &&
            t.timer == null &&
            t.inFlight == null) {
          _scheduleNext(id, t);
        }
    }
  }

  void _scheduleReconnectInvalidation(SourceId id, {required bool defer}) {
    final cooldown = _cooldowns.putIfAbsent(id, _Cooldown.new);
    final now = _now();
    final last = cooldown.lastInvalidatedAt;
    final elapsed = last == null ? null : now.difference(last);
    if (elapsed == null ||
        elapsed.isNegative ||
        elapsed >= _reconnectCooldown) {
      cooldown.cancel();
      cooldown.lastInvalidatedAt = now;
      final tracked = _tracked[id];
      void run() {
        if (tracked == null ||
            !identical(_tracked[id], tracked) ||
            !_isReachable(tracked.status)) {
          return;
        }
        unawaited(_invalidate(SourceRules.reconnected(id)));
      }

      if (defer) {
        scheduleMicrotask(run);
      } else {
        run();
      }
      return;
    }
    if (cooldown.trailingTimer != null) return;
    final remaining = _reconnectCooldown - elapsed;
    cooldown.trailingTimer = Timer(remaining, () {
      cooldown.trailingTimer = null;
      final t = _tracked[id];
      if (t == null || !_isReachable(t.status)) return;
      cooldown.lastInvalidatedAt = _now();
      unawaited(_invalidate(SourceRules.reconnected(id)));
    });
  }

  void _scheduleNext(SourceId id, _Tracked t) {
    // A files source browses its local index; there is no server to find.
    if (t.media.kind == SourceKind.files || _backoff.isEmpty) return;
    final tierIndex = t.attempt.clamp(0, _backoff.length - 1);
    final delay = _backoff[tierIndex];
    final refetch = tierIndex >= _backoff.length - 1;
    t.attempt++;
    t.timer = Timer(delay, () {
      t.timer = null;
      unawaited(t.inFlight ?? _check(id, t, refetch: refetch));
    });
  }

  Future<void> _check(SourceId id, _Tracked t, {required bool refetch}) {
    final completer = Completer<void>();
    final running = completer.future;
    t.inFlight = running;
    t.inFlightRefetch = refetch;
    unawaited(() async {
      var result = ConnectionCheckResult.completed;
      try {
        result = await t.media
            .checkConnection(refetch: refetch)
            .timeout(_checkTimeout);
      } on TimeoutException {
        debugPrint('[Reconnect] Check for $id timed out after $_checkTimeout');
      } catch (e) {
        debugPrint('[Reconnect] Check for $id failed: $e');
      } finally {
        if (identical(t.inFlight, running)) {
          t.inFlight = null;
          t.inFlightRefetch = false;
        }
        if (identical(_tracked[id], t)) {
          if (result == ConnectionCheckResult.stopRetrying) {
            t.needsResumeRetry = t.status == SourceConnectionStatus.connecting;
          } else {
            t.needsResumeRetry = false;
            if (t.timer == null && _shouldRetry(id, t)) {
              _scheduleNext(id, t);
            }
          }
        }
        completer.complete();
      }
    }());
    return running;
  }
}

class _Tracked {
  _Tracked(this.media, this.listener);

  final MediaSource media;
  final VoidCallback listener;
  Timer? timer;
  Future<void>? inFlight;
  bool inFlightRefetch = false;
  Future<void>? pendingRefetch;
  bool needsResumeRetry = false;
  int attempt = 0;

  SourceConnectionStatus get status => media.statusListenable.value;

  void close() {
    timer?.cancel();
    timer = null;
    try {
      media.statusListenable.removeListener(listener);
    } catch (_) {
      // The instance was disposed first; it has no listeners left.
    }
  }
}

class _Cooldown {
  DateTime? lastInvalidatedAt;
  Timer? trailingTimer;

  void cancel() {
    trailingTimer?.cancel();
    trailingTimer = null;
  }
}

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
