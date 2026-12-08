import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/widgets/detail_hero_app_bar.dart';

GoRouter _router(String initialLocation) => GoRouter(
  initialLocation: initialLocation,
  routes: [
    GoRoute(path: '/', builder: (_, _) => const Text('home')),
    GoRoute(path: '/shelf', builder: (_, _) => const Text('shelf')),
    GoRoute(
      path: '/detail',
      builder: (_, _) =>
          const Scaffold(body: Center(child: DetailHeroBackButton())),
    ),
  ],
);

Widget _app(GoRouter router, {ThemeData? theme}) => MaterialApp.router(
  routerConfig: router,
  theme: theme,
  localizationsDelegates: AppLocalizations.localizationsDelegates,
  supportedLocales: AppLocalizations.supportedLocales,
);

void main() {
  testWidgets('pops back to where the detail screen was pushed from', (
    tester,
  ) async {
    final router = _router('/shelf');
    await tester.pumpWidget(_app(router));
    // Completes when the route pops, which the test never waits for.
    unawaited(router.push<void>('/detail'));
    await tester.pumpAndSettle();

    await tester.tap(find.byType(DetailHeroBackButton));
    await tester.pumpAndSettle();

    expect(find.text('shelf'), findsOneWidget);
  });

  testWidgets('goes home when there is nothing to pop', (tester) async {
    final router = _router('/detail');
    await tester.pumpWidget(_app(router));
    await tester.pumpAndSettle();

    await tester.tap(find.byType(DetailHeroBackButton));
    await tester.pumpAndSettle();

    expect(find.text('home'), findsOneWidget);
  });

  testWidgets('is a flat icon button with a Back tooltip', (tester) async {
    await tester.pumpWidget(_app(_router('/detail')));
    await tester.pumpAndSettle();

    final button = tester.widget<IconButton>(
      find.descendant(
        of: find.byType(DetailHeroBackButton),
        matching: find.byType(IconButton),
      ),
    );
    expect(button.tooltip, 'Back');
    expect(button.style?.backgroundColor, isNull);
  });

  testWidgets('under Liquid Glass it draws the 44 px toolbar circle', (
    tester,
  ) async {
    // The kit's GlassIconButton defaults to SwiftUI's 34 px circle; a toolbar
    // button over artwork passes LiquidGeometry.toolbarButton.
    await tester.pumpWidget(
      _app(
        _router('/detail'),
        theme: AppTheme.build(Palettes.projectionBooth, liquid: true),
      ),
    );
    await tester.pumpAndSettle();

    expect(
      tester.getSize(
        find.descendant(
          of: find.byType(DetailHeroBackButton),
          matching: find.byType(GlassSurface),
        ),
      ),
      const Size.square(LiquidGeometry.toolbarButton),
    );
  });
}
