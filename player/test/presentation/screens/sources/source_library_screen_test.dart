import 'dart:async';

import 'package:material_ui/material_ui.dart' hide Page;
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/sources/files/files_scan_controller.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/domain/navigation/media_filter.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/domain/sources/library.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/filter/filter_editor_sheet.dart';
import 'package:player/presentation/screens/library/library_sort.dart';
import 'package:player/presentation/screens/sources/source_library_screen.dart';
import 'package:player/presentation/widgets/media_poster.dart';
import 'package:player/presentation/widgets/source_artwork.dart';

import '../../../test_utils/mock_auth_storage.dart';
import 'fake_capable_source.dart';
import 'fake_media_source.dart';

Widget _libraryApp(
  FakeMediaSource fake, {
  BrowseQuery? initialQuery,
  MockAuthStorage? storage,
}) => ProviderScope(
  overrides: [
    mediaSourceProvider(fakeSourceId).overrideWithValue(fake),
    coreSettingsServiceProvider.overrideWithValue(
      SettingsService(storage: storage ?? MockAuthStorage()),
    ),
    // No artwork requests: a poster with a URL spins until the blocked
    // test HTTP client answers, which pumpAndSettle never outlasts.
    sourceArtworkProvider.overrideWith((ref, key) async => null),
  ],
  child: MaterialApp(
    localizationsDelegates: AppLocalizations.localizationsDelegates,
    supportedLocales: AppLocalizations.supportedLocales,
    home: SourceLibraryScreen(
      library: FakeMediaSource.movies,
      initialQuery: initialQuery,
    ),
  ),
);

Future<void> pumpLibrary(
  WidgetTester tester,
  FakeMediaSource fake, {
  BrowseQuery? initialQuery,
  MockAuthStorage? storage,
}) async {
  await tester.binding.setSurfaceSize(const Size(1280, 900));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    _libraryApp(fake, initialQuery: initialQuery, storage: storage),
  );
  await tester.pumpAndSettle();
}

/// Storage whose reads count, and optionally never answer.
class _CountingStorage extends MockAuthStorage {
  _CountingStorage({this.stall = false});

  final bool stall;
  int reads = 0;

  @override
  Future<String?> read(String key) {
    reads++;
    return stall ? Completer<String?>().future : super.read(key);
  }
}

/// Serves libraries with no title, as Mydia and Stash do.
class _UnnamedLibrariesSource extends FakeMediaSource {
  @override
  Future<List<Library>> libraries() async => const [
    Library(ref: FakeMediaSource.movies, kind: LibraryKind.movies),
  ];
}

class _FilesSource extends FakeMediaSource {
  _FilesSource({super.movieCount});

  @override
  SourceKind get kind => SourceKind.files;
}

class _Scanning extends FilesScanController {
  _Scanning(super.sourceId);

  @override
  ScanState build() => const ScanState(running: true, done: 1, total: 4);
}

class _ToggledScan extends FilesScanController {
  _ToggledScan(super.sourceId);

  @override
  ScanState build() => const ScanState();

  void set(ScanState next) => state = next;
}

/// A library holding one collection, which only a grouped browse returns.
class _GroupedSource extends FakeMediaSource {
  @override
  Future<Page<ItemSummary>> browse(
    LibraryRef library,
    BrowseQuery query, {
    Cursor? cursor,
  }) async => Page(
    items: [
      if (query.groupCollections)
        const ItemSummary(
          ref: ItemRef(
            sourceId: fakeSourceId,
            kind: ItemKind.collection,
            externalId: '601',
          ),
          title: 'Harbour Cycle',
          childCount: 2,
        ),
    ],
  );
}

