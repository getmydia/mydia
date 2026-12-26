/// What Home shows for a set of servers, built from each server's cached
/// feeds. Pure, so the rules are testable without widgets or providers.
library;

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/sources/source.dart';
import '../../../domain/merged/merge_key.dart' show Deduped;
import '../../../domain/merged/merge_rows.dart';
import '../../../domain/sources/item.dart';
import '../../../domain/sources/library.dart';
import '../../../domain/sources/ranked_item.dart';
import '../../../domain/sources/source_error.dart';
import '../../../l10n/l10n.dart';
import '../all_servers/all_servers_providers.dart' show isMovieRow;

/// Continue Watching keeps 20 cards. Recently Added keeps 40, so each half of
/// the movies and TV split has room.
const homeContinueLimit = 20;
const homeRecentLimit = 40;

/// Each Trending row keeps up to 20 cards, and appears only with at least 5:
/// a shorter list is a server with little to rank, not a row worth showing.
const homeTrendingLimit = 20;
const homeTrendingMinimum = 5;

/// One server's Home feeds, as its providers last reported them.
@immutable
class HomeFeeds {
  const HomeFeeds({
    required this.id,
    required this.name,
    required this.continueWatching,
    required this.recentlyAdded,
    required this.favorites,
    required this.libraries,
    this.previews = const {},
    this.trendingMovies = const AsyncValue.data(<RankedItem>[]),
    this.trendingShows = const AsyncValue.data(<RankedItem>[]),
  });

  final SourceId id;
  final String name;
  final AsyncValue<List<ItemSummary>> continueWatching;
  final AsyncValue<List<ItemSummary>> recentlyAdded;
  final AsyncValue<List<ItemSummary>> favorites;
  final AsyncValue<List<Library>> libraries;

  /// The preview row of each library in [libraries].
  final Map<LibraryRef, AsyncValue<List<ItemSummary>>> previews;

  /// Neither gates loading nor availability: a server whose trending fails
  /// only loses these two rows.
  final AsyncValue<List<RankedItem>> trendingMovies;
  final AsyncValue<List<RankedItem>> trendingShows;
}

@immutable
class HomeLibraryRow {
  const HomeLibraryRow({
    required this.info,
    this.serverName,
    required this.items,
  });

  final Library info;
  LibraryRef get library => info.ref;

  /// The server's name, set when two or more servers are in scope.
  final String? serverName;

  /// The library's title, with its server's name when two or more servers
  /// are in scope.
  String title(AppLocalizations l10n) {
    final title = l10n.libraryTitle(info);
    final server = serverName;
    return server == null ? title : '$title · $server';
  }

  /// Empty while the preview loads.
  final List<ItemSummary> items;
}

@immutable
class HomeRows {
  const HomeRows({
    this.loading = false,
    this.hero,
    this.continueWatching = const [],
    this.continueWatchingListed = const {},
    this.recentMovies = const [],
    this.recentShows = const [],
    this.trendingMovies = const [],
    this.trendingShows = const [],
    this.favorites = const [],
    this.libraries = const [],
    this.unavailable = const [],
    this.error,
    this.extraCopies = const {},
    this.names = const {},
  });

  /// Some server in scope has not answered its libraries, Continue Watching
  /// or Recently Added yet.
  final bool loading;
  final ItemSummary? hero;
  final List<ItemSummary> continueWatching;

  /// `dismissRef` of every Continue Watching card the servers list, including
  /// those past the row's limit or left out with their server.
  final Set<ItemRef> continueWatchingListed;
  final List<ItemSummary> recentMovies;
  final List<ItemSummary> recentShows;
  final List<ItemSummary> trendingMovies;
  final List<ItemSummary> trendingShows;
  final List<ItemSummary> favorites;
  final List<HomeLibraryRow> libraries;

  /// Servers in scope whose items are left out this time.
  final List<SourceId> unavailable;

  /// Set when every server in scope is unavailable: the first one's error.
  final Object? error;

  /// For each kept card that stands in for copies on other servers, how many.
  final Map<ItemRef, int> extraCopies;

  /// Display name of every server in scope, in scope order.
  final Map<SourceId, String> names;

  /// Two or more servers in scope: cards and library rows name their server.
  bool get labelled => names.length > 1;

  bool get isEmpty =>
      continueWatching.isEmpty &&
      recentMovies.isEmpty &&
      recentShows.isEmpty &&
      trendingMovies.isEmpty &&
      trendingShows.isEmpty &&
      favorites.isEmpty &&
      libraries.isEmpty;
}

