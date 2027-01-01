import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/settings/swipe_gestures_setting.dart';

import '../../test_utils/mock_auth_storage.dart';

/// Holds every read until [release] completes.
class _SlowReadStorage extends MockAuthStorage {
  final release = Completer<void>();

  @override
  Future<String?> read(String key) async {
    final stored = await super.read(key);
    await release.future;
    return stored;
  }
}

void main() {
  test('a choice made before the stored value loads is kept', () async {
    final storage = _SlowReadStorage();
    final container = ProviderContainer(
      overrides: [
        coreSettingsServiceProvider.overrideWithValue(
          SettingsService(storage: storage),
        ),
      ],
    );
    addTearDown(container.dispose);
    container.listen(swipeGesturesEnabledProvider, (_, _) {});

    await container.read(swipeGesturesEnabledProvider.notifier).set(false);
    storage.release.complete();
    await pumpEventQueue();

    expect(container.read(swipeGesturesEnabledProvider).value, isFalse);
  });

  test('on until turned off, and the choice survives a clear', () async {
    final storage = MockAuthStorage();
    final service = SettingsService(storage: storage);
    final container = ProviderContainer(
      overrides: [coreSettingsServiceProvider.overrideWithValue(service)],
    );
    addTearDown(container.dispose);
    container.listen(swipeGesturesEnabledProvider, (_, _) {});

    expect(await container.read(swipeGesturesEnabledProvider.future), isTrue);

    await container.read(swipeGesturesEnabledProvider.notifier).set(false);
    expect(container.read(swipeGesturesEnabledProvider).value, isFalse);

    await service.clearSettings();
    expect(await service.getSwipeGesturesEnabled(), isFalse);
  });
}
