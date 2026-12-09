// Mydia's own glass roles (MydiaGlassSurface) under Liquid Glass. The
// kit's surfaces are tested in liquid_glass_lens; these constructors are
// Mydia's recipe on top of it.
import 'dart:ui';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/widgets/glass_surface.dart';

Widget _host(
  Widget child, {
  GlassAccessibility access = GlassAccessibility.none,
  bool liquid = true,
}) => MaterialApp(
  theme: AppTheme.build(Palettes.projectionBooth, liquid: liquid),
  home: GlassAccessibilityScope(
    value: access,
    child: Scaffold(
      body: Center(child: SizedBox(width: 120, height: 48, child: child)),
    ),
  ),
);

const _box = SizedBox.expand();

/// Any GlassSurface, MydiaGlassSurface included (byType matches only the
/// exact class).
final _anyGlassSurface = find.byWidgetPredicate((w) => w is GlassSurface);

void main() {
  tearDown(() {
    LiquidGlassSupport.debugOverride = null;
  });

  final liquidVariants = <String, Widget>{
    'chrome': const MydiaGlassSurface.chrome(child: _box),
    'modal': MydiaGlassSurface.modal(child: _box),
    'sidebar': const MydiaGlassSurface.sidebar(child: _box),
    'control': GlassSurface.control(
      borderRadius: BorderRadius.circular(24),
      child: _box,
    ),
  };

  final neverLiquid = <String, Widget>{
    'osd': MydiaGlassSurface.osd(child: _box),
    'faux': const GlassSurface.faux(child: _box),
    'hoverOverlay': MydiaGlassSurface.hoverOverlay(child: _box),
  };

  group('when Liquid Glass is available', () {
    setUp(() => LiquidGlassSupport.debugOverride = true);

    liquidVariants.forEach((name, surface) {
      testWidgets('$name takes the Liquid Glass recipe', (tester) async {
        await tester.pumpWidget(_host(surface));
        expect(find.byType(LiquidGlassFilter), findsOneWidget);
        expect(find.byType(BackdropFilter), findsNothing);
      });
    });

    testWidgets('appBar takes the scroll edge band', (tester) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.appBar(child: _box)),
      );
      expect(find.byType(LiquidGlassFilter), findsNothing);
      final backdrop = tester.widget<BackdropFilter>(
        find.byType(BackdropFilter),
      );
      expect(
        backdrop.filter,
        ImageFilter.blur(
          sigmaX: GlassTokens.scrollEdgeBlurSigma,
          sigmaY: GlassTokens.scrollEdgeBlurSigma,
        ),
      );
      final box = tester.widget<DecoratedBox>(
        find.descendant(
          of: find.byType(BackdropFilter),
          matching: find.byType(DecoratedBox),
        ),
      );
      final gradient =
          (box.decoration as BoxDecoration).gradient! as LinearGradient;
      expect(
        gradient.colors.first.a,
        closeTo(GlassTokens.scrollEdgeTopOpacity, 0.002),
      );
      expect(
        gradient.colors.last.a,
        closeTo(GlassTokens.scrollEdgeBottomOpacity, 0.002),
      );
    });

    LiquidGlassFilter filterOf(WidgetTester tester) =>
        tester.widget<LiquidGlassFilter>(find.byType(LiquidGlassFilter));

    testWidgets('modal and sidebar are panels; chrome and control are lenses', (
      tester,
    ) async {
      await tester.pumpWidget(_host(MydiaGlassSurface.modal(child: _box)));
      expect(filterOf(tester).profile, same(LiquidGlassProfile.panel));

      await tester.pumpWidget(
        _host(const MydiaGlassSurface.sidebar(child: _box)),
      );
      expect(filterOf(tester).profile, same(LiquidGlassProfile.panel));

      await tester.pumpWidget(
        _host(const MydiaGlassSurface.chrome(child: _box)),
      );
      expect(filterOf(tester).profile, same(LiquidGlassProfile.lens));

      await tester.pumpWidget(
        _host(
          GlassSurface.control(
            borderRadius: BorderRadius.circular(24),
            child: _box,
          ),
        ),
      );
      expect(filterOf(tester).profile, same(LiquidGlassProfile.lens));
    });

    testWidgets('sidebar keeps the chrome tint roles', (tester) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.sidebar(child: _box)),
      );
      final f = filterOf(tester);
      expect(f.tint.a, closeTo(GlassTokens.chromeTintOpacity, 0.002));
      expect(f.adaptiveTintMax, GlassTokens.chromeAdaptiveMax);
    });

    testWidgets('chrome adapts; modal and control frost instead', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.chrome(child: _box)),
      );
      var f = filterOf(tester);
      expect(f.tint.a, closeTo(GlassTokens.chromeTintOpacity, 0.002));
      expect(f.adaptiveTintMax, GlassTokens.chromeAdaptiveMax);

      await tester.pumpWidget(_host(MydiaGlassSurface.modal(child: _box)));
      f = filterOf(tester);
      expect(f.tint.a, closeTo(GlassTokens.modalTintOpacity, 0.002));
      expect(f.adaptiveTintMax, isNull);
      expect(f.profile, LiquidGlassProfile.panel);

      await tester.pumpWidget(
        _host(
          GlassSurface.control(
            borderRadius: BorderRadius.circular(24),
            child: _box,
          ),
        ),
      );
      f = filterOf(tester);
      expect(f.tint.a, closeTo(GlassTokens.controlTintOpacity, 0.002));
      expect(f.adaptiveTintMax, isNull);
      expect(f.profile, LiquidGlassProfile.lens);
    });

    testWidgets('prominent white control never adapts', (tester) async {
      await tester.pumpWidget(
        _host(
          GlassSurface.control(
            borderRadius: BorderRadius.circular(24),
            prominentColor: Colors.white,
            child: _box,
          ),
        ),
      );
      expect(filterOf(tester).adaptiveTintMax, isNull);
    });

    // The outermost DecoratedBox inside the GlassSurface is its shadow
    // wrapper, so a host widget's shadow cannot satisfy the check.
    List<BoxShadow>? outerShadow(WidgetTester tester) {
      final box = tester.widget<DecoratedBox>(
        find
            .descendant(
              of: _anyGlassSurface,
              matching: find.byType(DecoratedBox),
            )
            .first,
      );
      return (box.decoration as BoxDecoration).boxShadow;
    }

    testWidgets('a control casts the lens shadow', (tester) async {
      await tester.pumpWidget(
        _host(
          GlassSurface.control(
            borderRadius: BorderRadius.circular(24),
            child: _box,
          ),
        ),
      );
      // Since liquid_glass_lens 0.3.0 the lens casts its shadow only outside
      // the glass, from a painter rather than a DecoratedBox under it.
      final paint = tester.widget<CustomPaint>(
        find
            .descendant(
              of: _anyGlassSurface,
              matching: find.byWidgetPredicate(
                (w) =>
                    w is CustomPaint &&
                    w.painter.runtimeType.toString() == '_OutsideShadowPainter',
              ),
            )
            .first,
      );
      expect(
        (paint.painter as dynamic).shadows,
        LiquidGlassProfile.lens.shadow,
      );
    });

    testWidgets('a modal casts the panel shadow', (tester) async {
      await tester.pumpWidget(_host(MydiaGlassSurface.modal(child: _box)));
      expect(outerShadow(tester), LiquidGlassProfile.panel.shadow);
    });

    testWidgets('explicit shadows win over the profile shadow', (tester) async {
      await tester.pumpWidget(
        _host(
          const MydiaGlassSurface.sidebar(
            shadows: [BoxShadow(blurRadius: 3)],
            child: _box,
          ),
        ),
      );
      expect(outerShadow(tester), const [BoxShadow(blurRadius: 3)]);
    });

    testWidgets('Increase Contrast boosts the adaptive max too', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          const MydiaGlassSurface.chrome(child: _box),
          access: const GlassAccessibility(increaseContrast: true),
        ),
      );
      expect(
        filterOf(tester).adaptiveTintMax,
        closeTo(
          (GlassTokens.chromeAdaptiveMax + GlassTokens.highContrastTintBoost)
              .clamp(0.0, 1.0),
          0.002,
        ),
      );
    });

    testWidgets('Reduce Transparency on appBar is solid', (tester) async {
      await tester.pumpWidget(
        _host(
          const MydiaGlassSurface.appBar(child: _box),
          access: const GlassAccessibility(reduceTransparency: true),
        ),
      );
      expect(find.byType(BackdropFilter), findsNothing);
      expect(find.byType(LiquidGlassFilter), findsNothing);
    });

    neverLiquid.forEach((name, surface) {
      testWidgets('$name never takes the Liquid Glass recipe', (tester) async {
        await tester.pumpWidget(_host(surface));
        expect(find.byType(LiquidGlassFilter), findsNothing);
      });
    });

    testWidgets('the tint carries the liquid chrome opacity', (tester) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.chrome(opacity: 0.9, child: _box)),
      );
      final filter = tester.widget<LiquidGlassFilter>(
        find.byType(LiquidGlassFilter),
      );
      expect(filter.tint.a, closeTo(GlassTokens.chromeTintOpacity, 0.002));
    });

    testWidgets('prominent control is tinted its colour', (tester) async {
      await tester.pumpWidget(
        _host(
          GlassSurface.control(
            borderRadius: BorderRadius.circular(24),
            prominentColor: Colors.white,
            child: _box,
          ),
        ),
      );
      final filter = tester.widget<LiquidGlassFilter>(
        find.byType(LiquidGlassFilter),
      );
      expect(
        filter.tint,
        Colors.white.withValues(alpha: GlassTokens.prominentTintOpacity),
      );
    });

    testWidgets('Reduce Transparency keeps the control lift', (tester) async {
      await tester.pumpWidget(
        _host(
          GlassSurface.control(
            borderRadius: BorderRadius.circular(24),
            child: _box,
          ),
          access: const GlassAccessibility(reduceTransparency: true),
        ),
      );
      expect(find.byType(LiquidGlassFilter), findsNothing);
      expect(outerShadow(tester), LiquidGlassProfile.lens.shadow);
    });

    testWidgets('Reduce Transparency gives a solid fill, no backdrop', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          const MydiaGlassSurface.chrome(child: _box),
          access: const GlassAccessibility(reduceTransparency: true),
        ),
      );
      expect(find.byType(LiquidGlassFilter), findsNothing);
      expect(find.byType(BackdropFilter), findsNothing);
      // The shadow wrapper is outermost; the solid fill is the last box.
      final box = tester.widget<DecoratedBox>(
        find
            .descendant(
              of: _anyGlassSurface,
              matching: find.byType(DecoratedBox),
            )
            .last,
      );
      final color = (box.decoration as BoxDecoration).color;
      expect(color?.a, 1.0);
    });

    testWidgets('Reduce Transparency keeps the modal palette border', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.modal(child: _box),
          access: const GlassAccessibility(reduceTransparency: true),
        ),
      );
      // The shadow wrapper is outermost; the solid fill is the last box.
      final box = tester.widget<DecoratedBox>(
        find
            .descendant(
              of: _anyGlassSurface,
              matching: find.byType(DecoratedBox),
            )
            .last,
      );
      expect((box.decoration as BoxDecoration).border, isNotNull);
    });

    testWidgets('Increase Contrast raises the tint and draws a rim', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          const MydiaGlassSurface.chrome(child: _box),
          access: const GlassAccessibility(increaseContrast: true),
        ),
      );
      final filter = tester.widget<LiquidGlassFilter>(
        find.byType(LiquidGlassFilter),
      );
      expect(
        filter.tint.a,
        closeTo(
          GlassTokens.chromeTintOpacity + GlassTokens.highContrastTintBoost,
          0.002,
        ),
      );
      final box = tester.widget<DecoratedBox>(
        find.descendant(
          of: find.byType(LiquidGlassFilter),
          matching: find.byType(DecoratedBox),
        ),
      );
      expect((box.decoration as BoxDecoration).border, isNotNull);
    });
  });

  group('the Frosted setting on a device where the shader works', () {
    setUp(() => LiquidGlassSupport.debugOverride = true);

    liquidVariants.forEach((name, surface) {
      testWidgets('$name stays frosted', (tester) async {
        await tester.pumpWidget(_host(surface, liquid: false));
        expect(find.byType(LiquidGlassFilter), findsNothing);
        expect(find.byType(BackdropFilter), findsOneWidget);
      });
    });

    testWidgets('Reduce Transparency on the frosted style casts no shadow', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          MydiaGlassSurface.modal(child: _box),
          access: const GlassAccessibility(reduceTransparency: true),
          liquid: false,
        ),
      );
      final boxes = tester.widgetList<DecoratedBox>(
        find.descendant(
          of: _anyGlassSurface,
          matching: find.byType(DecoratedBox),
        ),
      );
      expect(
        boxes.where(
          (b) => ((b.decoration as BoxDecoration).boxShadow ?? const [])
              .isNotEmpty,
        ),
        isEmpty,
      );
    });

    testWidgets('the Liquid Glass setting takes the shader', (tester) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.chrome(child: _box), liquid: true),
      );
      expect(find.byType(LiquidGlassFilter), findsOneWidget);
    });
  });

  group('when Liquid Glass is not available', () {
    testWidgets('a liquid-styled control still casts the lens shadow', (
      tester,
    ) async {
      LiquidGlassSupport.debugOverride = false;
      await tester.pumpWidget(
        _host(
          GlassSurface.control(
            borderRadius: BorderRadius.circular(24),
            child: _box,
          ),
        ),
      );
      expect(find.byType(LiquidGlassFilter), findsNothing);
      final box = tester.widget<DecoratedBox>(
        find
            .descendant(
              of: _anyGlassSurface,
              matching: find.byType(DecoratedBox),
            )
            .first,
      );
      expect(
        (box.decoration as BoxDecoration).boxShadow,
        LiquidGlassProfile.lens.shadow,
      );
    });

    testWidgets('appBar keeps its frosted recipe', (tester) async {
      await tester.pumpWidget(
        _host(const MydiaGlassSurface.appBar(child: _box)),
      );
      expect(find.byType(LiquidGlassFilter), findsNothing);
      expect(find.byType(BackdropFilter), findsOneWidget);
    });

    liquidVariants.forEach((name, surface) {
      testWidgets('$name keeps its frosted recipe', (tester) async {
        await tester.pumpWidget(_host(surface));
        expect(find.byType(LiquidGlassFilter), findsNothing);
        expect(find.byType(BackdropFilter), findsOneWidget);
      });
    });

    testWidgets('Reduce Transparency still applies on Apple', (tester) async {
      await tester.pumpWidget(
        _host(
          const MydiaGlassSurface.chrome(child: _box),
          access: const GlassAccessibility(reduceTransparency: true),
        ),
      );
      expect(find.byType(BackdropFilter), findsNothing);
    });
  });
}
