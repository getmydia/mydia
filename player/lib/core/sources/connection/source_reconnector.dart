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

class SourceReconnector {
  SourceReconnector({
    required this._invalidate,
    this._backoff = kReconnectBackoff,
  });

  final Future<void> Function(Set<InvalidationTarget> targets) _invalidate;
  final List<Duration> _backoff;
  final _tracked = <SourceId, _Tracked>{};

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
    final tracked = _Tracked(media, () => _onStatus(id))
      ..wasUnreachable = previous?.wasUnreachable ?? false;
    _tracked[id] = tracked;
    media.statusListenable.addListener(tracked.listener);
    _onStatus(id);
  }

  /// Stops following source [id].
  void detach(SourceId id) => _tracked.remove(id)?.close();

  /// Checks every unreachable source now and restarts its backoff.
  void checkAllNow() {
    for (final MapEntry(key: id, value: t) in _tracked.entries.toList()) {
      if (t.status == SourceConnectionStatus.unreachable) {
        unawaited(retryNow(id));
      }
    }
  }

  /// Checks source [id] now and restarts its backoff. Completes when the
  /// check returns; joins one already running.
  Future<void> retryNow(SourceId id) {
    final t = _tracked[id];
    if (t == null) return Future.value();
    t.timer?.cancel();
    t.timer = null;
    t.attempt = 0;
    return t.inFlight ?? _check(id, t);
  }

  void dispose() {
    for (final t in _tracked.values) {
      t.close();
    }
    _tracked.clear();
  }

  void _onStatus(SourceId id) {
    final t = _tracked[id];
    if (t == null) return;
    switch (t.status) {
      case SourceConnectionStatus.unreachable:
        t.wasUnreachable = true;
        if (t.timer == null && t.inFlight == null) _scheduleNext(id, t);
      case SourceConnectionStatus.local ||
          SourceConnectionStatus.remote ||
          SourceConnectionStatus.relay:
        t.timer?.cancel();
        t.timer = null;
        t.attempt = 0;
        if (t.wasUnreachable) {
          t.wasUnreachable = false;
          unawaited(_invalidate(SourceRules.reconnected(id)));
        }
      case SourceConnectionStatus.connecting:
        break;
    }
  }

  void _scheduleNext(SourceId id, _Tracked t) {
    // A files source browses its local index; there is no server to find.
    if (t.media.kind == SourceKind.files) return;
    final delay = _backoff[t.attempt.clamp(0, _backoff.length - 1)];
    t.attempt++;
    t.timer = Timer(delay, () {
      t.timer = null;
      unawaited(_check(id, t));
    });
  }

  Future<void> _check(SourceId id, _Tracked t) {
    final running = () async {
      try {
        await t.media.checkConnection();
      } catch (e) {
        debugPrint('[Reconnect] Check for $id failed: $e');
      }
    }();
    t.inFlight = running;
    return running.whenComplete(() {
      t.inFlight = null;
      if (!identical(_tracked[id], t)) return;
      if (t.status == SourceConnectionStatus.unreachable && t.timer == null) {
        _scheduleNext(id, t);
      }
    });
  }
}

class _Tracked {
  _Tracked(this.media, this.listener);

  final MediaSource media;
  final VoidCallback listener;
  Timer? timer;
  Future<void>? inFlight;
  int attempt = 0;

  /// Whether the source has been unreachable since it last answered,
  /// carried across a rebuilt instance.
  bool wasUnreachable = false;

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

/// The app's one reconnector, following every source in [sourcesProvider].
/// `app.dart` reads it once at start.
final sourceReconnectorProvider = Provider<SourceReconnector>((ref) {
  final reconnector = SourceReconnector(
    invalidate: (targets) => ref.read(invalidatorProvider).invalidate(targets),
  );
  final subscriptions = <SourceId, ProviderSubscription<MediaSource?>>{};

  void sync(List<Source> sources) {
    final ids = {for (final s in sources) s.id};
    for (final id in subscriptions.keys.toList()) {
      if (ids.contains(id)) continue;
      subscriptions.remove(id)?.close();
      reconnector.detach(id);
    }
    for (final id in ids) {
      subscriptions[id] ??= ref.listen(
        mediaSourceProvider(id),
        (_, media) => reconnector.attach(id, media),
        fireImmediately: true,
      );
    }
  }

  // A change to the list can be noticed while another provider is building
  // a source of it (the first read of a new source flushes sourcesProvider
  // from inside mediaSourceProvider's build), and listening to that source
  // then would read it half-built. So a change is followed one microtask
  // later, against the list as it stands by then.
  var disposed = false;
  var pending = false;
  ref.listen(sourcesProvider, (_, _) {
    if (pending) return;
    pending = true;
    scheduleMicrotask(() {
      pending = false;
      if (!disposed) sync(ref.read(sourcesProvider));
    });
  });
  sync(ref.read(sourcesProvider));
  final events = ref
      .read(connectionRefreshBusProvider)
      .events
      .listen((_) => reconnector.checkAllNow());
  ref.onDispose(() {
    disposed = true;
    unawaited(events.cancel());
    for (final s in subscriptions.values) {
      s.close();
    }
    reconnector.dispose();
  });
  return reconnector;
});
