// The reported defect: on a television, no remote press reached the Update
// button. The banner sits above the page, outside the page route's own focus
// scope, so UP stopped at the top of the page.
//
// Mounts the shell's own layout calls (`railLayers`, `bannerArea`,
// `bannerRegion`) around a go_router shell page, as `AppShell.build` does.
//
// Requires --dart-define=MYDIA_FORCE_TV=true.

import 'package:flutter/services.dart';

import '../../test_utils/tv_shell_harness.dart';

import 'package:player/core/layout/breakpoints.dart';
import 'package:player/presentation/widgets/app_shell.dart';
import 'package:player/presentation/widgets/shell_rail_inset.dart';
import 'package:player/core/focus/sidebar_focus_boundary.dart';
import 'package:go_router/go_router.dart';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/core/sources/current_source_status.dart';
import 'package:player/core/sources/media_source.dart'
    show SourceConnectionStatus;
import 'package:player/core/compatibility/compatibility_provider.dart';
import 'package:player/core/compatibility/compatibility_verdict.dart';
import 'package:player/core/update/install_environment.dart';
import 'package:player/core/update/update_dismissal_provider.dart';
import 'package:player/core/update/update_provider.dart';
import 'package:player/domain/models/available_update.dart';
import 'package:player/presentation/widgets/banner_button.dart';
import 'package:player/presentation/widgets/update_banner.dart';

class _FakeUpdateNotifier extends UpdateNotifier {
  _FakeUpdateNotifier(this._state);
  final UpdateState _state;

  @override
  UpdateState build() => _state;

  @override
  Future<void> requestUpdate({
    void Function(double progress)? onProgress,
  }) async => state = state.copyWith(isApplying: true);
}

class _FakeDismissalNotifier extends UpdateDismissalNotifier {
  _FakeDismissalNotifier(this._dismissed);
  final Set<String> _dismissed;
  final dismissedCalls = <String>[];

  @override
  Future<Set<String>> build() async => _dismissed;

  @override
  Future<void> dismiss(String version) async => dismissedCalls.add(version);
}

class _FakeCompatibilityNotifier extends CompatibilityNotifier {
  _FakeCompatibilityNotifier(this._state);
  final CompatibilityState _state;

  @override
  Future<CompatibilityState> build() async => _state;
}

AppUpdate _update({String version = '0.15.0'}) => AppUpdate(
  version: version,
  downloadUrl: 'https://example.invalid/player-linux-v$version.tar.gz',
  releaseNotesUrl: 'https://example.invalid/releases/$version',
  releaseTitle: 'Faster library scans',
  publishedAt: DateTime.utc(2026, 8, 1),
);

const _compatible = CompatibilityState(
  verdict: CompatibilityVerdict.compatible,
  playerVersion: '0.14.2',
  serverVersion: '0.14.2',
);

/// The label of the focused banner button.
String? get _bannerLabel => FocusManager.instance.primaryFocus?.context
    ?.findAncestorWidgetOfExactType<BannerButton>()
    ?.label;

const _topLeft = Key('top-left');
const _topRight = Key('top-right');
const _below = Key('below');
const _other = Key('other');

Widget _button(Key key) =>
    TextButton(key: key, onPressed: () {}, child: const Text('Card'));

