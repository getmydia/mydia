import 'dart:ui';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/theme/ambient_tint/ambient_tint.dart';
import 'package:player/core/theme/ambient_tint/ambient_tint_colors.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/core/theme/depth_tokens.dart';
import 'package:player/presentation/widgets/glass_surface.dart';

// The roles resolve their colours through the app's GlassTheme, so the host
// carries the app theme.
Widget _host(Widget child) => MaterialApp(
  theme: AppTheme.darkTheme,
  home: Scaffold(body: Center(child: child)),
);

BackdropFilter _backdropOf(WidgetTester tester) {
  return tester.widget<BackdropFilter>(find.byType(BackdropFilter));
}

/// Extracts the blur sigma from a [BackdropFilter]'s image filter by matching
/// against a freshly built blur filter (ImageFilter equality is value-based).
bool _hasBlurSigma(BackdropFilter f, double sigma) {
  return f.filter == ImageFilter.blur(sigmaX: sigma, sigmaY: sigma);
}

DecoratedBox _decoratedBoxOf(WidgetTester tester) {
  return tester.widget<DecoratedBox>(
    find.descendant(
      of: find.byType(BackdropFilter),
      matching: find.byType(DecoratedBox),
    ),
  );
}

void main() {
  group('MydiaGlassSurface.appBar', () {
    testWidgets('renders a BackdropFilter with sigma 10 and the fill opacity', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          const MydiaGlassSurface.appBar(
            child: SizedBox(width: 50, height: 50),
          ),
        ),
      );

      expect(find.byType(BackdropFilter), findsOneWidget);
      expect(_hasBlurSigma(_backdropOf(tester), 10), isTrue);

      final decoration = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(
        decoration.color,
        Palettes.projectionBooth.background.withValues(alpha: 0.8),
      );
    });

    testWidgets('honors an explicit opacity override (0.85)', (tester) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.appBar(opacity: 0.85, child: SizedBox())),
      );
      final decoration = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(
        decoration.color,
        Palettes.projectionBooth.background.withValues(alpha: 0.85),
      );
    });
  });

  group('MydiaGlassSurface.modal', () {
    testWidgets('renders border + radius 20 + sigma 8 fill at 0.6', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(MydiaGlassSurface.modal(child: const SizedBox())),
      );

      expect(_hasBlurSigma(_backdropOf(tester), 8), isTrue);

      final decoration = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(
        decoration.color,
        Palettes.projectionBooth.surface.withValues(alpha: 0.6),
      );
      expect(decoration.border, isNotNull);
      expect(decoration.borderRadius, BorderRadius.circular(20));
    });
  });

  group('MydiaGlassSurface.hoverOverlay', () {
    testWidgets('renders sigma 2 with a dark gradient and radius 12', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(MydiaGlassSurface.hoverOverlay(child: const SizedBox())),
      );

      expect(_hasBlurSigma(_backdropOf(tester), 2), isTrue);

      final decoration = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(decoration.gradient, isA<LinearGradient>());
      expect(decoration.borderRadius, BorderRadius.circular(12));
    });

    testWidgets('honors a custom borderRadius', (tester) async {
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.hoverOverlay(
            borderRadius: BorderRadius.circular(8),
            child: const SizedBox(),
          ),
        ),
      );
      final decoration = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(decoration.borderRadius, BorderRadius.circular(8));
    });
  });

  group('MydiaGlassSurface.osd', () {
    List<BoxDecoration> decorationsOf(WidgetTester tester) => tester
        .widgetList<DecoratedBox>(
          find.descendant(
            of: find.byType(MydiaGlassSurface),
            matching: find.byType(DecoratedBox),
          ),
        )
        .map((box) => box.decoration)
        .whereType<BoxDecoration>()
        .toList();

    testWidgets('blurs once at the OSD sigma, with no colour matrix', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.osd(child: const SizedBox(width: 200, height: 60)),
        ),
      );

      expect(find.byType(BackdropFilter), findsOneWidget);
      expect(
        _backdropOf(tester).filter,
        ImageFilter.blur(
          sigmaX: DepthTokens.osdBlurSigma,
          sigmaY: DepthTokens.osdBlurSigma,
        ),
      );
    });

    testWidgets('fills flat at 0.85 with a uniform hairline', (tester) async {
      await tester.pumpWidget(
        _host(MydiaGlassSurface.osd(child: const SizedBox())),
      );

      final fill = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(
        fill.color,
        DepthTokens.osdTint.withValues(alpha: DepthTokens.osdFillOpacity),
      );
      expect(fill.gradient, isNull);
      expect(
        fill.border,
        Border.all(color: DepthTokens.osdHairline, width: DepthTokens.rimWidth),
      );
      expect(
        fill.borderRadius,
        const BorderRadius.all(Radius.circular(DepthTokens.radiusOsdPanel)),
      );
    });

    testWidgets('paints the panel shadow outside the clip by default', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(MydiaGlassSurface.osd(child: const SizedBox())),
      );

      final shadowed = decorationsOf(tester)
          .where((d) => d.boxShadow != null)
          .single;
      expect(shadowed.boxShadow, DepthTokens.osdShadowPanel);
      expect(
        find.ancestor(
          of: find.byType(ClipRRect),
          matching: find.byWidgetPredicate(
            (w) =>
                w is DecoratedBox &&
                (w.decoration as BoxDecoration).boxShadow != null,
          ),
        ),
        findsOneWidget,
      );
    });

    testWidgets('pill elevation uses the pill shadow', (tester) async {
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.osd(
            elevation: OsdElevation.pill,
            child: const SizedBox(),
          ),
        ),
      );

      expect(
        tester
            .widget<MydiaGlassSurface>(find.byType(MydiaGlassSurface))
            .shadows,
        DepthTokens.osdShadowPill,
      );
    });

    testWidgets('none elevation paints no shadow', (tester) async {
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.osd(
            elevation: OsdElevation.none,
            child: const SizedBox(),
          ),
        ),
      );

      expect(decorationsOf(tester).where((d) => d.boxShadow != null), isEmpty);
    });

    testWidgets('honors a custom borderRadius', (tester) async {
      const radius = BorderRadius.vertical(
        top: Radius.circular(DepthTokens.radiusOsdSheet),
      );
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.osd(borderRadius: radius, child: const SizedBox()),
        ),
      );

      expect(
        tester.widget<ClipRRect>(find.byType(ClipRRect)).borderRadius,
        radius,
      );
    });

    testWidgets('children remain hit-testable', (tester) async {
      var tapped = false;
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.osd(
            child: ElevatedButton(
              onPressed: () => tapped = true,
              child: const Text('play'),
            ),
          ),
        ),
      );

      await tester.tap(find.text('play'));
      expect(tapped, isTrue);
    });
  });

  group('grouped rendering', () {
    testWidgets('a BackdropGroup wrapping two grouped surfaces builds and '
        'both render', (tester) async {
      await tester.pumpWidget(
        _host(
          BackdropGroup(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                const MydiaGlassSurface.appBar(
                  grouped: true,
                  child: Text('one'),
                ),
                MydiaGlassSurface.modal(
                  grouped: true,
                  child: const Text('two'),
                ),
              ],
            ),
          ),
        ),
      );

      expect(find.byType(BackdropGroup), findsOneWidget);
      expect(find.byType(BackdropFilter), findsNWidgets(2));
      expect(find.text('one'), findsOneWidget);
      expect(find.text('two'), findsOneWidget);
    });
  });

  group('child rendering', () {
    testWidgets('renders its child in every preset', (tester) async {
      for (final surface in [
        const MydiaGlassSurface.appBar(child: Text('appbar')),
        MydiaGlassSurface.modal(child: const Text('modal')),
        MydiaGlassSurface.hoverOverlay(child: const Text('hover')),
      ]) {
        await tester.pumpWidget(_host(surface));
        await tester.pump();
      }
      // Last pump is the hover overlay preset.
      expect(find.text('hover'), findsOneWidget);
    });

    testWidgets('wraps the blur region in a RepaintBoundary', (tester) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.appBar(child: SizedBox())),
      );
      expect(
        find.ancestor(
          of: find.byType(BackdropFilter),
          matching: find.byType(RepaintBoundary),
        ),
        findsWidgets,
      );
    });
  });

  group('tinted fills', () {
    final warm = AmbientTintColors.fromSeed(const Color(0xFF9F4A2F));

    Widget tinted(Widget child) => MaterialApp(
      theme: AppTheme.darkTheme,
      home: Scaffold(
        body: AmbientTint(
          colors: warm,
          child: Center(child: child),
        ),
      ),
    );

    testWidgets('appBar fills with the tinted ground', (tester) async {
      await tester.pumpWidget(
        tinted(
          const MydiaGlassSurface.appBar(
            child: SizedBox(width: 50, height: 50),
          ),
        ),
      );
      final box = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(
        box.color,
        warm.ground.withValues(alpha: DepthTokens.chromeFillOpacity),
      );
    });

    testWidgets('chrome fills with the tinted surface', (tester) async {
      await tester.pumpWidget(
        tinted(
          const MydiaGlassSurface.chrome(
            child: SizedBox(width: 50, height: 50),
          ),
        ),
      );
      final box = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(
        box.color,
        warm.surface.withValues(alpha: DepthTokens.chromeFillOpacity),
      );
    });

    testWidgets('modal fills with the tinted surface', (tester) async {
      await tester.pumpWidget(
        tinted(
          MydiaGlassSurface.modal(child: const SizedBox(width: 50, height: 50)),
        ),
      );
      final box = _decoratedBoxOf(tester).decoration as BoxDecoration;
      expect(
        box.color,
        warm.surface.withValues(alpha: DepthTokens.modalFillOpacity),
      );
    });
  });
}
