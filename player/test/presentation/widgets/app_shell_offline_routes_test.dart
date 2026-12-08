import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/l10n/l10n.dart';
import 'package:go_router/go_router.dart';
import 'package:player/core/downloads/orphan_download_sweep.dart';
import 'package:player/core/navigation/sidebar_layout_providers.dart';
import 'package:player/core/navigation/sidebar_layout_store.dart';
import 'package:player/core/playback/playback_progress_providers.dart';
import 'package:player/core/sources/media_source.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/presentation/widgets/app_shell.dart';
import 'package:player/presentation/widgets/nav/sidebar_row.dart';
import 'package:player/presentation/widgets/offline_banner.dart';

import '../../test_utils/mydia_test_source.dart';
import '../../test_utils/toast_harness.dart';
import '../screens/sources/fake_media_source.dart';

class _Src extends FakeMediaSource {
  _Src(this._source);
  final Source _source;

  @override
  Source get source => _source;
}

const _plexId = fakeSourceId;

/// Pumps the real shell at [location], with a Mydia and a Plex source
/// whose statuses the caller sets, and Plex as the active source.
Future<void> _pumpShell(
  WidgetTester tester,
  String location, {
  required SourceConnectionStatus mydia,
  required SourceConnectionStatus plex,
}) async {
  tester.view.physicalSize = const Size(1400, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final mydiaSource = _Src(testMydiaSource)..setStatus(mydia);
  final plexSource = _Src(fakeSource)..setStatus(plex);
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        sidebarLayoutStoreProvider.overrideWithValue(
          InMemorySidebarLayoutStore(),
        ),
        sourceProgressFlushProvider.overrideWith((ref) {}),
        orphanDownloadSweepProvider.overrideWith((ref) {}),
        activeSourceIdProvider.overrideWithValue(_plexId),
        mediaSourceProvider(testMydiaSourceId).overrideWithValue(mydiaSource),
        mediaSourceProvider(_plexId).overrideWithValue(plexSource),
      ],
      child: MaterialApp.router(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: toastLayerBuilder,
        routerConfig: GoRouter(
          // Any route the shell navigates to lands here, so a test can see
          // that the tap went through.
          errorBuilder: (_, state) => Text('navigated to ${state.uri}'),
          routes: [
            GoRoute(
              path: '/',
              builder: (_, _) =>
                  AppShell(location: location, child: const SizedBox.expand()),
            ),
          ],
        ),
      ),
    ),
  );
  await tester.pump();
}

void main() {
  group('offline never holds navigation back', () {
    testWidgets('every sidebar row stays enabled while offline', (
      tester,
    ) async {
      await _pumpShell(
        tester,
        '/downloads',
        mydia: SourceConnectionStatus.remote,
        plex: SourceConnectionStatus.unreachable,
      );
      expect(find.byType(OfflineBanner), findsOneWidget);
      final rows = tester.widgetList<SidebarRow>(find.byType(SidebarRow));
      expect(rows, isNotEmpty);
      expect([
        for (final r in rows)
          if (r.isDisabled) r.key,
      ], isEmpty);
    });

    testWidgets('tapping a row while offline navigates, with no toast', (
      tester,
    ) async {
      await _pumpShell(
        tester,
        '/downloads',
        mydia: SourceConnectionStatus.remote,
        plex: SourceConnectionStatus.unreachable,
      );
      // Straight to the row's handler: the collapsed rail draws its hover
      // layer over the rows, and the handler is what reaches the shell's
      // navigation, where the gate was.
      tester
          .widget<SidebarRow>(find.byKey(const ValueKey('sidebar-row-search')))
          .onTap();
      await tester.pumpAndSettle();
      expect(find.text('Connect to server to access this'), findsNothing);
      expect(find.textContaining('navigated to '), findsOneWidget);
    });
  });

  group('the shell follows the source its route belongs to', () {
    testWidgets('Plex unreachable while on a Mydia route: no banner', (
      tester,
    ) async {
      await _pumpShell(
        tester,
        '/s/${testMydiaSourceId.value}',
        mydia: SourceConnectionStatus.remote,
        plex: SourceConnectionStatus.unreachable,
      );
      expect(find.byType(OfflineBanner), findsNothing);
    });

    testWidgets('off any source route the active source decides', (
      tester,
    ) async {
      await _pumpShell(
        tester,
        '/sources/manage',
        mydia: SourceConnectionStatus.remote,
        plex: SourceConnectionStatus.unreachable,
      );
      expect(find.byType(OfflineBanner), findsOneWidget);
    });

    testWidgets('on the Plex route with Plex unreachable: banner shows', (
      tester,
    ) async {
      await _pumpShell(
        tester,
        '/s/${_plexId.value}',
        mydia: SourceConnectionStatus.remote,
        plex: SourceConnectionStatus.unreachable,
      );
      expect(find.byType(OfflineBanner), findsOneWidget);
    });

    testWidgets('Mydia unreachable on its own route: banner shows', (
      tester,
    ) async {
      await _pumpShell(
        tester,
        '/s/${testMydiaSourceId.value}',
        mydia: SourceConnectionStatus.unreachable,
        plex: SourceConnectionStatus.remote,
      );
      expect(find.byType(OfflineBanner), findsOneWidget);
    });
  });
}
