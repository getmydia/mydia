import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/widgets/glass/osd_glass.dart';

void main() {
  // resolveOsdGlassMode itself is tested in liquid_glass_lens; these check
  // that OsdGlassHost feeds it the app's style, the accessibility flags and
  // the video surface output.
  group('OsdGlassHost', () {
    Future<OsdGlassMode> read(
      WidgetTester tester, {
      bool liquid = true,
      bool surfaceOutput = false,
      bool reduceTransparency = false,
    }) async {
      late OsdGlassMode mode;
      final container = ProviderContainer();
      addTearDown(container.dispose);
      if (surfaceOutput) {
        container.read(videoSurfaceOutputProvider.notifier).claim(Object());
      }
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: MaterialApp(
            theme: AppTheme.build(Palettes.projectionBooth, liquid: liquid),
            home: GlassAccessibilityScope(
              value: GlassAccessibility(reduceTransparency: reduceTransparency),
              child: OsdGlassHost(
                child: Builder(
                  builder: (context) {
                    mode = OsdGlass.of(context);
                    return const SizedBox();
                  },
                ),
              ),
            ),
          ),
        ),
      );
      return mode;
    }

    // The platform override is a foundation debug variable, checked before
    // tearDown runs, so each test restores it itself.
    Future<OsdGlassMode> onMac(Future<OsdGlassMode> Function() body) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
      LiquidGlassSupport.debugOverride = true;
      try {
        return await body();
      } finally {
        debugDefaultTargetPlatformOverride = null;
        LiquidGlassSupport.debugOverride = null;
      }
    }

    testWidgets('liquid style without surface output is sampled', (
      tester,
    ) async {
      expect(await onMac(() => read(tester)), OsdGlassMode.sampled);
    });

    testWidgets('a claimed video surface makes it dry', (tester) async {
      expect(
        await onMac(() => read(tester, surfaceOutput: true)),
        OsdGlassMode.dry,
      );
    });

    testWidgets('the frosted style is off', (tester) async {
      expect(await onMac(() => read(tester, liquid: false)), OsdGlassMode.off);
    });

    testWidgets('Reduce Transparency is off', (tester) async {
      expect(
        await onMac(() => read(tester, reduceTransparency: true)),
        OsdGlassMode.off,
      );
    });

    testWidgets('outside the host it is off', (tester) async {
      late OsdGlassMode mode;
      await onMac(() async {
        await tester.pumpWidget(
          MaterialApp(
            theme: AppTheme.build(Palettes.projectionBooth, liquid: true),
            home: Builder(
              builder: (context) {
                mode = OsdGlass.of(context);
                return const SizedBox();
              },
            ),
          ),
        );
        return mode;
      });
      expect(mode, OsdGlassMode.off);
    });
  });

  test('VideoSurfaceOutputNotifier claim after disposal does not throw', () {
    final container = ProviderContainer();
    final notifier = container.read(videoSurfaceOutputProvider.notifier);
    container.dispose();
    expect(() => notifier.claim(Object()), returnsNormally);
    expect(() => notifier.release(Object()), returnsNormally);
  });

  test('videoSurfaceOutputProvider starts false and follows a claim', () {
    final container = ProviderContainer();
    addTearDown(container.dispose);
    final owner = Object();
    expect(container.read(videoSurfaceOutputProvider), isFalse);
    container.read(videoSurfaceOutputProvider.notifier).claim(owner);
    expect(container.read(videoSurfaceOutputProvider), isTrue);
    container.read(videoSurfaceOutputProvider.notifier).release(owner);
    expect(container.read(videoSurfaceOutputProvider), isFalse);
  });

  test('overlapping owners keep the flag until the last one releases', () {
    final container = ProviderContainer();
    addTearDown(container.dispose);
    final notifier = container.read(videoSurfaceOutputProvider.notifier);
    final a = Object();
    final b = Object();
    notifier.claim(a);
    notifier.claim(b);
    notifier.release(a);
    expect(container.read(videoSurfaceOutputProvider), isTrue);
    notifier.release(b);
    expect(container.read(videoSurfaceOutputProvider), isFalse);
  });

  test('an outgoing owner installing late then disposing keeps the incoming '
      "owner's claim", () {
    final container = ProviderContainer();
    addTearDown(container.dispose);
    final notifier = container.read(videoSurfaceOutputProvider.notifier);
    final incoming = Object();
    final outgoing = Object();
    notifier.claim(incoming);
    notifier.claim(outgoing);
    notifier.release(outgoing);
    expect(container.read(videoSurfaceOutputProvider), isTrue);
    // A repeated release of an already-retracted claim changes nothing.
    notifier.release(outgoing);
    expect(container.read(videoSurfaceOutputProvider), isTrue);
  });
}
