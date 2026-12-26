import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_riverpod/misc.dart' show Override;
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:player/core/cache/invalidation_target.dart';
import 'package:player/core/cache/watcher_registry.dart';
import 'package:player/core/sources/cache/source_rules.dart';
import 'package:player/core/sources/media_source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/domain/sources/library.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/all_servers/all_servers_cards.dart';
import 'package:player/presentation/screens/all_servers/all_servers_listing_screen.dart';
import 'package:player/presentation/widgets/source_artwork.dart';

import '../../../domain/merged/fake_merged_source.dart';
import '../../../test_utils/toast_harness.dart';

Future<List<String>> pump(
  WidgetTester tester,
  List<MediaSource> sources, {
  required AllServersListing listing,
  LibraryKind? kind,
  List<Override> extra = const [],
}) async {
  final pushed = <String>[];
  final router = GoRouter(
    routes: [
      GoRoute(
        path: '/s/:id/:kind/:item',
        builder: (_, s) {
          pushed.add(s.uri.toString());
          return const SizedBox();
        },
      ),
      GoRoute(
        path: '/',
        builder: (_, _) =>
            AllServersListingScreen(listing: listing, kind: kind),
      ),
    ],
  );
  await tester.binding.setSurfaceSize(const Size(1280, 1800));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        allServersSourcesProvider.overrideWithValue(sources),
        sourcesProvider.overrideWithValue([for (final s in sources) s.source]),
        for (final s in sources) mediaSourceProvider(s.id).overrideWithValue(s),
        allServersNeedSignInProvider.overrideWithValue(const []),
        sourceArtworkProvider.overrideWith((ref, key) async => null),
        ...extra,
      ],
      child: MaterialApp.router(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        routerConfig: router,
        builder: toastLayerBuilder,
      ),
    ),
  );
  await tester.pumpAndSettle();
  return pushed;
}

class _RecordingInvalidator implements Invalidator {
  final calls = <List<InvalidationTarget>>[];

  @override
  Future<void> invalidate(Iterable<InvalidationTarget> targets) async =>
      calls.add(targets.toList());

  @override
  dynamic noSuchMethod(Invocation i) => super.noSuchMethod(i);
}

const shared = ExternalIds(tmdb: '1');

