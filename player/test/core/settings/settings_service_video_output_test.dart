import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/settings/settings_service.dart';

import '../../test_utils/mock_auth_storage.dart';

void main() {
  test('the legacy video output is off until the viewer turns it on', () async {
    final service = SettingsService(storage: MockAuthStorage());

    expect(await service.getLegacyVideoOutput(), isFalse);
  });

  test('the legacy choice round-trips through storage', () async {
    final storage = MockAuthStorage();
    final service = SettingsService(storage: storage);

    await service.setLegacyVideoOutput(true);
    expect(await service.getLegacyVideoOutput(), isTrue);
    expect(storage.contents, {'legacy_video_output': 'true'});

    await service.setLegacyVideoOutput(false);
    expect(await service.getLegacyVideoOutput(), isFalse);
  });

  test('no surface failure is recorded by default', () async {
    final service = SettingsService(storage: MockAuthStorage());

    expect(await service.getSurfaceFailedVersion(), isNull);
  });

  test('the failed version round-trips through storage', () async {
    final storage = MockAuthStorage();
    final service = SettingsService(storage: storage);

    await service.setSurfaceFailedVersion('1.5.0');
    expect(await service.getSurfaceFailedVersion(), '1.5.0');
    expect(storage.contents, {'mac_surface_failed_version': '1.5.0'});
  });

  test('the macOS-era key is honored while the new key is unset', () async {
    final storage = MockAuthStorage()
      ..seedData({'legacy_mac_video_output': 'true'});
    final service = SettingsService(storage: storage);

    expect(await service.getLegacyVideoOutput(), isTrue);
  });

  test('the new key wins over the macOS-era key once written', () async {
    final storage = MockAuthStorage()
      ..seedData({'legacy_mac_video_output': 'true'});
    final service = SettingsService(storage: storage);

    await service.setLegacyVideoOutput(false);

    expect(storage.contents['legacy_video_output'], 'false');
    expect(storage.contents['legacy_mac_video_output'], 'true');
    expect(await service.getLegacyVideoOutput(), isFalse);
  });

  test('a write announces the new key on the changes stream', () async {
    final service = SettingsService(storage: MockAuthStorage());
    final seen = <String>[];
    final sub = SettingsService.changes.listen(seen.add);

    await service.setLegacyVideoOutput(true);
    await Future<void>.delayed(Duration.zero);
    await sub.cancel();

    expect(seen, contains('legacy_video_output'));
  });
}
