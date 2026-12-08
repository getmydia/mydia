import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/presentation/widgets/glass_surface.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/domain/navigation/source_nav.dart';
import 'package:player/presentation/widgets/nav/bottom_nav.dart';

const _home = SourceNavEntry(
  id: 'home',
  label: 'Home',
  icon: Icons.home_outlined,
  selectedIcon: Icons.home,
  route: '/s/x',
);
const _movies = SourceNavEntry(
  id: 'movies',
  label: 'Movies',
  icon: Icons.movie_outlined,
  selectedIcon: Icons.movie,
  route: '/s/x/library/movies',
);

Future<void> _pump(
  WidgetTester tester, {
  required bool liquid,
  double textScale = 1.0,
}) async {
  tester.view.physicalSize = const Size(400, 800);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    ProviderScope(
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        theme: AppTheme.build(Palettes.projectionBooth, liquid: liquid),
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context)
              .copyWith(textScaler: TextScaler.linear(textScale)),
          child: child!,
        ),
        home: Scaffold(
          bottomNavigationBar: BottomNav(
            location: '/s/x',
            onNavigate: (_) {},
            entries: const [_home, _movies],
          ),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('Liquid Glass: a 62 tall capsule with a 54 tall selection pill', (
    tester,
  ) async {
    await _pump(tester, liquid: true);
    final glass = find.byType(MydiaGlassSurface);
    expect(tester.getSize(glass).height, 62);
    expect(
      tester.widget<GlassSurface>(glass).borderRadius,
      BorderRadius.circular(31),
    );
    final items = find.byType(NavItem);
    expect(tester.getSize(items.first).height, 54);
    final pill = tester.widget<AnimatedContainer>(
      find.descendant(
        of: items.first,
        matching: find.byType(AnimatedContainer),
      ),
    );
    final decoration = pill.decoration! as BoxDecoration;
    expect(decoration.borderRadius, BorderRadius.circular(27));
    // Inset 4 on every side of the row.
    final bar = tester.getRect(glass);
    final row = tester.getRect(items.first);
    expect(row.top - bar.top, 4);
    expect(row.left - bar.left, 4);
  });

  testWidgets('Frosted: the bar keeps its 24 point pill', (tester) async {
    await _pump(tester, liquid: false);
    expect(
      tester.widget<GlassSurface>(find.byType(MydiaGlassSurface)).borderRadius,
      BorderRadius.circular(AppTheme.radiusBottomBar),
    );
    expect(tester.getSize(find.byType(MydiaGlassSurface)).height, isNot(62));
  });

  testWidgets('Liquid Glass: a large text scale grows the bar, no overflow', (
    tester,
  ) async {
    await _pump(tester, liquid: true, textScale: 3.0);
    expect(tester.takeException(), isNull);
    expect(
      tester.getSize(find.byType(MydiaGlassSurface)).height,
      greaterThan(62),
    );
    expect(tester.getSize(find.byType(NavItem).first).height, greaterThan(54));
  });
}