void main() {
  testWidgets('recently added filters by kind and dedupes', (t) async {
    final sa = fakeServer('a'), sb = fakeServer('b');
    await pump(t, [
      FakeMergedSource(
        sa,
        recent: [
          item(sa, 'm1', addedAt: DateTime.utc(2024, 1, 2), ids: shared),
          item(
            sa,
            's1',
            kind: ItemKind.show,
            addedAt: DateTime.utc(2024, 1, 1),
          ),
        ],
      ),
      FakeMergedSource(
        sb,
        recent: [
          item(sb, 'm1', addedAt: DateTime.utc(2024, 1, 1), ids: shared),
        ],
      ),
    ], listing: AllServersListing.recentlyAdded);
    expect(find.byKey(const Key('all-listing-grid')), findsOneWidget);
    expect(find.byType(AllServersPoster), findsNWidgets(2));
    await t.tap(find.byKey(const Key('all-listing-kind-movies')));
    await t.pumpAndSettle();
    expect(find.byType(AllServersPoster), findsOneWidget);
    expect(find.textContaining('+1'), findsOneWidget);
    await t.tap(find.byKey(const Key('all-listing-kind-shows')));
    await t.pumpAndSettle();
    expect(find.byType(AllServersPoster), findsOneWidget);
    expect(find.textContaining('+1'), findsNothing);
  });

  testWidgets('shows an empty message when the chosen kind has no items', (
    t,
  ) async {
    final sa = fakeServer('a');
    await pump(t, [
      FakeMergedSource(
        sa,
        recent: [item(sa, 'm1', addedAt: DateTime.utc(2024, 1, 2))],
      ),
      FakeMergedSource(fakeServer('b')),
    ], listing: AllServersListing.recentlyAdded);
    expect(find.byKey(const Key('all-listing-empty')), findsNothing);
    await t.tap(find.byKey(const Key('all-listing-kind-shows')));
    await t.pumpAndSettle();
    expect(find.byKey(const Key('all-listing-empty')), findsOneWidget);
    expect(find.byType(AllServersPoster), findsNothing);
  });

  testWidgets('the kind argument picks the starting filter', (t) async {
    final sa = fakeServer('a');
    final a = FakeMergedSource(
      sa,
      recent: [
        item(sa, 'm1', addedAt: DateTime.utc(2024, 1, 2)),
        item(sa, 's1', kind: ItemKind.show, addedAt: DateTime.utc(2024, 1, 1)),
      ],
    );
    await pump(
      t,
      [a, FakeMergedSource(fakeServer('b'))],
      listing: AllServersListing.recentlyAdded,
      kind: LibraryKind.shows,
    );
    expect(find.byType(AllServersPoster), findsOneWidget);
    expect(find.byKey(ValueKey('all-poster-${a.id.value}-s1')), findsOneWidget);
  });

  testWidgets('continue watching has no kind chips', (t) async {
    final s = fakeServer('a');
    await pump(t, [
      FakeMergedSource(
        s,
        resuming: [item(s, 'r1', lastPlayedAt: DateTime.utc(2024, 1, 1))],
      ),
      FakeMergedSource(fakeServer('b')),
    ], listing: AllServersListing.continueWatching);
    expect(find.byType(AllServersPoster), findsOneWidget);
    expect(find.byKey(const Key('all-listing-kind-all')), findsNothing);
  });

  testWidgets('favorites lists every server\'s favourites', (t) async {
    final a = fakeServer('a'), b = fakeServer('b');
    await pump(t, [
      FakeMergedSource(a, favs: [item(a, 'f1')]),
      FakeMergedSource(b, favs: [item(b, 'f2')]),
    ], listing: AllServersListing.favorites);
    expect(find.byType(AllServersPoster), findsNWidgets(2));
  });

  testWidgets('Continue Watching plays on tap', (t) async {
    final s = fakeServer('a');
    final a = FakeMergedSource(
      s,
      resuming: [item(s, 'a1', lastPlayedAt: DateTime.utc(2024, 1, 1))],
    );
    final pushed = await pump(t, [
      a,
      FakeMergedSource(fakeServer('b')),
    ], listing: AllServersListing.continueWatching);
    await t.tap(find.byKey(ValueKey('all-poster-${a.id.value}-a1')));
    await t.pumpAndSettle();
    expect(Uri.parse(pushed.last).path, '/s/${a.id.value}/player/a1');
  });

  testWidgets('a title finished in the player leaves Continue Watching', (
    t,
  ) async {
    final s = fakeServer('a');
    final resuming = [item(s, 'a1', lastPlayedAt: DateTime.utc(2024, 1, 1))];
    final a = FakeMergedSource(s, resuming: resuming);
    await pump(t, [
      a,
      FakeMergedSource(fakeServer('b')),
    ], listing: AllServersListing.continueWatching);
    final card = find.byKey(ValueKey('all-poster-${a.id.value}-a1'));
    final router = GoRouter.of(t.element(card));
    await t.tap(card);
    await t.pumpAndSettle();

    resuming.clear();
    router.pop();
    await t.pumpAndSettle();
    expect(card, findsNothing);
  });

  testWidgets('a favorite removed on its page leaves Favorites', (t) async {
    final s = fakeServer('a');
    final favs = [item(s, 'a4')];
    final a = FakeMergedSource(s, favs: favs);
    await pump(t, [
      a,
      FakeMergedSource(fakeServer('b')),
    ], listing: AllServersListing.favorites);
    final card = find.byKey(ValueKey('all-poster-${a.id.value}-a4'));
    expect(card, findsOneWidget);

    favs.clear();
    await ProviderScope.containerOf(t.element(card))
        .read(invalidatorProvider)
        .invalidate(SourceRules.favoriteChanged(a.id));
    await t.pumpAndSettle();
    expect(card, findsNothing);
  });

  testWidgets('Continue Watching long press offers Details', (t) async {
    final s = fakeServer('a');
    final a = FakeMergedSource(
      s,
      resuming: [item(s, 'a1', lastPlayedAt: DateTime.utc(2024, 1, 1))],
    );
    final pushed = await pump(t, [
      a,
      FakeMergedSource(fakeServer('b')),
    ], listing: AllServersListing.continueWatching);
    await t.longPress(find.byKey(ValueKey('all-poster-${a.id.value}-a1')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const Key('all-continue-details')));
    await t.pumpAndSettle();
    expect(pushed.last, startsWith('/s/${a.id.value}/'));
    expect(Uri.parse(pushed.last).path, isNot(contains('/player/')));
  });

  testWidgets('removing from Continue Watching refreshes the source\'s row', (
    t,
  ) async {
    final s = fakeServer('a');
    final a = FakeMergedSource(
      s,
      resuming: [item(s, 'a1', lastPlayedAt: DateTime.utc(2024, 1, 1))],
    );
    final recorder = _RecordingInvalidator();
    await pump(
      t,
      [a, FakeMergedSource(fakeServer('b'))],
      listing: AllServersListing.continueWatching,
      extra: [invalidatorProvider.overrideWithValue(recorder)],
    );
    await t.longPress(find.byKey(ValueKey('all-poster-${a.id.value}-a1')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const Key('all-continue-remove')));
    await t.pumpAndSettle();
    expect(
      recorder.calls.expand((c) => c),
      containsAll(SourceRules.continueWatchingRemoved(a.id)),
    );
  });

  testWidgets('Recently Added still opens the item', (t) async {
    final s = fakeServer('a');
    final a = FakeMergedSource(
      s,
      recent: [item(s, 'm1', addedAt: DateTime.utc(2024, 1, 2))],
    );
    final pushed = await pump(t, [
      a,
      FakeMergedSource(fakeServer('b')),
    ], listing: AllServersListing.recentlyAdded);
    await t.tap(find.byKey(ValueKey('all-poster-${a.id.value}-m1')));
    await t.pumpAndSettle();
    expect(pushed.last, startsWith('/s/${a.id.value}/'));
    expect(Uri.parse(pushed.last).path, isNot(contains('/player/')));
  });
}
