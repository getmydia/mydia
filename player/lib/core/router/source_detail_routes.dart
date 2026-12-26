/// Routes for Plex and Jellyfin items that open on the shared detail screens.
library;

import 'package:flutter/foundation.dart' show ValueKey;
import 'package:go_router/go_router.dart';

import '../../domain/detail/detail_target.dart';
import '../../domain/sources/item.dart';
import '../../domain/sources/library.dart';
import '../../domain/sources/playback_sequence.dart';
import '../../presentation/screens/collections/collection_detail_screen.dart';
import '../../presentation/screens/detail/detail_links.dart';
import '../../presentation/screens/movie/movie_detail_screen.dart';
import '../../presentation/screens/show/show_detail_screen.dart';
import '../../presentation/screens/sources/source_item_screen.dart';
import '../../presentation/screens/sources/source_library_screen.dart';
import '../../presentation/screens/sources/source_show_selection_route.dart';
import '../sources/source.dart';

ItemRef _refOf(GoRouterState state, ItemKind kind) => ItemRef(
  sourceId: SourceId(state.pathParameters['sourceId']!),
  kind: kind,
  externalId: state.pathParameters['itemId']!,
);

ItemKind _kindParam(GoRouterState state) =>
    ItemKind.values.asNameMap()[state.pathParameters['kind']] ?? ItemKind.movie;

/// `/s/:sourceId/item/:kind/:itemId`. Movies, shows, seasons and episodes
/// redirect to their detail route; video and folder keep the generic screen,
/// which hands a `seq` listing on to the player.
GoRoute sourceItemRoute() => GoRoute(
  path: '/s/:sourceId/item/:kind/:itemId',
  name: 'source_item',
  redirect: (context, state) {
    final kind = _kindParam(state);
    if (detailKindOf(kind) == null) return null;
    return detailLocation(SourceTarget(_refOf(state, kind)));
  },
  builder: (context, state) => SourceItemScreen(
    item: _refOf(state, _kindParam(state)),
    sequence: PlaybackSequence.fromQuery(state.uri.queryParameters),
  ),
);

/// A library's page.
GoRoute sourceLibraryRoute() => GoRoute(
  path: '/s/:sourceId/library/:libraryId',
  name: 'source_library',
  builder: (context, state) {
    final library = LibraryRef(
      sourceId: SourceId(state.pathParameters['sourceId']!),
      id: state.pathParameters['libraryId']!,
    );
    // go_router keeps the page when only the library changes, and the screen
    // reads each library's remembered sort once.
    return SourceLibraryScreen(key: ValueKey(library), library: library);
  },
);

/// A collection's page. It opens item pages with `push`, so it sits in the
/// shell like them: go_router cannot push a shell route above a page on the
/// root navigator.
GoRoute sourceCollectionRoute() => GoRoute(
  path: '/s/:sourceId/collection/:collectionId',
  name: 'source_collection',
  builder: (context, state) => CollectionDetailScreen(
    sourceId: SourceId(state.pathParameters['sourceId']!),
    collectionId: state.pathParameters['collectionId']!,
  ),
);

/// Source detail routes. They are registered inside the shell route, so the
/// rail (or the phone bottom bar) stays beside them; a push from a card adds
/// a page to the shell's own navigator and Back pops to where the viewer was.
List<GoRoute> sourceDetailRoutes() => [
  GoRoute(
    path: '/s/:sourceId/movie/:itemId',
    name: 'source_movie_detail',
    builder: (context, state) => MovieDetailScreen.target(
      target: SourceTarget(_refOf(state, ItemKind.movie)),
    ),
  ),
  GoRoute(
    path: '/s/:sourceId/show/:itemId',
    name: 'source_show_detail',
    builder: (context, state) => ShowDetailScreen.target(
      target: SourceTarget(_refOf(state, ItemKind.show)),
    ),
  ),
  GoRoute(
    path: '/s/:sourceId/season/:itemId',
    name: 'source_season_detail',
    builder: (context, state) =>
        SourceShowSelectionRoute(item: _refOf(state, ItemKind.season)),
  ),
  // An episode has no page of its own: it opens its show with the
  // episode selected.
  GoRoute(
    path: '/s/:sourceId/episode/:itemId',
    name: 'source_episode_detail',
    builder: (context, state) =>
        SourceShowSelectionRoute(item: _refOf(state, ItemKind.episode)),
  ),
];
