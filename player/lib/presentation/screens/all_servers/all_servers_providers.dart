/// The All servers views' state.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/cache/cache_watcher.dart';
import '../../../core/cache/query_key.dart';
import '../../../core/cache/watcher_registry.dart';
import '../../../core/sources/cache/source_keys.dart';
import '../../../core/sources/source.dart';
import '../../../core/sources/sources_providers.dart';
import '../../../domain/merged/merged_grid.dart';
import '../../../domain/merged/merged_library_reader.dart';
import '../../../domain/merged/merged_result.dart';
import '../../../domain/merged/merged_search.dart';
import '../../../domain/sources/collection.dart';
import '../../../domain/sources/item.dart';
import '../../../domain/sources/library.dart';

final allServersReaderProvider = Provider.autoDispose<MergedLibraryReader>(
  (ref) => LiveMergedReader(ref.watch(allServersSourcesProvider)),
);

/// Display name per included source.
final allServersNamesProvider = Provider.autoDispose<Map<SourceId, String>>(
  (ref) => {
    for (final s in ref.watch(allServersSourcesProvider)) s.id: s.displayName,
  },
);

/// [items] from servers still included. A merged result outlives a server
/// leaving the set (relocked, switched off) until its replacement loads, so
/// screens filter by the current set to drop that server's items at once.
List<ItemSummary> stillIncluded(
  Map<SourceId, String> included,
  List<ItemSummary> items,
) => [
  for (final i in items)
    if (included.containsKey(i.ref.sourceId)) i,
];

/// Reloads a merged list with the lists it is made of: whatever refreshes
/// [op] on an included server (playback, a favorite, a reconnect) refreshes
/// the merged copy too.
class _MergedWatcher implements CacheWatcher {
  _MergedWatcher(this.key, this._reload);

  @override
  final QueryKey key;
  final void Function() _reload;

  @override
  Future<bool> refetchAutomatically() async {
    _reload();
    return true;
  }
}

void _reloadWith(Ref ref, String op) {
  final registry = ref.read(watcherRegistryProvider);
  for (final source in ref.watch(allServersSourcesProvider)) {
    // In the server's own family, under a key none of its lists use.
    final watcher = _MergedWatcher(
      QueryKey(SourceKeys.operation(source.id, op), const {'merged': true}),
      ref.invalidateSelf,
    );
    registry.register(watcher.key, watcher);
    ref.onDispose(() => registry.unregister(watcher.key, watcher));
  }
}

final allServersContinueWatchingProvider =
    FutureProvider.autoDispose<MergedResult<List<ItemSummary>>>((ref) {
      _reloadWith(ref, SourceOps.continueWatching);
      return ref.watch(allServersReaderProvider).continueWatching();
    });

final allServersRecentlyAddedProvider =
    FutureProvider.autoDispose<MergedResult<List<ItemSummary>>>((ref) {
      _reloadWith(ref, SourceOps.recentlyAdded);
      return ref.watch(allServersReaderProvider).recentlyAdded();
    });

final allServersFavoritesProvider =
    FutureProvider.autoDispose<MergedResult<List<ItemSummary>>>((ref) {
      _reloadWith(ref, SourceOps.favorites);
      return ref.watch(allServersReaderProvider).favorites();
    });

final allServersCollectionsProvider =
    FutureProvider.autoDispose<MergedResult<List<SourceCollection>>>(
      (ref) => ref.watch(allServersReaderProvider).collections(),
    );

/// Recently Added splits on this: movies in one rail, TV in the other.
bool isMovieRow(ItemSummary i) => i.ref.kind == ItemKind.movie;

@immutable
class AllServersGridState {
  const AllServersGridState({
    required this.items,
    required this.sort,
    this.unavailable = const [],
    this.skipped = const [],
    this.hasMore = false,
    this.loadingMore = false,
    this.extraCopies = const {},
  });

