import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/player/mpv_surface_channel.dart';
import 'package:player/core/player/video_output.dart';

VideoOutputPath _choose({
  TargetPlatform platform = TargetPlatform.macOS,
  bool isWeb = false,
  bool legacyHatch = false,
  String? failedVersion,
  String appVersion = '1.5.0',
  SurfaceEligibility linux = SurfaceEligibility.none,
}) => chooseVideoOutputPath(
  platform: platform,
  isWeb: isWeb,
  legacyHatch: legacyHatch,
  failedVersion: failedVersion,
  appVersion: appVersion,
  linux: linux,
);

const _eligibleLinux = SurfaceEligibility(surface: true, gpuNextRenderer: true);

void main() {
  test('macOS with nothing against it uses the surface', () {
    expect(_choose(), VideoOutputPath.surface);
  });

  test('other platforms keep the texture', () {
    for (final p in TargetPlatform.values.where(
      (p) => p != TargetPlatform.macOS && p != TargetPlatform.windows,
    )) {
      expect(_choose(platform: p), VideoOutputPath.texture, reason: '$p');
    }
  });

  test('Windows with nothing against it uses the surface', () {
    expect(
      chooseVideoOutputPath(
        platform: TargetPlatform.windows,
        legacyHatch: false,
        failedVersion: null,
        appVersion: '1.0.0',
        isWeb: false,
      ),
      VideoOutputPath.surface,
    );
  });

  test('the legacy hatch forces the texture on Windows', () {
    expect(
      chooseVideoOutputPath(
        platform: TargetPlatform.windows,
        legacyHatch: true,
        failedVersion: null,
        appVersion: '1.0.0',
        isWeb: false,
      ),
      VideoOutputPath.texture,
    );
  });

  test('web keeps the texture', () {
    expect(_choose(isWeb: true), VideoOutputPath.texture);
  });

  test('the legacy hatch forces the texture', () {
    expect(_choose(legacyHatch: true), VideoOutputPath.texture);
  });

  test('a failure recorded for this version forces the texture', () {
    expect(_choose(failedVersion: '1.5.0'), VideoOutputPath.texture);
  });

  test('recordedFailureForOtherVersionIsIgnored', () {
    expect(_choose(failedVersion: '1.4.0'), VideoOutputPath.surface);
  });

  test('linux takes the surface when eligible', () {
    expect(
      _choose(platform: TargetPlatform.linux, linux: _eligibleLinux),
      VideoOutputPath.surface,
    );
  });

  test('linux keeps the texture when ineligible', () {
    expect(_choose(platform: TargetPlatform.linux), VideoOutputPath.texture);
    expect(
      _choose(
        platform: TargetPlatform.linux,
        linux: const SurfaceEligibility(
          surface: false,
          gpuNextRenderer: true,
          reason: SurfaceIneligibleReason.notWayland,
        ),
      ),
      VideoOutputPath.texture,
    );
  });

  test('linux keeps the texture without the gpu-next render API', () {
    expect(
      _choose(
        platform: TargetPlatform.linux,
        linux: const SurfaceEligibility(surface: true, gpuNextRenderer: false),
      ),
      VideoOutputPath.texture,
    );
  });

  test('linux respects the legacy hatch and the recorded failure', () {
    expect(
      _choose(
        platform: TargetPlatform.linux,
        linux: _eligibleLinux,
        legacyHatch: true,
      ),
      VideoOutputPath.texture,
    );
    expect(
      _choose(
        platform: TargetPlatform.linux,
        linux: _eligibleLinux,
        failedVersion: '1.5.0',
      ),
      VideoOutputPath.texture,
    );
  });

  group('resolveVideoOutputChoice', () {
    Future<VideoOutputChoice> resolve({
      required Future<bool> Function() hatch,
      required Future<String?> Function() failed,
    }) => resolveVideoOutputChoice(
      readLegacyHatch: hatch,
      readFailedVersion: failed,
      appVersion: '1.5.0',
      platform: TargetPlatform.macOS,
      isWeb: false,
    );

    test('a hatch read that throws still reads the failure marker', () async {
      final choice = await resolve(
        hatch: () async => throw StateError('keychain'),
        failed: () async => '1.5.0',
      );
      expect(choice.path, VideoOutputPath.texture);
      expect(choice.failedEarlier, isTrue);
    });

    test('a hatch read that throws with no marker keeps the surface', () async {
      final choice = await resolve(
        hatch: () async => throw StateError('keychain'),
        failed: () async => null,
      );
      expect(choice.path, VideoOutputPath.surface);
    });

    test('a marker read that throws still honours the hatch', () async {
      final choice = await resolve(
        hatch: () async => true,
        failed: () async => throw StateError('keychain'),
      );
      expect(choice.path, VideoOutputPath.texture);
      expect(choice.failedEarlier, isFalse);
    });
  });

  test('readInstalledVersion answers empty when the read throws', () async {
    expect(await readInstalledVersion(() async => throw StateError('x')), '');
    expect(await readInstalledVersion(() async => '1.5.0'), '1.5.0');
  });

  group('parseIosMajorVersion', () {
    test(
      'parses standard and localized Apple operatingSystemVersion strings',
      () {
        expect(parseIosMajorVersion('Version 16.0 (Build 20A362)'), 16);
        expect(parseIosMajorVersion('Version 17.4.1 (Build 21E236)'), 17);
        expect(parseIosMajorVersion('Version 15.8.2 (Build 19H384)'), 15);
        expect(parseIosMajorVersion('Versión 17.4 (Build 21E236)'), 17);
        expect(parseIosMajorVersion('18.1'), 18);
      },
    );

    test('returns null for unparseable or build-only strings', () {
      expect(parseIosMajorVersion(''), isNull);
      expect(parseIosMajorVersion('unknown'), isNull);
      expect(parseIosMajorVersion('Build 19H384'), isNull);
    });
  });

  group('supportsMpvSurface', () {
    test('returns true on native macOS and iOS 16+', () {
      expect(
        supportsMpvSurface(platform: TargetPlatform.macOS, isWeb: false),
        isTrue,
      );
      expect(
        supportsMpvSurface(
          platform: TargetPlatform.iOS,
          isWeb: false,
          iosMajorVersion: 16,
        ),
        isTrue,
      );
      expect(
        supportsMpvSurface(
          platform: TargetPlatform.iOS,
          isWeb: false,
          iosMajorVersion: 18,
        ),
        isTrue,
      );
    });

    test('returns true on native Windows and false on Windows web', () {
      expect(
        supportsMpvSurface(platform: TargetPlatform.windows, isWeb: false),
        isTrue,
      );
      expect(
        supportsMpvSurface(platform: TargetPlatform.windows, isWeb: true),
        isFalse,
      );
    });

    test(
      'returns false on web, iOS < 16, unknown iOS, and other platforms',
      () {
        expect(
          supportsMpvSurface(platform: TargetPlatform.macOS, isWeb: true),
          isFalse,
        );
        expect(
          supportsMpvSurface(
            platform: TargetPlatform.iOS,
            isWeb: true,
            iosMajorVersion: 17,
          ),
          isFalse,
        );
        expect(
          supportsMpvSurface(
            platform: TargetPlatform.iOS,
            isWeb: false,
            iosMajorVersion: 15,
          ),
          isFalse,
        );
        expect(
          supportsMpvSurface(
            platform: TargetPlatform.iOS,
            isWeb: false,
            iosMajorVersion: null,
          ),
          isFalse,
        );
        expect(
          supportsMpvSurface(platform: TargetPlatform.android, isWeb: false),
          isFalse,
        );
        expect(
          supportsMpvSurface(platform: TargetPlatform.linux, isWeb: false),
          isFalse,
        );
      },
    );
  });

  group('chooseVideoOutputPath on iOS', () {
    test('uses surface on iOS 16+ with no hatch or failure', () {
      expect(
        chooseVideoOutputPath(
          platform: TargetPlatform.iOS,
          isWeb: false,
          legacyHatch: false,
          failedVersion: null,
          appVersion: '1.0.0+1',
          iosMajorVersion: 16,
        ),
        VideoOutputPath.surface,
      );
    });

    test('stays on texture on iOS 15 or unknown iOS version', () {
      expect(
        chooseVideoOutputPath(
          platform: TargetPlatform.iOS,
          isWeb: false,
          legacyHatch: false,
          failedVersion: null,
          appVersion: '1.0.0+1',
          iosMajorVersion: 15,
        ),
        VideoOutputPath.texture,
      );
      expect(
        chooseVideoOutputPath(
          platform: TargetPlatform.iOS,
          isWeb: false,
          legacyHatch: false,
          failedVersion: null,
          appVersion: '1.0.0+1',
          iosMajorVersion: null,
        ),
        VideoOutputPath.texture,
      );
    });

    test(
      'falls back to texture on iOS 16+ when hatch is on or version failed',
      () {
        expect(
          chooseVideoOutputPath(
            platform: TargetPlatform.iOS,
            isWeb: false,
            legacyHatch: true,
            failedVersion: null,
            appVersion: '1.0.0+1',
            iosMajorVersion: 17,
          ),
          VideoOutputPath.texture,
        );
        expect(
          chooseVideoOutputPath(
            platform: TargetPlatform.iOS,
            isWeb: false,
            legacyHatch: false,
            failedVersion: '1.0.0+1',
            appVersion: '1.0.0+1',
            iosMajorVersion: 17,
          ),
          VideoOutputPath.texture,
        );
      },
    );
  });

  group('resolveVideoOutputChoice on iOS', () {
    test('passes iosMajorVersion through to chooseVideoOutputPath', () async {
      final eligible = await resolveVideoOutputChoice(
        readLegacyHatch: () async => false,
        readFailedVersion: () async => null,
        appVersion: '1.0.0+1',
        platform: TargetPlatform.iOS,
        isWeb: false,
        iosMajorVersion: 17,
      );
      expect(eligible.path, VideoOutputPath.surface);
      expect(eligible.failedEarlier, isFalse);

      final tooOld = await resolveVideoOutputChoice(
        readLegacyHatch: () async => false,
        readFailedVersion: () async => null,
        appVersion: '1.0.0+1',
        platform: TargetPlatform.iOS,
        isWeb: false,
        iosMajorVersion: 15,
      );
      expect(tooOld.path, VideoOutputPath.texture);
      expect(tooOld.failedEarlier, isFalse);
    });
  });
}
