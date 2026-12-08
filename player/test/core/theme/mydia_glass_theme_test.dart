import 'package:flutter_test/flutter_test.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/core/theme/surface_roles.dart';
import 'package:player/core/theme/theme_preset.dart';

MydiaPalette _paletteOf(ThemePreset preset) =>
    preset.palette(systemAccent: Palettes.macosDefaultAccent);

void main() {
  group('mydiaGlassTheme', () {
    for (final preset in ThemePreset.values) {
      test('${preset.name}: the kit draws the palette text and accent', () {
        final p = _paletteOf(preset);
        final glass = mydiaGlassTheme(p, SurfaceRoles.fromPalette(p));
        expect(glass.resolvedForeground, p.textPrimary);
        expect(glass.resolvedAccent, p.primary);
      });
    }

    test('two themes for the same preset compare equal', () {
      final p = _paletteOf(ThemePreset.projectionBooth);
      final roles = SurfaceRoles.fromPalette(p);
      expect(mydiaGlassTheme(p, roles), mydiaGlassTheme(p, roles));
    });

    test('AppTheme carries it next to GlassStyle', () {
      final theme = AppTheme.build(Palettes.projectionBooth, liquid: true);
      expect(theme.extension<GlassStyle>()?.liquid, isTrue);
      expect(
        theme.extension<GlassTheme>()?.resolvedForeground,
        Palettes.projectionBooth.textPrimary,
      );
    });
  });

  testWidgets('switching preset reaches a GlassButton', (tester) async {
    Widget app(ThemePreset preset) => MaterialApp(
      theme: AppTheme.build(_paletteOf(preset), liquid: false),
      home: Scaffold(
        body: Center(
          child: GlassButton(label: 'Play', onPressed: () {}),
        ),
      ),
    );

    GlassTheme? themeAtButton() =>
        Theme.of(tester.element(find.byType(GlassButton)))
            .extension<GlassTheme>();

    await tester.pumpWidget(app(ThemePreset.projectionBooth));
    expect(
      themeAtButton()?.resolvedForeground,
      _paletteOf(ThemePreset.projectionBooth).textPrimary,
    );

    final next = ThemePreset.values.firstWhere(
      (p) =>
          _paletteOf(p).textPrimary !=
          _paletteOf(ThemePreset.projectionBooth).textPrimary,
      orElse: () => ThemePreset.oledBlack,
    );
    // Without a different foreground the switch would prove nothing.
    expect(
      _paletteOf(next).textPrimary,
      isNot(_paletteOf(ThemePreset.projectionBooth).textPrimary),
    );
    await tester.pumpWidget(app(next));
    // MaterialApp animates the theme change.
    await tester.pumpAndSettle();
    expect(themeAtButton()?.resolvedForeground, _paletteOf(next).textPrimary);
  });

  group('content on Liquid modal glass', () {
    tearDown(() => LiquidGlassSupport.debugOverride = null);

    const p = Palettes.projectionBooth;
    final seen = <Color>[];
    Widget probe() => Builder(
      builder: (context) {
        seen.add(context.palette.textSecondary);
        return const SizedBox.square(dimension: 10);
      },
    );

    Widget host({required bool liquid, required Widget child}) => MaterialApp(
      theme: AppTheme.build(p, liquid: liquid),
      home: Scaffold(body: Center(child: child)),
    );

    setUp(seen.clear);

    testWidgets('lifts the palette secondary', (tester) async {
      LiquidGlassSupport.debugOverride = true;
      await tester.pumpWidget(
        host(liquid: true, child: GlassModalContent(child: probe())),
      );
      expect(seen.last, mydiaGlassSecondary(p));
      expect(seen.last, isNot(p.textSecondary));
    });

    testWidgets('a nested modal keeps the first lift', (tester) async {
      LiquidGlassSupport.debugOverride = true;
      await tester.pumpWidget(
        host(
          liquid: true,
          child: GlassModalContent(child: GlassModalContent(child: probe())),
        ),
      );
      expect(seen.last, mydiaGlassSecondary(p));
    });

    testWidgets('Frosted modal content keeps the palette secondary', (
      tester,
    ) async {
      LiquidGlassSupport.debugOverride = true;
      await tester.pumpWidget(
        host(liquid: false, child: GlassModalContent(child: probe())),
      );
      expect(seen.last, p.textSecondary);
    });
  });
}
