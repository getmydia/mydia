import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/video_output.dart';
import 'package:player/core/player/mpv_surface_channel.dart';
import 'package:player/core/player/subtitle_size.dart';
import 'package:player/core/player/video_scaling.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/update/update_provider.dart';
import 'package:player/presentation/widgets/video_surface/player_video_surface.dart';

import '../../../test_utils/mock_auth_storage.dart';

class _FakeSurface implements MpvSurface {
  @override
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
  }) async {}

  @override
  Future<VideoOutputStart> awaitVideoOutput(int handle) async =>
      VideoOutputStart.started;

  @override
  Future<void> setOption(int handle, String name, String value) async {}

  @override
  Future<void> detach(int handle) async {}

  @override
  Future<SurfaceEligibility> eligibility() async => SurfaceEligibility.none;

  @override
  Stream<DisplayInfo> get display => const Stream.empty();

  @override
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio) async {}

  @override
  Future<AppliedTarget?> appliedTarget(int handle) async => null;

  @override
  Stream<int> get surfaceLost => const Stream.empty();
}

/// Records the plugin calls in order; [attach] stays pending until
/// [attachReply] completes.
class _RecordingSurface implements MpvSurface {
  final calls = <String>[];
  final attachReply = Completer<void>();

  @override
  Future<void> attach(
    int handle,
    int viewId, {
    Rect? rect,
    double? devicePixelRatio,
  }) {
    calls.add('attach($handle, $viewId)');
    return attachReply.future;
  }

  @override
  Future<void> setRect(int handle, Rect rect, double devicePixelRatio) async {}

  @override
  Future<SurfaceEligibility> eligibility() async => SurfaceEligibility.none;

  @override
  Future<AppliedTarget?> appliedTarget(int handle) async => null;

  @override
  Future<VideoOutputStart> awaitVideoOutput(int handle) async =>
      VideoOutputStart.started;

  @override
  Future<void> setOption(int handle, String name, String value) async {}

  @override
  Future<void> detach(int handle) async => calls.add('detach($handle)');

  @override
  Stream<DisplayInfo> get display => const Stream.empty();

  @override
  Stream<int> get surfaceLost => const Stream.empty();
}

class _FakePlayer extends PlatformPlayer {
  _FakePlayer({this.resolvedHandle})
    : super(configuration: const PlayerConfiguration());

  final int? resolvedHandle;

  @override
  Future<int> get handle {
    final resolved = resolvedHandle;
    return resolved == null ? Completer<int>().future : Future.value(resolved);
  }

  @override
  // ignore: must_call_super, the fake has no native player to release.
  Future<void> dispose() async {}
}

Future<MpvSurfaceBinding> _mountSurface(
  WidgetTester tester, {
  required TargetPlatform platform,
  MpvSurface? surface,
  int? handle,
}) async {
  debugDefaultTargetPlatformOverride = platform;
  addTearDown(() => debugDefaultTargetPlatformOverride = null);
  tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
    SystemChannels.platform_views,
    (call) async => null,
  );
  addTearDown(
    () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform_views,
      null,
    ),
  );
  final binding = MpvSurfaceBinding(
    player: Player(platformPlayer: _FakePlayer(resolvedHandle: handle)),
    surface: surface ?? _FakeSurface(),
  );
  await tester.pumpWidget(
    Directionality(
      textDirection: TextDirection.ltr,
      child: PlayerVideoSurface(
        binding: binding,
        scaling: VideoScaling.fit,
        subtitleSize: SubtitleSize.medium,
      ),
    ),
  );
  await tester.pump();
  return binding;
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
  testWidgets('renders UiKitView on iOS', (tester) async {
    await _mountSurface(tester, platform: TargetPlatform.iOS);

    final finder = find.byType(UiKitView);
    expect(finder, findsOneWidget);
    expect(find.byType(AppKitView), findsNothing);
    expect(tester.widget<UiKitView>(finder).viewType, mpvSurfaceViewType);
  });

  testWidgets('renders AppKitView on macOS', (tester) async {
    await _mountSurface(tester, platform: TargetPlatform.macOS);

    final finder = find.byType(AppKitView);
    expect(finder, findsOneWidget);
    expect(find.byType(UiKitView), findsNothing);
    expect(tester.widget<AppKitView>(finder).viewType, mpvSurfaceViewType);
  });

  group('on Windows', () {
    testWidgets('builds no platform view over a transparent backdrop', (
      tester,
    ) async {
      await _mountSurface(tester, platform: TargetPlatform.windows);

      expect(find.byType(AppKitView), findsNothing);
      expect(find.byType(UiKitView), findsNothing);
      final backdrop = tester.widget<ColoredBox>(
        find
            .descendant(
              of: find.byType(PlayerVideoSurface),
              matching: find.byType(ColoredBox),
            )
            .first,
      );
      expect(backdrop.color, const Color(0x00000000));
    });

    testWidgets('attaches with view id 0 without waiting for a view', (
      tester,
    ) async {
      final surface = _RecordingSurface();
      final binding = await _mountSurface(
        tester,
        platform: TargetPlatform.windows,
        surface: surface,
        handle: 42,
      );

      final attached = binding.attach();
      await tester.pump();
      expect(surface.calls, ['attach(42, 0)']);

      surface.attachReply.complete();
      expect(await attached, SurfaceAttach.attached);
      await binding.detach();
    });

    testWidgets('a detach during a pending attach still detaches after it', (
      tester,
    ) async {
      final surface = _RecordingSurface();
      final binding = await _mountSurface(
        tester,
        platform: TargetPlatform.windows,
        surface: surface,
        handle: 42,
      );

      final attached = binding.attach();
      await tester.pump();
      expect(surface.calls, ['attach(42, 0)']);

      final detached = binding.detach();
      surface.attachReply.complete();
      await detached;
      expect(await attached, SurfaceAttach.cancelled);
      expect(surface.calls, ['attach(42, 0)', 'detach(42)']);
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
