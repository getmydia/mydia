import 'package:flutter/foundation.dart' show TargetPlatform;
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/cache/fetch_log.dart';
import 'package:player/core/player/device_profile.dart';
import 'package:player/core/player/device_profile_provider.dart';
import 'package:player/core/player/hdr_claims.dart';
import 'package:player/core/player/video_output.dart';

import '../../test_utils/query_keys.dart';

/// Always fails [clearAll], to prove a storage error cannot escape
/// [applyDetectedProfile] and break the "detectDeviceProfile never throws"
/// contract it feeds into.
class _ThrowingClearFetchLog extends InMemoryFetchLog {
  @override
  Future<void> clearAll() => throw StateError('boom');
}

void main() {
  group('applyDetectedProfile', () {
    const profile = DeviceProfile.webDefault();
    const otherProfile = DeviceProfile(
      containers: ['mp4'],
      videoCodecs: ['h264'],
      audioCodecs: ['aac'],
      hdrFormats: [],
    );

    test('writes the profile onto the holder', () async {
      final holder = DeviceProfileHolder();
      final fetchLog = InMemoryFetchLog();

      await applyDetectedProfile(holder, profile, fetchLog);

      expect(holder.profile, profile);
    });

    test('clears the fetch log on the null-to-non-null transition', () async {
      final holder = DeviceProfileHolder();
      final fetchLog = InMemoryFetchLog({
        QueryKeys.home: DateTime(2026, 8, 22),
        QueryKeys.favorites: DateTime(2026, 8, 22),
      });

      await applyDetectedProfile(holder, profile, fetchLog);

      expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
      expect(fetchLog.lastFetchedAt(QueryKeys.favorites), isNull);
    });

    test('does not clear the fetch log again on a subsequent write', () async {
      final holder = DeviceProfileHolder();
      final fetchLog = InMemoryFetchLog();

      // First write: null -> non-null, clears (nothing to observe yet, the
      // log starts empty).
      await applyDetectedProfile(holder, profile, fetchLog);

      // Simulate a later write landing on an already-resolved holder, and
      // seed an entry that a second clear would wipe.
      await fetchLog.record(QueryKeys.home, DateTime(2026, 8, 22));
      await applyDetectedProfile(holder, otherProfile, fetchLog);

      expect(
        fetchLog.lastFetchedAt(QueryKeys.home),
        isNotNull,
        reason: 'a write onto an already-set holder must not clear again',
      );
      // The second write still lands, even though it did not trigger a clear.
      expect(holder.profile, otherProfile);
    });

    test('a failing clearAll does not propagate or block the write', () async {
      final holder = DeviceProfileHolder();
      final fetchLog = _ThrowingClearFetchLog();

      await expectLater(
        applyDetectedProfile(holder, profile, fetchLog),
        completes,
      );
      expect(holder.profile, profile);
    });
  });

  group('applyDetectedProfile on Linux', () {
    const probed = DeviceProfile(
      containers: ['mkv'],
      videoCodecs: ['hevc'],
      audioCodecs: ['aac'],
      hdrFormats: nativeHdrFormats,
    );
    // A probe that already claims Dolby Vision, so the removal cases show the
    // pending path takes a stale claim away rather than never adding it.
    const probedWithDv = DeviceProfile(
      containers: ['mkv'],
      videoCodecs: ['hevc'],
      audioCodecs: ['aac'],
      hdrFormats: ['dolby_vision', ...nativeHdrFormats],
    );

    test('a pending path claims from gpu-next once verified', () async {
      final holder = DeviceProfileHolder()
        ..pendingSurfaceOutputPath = VideoOutputPath.surface;

      await applyDetectedProfile(
        holder,
        probed,
        InMemoryFetchLog(),
        platform: TargetPlatform.linux,
        isWeb: false,
        gpuNextRenderer: true,
        dolbyVisionVerified: true,
      );

      expect(holder.profile!.hdrFormats, ['dolby_vision', ...nativeHdrFormats]);
      expect(holder.pendingSurfaceOutputPath, isNull);
    });

    test('a pending path without gpu-next claims the native list', () async {
      final holder = DeviceProfileHolder()
        ..pendingSurfaceOutputPath = VideoOutputPath.surface;

      await applyDetectedProfile(
        holder,
        probedWithDv,
        InMemoryFetchLog(),
        platform: TargetPlatform.linux,
        isWeb: false,
        dolbyVisionVerified: true,
      );

      expect(holder.profile!.hdrFormats, nativeHdrFormats);
    });

    test('a pending texture path claims the native list on gpu-next', () async {
      final holder = DeviceProfileHolder()
        ..pendingSurfaceOutputPath = VideoOutputPath.texture;

      await applyDetectedProfile(
        holder,
        probedWithDv,
        InMemoryFetchLog(),
        platform: TargetPlatform.linux,
        isWeb: false,
        gpuNextRenderer: true,
      );

      expect(holder.profile!.hdrFormats, nativeHdrFormats);
    });
  });

  group('syncSurfaceProfileHdrFormats', () {
    const surfaceProfile = DeviceProfile(
      containers: ['mkv'],
      videoCodecs: ['hevc'],
      audioCodecs: ['aac'],
      hdrFormats: ['dolby_vision', ...nativeHdrFormats],
    );
    const textureProfile = DeviceProfile(
      containers: ['mkv'],
      videoCodecs: ['hevc'],
      audioCodecs: ['aac'],
      hdrFormats: nativeHdrFormats,
    );

    test('syncSurfaceProfileHdrFormats updates linux', () async {
      // libmpv without the gpu-next render API (a tarball on an older host
      // libmpv): the texture there cannot apply the RPU.
      final holder = DeviceProfileHolder()..profile = surfaceProfile;
      final fetchLog = InMemoryFetchLog({
        QueryKeys.home: DateTime(2026, 8, 22),
      });

      await syncSurfaceProfileHdrFormats(
        holder,
        VideoOutputPath.texture,
        fetchLog,
        platform: TargetPlatform.linux,
        isWeb: false,
      );

      expect(
        holder.profile!.hdrFormats,
        linuxHdrFormats(VideoOutputPath.texture, gpuNextRenderer: false),
      );
      expect(holder.profile!.hdrFormats, nativeHdrFormats);
      expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
    });

    test('linux on gpu-next drops dolby_vision on the texture', () async {
      // media_kit's texture render context passes no renderer parameter, so
      // mpv renders it with `gpu`, which ignores the RPU: the hatch or a
      // fallback must stop the server sending Dolby Vision.
      final holder = DeviceProfileHolder()..profile = surfaceProfile;
      final fetchLog = InMemoryFetchLog({
        QueryKeys.home: DateTime(2026, 8, 22),
      });

      await syncSurfaceProfileHdrFormats(
        holder,
        VideoOutputPath.texture,
        fetchLog,
        platform: TargetPlatform.linux,
        isWeb: false,
        gpuNextRenderer: true,
      );

      expect(holder.profile!.hdrFormats, nativeHdrFormats);
      expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
    });

    test('linux on gpu-next restores dolby_vision on the surface', () async {
      final holder = DeviceProfileHolder()..profile = textureProfile;
      final fetchLog = InMemoryFetchLog({
        QueryKeys.home: DateTime(2026, 8, 22),
      });

      await syncSurfaceProfileHdrFormats(
        holder,
        VideoOutputPath.surface,
        fetchLog,
        platform: TargetPlatform.linux,
        isWeb: false,
        gpuNextRenderer: true,
      );

      expect(holder.profile!.hdrFormats, ['dolby_vision', ...nativeHdrFormats]);
      expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
    });

    test(
      'drops dolby_vision and clears fetchLog when iOS switches to texture',
      () async {
        final holder = DeviceProfileHolder()..profile = surfaceProfile;
        final fetchLog = InMemoryFetchLog({
          QueryKeys.home: DateTime(2026, 8, 22),
        });

        await syncSurfaceProfileHdrFormats(
          holder,
          VideoOutputPath.texture,
          fetchLog,
          platform: TargetPlatform.iOS,
          isWeb: false,
        );

        expect(holder.profile!.hdrFormats, nativeHdrFormats);
        expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
      },
    );

    test(
      'restores dolby_vision and clears fetchLog when iOS returns to surface',
      () async {
        final holder = DeviceProfileHolder()..profile = textureProfile;
        final fetchLog = InMemoryFetchLog({
          QueryKeys.home: DateTime(2026, 8, 22),
        });

        await syncSurfaceProfileHdrFormats(
          holder,
          VideoOutputPath.surface,
          fetchLog,
          platform: TargetPlatform.iOS,
          isWeb: false,
        );

        expect(holder.profile!.hdrFormats, [
          'dolby_vision',
          ...nativeHdrFormats,
        ]);
        expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
      },
    );

    test(
      'is a no-op when hdrFormats are unchanged or profile is null',
      () async {
        final holder = DeviceProfileHolder()..profile = surfaceProfile;
        final fetchLog = InMemoryFetchLog({
          QueryKeys.home: DateTime(2026, 8, 22),
        });

        await syncSurfaceProfileHdrFormats(
          holder,
          VideoOutputPath.surface,
          fetchLog,
          platform: TargetPlatform.iOS,
          isWeb: false,
        );
        expect(fetchLog.lastFetchedAt(QueryKeys.home), isNotNull);

        final emptyHolder = DeviceProfileHolder();
        await syncSurfaceProfileHdrFormats(
          emptyHolder,
          VideoOutputPath.texture,
          fetchLog,
          platform: TargetPlatform.iOS,
          isWeb: false,
        );
        expect(emptyHolder.profile, isNull);
        expect(emptyHolder.pendingSurfaceOutputPath, VideoOutputPath.texture);
        expect(fetchLog.lastFetchedAt(QueryKeys.home), isNotNull);

        await applyDetectedProfile(
          emptyHolder,
          surfaceProfile,
          fetchLog,
          platform: TargetPlatform.iOS,
          isWeb: false,
        );
        expect(emptyHolder.profile!.hdrFormats, nativeHdrFormats);
        expect(emptyHolder.pendingSurfaceOutputPath, isNull);
        expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
      },
    );

    test('drops dolby_vision and clears fetchLog once when Windows falls to texture', () async {
      final holder = DeviceProfileHolder()
        ..profile = const DeviceProfile(
          containers: ['mkv'],
          videoCodecs: ['hevc'],
          audioCodecs: ['aac'],
          hdrFormats: ['dolby_vision', 'hdr10+', 'hdr10', 'hlg'],
        );
      final fetchLog = InMemoryFetchLog({
        QueryKeys.home: DateTime(2026, 8, 22),
      });

      await syncSurfaceProfileHdrFormats(
        holder,
        VideoOutputPath.texture,
        fetchLog,
        platform: TargetPlatform.windows,
        isWeb: false,
      );

      expect(holder.profile!.hdrFormats, nativeHdrFormats);
      expect(fetchLog.lastFetchedAt(QueryKeys.home), isNull);
    });

    test('Windows surface claim is recorded for a late profile', () async {
      final holder = DeviceProfileHolder();
      final fetchLog = InMemoryFetchLog({});
      await syncSurfaceProfileHdrFormats(
        holder,
        VideoOutputPath.surface,
        fetchLog,
        platform: TargetPlatform.windows,
        isWeb: false,
      );
      expect(holder.pendingSurfaceOutputPath, VideoOutputPath.surface);
      await applyDetectedProfile(
        holder,
        textureProfile,
        fetchLog,
        platform: TargetPlatform.windows,
        isWeb: false,
      );
      expect(holder.profile!.hdrFormats, [
        'dolby_vision',
        'hdr10+',
        'hdr10',
        'hlg',
      ]);
    });

    test('is a no-op on platforms that never sync and web', () async {
      final holder = DeviceProfileHolder()..profile = surfaceProfile;
      final fetchLog = InMemoryFetchLog({
        QueryKeys.home: DateTime(2026, 8, 22),
      });

      await syncSurfaceProfileHdrFormats(
        holder,
        VideoOutputPath.texture,
        fetchLog,
        platform: TargetPlatform.android,
        isWeb: false,
      );
      await syncSurfaceProfileHdrFormats(
        holder,
        VideoOutputPath.texture,
        fetchLog,
        platform: TargetPlatform.iOS,
        isWeb: true,
      );

      expect(holder.profile!.hdrFormats, surfaceProfile.hdrFormats);
      expect(fetchLog.lastFetchedAt(QueryKeys.home), isNotNull);
    });
  });
}
