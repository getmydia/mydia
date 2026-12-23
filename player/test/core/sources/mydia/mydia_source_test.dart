import 'package:flutter/foundation.dart';
import 'package:player/domain/sources/source_error.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/sources/media_source.dart';
import 'package:player/core/sources/capabilities.dart';
import 'package:player/core/sources/mydia/mydia_client.dart';
import 'package:player/core/sources/mydia/mydia_credentials.dart';
import 'package:player/core/sources/mydia/mydia_source.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/domain/models/media_segment.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/domain/sources/library.dart';
import 'package:player/presentation/screens/library/library_sort.dart';

import '../media_source_contract.dart';
import 'fake_mydia_transport.dart';
import 'mydia_fixtures.dart' as fx;

const sid = SourceId(fx.sid);

/// Re-exported for the tests that import it from here.
const guest = fx.guest;

const build = fx.build;

void main() {
  test('the fixture source id matches the record shape', () {
    expect(guest.id, sid);
  });

  runMediaSourceContract('Guest Mydia', () async {
    final b = build();
    return ContractFixture(
      source: b.source,
      library: const LibraryRef(sourceId: sid, id: 'movies'),
      playable: const ItemRef(
        sourceId: sid,
        kind: ItemKind.movie,
        externalId: 'm-2',
      ),
      libraryItemCount: 5,
      show: const ItemRef(
        sourceId: sid,
        kind: ItemKind.show,
        externalId: 's-1',
      ),
    );
  });

  test('recently added asks for 20 and keeps the server order', () async {
    final b = build();
    final items = await b.source.recentlyAdded();
    expect(items.map((i) => i.ref.externalId), ['m-4', 's-1', 'm-1']);
    expect(b.t.calls.last.operation, 'RecentlyAddedFull');
    expect(b.t.calls.last.vars['first'], 20);
  });

  group('trending', () {
    Map<String, dynamic> row(String id, String type, int? rank) => {
      ...fx.recentlyAdded(id, type: type, addedAt: '2024-05-01T00:00:00Z'),
      'trendingRank': rank,
    };

    test('trending maps rows with trendingRank', () async {
      final b = build();
      b.t.handlers['TrendingInLibrary'] = (_) => {
        'trendingInLibrary': [row('m-4', 'MOVIE', 1), row('m-1', 'MOVIE', 2)],
      };
      final items = await (b.source as Trending).trending(ItemKind.movie);
      expect(items.map((i) => i.item.ref.kind), [
        ItemKind.movie,
        ItemKind.movie,
      ]);
      expect(items.map((i) => i.item.title), [
        'Invented Arrival m-4',
        'Invented Arrival m-1',
      ]);
      expect(items.map((i) => i.rank), [1, 2]);
      expect(b.t.calls.last.operation, 'TrendingInLibrary');
      expect(b.t.calls.last.vars['type'], 'MOVIE');
      expect(b.t.calls.last.vars['first'], 20);
    });

    test('shows ask for TV_SHOW', () async {
      final b = build();
      b.t.handlers['TrendingInLibrary'] = (_) => {
        'trendingInLibrary': [row('s-1', 'TV_SHOW', 1)],
      };
      final items = await (b.source as Trending).trending(ItemKind.show);
      expect(items.single.item.ref.kind, ItemKind.show);
      expect(b.t.calls.last.vars['type'], 'TV_SHOW');
    });

    test('rows without trendingRank are dropped', () async {
      final b = build();
      b.t.handlers['TrendingInLibrary'] = (_) => {
        'trendingInLibrary': [
          row('m-4', 'MOVIE', null),
          row('m-1', 'MOVIE', 3),
        ],
      };
      final items = await (b.source as Trending).trending(ItemKind.movie);
      expect(items.map((i) => i.item.ref.externalId), ['m-1']);
    });

    test('old server answers an empty list', () async {
      final b = build();
      b.t.handlers['TrendingInLibrary'] = (_) =>
          throw const SourceException.server(
            'Cannot query field "trendingInLibrary" on type "RootQueryType".',
          );
      expect(await (b.source as Trending).trending(ItemKind.movie), isEmpty);
    });

    test('other GraphQL errors still throw', () async {
      final b = build();
      b.t.handlers['TrendingInLibrary'] = (_) =>
          throw const SourceException.server('boom');
      await expectLater(
        (b.source as Trending).trending(ItemKind.movie),
        throwsA(isA<SourceException>()),
      );
    });
  });

  test(
    'browse offers every sort but random, tagging the shared three',
    () async {
      final libs = await build().source.libraries();
      final shared = {
        for (final o in libs.first.sortOptions)
          if (o.shared != null) o.id: o.shared,
      };
      expect(
        libs.first.sortOptions.map((o) => o.id),
        isNot(contains('RANDOM')),
      );
      expect(libs.first.sortOptions.length, SortField.values.length - 1);
      expect(shared, {
        'TITLE': SharedSort.title,
        'ADDED_AT': SharedSort.added,
        'RELEASE_DATE': SharedSort.released,
      });
      expect(
        libs.first.filterOptions.map((o) => o.id),
        contains('watch:unwatched'),
      );
    },
  );

  test('browse sends the sort the viewer picked', () async {
    final b = build();
    await b.source.browse(
      const LibraryRef(sourceId: sid, id: 'movies'),
      const BrowseQuery(pageSize: 2, sortId: 'YEAR'),
    );
    expect(b.t.calls.last.vars['sort'], {'field': 'YEAR', 'direction': 'DESC'});
  });

  test(
    'a season is the show detail seasons; its children are the episodes',
    () async {
      final b = build();
      final seasons = await b.source.children(
        const ItemRef(sourceId: sid, kind: ItemKind.show, externalId: 's-1'),
      );
      expect(seasons.items.map((s) => s.ref.externalId), ['s-1.s1', 's-1.s2']);
      final episodes = await b.source.children(seasons.items.last.ref);
      expect(b.t.calls.last.vars, {'showId': 's-1', 'seasonNumber': 2});
      expect(episodes.items.map((e) => e.index), [1, 2]);
    },
  );

  test(
    'marking a season sends one mutation; a show marks each season',
    () async {
      final b = build();
      await b.source.setWatched(
        const ItemRef(
          sourceId: sid,
          kind: ItemKind.season,
          externalId: 's-1.s2',
        ),
        true,
      );
      expect(b.t.calls.last.operation, 'MarkSeasonWatched');
      b.t.calls.clear();
      await b.source.setWatched(
        const ItemRef(sourceId: sid, kind: ItemKind.show, externalId: 's-1'),
        false,
      );
      expect(
        b.t.calls.where((c) => c.operation == 'MarkSeasonUnwatched'),
        hasLength(2),
      );
    },
  );

  test('favorite toggles only when the state differs', () async {
    final b = build();
    const ref = ItemRef(sourceId: sid, kind: ItemKind.movie, externalId: 'm-1');
    await b.source.setFavorite(
      ref,
      true,
    ); // fixture movie is already a favorite
    expect(b.t.calls.where((c) => c.operation == 'ToggleFavorite'), isEmpty);
    await b.source.setFavorite(ref, false);
    final toggles = b.t.calls.where((c) => c.operation == 'ToggleFavorite');
    expect(toggles, hasLength(1));
    expect(toggles.single.vars, {'mediaItemId': 'm-1'});
  });

  test('concurrent setFavorite calls for one item toggle once', () async {
    final b = build();
    const ref = ItemRef(sourceId: sid, kind: ItemKind.movie, externalId: 'm-1');
    var favorite = true;
    b.t.handlers['MovieDetail'] = (v) => {
      'movie': fx.movie(v['id'] as String)..['isFavorite'] = favorite,
    };
    b.t.handlers['ToggleFavorite'] = (_) {
      favorite = !favorite;
      return <String, dynamic>{};
    };
    await Future.wait([
      b.source.setFavorite(ref, false),
      b.source.setFavorite(ref, false),
    ]);
    expect(
      b.t.calls.where((c) => c.operation == 'ToggleFavorite'),
      hasLength(1),
    );
  });

  test('search drops episode results it cannot place', () async {
    final results = await build().source.search('a');
    expect(results.map((r) => r.ref.externalId), ['m-1']);
  });

  test(
    'artwork from the server is fetched as is, with no credential',
    () async {
      final b = build();
      final req = await b.source.artwork(
        const ArtworkRef('https://img.example/p.jpg'),
        width: 300,
      );
      expect(req!.url, 'https://img.example/p.jpg');
      expect(req.headers, isEmpty);
      expect(req.cacheKey, '${sid.value}|https://img.example/p.jpg|300');
      expect(
        await b.source.artwork(const ArtworkRef('/relative.jpg'), width: 300),
        isNull,
      );
    },
  );

  test('declares the capabilities it implements', () {
    final s = build().source;
    expect(s.as<WatchedState>(), isNotNull);
    expect(s.as<Favorites>(), isNotNull);
    expect(s.as<NextUp>(), isNotNull);
  });

  const show = ItemRef(sourceId: sid, kind: ItemKind.show, externalId: 's-1');

  const movie = ItemRef(sourceId: sid, kind: ItemKind.movie, externalId: 'm-1');

  for (final (ref, operation, field, type) in [
    (movie, 'SimilarMovies', 'movie', 'MOVIE'),
    (show, 'SimilarShows', 'tvShow', 'TV_SHOW'),
  ]) {
    test('similar on a $field asks for it alone, caps at 20 and never '
        'answers the item itself', () async {
      final b = build();
      Map<String, dynamic> row(String id) => {
        'id': id,
        'type': type,
        'title': 'Other $id',
        'year': 2018,
        'artwork': null,
      };
      b.t.handlers[operation] = (v) => {
        field: {
          'id': v['id'],
          'similar': [
            row(ref.externalId),
            for (var i = 0; i < 24; i++) row('x-$i'),
          ],
        },
      };
      final items = await b.source.similar(ref);
      expect(items.map((i) => i.ref), [
        for (var i = 0; i < 20; i++)
          ItemRef(sourceId: sid, kind: ref.kind, externalId: 'x-$i'),
      ]);
      expect(b.t.calls.map((c) => c.operation), [operation]);
      expect(b.t.calls.single.vars, {'id': ref.externalId});
    });
  }

  test('an episode has no similar titles and asks for none', () async {
    final b = build();
    final items = await b.source.similar(
      const ItemRef(sourceId: sid, kind: ItemKind.episode, externalId: 'e-1'),
    );
    expect(items, isEmpty);
    expect(b.t.calls, isEmpty);
  });

  test('next up is the fixture episode', () async {
    final next = await build().source.nextUp(show);
    expect(next!.ref.externalId, 'e-21');
    expect(next.ref.kind, ItemKind.episode);
    expect(next.index, 1);
    expect(next.parentIndex, 2);
    expect(next.showTitle, 'Lantern Street s-1');
  });

  test(
    'continue watching maps movies and episodes; remove sends the id',
    () async {
      final b = build();
      b.t.handlers['MydiaContinueWatching'] = (_) => {
        'continueWatching': [
          {
            'id': 'm-1',
            'type': 'MOVIE',
            'title': 'A',
            'progress': null,
            'files': <Object>[],
          },
          {
            'id': 'e-1',
            'type': 'EPISODE',
            'title': 'B',
            'showId': 's-9',
            'showTitle': 'S',
            'seasonNumber': 1,
            'episodeNumber': 3,
            'progress': null,
            'files': <Object>[],
          },
        ],
      };
      final rows = await b.source.continueWatching();
      expect(rows.map((r) => r.ref.kind), [ItemKind.movie, ItemKind.episode]);
      expect(b.source.canRemoveFromContinueWatching(rows.first), isTrue);
      expect(b.source.canRemoveFromContinueWatching(rows.last), isTrue);
      await b.source.removeFromContinueWatching(rows.first.ref);
      expect(b.t.calls.last.operation, 'RemoveFromContinueWatching');
      expect(b.t.calls.last.vars, {'mediaItemId': 'm-1'});
    },
  );

  test(
    'removing an episode from continue watching sends its show id',
    () async {
      final b = build();
      b.t.handlers['MydiaContinueWatching'] = (_) => {
        'continueWatching': [
          {
            'id': 'e-1',
            'type': 'EPISODE',
            'title': 'B',
            'showId': 's-9',
            'progress': null,
            'files': <Object>[],
          },
          {
            'id': 'e-2',
            'type': 'EPISODE',
            'title': 'C',
            'progress': null,
            'files': <Object>[],
          },
        ],
      };
      final rows = await b.source.continueWatching();

      expect(b.source.canRemoveFromContinueWatching(rows.first), isTrue);
      expect(
        b.source.canRemoveFromContinueWatching(rows.last),
        isFalse,
        reason: 'no show id, nothing the server would accept',
      );

      await b.source.removeFromContinueWatching(rows.first.dismissRef);
      expect(b.t.calls.last.operation, 'RemoveFromContinueWatching');
      expect(b.t.calls.last.vars, {'mediaItemId': 's-9'});

      expect(
        b.source.removeFromContinueWatching(rows.first.ref),
        throwsA(isA<SourceException>()),
        reason: 'an episode id is refused before it reaches the server',
      );
    },
  );

  test('browsing an unknown library is not found', () async {
    expect(
      build().source.browse(
        const LibraryRef(sourceId: sid, id: 'nope'),
        const BrowseQuery(),
      ),
      throwsA(
        isA<SourceException>().having(
          (e) => e.kind,
          'kind',
          SourceErrorKind.notFound,
        ),
      ),
    );
  });

  test('dispose calls onDispose', () {
    var disposed = 0;
    build(onDispose: () => disposed++).source.dispose();
    expect(disposed, 1);
  });

  test('marking a show skips a season with no number', () async {
    final b = build();
    b.t.handlers['TvShowDetail'] = (v) {
      final s = fx.show('s-1');
      s['seasons'] = <dynamic>[
        ...(s['seasons'] as List),
        <String, dynamic>{'episodeCount': 1},
      ];
      return {'tvShow': s};
    };
    await b.source.setWatched(show, true);
    expect(
      b.t.calls.where((c) => c.operation == 'MarkSeasonWatched'),
      hasLength(2),
    );
  });

  group('skip segments', () {
    Map<String, dynamic> files(String root) => {
      root: {
        'id': 'x',
        'files': [
          {
            'id': 'f-1',
            'segments': [
              {'type': 'INTRO', 'startMs': 1000, 'endMs': 61000},
            ],
          },
          {
            'id': 'f-2',
            'segments': [
              {'type': 'CREDITS', 'startMs': 1700000, 'endMs': 1800000},
            ],
          },
        ],
      },
    };

    test('picks the playing file', () async {
      final b = build();
      b.t.handlers['EpisodeSegments'] = (_) => files('episode');
      final segments = await b.source.as<SkipSegments>()!.skipSegments(
        const ItemRef(
          sourceId: sid,
          kind: ItemKind.episode,
          externalId: 'ep-1',
        ),
        versionId: 'f-2',
      );
      expect(segments.single.type, SegmentType.credits);
      expect(b.t.calls.last.vars['id'], 'ep-1');
    });

    test('falls back to the first file', () async {
      final b = build();
      b.t.handlers['MovieSegments'] = (_) => files('movie');
      final segments = await b.source.as<SkipSegments>()!.skipSegments(
        const ItemRef(sourceId: sid, kind: ItemKind.movie, externalId: 'm-1'),
      );
      expect(segments.single.type, SegmentType.intro);
    });

    test('an older guest server has no segments', () async {
      final b = build();
      final segments = await b.source.as<SkipSegments>()!.skipSegments(
        const ItemRef(sourceId: sid, kind: ItemKind.movie, externalId: 'm-1'),
      );
      expect(segments, isEmpty);
    });

    test('a show has no segments and sends nothing', () async {
      final b = build();
      final before = b.t.calls.length;
      final segments = await b.source.as<SkipSegments>()!.skipSegments(
        const ItemRef(sourceId: sid, kind: ItemKind.show, externalId: 's-1'),
      );
      expect(segments, isEmpty);
      expect(b.t.calls.length, before);
    });
  });

  test('an injected status wins over the client\'s', () {
    final status = ValueNotifier(SourceConnectionStatus.unreachable);
    addTearDown(status.dispose);
    final client = MydiaClient(
      transport: FakeMydiaTransport(),
      load: () async =>
          const MydiaCredentials(instanceId: 'inst-2', accessToken: 'access'),
      save: (_) async {},
      onUnauthorized: () {},
    );
    final source = MydiaSource(source: guest, client: client, status: status);
    addTearDown(source.dispose);

    expect(source.connection, SourceConnectionStatus.unreachable);
    expect(source.statusListenable, same(status));
    status.value = SourceConnectionStatus.remote;
    expect(source.connection, SourceConnectionStatus.remote);
  });
}
