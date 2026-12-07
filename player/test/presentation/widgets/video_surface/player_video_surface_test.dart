// Mydia's frame around media_kit_hdr's surface. The surface's own mechanics
// (platform views, the Linux rect box, attach and detach) are the package's
// and are tested there.

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_hdr/media_kit_hdr.dart';
import 'package:player/core/player/subtitle_size.dart';
import 'package:player/core/player/video_output.dart';
import 'package:player/core/player/video_scaling.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/update/update_provider.dart';
import 'package:player/presentation/widgets/video_controls/chrome_subtitle_lift.dart';
import 'package:player/presentation/widgets/video_surface/mydia_subtitle_view.dart';
import 'package:player/presentation/widgets/video_surface/player_video_surface.dart';
import 'package:player/presentation/widgets/video_surface/surface_subtitle_lift.dart';

import '../../../test_utils/mock_auth_storage.dart';

class _FakePlayer extends PlatformPlayer {
  _FakePlayer() : super(configuration: const PlayerConfiguration());

  @override
  Future<int> get handle => Completer<int>().future;

  @override
  // ignore: must_call_super, the fake has no native player to release.
  Future<void> dispose() async {}
}

/// Mounts the surface on Windows, where [HdrVideo] is a transparent box with
/// no platform view, so nothing native is needed.
Future<HdrVideoController> _mountSurface(
  WidgetTester tester, {
  VideoScaling scaling = VideoScaling.fit,
  Widget Function(Player player, SubtitleLift lift)? chrome,
  Widget? overlay,
}) async {
  debugDefaultTargetPlatformOverride = TargetPlatform.windows;
  addTearDown(() => debugDefaultTargetPlatformOverride = null);
  final controller = HdrVideoController(Player(platformPlayer: _FakePlayer()));
  await tester.pumpWidget(
    Directionality(
      textDirection: TextDirection.ltr,
      child: PlayerVideoSurface(
        controller: controller,
        scaling: scaling,
        subtitleSize: SubtitleSize.medium,
        chrome: chrome,
        overlay: overlay,
      ),
    ),
  );
  return controller;
}

Future<VideoOutputChoice> _resolveOnPlatform(
  WidgetTester tester, {
  required TargetPlatform platform,
}) async {
  debugDefaultTargetPlatformOverride = platform;
  addTearDown(() => debugDefaultTargetPlatformOverride = null);

  final settings = SettingsService(storage: MockAuthStorage());
  late WidgetRef capturedRef;
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        coreSettingsServiceProvider.overrideWithValue(settings),
        installedVersionReaderProvider.overrideWithValue(() async => '1.7.0'),
      ],
      child: Consumer(
        builder: (context, ref, _) {
          capturedRef = ref;
          return const SizedBox.shrink();
        },
      ),
    ),
  );
  return resolveSurfaceVideoOutput(capturedRef);
}

void main() {
  group('PlayerVideoSurface', () {
    testWidgets('leaves the wakelock and background pause to the screen', (
      tester,
    ) async {
      final controller = await _mountSurface(tester);

      final video = tester.widget<HdrVideo>(find.byType(HdrVideo));
      expect(video.controller, same(controller));
      expect(video.wakelock, isFalse);
      expect(video.pauseUponEnteringBackgroundMode, isFalse);
    });

    testWidgets('maps the scaling to the surface fit', (tester) async {
      await _mountSurface(tester);
      expect(
        tester.widget<HdrVideo>(find.byType(HdrVideo)).fit,
        HdrVideoFit.contain,
      );

      await _mountSurface(tester, scaling: VideoScaling.fill);
      expect(
        tester.widget<HdrVideo>(find.byType(HdrVideo)).fit,
        HdrVideoFit.cover,
      );
    });

    testWidgets('while loading it is the bare surface under the overlay', (
      tester,
    ) async {
      await _mountSurface(tester, overlay: const SizedBox(key: Key('overlay')));

      expect(find.byType(HdrVideo), findsOneWidget);
      expect(find.byKey(const Key('overlay')), findsOneWidget);
      expect(find.byType(MydiaSubtitleView), findsNothing);
    });

    testWidgets('stacks the subtitles and the chrome over the surface', (
      tester,
    ) async {
      SubtitleLift? lift;
      await _mountSurface(
        tester,
        chrome: (player, subtitleLift) {
          lift = subtitleLift;
          return const SizedBox(key: Key('chrome'));
        },
      );

      expect(find.byType(MydiaSubtitleView), findsOneWidget);
      expect(find.byKey(const Key('chrome')), findsOneWidget);
      expect(lift, isA<SurfaceSubtitleLift>());

      final stack = tester.widget<Stack>(
        find
            .descendant(
              of: find.byType(PlayerVideoSurface),
              matching: find.byType(Stack),
            )
            .first,
      );
      expect(stack.children.first, isA<HdrVideo>());
    });
  });

  test('hdrVideoFitFor matches the texture path\'s BoxFit', () {
    expect(hdrVideoFitFor(VideoScaling.fit), HdrVideoFit.contain);
    expect(hdrVideoFitFor(VideoScaling.fill), HdrVideoFit.cover);
  });

  group('surfaceAttachFailureRecords', () {
    test('records only a refusal on Windows and Linux', () {
      for (final platform in [TargetPlatform.windows, TargetPlatform.linux]) {
        for (final outcome in HdrAttachResult.values) {
          expect(
            surfaceAttachFailureRecords(outcome, platform),
            outcome == HdrAttachResult.refused,
            reason: '$platform $outcome',
          );
        }
      }
    });

    test('never records on macOS or iOS', () {
      for (final platform in [TargetPlatform.macOS, TargetPlatform.iOS]) {
        for (final outcome in HdrAttachResult.values) {
          expect(
            surfaceAttachFailureRecords(outcome, platform),
            isFalse,
            reason: '$platform $outcome',
          );
        }
      }
    });

    test('a surface lost during the attach never records', () {
      for (final platform in TargetPlatform.values) {
        expect(
          surfaceAttachFailureRecords(HdrAttachResult.lost, platform),
          isFalse,
          reason: '$platform',
        );
      }
    });
  });

  group('resolveSurfaceVideoOutput', () {
    testWidgets('returns surface on macOS when eligible', (tester) async {
      final choice = await _resolveOnPlatform(
        tester,
        platform: TargetPlatform.macOS,
      );
      expect(choice, (path: VideoOutputPath.surface, failedEarlier: false));
    });

    testWidgets('returns surface on Windows when eligible', (tester) async {
      final choice = await _resolveOnPlatform(
        tester,
        platform: TargetPlatform.windows,
      );
      expect(choice, (path: VideoOutputPath.surface, failedEarlier: false));
    });

    testWidgets('returns texture on platforms without the surface', (
      tester,
    ) async {
      final choice = await _resolveOnPlatform(
        tester,
        platform: TargetPlatform.android,
      );
      expect(choice, (path: VideoOutputPath.texture, failedEarlier: false));
    });

    testWidgets('returns texture on iOS when host iOS version is unknown', (
      tester,
    ) async {
      expect(currentIosMajorVersion(), isNull);
      final choice = await _resolveOnPlatform(
        tester,
        platform: TargetPlatform.iOS,
      );
      expect(choice, (path: VideoOutputPath.texture, failedEarlier: false));
    });
  });
}
