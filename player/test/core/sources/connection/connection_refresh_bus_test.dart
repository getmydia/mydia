import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/p2p/p2p_service.dart';
import 'package:player/core/sources/connection/connection_refresh_bus.dart';

class _RecordingP2pService extends P2pService {
  int networkChanges = 0;

  @override
  Future<void> networkChanged() async => networkChanges++;
}

void main() {
  test('async error during listen does not surface as uncaught', () async {
    final controller = StreamController<Object?>.broadcast(
      onListen: () {
        Timer.run(() => throw StateError('no bus'));
      },
    );
    final container = ProviderContainer(
      overrides: [
        connectivityChangesProvider.overrideWithValue(controller.stream),
      ],
    );
    addTearDown(() async {
      container.dispose();
      await controller.close();
    });

    container.read(networkChangeRefreshProvider);
    await Future<void>.delayed(const Duration(milliseconds: 20));
    // An uncaught error would fail the test here.
  });

  test('network events reach the p2p host and ping the bus', () async {
    final p2p = _RecordingP2pService();
    final controller = StreamController<Object?>.broadcast();
    final container = ProviderContainer(
      overrides: [
        p2pServiceProvider.overrideWithValue(p2p),
        connectivityChangesProvider.overrideWithValue(controller.stream),
      ],
    );
    addTearDown(() async {
      container.dispose();
      await controller.close();
    });
    final events = <ConnectionRefreshReason>[];
    container.read(connectionRefreshBusProvider).events.listen(events.add);
    container.read(networkChangeRefreshProvider);
    controller.add(null);
    await Future<void>.delayed(Duration.zero);
    expect(p2p.networkChanges, 1);
    expect(events, [ConnectionRefreshReason.network]);
  });
}
