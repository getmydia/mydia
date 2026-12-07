import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart';
import 'package:player/core/player/hdr_claims.dart';
import 'package:player/core/player/surface_hdr_claims.dart';
import 'package:player/core/player/video_output.dart';

void main() {
  group('macHdrFormats', () {
    test('the surface prepends dolby_vision to the native list', () {
      expect(macHdrFormats(VideoOutputPath.surface), [
        'dolby_vision',
        'hdr10+',
        'hdr10',
        'hlg',
      ]);
    });

    test('the texture claims spec 1\'s native list exactly', () {
      expect(macHdrFormats(VideoOutputPath.texture), nativeHdrFormats);
    });
  });

  group('windowsHdrFormats', () {
    test('the surface claims dolby_vision ahead of the native list', () {
      expect(windowsHdrFormats(VideoOutputPath.surface), [
        'dolby_vision',
        'hdr10+',
        'hdr10',
        'hlg',
      ]);
    });

    test('the texture claims the native list', () {
      expect(windowsHdrFormats(VideoOutputPath.texture), nativeHdrFormats);
    });

    test('nativeProfileHdrFormats resolves the Windows path', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isWindows: true,
          resolvePath: () async => VideoOutputPath.surface,
        ),
        windowsHdrFormats(VideoOutputPath.surface),
      );
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isWindows: true,
          resolvePath: () async => throw StateError('boom'),
        ),
        nativeHdrFormats,
      );
    });
  });

  group('iosHdrFormats', () {
    test('the surface prepends dolby_vision to the native list', () {
      expect(iosHdrFormats(VideoOutputPath.surface), [
        'dolby_vision',
        ...nativeHdrFormats,
      ]);
    });

    test('the texture claims the native list without dolby_vision', () {
      expect(iosHdrFormats(VideoOutputPath.texture), nativeHdrFormats);
    });
  });

  group('linuxHdrFormats', () {
    test('linux surface claims dolby_vision once verified', () {
      expect(
        linuxHdrFormats(
          VideoOutputPath.surface,
          gpuNextRenderer: true,
          dolbyVisionVerified: true,
        ),
        ['dolby_vision', 'hdr10+', 'hdr10', 'hlg'],
      );
    });

    test('linux texture on gpu-next claims nativeHdrFormats', () {
      // media_kit's texture render context passes no renderer parameter, so
      // mpv renders it with `gpu`, which ignores the RPU.
      expect(
        linuxHdrFormats(
          VideoOutputPath.texture,
          gpuNextRenderer: true,
          dolbyVisionVerified: true,
        ),
        nativeHdrFormats,
      );
    });

    test('linux surface claims dolby_vision by default now that it is '
        'verified', () {
      expect(linuxDolbyVisionVerified, isTrue);
      expect(linuxHdrFormats(VideoOutputPath.surface, gpuNextRenderer: true), [
        'dolby_vision',
        ...nativeHdrFormats,
      ]);
    });

    test('an unverified build claims nativeHdrFormats', () {
      for (final path in VideoOutputPath.values) {
        expect(
          linuxHdrFormats(
            path,
            gpuNextRenderer: true,
            dolbyVisionVerified: false,
          ),
          nativeHdrFormats,
        );
      }
    });

    test('pre-gpu-next libmpv claims nativeHdrFormats', () {
      expect(
        linuxHdrFormats(
          VideoOutputPath.surface,
          gpuNextRenderer: false,
          dolbyVisionVerified: true,
        ),
        nativeHdrFormats,
      );
    });
  });

  group('nativeProfileHdrFormats', () {
    test('macOS follows the resolved path', () async {
      for (final path in VideoOutputPath.values) {
        expect(
          await nativeProfileHdrFormats(
            isMacOS: true,
            resolvePath: () async => path,
          ),
          macHdrFormats(path),
        );
      }
    });

    test('macOS without a resolver claims the texture list', () async {
      expect(await nativeProfileHdrFormats(isMacOS: true), nativeHdrFormats);
    });

    test('a throwing resolver falls back to the native list', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: true,
          resolvePath: () async => throw StateError('boom'),
        ),
        nativeHdrFormats,
      );
    });

    test('other platforms never consult the resolver', () async {
      var called = false;
      final formats = await nativeProfileHdrFormats(
        isMacOS: false,
        resolvePath: () async {
          called = true;
          return VideoOutputPath.surface;
        },
      );
      expect(formats, nativeHdrFormats);
      expect(called, isFalse);
    });

    test('resolves path on iOS', () async {
      var called = false;
      final result = await nativeProfileHdrFormats(
        isMacOS: false,
        isIOS: true,
        resolvePath: () async {
          called = true;
          return VideoOutputPath.surface;
        },
      );
      expect(called, isTrue);
      expect(result, iosHdrFormats(VideoOutputPath.surface));
    });

    test(
      'iOS without a resolver or throwing falls back to nativeHdrFormats',
      () async {
        expect(
          await nativeProfileHdrFormats(isMacOS: false, isIOS: true),
          nativeHdrFormats,
        );
        expect(
          await nativeProfileHdrFormats(
            isMacOS: false,
            isIOS: true,
            resolvePath: () async => throw StateError('boom'),
          ),
          nativeHdrFormats,
        );
      },
    );
  });

  group('nativeProfileHdrFormats on Linux', () {
    const gpuNext = HdrEligibility(eligible: true);
    const oldMpv = HdrEligibility(
      eligible: false,
      reason: HdrIneligibleReason.rendererUnavailable,
    );

    test('claims dolby_vision on the gpu-next surface once verified', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isLinux: true,
          resolvePath: () async => VideoOutputPath.surface,
          resolveLinuxEligibility: () async => gpuNext,
          dolbyVisionVerified: true,
        ),
        ['dolby_vision', ...nativeHdrFormats],
      );
    });

    test('the texture claims the native list on gpu-next', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isLinux: true,
          resolvePath: () async => VideoOutputPath.texture,
          resolveLinuxEligibility: () async => gpuNext,
          dolbyVisionVerified: true,
        ),
        nativeHdrFormats,
      );
    });

    test('a libmpv without gpu-next claims the native list', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isLinux: true,
          resolvePath: () async => VideoOutputPath.surface,
          resolveLinuxEligibility: () async => oldMpv,
          dolbyVisionVerified: true,
        ),
        nativeHdrFormats,
      );
    });

    test('claims dolby_vision by default on gpu-next', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isLinux: true,
          resolvePath: () async => VideoOutputPath.surface,
          resolveLinuxEligibility: () async => gpuNext,
        ),
        ['dolby_vision', ...nativeHdrFormats],
      );
    });

    test('without an eligibility resolver counts as none', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isLinux: true,
          resolvePath: () async => VideoOutputPath.surface,
          dolbyVisionVerified: true,
        ),
        nativeHdrFormats,
      );
    });

    test('a throwing eligibility resolver gives the native list', () async {
      expect(
        await nativeProfileHdrFormats(
          isMacOS: false,
          isLinux: true,
          resolvePath: () async => VideoOutputPath.surface,
          resolveLinuxEligibility: () async => throw StateError('boom'),
          dolbyVisionVerified: true,
        ),
        nativeHdrFormats,
      );
    });
  });

  group('resolveVideoOutputChoice', () {
    Future<VideoOutputChoice> resolve({
      bool legacy = false,
      String? failed,
      String version = '1.5.0',
    }) => resolveVideoOutputChoice(
      readLegacyHatch: () async => legacy,
      readFailedVersion: () async => failed,
      appVersion: version,
      platform: TargetPlatform.macOS,
      isWeb: false,
    );

    test('uses the surface with nothing against it', () async {
      expect((await resolve()).path, VideoOutputPath.surface);
    });

    test('the hatch and a same-version failure give the texture', () async {
      expect((await resolve(legacy: true)).path, VideoOutputPath.texture);
      final failed = await resolve(failed: '1.5.0');
      expect(failed.path, VideoOutputPath.texture);
      expect(failed.failedEarlier, isTrue);
    });

    test('an older failure is ignored', () async {
      expect((await resolve(failed: '1.4.0')).path, VideoOutputPath.surface);
    });

    test('a throwing read counts as no hatch and no failure', () async {
      final choice = await resolveVideoOutputChoice(
        readLegacyHatch: () async => throw StateError('boom'),
        readFailedVersion: () async => null,
        appVersion: '1.5.0',
        platform: TargetPlatform.macOS,
        isWeb: false,
      );
      expect(choice.path, VideoOutputPath.surface);
    });
  });
}
