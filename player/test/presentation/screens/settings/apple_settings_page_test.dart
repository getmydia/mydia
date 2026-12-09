import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoNavigationBar, CupertinoPage;
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:player/core/router/app_router.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/settings/apple_settings_page.dart';
import 'package:player/presentation/screens/settings/diagnostics_screen.dart';
import 'package:player/presentation/screens/settings/dialog/settings_dialog.dart';
import 'package:player/presentation/screens/settings/dialog/settings_panes.dart';
import 'package:player/presentation/screens/settings/widgets/settings_idiom.dart';
import 'package:player/presentation/widgets/shell_rail_inset.dart';

/// The app's `/settings` route, with its root page stubbed: the full
/// SettingsScreen needs the whole provider graph, and these tests are about
/// the category pages and the redirects beside it. [idiom] defaults to iOS,
/// the only idiom the category pages exist under; [railInset] stands in for
/// the iPad sidebar's footprint.
Future<GoRouter> _pump(
  WidgetTester tester,
  String initial, {
  SettingsIdiom idiom = SettingsIdiom.ios,
  double railInset = 0,
}) async {
  final router = GoRouter(
    initialLocation: initial,
    routes: [
      buildSettingsRoute(
        idiom: idiom,
        rootBuilder: (context, state) =>
            const Scaffold(body: Text('settings root')),
      ),
      GoRoute(
        path: '/settings/diagnostics',
        builder: (context, state) => const DiagnosticsScreen(),
      ),
    ],
  );
  addTearDown(router.dispose);
  await tester.pumpWidget(
    ProviderScope(
      child: ShellRailInset(
        left: railInset,
        child: MaterialApp.router(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          routerConfig: router,
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump();
  return router;
}

void main() {
  testWidgets('page shows the category title and body', (tester) async {
    await _pump(tester, '/settings/page/appearance');
    final l10n = AppLocalizations.of(tester.element(find.byType(Scaffold)));

    expect(find.byType(AppleSettingsPage), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(CupertinoNavigationBar),
        matching: find.text(l10n.settingsAppearanceSection),
      ),
      findsOneWidget,
    );
    final body = tester.widget<SettingsCategoryBody>(
      find.byType(SettingsCategoryBody),
    );
    expect(body.category, SettingsCategory.appearance);
  });

  testWidgets('the page is pushed with the iOS transition', (tester) async {
    final router = await _pump(tester, '/settings');
    expect(find.text('settings root'), findsOneWidget);

    unawaited(router.push('/settings/page/about'));
    await tester.pumpAndSettle();

    expect(find.byType(AppleSettingsPage), findsOneWidget);
    final route = ModalRoute.of(tester.element(find.byType(AppleSettingsPage)));
    expect(route?.settings, isA<CupertinoPage<void>>());
  });

  testWidgets('unknown category goes back to /settings', (tester) async {
    final router = await _pump(tester, '/settings');
    router.go('/settings/page/nope');
    await tester.pumpAndSettle();

    expect(router.state.uri.toString(), '/settings');
    expect(find.text('settings root'), findsOneWidget);
    expect(find.byType(AppleSettingsPage), findsNothing);
  });

  testWidgets('/settings/diagnostics still opens the Diagnostics screen', (
    tester,
  ) async {
    await _pump(tester, '/settings/diagnostics');
    expect(find.byType(DiagnosticsScreen), findsOneWidget);
    expect(find.byType(AppleSettingsPage), findsNothing);
  });

  testWidgets('the page clears the iPad sidebar', (tester) async {
    await _pump(tester, '/settings/page/playback', railInset: 112);

    final page = find.byType(AppleSettingsPage);
    expect(
      find.ancestor(of: page, matching: find.byType(ShellPageInset)),
      findsOneWidget,
    );
    expect(tester.getTopLeft(page).dx, 112);
  });

  testWidgets('outside the iOS idiom the pages go back to /settings', (
    tester,
  ) async {
    final router = await _pump(
      tester,
      '/settings/page/playback',
      idiom: SettingsIdiom.material,
    );
    await tester.pumpAndSettle();

    expect(router.state.uri.toString(), '/settings');
    expect(find.text('settings root'), findsOneWidget);
    expect(find.byType(AppleSettingsPage), findsNothing);
  });
}
