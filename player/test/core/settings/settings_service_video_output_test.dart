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
    expect(storage.contents, {'video_surface_failed_version': '1.5.0'});
  });

  test(
    'migrates legacy_mac_video_output to legacy_video_output once',
    () async {
      final storage = MockAuthStorage();
      await storage.write('legacy_mac_video_output', 'true');
      final service = SettingsService(storage: storage);

      expect(await service.getLegacyVideoOutput(), isTrue);
      expect(storage.contents, {'legacy_video_output': 'true'});
      expect(await service.getLegacyVideoOutput(), isTrue);
    },
  );

  test('migrates mac_surface_failed_version', () async {
    final storage = MockAuthStorage();
    await storage.write('mac_surface_failed_version', '1.2.3');
    final service = SettingsService(storage: storage);

    expect(await service.getSurfaceFailedVersion(), '1.2.3');
    expect(storage.contents, {'video_surface_failed_version': '1.2.3'});
  });

  test('new key wins over an old one', () async {
    final storage = MockAuthStorage();
    await storage.write('legacy_mac_video_output', 'true');
    await storage.write('legacy_video_output', 'false');
    await storage.write('mac_surface_failed_version', '1.0.0');
    await storage.write('video_surface_failed_version', '2.0.0');
    final service = SettingsService(storage: storage);

    expect(await service.getLegacyVideoOutput(), isFalse);
    expect(await service.getSurfaceFailedVersion(), '2.0.0');
    expect(storage.contents, {
      'legacy_video_output': 'false',
      'video_surface_failed_version': '2.0.0',
    });
  });

  test('a refused copy keeps the old key and still answers', () async {
    final storage = MockAuthStorage();
    await storage.write('legacy_mac_video_output', 'true');
    storage.failWriteKeys.add('legacy_video_output');
    final service = SettingsService(storage: storage);

    expect(await service.getLegacyVideoOutput(), isTrue);
    expect(storage.contents, {'legacy_mac_video_output': 'true'});

    storage.failWriteKeys.clear();
    expect(await service.getLegacyVideoOutput(), isTrue);
    expect(storage.contents, {'legacy_video_output': 'true'});
  });

  test('a refused cleanup still answers with the migrated value', () async {
    final storage = MockAuthStorage();
    await storage.write('mac_surface_failed_version', '1.2.3');
    storage.failDeleteKeys.add('mac_surface_failed_version');
    final service = SettingsService(storage: storage);

    expect(await service.getSurfaceFailedVersion(), '1.2.3');
    expect(storage.contents, {
      'mac_surface_failed_version': '1.2.3',
      'video_surface_failed_version': '1.2.3',
    });
  });
}