Future<GoRouter> _pump(WidgetTester tester) async {
  tester.view.physicalSize = const Size(1920, 1080);
  tester.view.devicePixelRatio = 2.0;
  addTearDown(tester.view.reset);

  final row = FocusNode(debugLabel: 'sidebar-row');
  final rail = FocusScopeNode(debugLabel: 'sidebar-region');
  final content = FocusScopeNode(debugLabel: 'content-region');
  final banners = FocusNode(
    debugLabel: 'shell-banners',
    skipTraversal: true,
    canRequestFocus: false,
  );
  for (final node in [row, rail, content, banners]) {
    addTearDown(node.dispose);
  }
  final boundary = SidebarFocusBoundary(
    sidebarNode: row,
    contentScope: content,
    bannersNode: banners,
  );

  final router = GoRouter(
    routes: [
      ShellRoute(
        builder: (context, state, child) => AppShell.railLayers(
          regionsEnabled: true,
          contentLeft: Breakpoints.railContentInset(pinned: false),
          railScope: rail,
          contentScope: content,
          boundary: boundary,
          content: Scaffold(
            body: Column(
              children: [
                AppShell.bannerArea(
                  child: ShellPageInset(
                    child: AppShell.bannerRegion(
                      enabled: true,
                      boundary: boundary,
                      child: const UpdateBanner(
                        supportedOverride: true,
                        environmentOverride: InstallEnvironment.inPlace,
                      ),
                    ),
                  ),
                ),
                Expanded(child: child),
              ],
            ),
          ),
          railBuilder: (_) => Align(
            alignment: Alignment.centerLeft,
            child: Focus(
              focusNode: row,
              child: const SizedBox(width: 48, height: 48),
            ),
          ),
        ),
        routes: [
          GoRoute(
            path: '/',
            builder: (_, _) => ShellPageInset(
              child: Column(
                children: [
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [_button(_topLeft), _button(_topRight)],
                  ),
                  _button(_below),
                ],
              ),
            ),
          ),
          GoRoute(
            path: '/other',
            builder: (_, _) => Center(child: _button(_other)),
          ),
        ],
      ),
    ],
  );
  addTearDown(router.dispose);

  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        updateProvider.overrideWith(
          () => _FakeUpdateNotifier(UpdateState(availableUpdate: _update())),
        ),
        updateDismissalProvider.overrideWith(
          () => _FakeDismissalNotifier(const {}),
        ),
        compatibilityProvider.overrideWith(
          () => _FakeCompatibilityNotifier(_compatible),
        ),
        currentSourceStatusProvider.overrideWithValue(
          SourceConnectionStatus.remote,
        ),
      ],
      child: MaterialApp.router(
        routerConfig: router,
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
      ),
    ),
  );
  await tester.pumpAndSettle();
  return router;
}

void main() {
  group('banner focus (requires MYDIA_FORCE_TV=true)', () {
    testWidgets('UP from the top of the page lands on Update, and DOWN '
        'returns to the card that was left', (tester) async {
      await _pump(tester);
      // Update is nearest to the right-hand card, so the left-hand one shows
      // that DOWN returns rather than searching below the button.
      for (final card in [_topLeft, _topRight]) {
        await focusIn(tester, card);
        await press(tester, LogicalKeyboardKey.arrowUp);
        expect(_bannerLabel, 'Update');
        await press(tester, LogicalKeyboardKey.arrowDown);
        expectFocusIn(card);
      }
    });

    testWidgets('UP inside the page moves one card, not to the banner', (
      tester,
    ) async {
      await _pump(tester);
      await focusIn(tester, _below);
      await press(tester, LogicalKeyboardKey.arrowUp);
      // Both top cards are equally near, so either will do.
      final focused = FocusManager.instance.primaryFocus;
      expect(
        focused,
        anyOf(same(nodeIn(tester, _topLeft)), same(nodeIn(tester, _topRight))),
      );
    });

    testWidgets('LEFT and RIGHT walk the banner, then LEFT opens the sidebar '
        'and RIGHT returns to the page', (tester) async {
      await _pump(tester);
      await focusIn(tester, _topRight);
      await press(tester, LogicalKeyboardKey.arrowUp);
      await press(tester, LogicalKeyboardKey.arrowRight);
      expect(_bannerLabel, 'Notes');
      await press(tester, LogicalKeyboardKey.arrowLeft);
      expect(_bannerLabel, 'Update');
      await press(tester, LogicalKeyboardKey.arrowLeft);
      expect(FocusManager.instance.primaryFocus?.debugLabel, 'sidebar-row');
      await press(tester, LogicalKeyboardKey.arrowRight);
      expectFocusIn(_topRight);
    });

    testWidgets('RIGHT after picking a page in the sidebar enters that page, '
        'not the banner', (tester) async {
      final router = await _pump(tester);
      await focusIn(tester, _topLeft);
      await press(tester, LogicalKeyboardKey.arrowLeft);
      router.go('/other');
      await tester.pumpAndSettle();
      await press(tester, LogicalKeyboardKey.arrowRight);
      expectFocusIn(_other);
    });

    testWidgets('OK on Update, which disables the button, hands focus back to '
        'the page', (tester) async {
      await _pump(tester);
      await focusIn(tester, _topLeft);
      await press(tester, LogicalKeyboardKey.arrowUp);
      await tester.sendKeyEvent(LogicalKeyboardKey.select);
      // The spinner never settles.
      await tester.pump();
      await tester.pump();
      expect(find.byType(CircularProgressIndicator), findsOneWidget);
      expectFocusIn(_topLeft);
    });
  }, skip: tvSkipReason);
}
