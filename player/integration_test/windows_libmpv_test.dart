import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:media_kit/media_kit.dart';

/// Parses "mpv v0.42.0-248-g97f1d5071" or "mpv 0.36.0" into (major, minor).
({int major, int minor})? parseMpvVersion(String raw) {
  final match = RegExp(r'(\d+)\.(\d+)').firstMatch(raw);
  if (match == null) return null;
  return (major: int.parse(match.group(1)!), minor: int.parse(match.group(2)!));
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  final skip = Platform.isWindows ? null : 'Windows only';

  setUpAll(() {
    if (Platform.isWindows) MediaKit.ensureInitialized();
  });

  testWidgets(
    'bundled libmpv is 0.39 or newer',
    (tester) async {
      final player = Player();
      addTearDown(player.dispose);

      final raw = await (player.platform as NativePlayer).getProperty(
        'mpv-version',
      );
      final version = parseMpvVersion(raw);
      expect(version, isNotNull, reason: 'unparseable mpv-version: $raw');
      expect(
        version!.major > 0 || version.minor >= 39,
        isTrue,
        reason: 'mpv-version was $raw',
      );
    },
    skip: skip != null,
    timeout: const Timeout(Duration(minutes: 3)),
  );

  testWidgets(
    'vo can be set to gpu-next',
    (tester) async {
      final player = Player();
      addTearDown(player.dispose);

      final native = player.platform as NativePlayer;

      expect(
        await native.getProperty('vo'),
        isNot('gpu-next'),
        reason: 'the test proves nothing if gpu-next was already selected',
      );
      await native.setProperty('vo', 'gpu-next');
      expect(await native.getProperty('vo'), 'gpu-next');
    },
    skip: skip != null,
    timeout: const Timeout(Duration(minutes: 3)),
  );
}