void main() {
  for (final list in [false, true]) {
    testWidgets(
      'a collection in the ${list ? 'list' : 'grid'} counts its titles and '
      'opens the collection',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1280, 900));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        final router = GoRouter(
          routes: [
            GoRoute(
              path: '/',
              builder: (_, _) =>
                  const SourceLibraryScreen(library: FakeMediaSource.movies),
            ),
            GoRoute(
              path: '/s/:source/collection/:id',
              builder: (_, state) =>
                  Text('opened ${state.pathParameters['id']}'),
            ),
          ],
        );
        addTearDown(router.dispose);
        await tester.pumpWidget(
          ProviderScope(
            overrides: [
              mediaSourceProvider(fakeSourceId)
                  .overrideWithValue(_GroupedSource()),
              coreSettingsServiceProvider.overrideWithValue(
                SettingsService(storage: MockAuthStorage()),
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
        if (list) {
          await tester.tap(find.byKey(const Key('source-view-toggle')));
          await tester.pumpAndSettle();
        }
        expect(find.text('2 items'), findsOneWidget);
        await tester.tap(
          find.byKey(ValueKey('source-${list ? 'list' : 'poster'}-601')),
        );
        await tester.pumpAndSettle();
        expect(find.text('opened 601'), findsOneWidget);
      },
    );
  }

  testWidgets('the list keeps its scroll when the scan banner comes and goes', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final container = ProviderContainer(
      overrides: [
        mediaSourceProvider(fakeSourceId)
            .overrideWithValue(_FilesSource(movieCount: 60)),
        coreSettingsServiceProvider.overrideWithValue(
          SettingsService(storage: MockAuthStorage()),
        ),
        sourceArtworkProvider.overrideWith((ref, key) async => null),
        filesScanProvider(fakeSourceId)
            .overrideWith(() => _ToggledScan(fakeSourceId)),
      ],
    );
    addTearDown(container.dispose);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: const MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: SourceLibraryScreen(library: FakeMediaSource.movies),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final scrollable = find.byType(Scrollable).first;
    ScrollPosition position() =>
        tester.state<ScrollableState>(scrollable).position;
    position().jumpTo(400);
    await tester.pump();
    expect(position().pixels, 400);

    final scan = container.read(
      filesScanProvider(fakeSourceId).notifier,
    ) as _ToggledScan;
    scan.set(const ScanState(running: true, done: 1, total: 4));
    for (var i = 0; i < 5; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
    expect(find.byKey(const Key('files-scan-banner')), findsOneWidget);
    expect(position().pixels, 400);

    scan.set(const ScanState());
    for (var i = 0; i < 5; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
    expect(find.byKey(const Key('files-scan-banner')), findsNothing);
    expect(position().pixels, 400);
  });

  testWidgets('the scan banner sits above the first row, not over it', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          mediaSourceProvider(fakeSourceId).overrideWithValue(_FilesSource()),
          coreSettingsServiceProvider.overrideWithValue(
            SettingsService(storage: MockAuthStorage()),
          ),
          sourceArtworkProvider.overrideWith((ref, key) async => null),
          filesScanProvider(fakeSourceId)
              .overrideWith(() => _Scanning(fakeSourceId)),
        ],
        child: const MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: SourceLibraryScreen(library: FakeMediaSource.movies),
        ),
      ),
    );
    // The banner's spinner never settles.
    for (var i = 0; i < 10; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
    final banner = tester.getRect(find.byKey(const Key('files-scan-banner')));
    final firstPoster = tester.getRect(find.byType(MediaPoster).first);
    expect(banner.bottom, lessThanOrEqualTo(firstPoster.top));
  });

  testWidgets('a library its server did not name is titled by its kind', (
    tester,
  ) async {
    await pumpLibrary(tester, _UnnamedLibrariesSource());

    expect(find.text('Movies'), findsOneWidget);
  });

  testWidgets('a stalled storage read falls back to the default order', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final fake = FakeMediaSource();
    await tester.pumpWidget(
      _libraryApp(fake, storage: _CountingStorage(stall: true)),
    );
    await tester.pump(const Duration(milliseconds: 100));
    expect(fake.browseCalls, isEmpty, reason: 'still waiting on storage');

    await tester.pump(const Duration(milliseconds: 400));
    await tester.pumpAndSettle();
    expect(
      fake.browseCalls.first.$1,
      const BrowseQuery(groupCollections: true),
    );
    expect(find.byKey(const ValueKey('source-poster-m1')), findsOneWidget);
  });

  testWidgets('a second visit in the session needs no storage read', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final storage = _CountingStorage();
    await SettingsService(storage: storage)
        .setLibrarySort('${fakeSourceId.value}/movies', 'added|asc');
    // The seed write reads too; count only what the screen does.
    storage.reads = 0;
    final container = ProviderContainer(
      overrides: [
        mediaSourceProvider(fakeSourceId).overrideWithValue(FakeMediaSource()),
        coreSettingsServiceProvider.overrideWithValue(
          SettingsService(storage: storage),
        ),
        sourceArtworkProvider.overrideWith((ref, key) async => null),
      ],
    );
    addTearDown(container.dispose);
    Widget app() => UncontrolledProviderScope(
      container: container,
      child: const MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: SourceLibraryScreen(library: FakeMediaSource.movies),
      ),
    );

    await tester.pumpWidget(app());
    await tester.pumpAndSettle();
    expect(storage.reads, 1);

    await tester.pumpWidget(const SizedBox());
    final fake = FakeMediaSource();
    container.updateOverrides([
      mediaSourceProvider(fakeSourceId).overrideWithValue(fake),
      coreSettingsServiceProvider.overrideWithValue(
        SettingsService(storage: storage),
      ),
      sourceArtworkProvider.overrideWith((ref, key) async => null),
    ]);
    await tester.pumpWidget(app());
    await tester.pump();
    expect(storage.reads, 1);
    await tester.pumpAndSettle();
    expect(fake.browseCalls.first.$1.sortId, 'added');
    expect(fake.browseCalls.first.$1.descending, isFalse);
  });

  testWidgets('the direction toggle flips descending in the query', (
    tester,
  ) async {
    final fake = FakeMediaSource();
    await pumpLibrary(tester, fake);
    // Title sorts ascending by default.
    expect(fake.browseCalls.last.$1.descending, isNull);

    await tester.tap(find.byKey(const Key('source-sort-direction')));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.last.$1.descending, isTrue);

    await tester.tap(find.byKey(const Key('source-sort-direction')));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.last.$1.descending, isFalse);
  });

  testWidgets('changing the sort keeps the filters and resets direction', (
    tester,
  ) async {
    final fake = FakeMediaSource();
    await pumpLibrary(
      tester,
      fake,
      initialQuery: const BrowseQuery(
        sortId: 'title',
        descending: true,
        filterIds: {'unwatched'},
      ),
    );
    await tester.tap(find.byKey(const Key('source-sort-added')));
    await tester.pumpAndSettle();
    final query = fake.browseCalls.last.$1;
    expect(query.sortId, 'added');
    expect(query.descending, isNull);
    expect(query.filterIds, {'unwatched'});
  });

  testWidgets('a plain library remembers its sort across visits', (
    tester,
  ) async {
    final storage = MockAuthStorage();
    var fake = FakeMediaSource();
    await pumpLibrary(tester, fake, storage: storage);
    await tester.tap(find.byKey(const Key('source-sort-added')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('source-sort-direction')));
    await tester.pumpAndSettle();

    await tester.pumpWidget(const SizedBox());
    fake = FakeMediaSource();
    await tester.pumpWidget(_libraryApp(fake, storage: storage));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.first.$1.sortId, 'added');
    expect(fake.browseCalls.first.$1.descending, isFalse);
  });

  testWidgets('a direction chosen without a sort is remembered too', (
    tester,
  ) async {
    final storage = MockAuthStorage();
    var fake = FakeMediaSource();
    await pumpLibrary(tester, fake, storage: storage);
    await tester.tap(find.byKey(const Key('source-sort-direction')));
    await tester.pumpAndSettle();

    await tester.pumpWidget(const SizedBox());
    fake = FakeMediaSource();
    await tester.pumpWidget(_libraryApp(fake, storage: storage));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.first.$1.sortId, isNull);
    expect(fake.browseCalls.first.$1.descending, isTrue);
  });

  testWidgets('a saved filter ignores the remembered sort', (tester) async {
    final storage = MockAuthStorage();
    await SettingsService(storage: storage)
        .setLibrarySort('${fakeSourceId.value}/movies', 'added|desc');
    final fake = FakeMediaSource();
    await pumpLibrary(
      tester,
      fake,
      storage: storage,
      initialQuery: const BrowseQuery(sortId: 'title'),
    );
    expect(fake.browseCalls.first.$1.sortId, 'title');
  });

  testWidgets('save as filter opens the editor on the kind and sort', (
    tester,
  ) async {
    await pumpLibrary(
      tester,
      FakeCapableSource(),
      initialQuery: const BrowseQuery(sortId: 'YEAR', descending: false),
    );
    await tester.tap(find.byKey(const Key('source-library-menu')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save this view as a filter'));
    await tester.pumpAndSettle();

    final sheet = tester.widget<FilterEditorSheet>(
      find.byType(FilterEditorSheet),
    );
    expect(sheet.initialFilter.kind, MediaKind.movies);
    expect(sheet.initialFilter.watch, WatchScope.all);
    expect(
      sheet.initialFilter.sort,
      const LibrarySort(field: SortField.year, direction: SortDirection.asc),
    );
  });

  testWidgets('a source without saved filters has no save menu', (
    tester,
  ) async {
    await pumpLibrary(tester, FakeMediaSource());
    expect(find.byKey(const Key('source-library-menu')), findsNothing);
  });

  testWidgets('initialQuery applies on first build only', (tester) async {
    final fake = FakeMediaSource();
    const initial = BrowseQuery(sortId: 'added', filterIds: {'unwatched'});
    await pumpLibrary(tester, fake, initialQuery: initial);
    expect(fake.browseCalls.first.$1, initial.copyWith(groupCollections: true));
    expect(
      tester
          .widget<FilterChip>(find.byKey(const Key('source-filter-unwatched')))
          .selected,
      isTrue,
    );

    await tester.tap(find.byKey(const Key('source-sort-title')));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.last.$1.sortId, 'title');

    // The same screen pumped again keeps the chip the viewer chose.
    await tester.pumpWidget(_libraryApp(fake, initialQuery: initial));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.last.$1.sortId, 'title');
  });

  testWidgets('the view toggle swaps the grid for a list', (tester) async {
    await pumpLibrary(tester, FakeMediaSource());
    expect(find.byType(GridView), findsOneWidget);

    await tester.tap(find.byKey(const Key('source-view-toggle')));
    await tester.pumpAndSettle();
    expect(find.byType(GridView), findsNothing);
    expect(find.byKey(const ValueKey('source-list-m1')), findsOneWidget);

    await tester.tap(find.byKey(const Key('source-view-toggle')));
    await tester.pumpAndSettle();
    expect(find.byType(GridView), findsOneWidget);
  });

  testWidgets('loads the next page as the grid nears its end', (tester) async {
    final fake = FakeMediaSource(movieCount: 130);
    await pumpLibrary(tester, fake);
    expect(fake.browseCalls, hasLength(1));
    // The sort and filter chip row is also a Scrollable, and comes first.
    await tester.drag(
      find.descendant(
        of: find.byType(GridView),
        matching: find.byType(Scrollable),
      ),
      const Offset(0, -20000),
    );
    await tester.pumpAndSettle();
    expect(fake.browseCalls.length, greaterThan(1));
    // A drag this long keeps loading until the end; the first follow-up
    // call resumes after the first page.
    expect(fake.browseCalls[1].$2?.value, '60');
  });

  testWidgets('keeps loading until the window is full', (tester) async {
    final fake = FakeMediaSource(movieCount: 130);
    await tester.binding.setSurfaceSize(const Size(3840, 14000));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(_libraryApp(fake));
    await tester.pumpAndSettle();

    // Nothing to scroll: every page fits.
    expect(fake.browseCalls.map((c) => c.$2?.value), [null, '60', '120']);
  });

  testWidgets('pull to refresh starts over after paging', (tester) async {
    final fake = FakeMediaSource(movieCount: 130);
    await pumpLibrary(tester, fake);
    final grid = find.descendant(
      of: find.byType(GridView),
      matching: find.byType(Scrollable),
    );
    await tester.drag(grid, const Offset(0, -20000));
    await tester.pumpAndSettle();
    tester.state<ScrollableState>(grid).position.jumpTo(0);
    await tester.pumpAndSettle();
    fake.browseCalls.clear();

    unawaited(
      tester.state<RefreshIndicatorState>(find.byType(RefreshIndicator)).show(),
    );
    await tester.pumpAndSettle();
    expect(fake.browseCalls.map((c) => c.$2), [null]);
    expect(find.byKey(const ValueKey('source-poster-m1')), findsOneWidget);
  });

  testWidgets('sort and filter come from the library', (tester) async {
    final fake = FakeMediaSource();
    await pumpLibrary(tester, fake);
    await tester.tap(find.byKey(const Key('source-sort-added')));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.last.$1.sortId, 'added');
    await tester.tap(find.byKey(const Key('source-filter-unwatched')));
    await tester.pumpAndSettle();
    expect(fake.browseCalls.last.$1.filterIds, {'unwatched'});
  });

  testWidgets('directional keys move between posters', (tester) async {
    FocusManager.instance.highlightStrategy =
        FocusHighlightStrategy.alwaysTraditional;
    addTearDown(
      () => FocusManager.instance.highlightStrategy =
          FocusHighlightStrategy.automatic,
    );
    await pumpLibrary(tester, FakeMediaSource());

    final first = find.byKey(const ValueKey('source-poster-m1'));
    final second = find.byKey(const ValueKey('source-poster-m2'));
    // The nearest Focus above the MediaPoster is SourcePoster's
    // FocusHighlight.
    Focus.of(
      tester.element(
        find.descendant(of: first, matching: find.byType(MediaPoster)),
      ),
    ).requestFocus();
    await tester.pump();

    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump();
    final focused = FocusManager.instance.primaryFocus!.context!;
    expect(
      find.descendant(
        of: second,
        matching: find.byElementPredicate((e) => e == focused),
      ),
      findsOneWidget,
    );
  });
}
