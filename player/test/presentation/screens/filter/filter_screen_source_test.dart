import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:player/core/navigation/sidebar_layout_providers.dart';
import 'package:player/core/navigation/sidebar_layout_store.dart';
import 'package:player/core/router/shell_pages.dart';
import 'package:player/core/router/source_detail_routes.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/sources/capabilities.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/domain/navigation/media_filter.dart';
import 'package:player/domain/navigation/nav_destination.dart';
import 'package:player/domain/navigation/sidebar_layout.dart';
import 'package:player/domain/sources/library.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/filter/filter_screen.dart';
import 'package:player/presentation/screens/library/library_sort.dart';
import 'package:player/presentation/widgets/source_artwork.dart';

import '../../../test_utils/mock_auth_storage.dart';
import '../sources/fake_capable_source.dart';
import '../sources/fake_media_source.dart';

const _lateShows = FilterDestination(
  id: 'f1',
  label: 'Late Shows',
  filter: MediaFilter(
    kind: MediaKind.shows,
    category: null,
    watch: WatchScope.unwatched,
    sort: LibrarySort.defaultSort,
  ),
);

Future<void> pumpFilter(
  WidgetTester tester,
  FakeMediaSource source, {
  String filterId = 'f1',
}) async {
  await tester.binding.setSurfaceSize(const Size(1280, 900));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  final store = InMemorySidebarLayoutStore();
  await store.save(SidebarLayout.defaults.withFilter(_lateShows));
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        mediaSourceProvider(fakeSourceId).overrideWithValue(source),
        sidebarLayoutStoreProvider.overrideWithValue(store),
        sourceArtworkProvider.overrideWith((ref, key) async => null),
      ],
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: FilterScreen(sourceId: fakeSourceId, filterId: filterId),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

/// Two filters over one library, told apart by what they watch for.
class _TwoFilters extends FakeCapableSource {
  @override
  SavedFilterQuery? filterQuery(MediaFilter filter) => (
    library: FakeMediaSource.movies,
    query: BrowseQuery(filterIds: {filter.watch.name}),
  );
}

FilterDestination _movies(String id, WatchScope watch) => FilterDestination(
  id: id,
  label: 'Filter $id',
  filter: MediaFilter(
    kind: MediaKind.movies,
    category: null,
    watch: watch,
    sort: LibrarySort.defaultSort,
  ),
);

/// The library and filter routes as the shell registers them.
Future<GoRouter> _pumpRoutes(
  WidgetTester tester,
  FakeMediaSource source, {
  required String at,
  MockAuthStorage? storage,
}) async {
  await tester.binding.setSurfaceSize(const Size(1280, 900));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  final store = InMemorySidebarLayoutStore();
  await store.save(
    SidebarLayout.defaults
        .withFilter(_movies('f1', WatchScope.unwatched))
        .withFilter(_movies('f2', WatchScope.all)),
  );
  final router = GoRouter(
    initialLocation: at,
    routes: shellPages([
      sourceLibraryRoute(),
      GoRoute(
        path: '/s/:sourceId/filter/:filterId',
        builder: (_, state) => FilterScreen(
          sourceId: fakeSourceId,
          filterId: state.pathParameters['filterId']!,
        ),
      ),
    ]),
  );
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        mediaSourceProvider(fakeSourceId).overrideWithValue(source),
        sidebarLayoutStoreProvider.overrideWithValue(store),
        coreSettingsServiceProvider.overrideWithValue(
          SettingsService(storage: storage ?? MockAuthStorage()),
        ),
        sourceArtworkProvider.overrideWith((ref, key) async => null),
      ],
      child: MaterialApp.router(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        routerConfig: router,
      ),
    ),
  );
  await tester.pumpAndSettle();
  return router;
}

void main() {
  final root = '/s/${fakeSourceId.value}';

  testWidgets('each filter of one library shows its own query', (tester) async {
    final source = _TwoFilters();
    final router = await _pumpRoutes(tester, source, at: '$root/filter/f1');
    expect(source.browseCalls.last.$1.filterIds, {'unwatched'});

    router.go('$root/filter/f2');
    await tester.pumpAndSettle();
    expect(source.browseCalls.last.$1.filterIds, {'all'});

    router.go('$root/library/movies');
    await tester.pumpAndSettle();
    expect(source.browseCalls.last.$1.filterIds, isEmpty);
  });

  testWidgets('a sort picked in the library stays out of its filters', (
    tester,
  ) async {
    final source = _TwoFilters();
    final router = await _pumpRoutes(
      tester,
      source,
      at: '$root/library/movies',
    );
    await tester.tap(find.byKey(const Key('source-sort-direction')));
    await tester.pumpAndSettle();

    router.go('$root/filter/f1');
    await tester.pumpAndSettle();
    expect(source.browseCalls.last.$1.filterIds, {'unwatched'});
    expect(source.browseCalls.last.$1.descending, isNull);
  });

  testWidgets(
    'going from one library to another reads the second one\'s sort',
    (tester) async {
      final storage = MockAuthStorage();
      await SettingsService(storage: storage)
          .setLibrarySort('${fakeSourceId.value}/shows', 'added|desc');
      final source = FakeMediaSource();
      final router = await _pumpRoutes(
        tester,
        source,
        at: '$root/library/movies',
        storage: storage,
      );
      expect(source.browseCalls.last.$1.sortId, isNull);

      router.go('$root/library/shows');
      await tester.pumpAndSettle();
      expect(source.browseCalls.last.$1.sortId, 'added');
    },
  );

  testWidgets('titles the screen with the filter and browses its query', (
    tester,
  ) async {
    final source = FakeCapableSource()
      ..filterQueryResult = (
        library: FakeMediaSource.shows,
        query: const BrowseQuery(filterIds: {'watch:unwatched'}),
      );
    await pumpFilter(tester, source);

    expect(find.text('Late Shows'), findsOneWidget);
    expect(source.browseCalls.first.$1.filterIds, {'watch:unwatched'});
    expect(find.byKey(const ValueKey('source-poster-s1')), findsOneWidget);
  });

  testWidgets('a source with no library for the filter shows not found', (
    tester,
  ) async {
    final source = FakeCapableSource()..filterQueryResult = null;
    await pumpFilter(tester, source);

    expect(find.text('This filter no longer exists.'), findsOneWidget);
    expect(source.browseCalls, isEmpty);
  });

  testWidgets('an unknown filter id shows not found', (tester) async {
    await pumpFilter(tester, FakeCapableSource(), filterId: 'missing');

    expect(find.text('This filter no longer exists.'), findsOneWidget);
  });

  testWidgets('a source without saved filters shows not found', (tester) async {
    await pumpFilter(tester, FakeMediaSource());

    expect(find.text('This filter no longer exists.'), findsOneWidget);
  });
}
