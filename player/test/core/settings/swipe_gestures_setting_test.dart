import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/settings/swipe_gestures_setting.dart';

import '../../test_utils/mock_auth_storage.dart';

void main() {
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