  final List<ItemSummary> items;
  final SharedSort sort;
  final List<SourceId> unavailable;
  final List<SourceId> skipped;
  final bool hasMore;
  final bool loadingMore;
  final Map<ItemRef, int> extraCopies;
}

class AllServersGridNotifier extends AsyncNotifier<AllServersGridState> {
  AllServersGridNotifier(this.kind);

  final LibraryKind kind;
  SharedSort _sort = SharedSort.title;
  MergedGrid? _grid;
  int _build = 0;

  AllServersGridState _from(MergedGrid g, {bool loadingMore = false}) =>
      AllServersGridState(
        items: List.unmodifiable(g.items),
        sort: g.sort,
        unavailable: List.unmodifiable(g.unavailable),
        skipped: g.skipped,
        hasMore: g.hasMore,
        loadingMore: loadingMore,
        extraCopies: Map.unmodifiable(g.extraCopies),
      );

  @override
  Future<AllServersGridState> build() async {
    // Only the newest build may install its grid; a superseded or failed
    // build leaves none, so nothing pages a grid that did not become current.
    final build = ++_build;
    _grid = null;
    final reader = ref.watch(allServersReaderProvider);
    final grid = await reader.grid(kind, _sort);
    await grid.loadMore();
    if (build == _build) _grid = grid;
    return _from(grid);
  }

  void setSort(SharedSort sort) {
    if (sort == _sort) return;
    _sort = sort;
    // The old grid is stale from here on, before the rebuild starts.
    _grid = null;
    ref.invalidateSelf();
  }

  Future<void> loadMore() async {
    final grid = _grid;
    final current = state.value;
    if (grid == null ||
        state.isLoading ||
        current == null ||
        current.loadingMore ||
        !grid.hasMore) {
      return;
    }
    state = AsyncData(_from(grid, loadingMore: true));
    try {
      await grid.loadMore();
    } catch (e) {
      // loadingMore must not stick; what is already shown stays.
      debugPrint('All servers: loading more failed: $e');
    }
    // A sort change while paging replaced the grid; drop this page.
    if (!ref.mounted || !identical(grid, _grid)) return;
    state = AsyncData(_from(grid));
  }
}

final allServersGridProvider = AsyncNotifierProvider.autoDispose
    .family<AllServersGridNotifier, AllServersGridState, LibraryKind>(
      AllServersGridNotifier.new,
    );

class AllServersSearchNotifier
    extends Notifier<AsyncValue<MergedResult<MergedSearch>>?> {
  static const _debounce = Duration(milliseconds: 400);
  Timer? _timer;
  int _request = 0;
  String _lastQuery = '';

  @override
  AsyncValue<MergedResult<MergedSearch>>? build() {
    ref.onDispose(() => _timer?.cancel());
    // A change in the included servers rebuilds this: results from a server
    // that left the set must not stay, and a search in flight is outdated.
    ref.watch(allServersSourcesProvider);
    _request++;
    _lastQuery = '';
    return null;
  }

  void query(String text) {
    _timer?.cancel();
    // Any newer input outdates a search still in flight.
    _request++;
    final trimmed = text.trim();
    _lastQuery = trimmed;
    if (trimmed.isEmpty) {
      state = null;
      return;
    }
    _timer = Timer(_debounce, () => _run(trimmed));
  }

  /// Runs the last query again, for the error view's retry.
  void retry() {
    _timer?.cancel();
    final text = _lastQuery;
    if (text.isNotEmpty) _run(text);
  }

  Future<void> _run(String text) async {
    final request = ++_request;
    state = const AsyncLoading();
    try {
      final results = await ref.read(allServersReaderProvider).search(text);
      if (ref.mounted && request == _request) state = AsyncData(results);
    } catch (e, st) {
      if (ref.mounted && request == _request) state = AsyncError(e, st);
    }
  }
}

final allServersSearchProvider =
    NotifierProvider.autoDispose<
      AllServersSearchNotifier,
      AsyncValue<MergedResult<MergedSearch>>?
    >(AllServersSearchNotifier.new);