/// Riverpod keeps the previous error on an invalidated provider, so a retry
/// is `isLoading` with `hasError` still true: it is neither settled nor
/// failed until it answers again.
bool _failed(AsyncValue<Object?> a) => a.hasError && !a.isLoading;

bool _settled(AsyncValue<Object?> a) => a.hasValue || _failed(a);

List<T> _valueOf<T>(AsyncValue<List<T>> a) =>
    a.hasValue ? a.requireValue : <T>[];

/// A server is unavailable when it cannot list its libraries, or when it
/// answers neither of the two rows Home opens with.
bool _down(HomeFeeds f) =>
    _failed(f.libraries) ||
    (_failed(f.continueWatching) && _failed(f.recentlyAdded));

HomeRows buildHomeRows(List<HomeFeeds> feeds) {
  final names = {for (final f in feeds) f.id: f.name};
  if (feeds.any(
    (f) =>
        !_settled(f.libraries) ||
        !_settled(f.continueWatching) ||
        !_settled(f.recentlyAdded),
  )) {
    return HomeRows(loading: true, names: names);
  }
  final up = [
    for (final f in feeds)
      if (!_down(f)) f,
  ];
  final unavailable = [
    for (final f in feeds)
      if (_down(f)) f.id,
  ];
  if (feeds.isNotEmpty && up.isEmpty) {
    final first = feeds.first;
    return HomeRows(
      names: names,
      unavailable: unavailable,
      error:
          (_failed(first.libraries) ? first.libraries.error : null) ??
          (_failed(first.continueWatching)
              ? first.continueWatching.error
              : null) ??
          const SourceException.unreachable(),
    );
  }

  final order = [for (final f in up) f.id];
  final resuming = mergeNewest(
    [for (final f in up) _valueOf(f.continueWatching)],
    order,
    (i) => i.lastPlayedAt,
    limit: homeContinueLimit,
  );
  final recent = mergeNewest(
    [for (final f in up) _valueOf(f.recentlyAdded)],
    order,
    (i) => i.addedAt,
    limit: homeRecentLimit,
  );
  final favorites = mergeAlphabetical([
    for (final f in up) _valueOf(f.favorites),
  ], order);
  final movies = [
    for (final i in recent.items)
      if (isMovieRow(i)) i,
  ];
  final shows = [
    for (final i in recent.items)
      if (!isMovieRow(i)) i,
  ];
  final trendingMovies = _trending([
    for (final f in up) f.trendingMovies,
  ], order);
  final trendingShows = _trending([for (final f in up) f.trendingShows], order);
  final labelled = feeds.length > 1;

  return HomeRows(
    hero:
        resuming.items.firstOrNull ??
        movies.firstOrNull ??
        recent.items.firstOrNull,
    continueWatching: resuming.items,
    continueWatchingListed: {
      for (final f in feeds)
        for (final item in _valueOf(f.continueWatching)) item.dismissRef,
    },
    recentMovies: movies,
    recentShows: shows,
    trendingMovies: trendingMovies.items,
    trendingShows: trendingShows.items,
    favorites: favorites.items,
    libraries: [
      for (final f in up)
        for (final library in _valueOf(f.libraries))
          ?_libraryRow(f, library, labelled: labelled),
    ],
    unavailable: unavailable,
    extraCopies: {
      ...favorites.extraCopies,
      ...recent.extraCopies,
      ...trendingMovies.extraCopies,
      ...trendingShows.extraCopies,
      ...resuming.extraCopies,
    },
    names: names,
  );
}

/// Empty below [homeTrendingMinimum]. A failed or loading feed counts as empty.
Deduped _trending(
  List<AsyncValue<List<RankedItem>>> feeds,
  List<SourceId> order,
) {
  final merged = mergeRanked(
    [for (final f in feeds) _valueOf(f)],
    order,
    limit: homeTrendingLimit,
  );
  return merged.items.length < homeTrendingMinimum
      ? const Deduped([], {})
      : merged;
}

/// Null once the preview has loaded empty: an empty library has no row.
HomeLibraryRow? _libraryRow(
  HomeFeeds f,
  Library library, {
  required bool labelled,
}) {
  final preview = f.previews[library.ref];
  final items = preview == null ? const <ItemSummary>[] : _valueOf(preview);
  if (preview != null && preview.hasValue && items.isEmpty) return null;
  return HomeLibraryRow(
    info: library,
    serverName: labelled ? f.name : null,
    items: items,
  );
}
