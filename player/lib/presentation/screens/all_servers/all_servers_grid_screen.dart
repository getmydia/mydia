/// The merged Movies and TV Shows grid across every included server.
library;

import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/focus/focus_memory.dart';
import '../../../core/sources/source.dart';
import '../../../domain/sources/library.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/browse_grid.dart';
import '../../widgets/browse_scaffold.dart';
import '../../widgets/load_more_listener.dart';
import '../sources/source_error_view.dart';
import 'all_servers_banner.dart';
import 'all_servers_cards.dart';
import 'all_servers_providers.dart';

String _sortLabel(AppLocalizations l10n, SharedSort sort) => switch (sort) {
  SharedSort.title => l10n.sortTitle,
  SharedSort.added => l10n.allServersSortAdded,
  SharedSort.released => l10n.sortReleaseDate,
};

class AllServersGridScreen extends ConsumerWidget {
  const AllServersGridScreen({super.key, required this.kind});

  final LibraryKind kind;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final grid = ref.watch(allServersGridProvider(kind));
    final notifier = ref.read(allServersGridProvider(kind).notifier);
    final names = ref.watch(allServersNamesProvider);
    final state = grid.value;
    final items = stillIncluded(names, state?.items ?? const []);
    final skipped = [
      for (final id in state?.skipped ?? const <SourceId>[]) ?names[id],
    ];
    void retry() => ref.invalidate(allServersGridProvider(kind));

    return BrowseScaffold(
      icon: kind == LibraryKind.shows ? Icons.tv_rounded : Icons.movie_rounded,
      title: kind == LibraryKind.shows
          ? context.l10n.navShows
          : context.l10n.navMovies,
      // Merged across servers, so no single cache key describes it.
      queryKeys: const [],
      onRefresh: () async => retry(),
      body: (context, scrollTopPadding) => Column(
        children: [
          SizedBox(height: scrollTopPadding),
          SizedBox(
            height: 48,
            child: BackdropGroup(
              child: FocusMemoryRegion(
                child: ListView(
                  scrollDirection: Axis.horizontal,
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  children: [
                    for (final (index, s) in SharedSort.values.indexed)
                      FocusMemoryItem(
                        id: s,
                        index: index,
                        child: Padding(
                          padding: const EdgeInsets.only(right: 8),
                          child: GlassChip(
                            chipKey: Key('all-grid-sort-${s.name}'),
                            label: Text(_sortLabel(context.l10n, s)),
                            selected: (state?.sort ?? SharedSort.title) == s,
                            onSelected: (_) => notifier.setSort(s),
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
          if (state != null && skipped.isNotEmpty)
            Padding(
              key: const Key('all-sort-skipped-note'),
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 4),
              child: Text(
                context.l10n.allServersSortSkipped(
                  _sortLabel(context.l10n, state.sort),
                  skipped.join(', '),
                ),
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ),
          if (state != null)
            AllServersBanner(unavailable: state.unavailable, onRetry: retry),
          Expanded(
            child: switch (grid) {
              AsyncError(:final error) when state == null => SourceErrorView(
                error: error,
                onRetry: retry,
              ),
              _ when state == null => const Center(
                child: CircularProgressIndicator(),
              ),
              _ => LoadMoreListener(
                // Every load answers a new list, a failed one too.
                revision: (items.length, state.sort, grid.isLoading),
                onLoadMore: notifier.loadMore,
                child: BrowseGrid(
                  // The Column above already reserved the bar's height.
                  scrollTopPadding: 0,
                  itemCount: items.length,
                  itemId: (index) => items[index].ref,
                  itemBuilder: (context, index) => AllServersPoster(
                    item: items[index],
                    extraCopies: state.extraCopies[items[index].ref] ?? 0,
                  ),
                ),
              ),
            },
          ),
        ],
      ),
    );
  }
}
