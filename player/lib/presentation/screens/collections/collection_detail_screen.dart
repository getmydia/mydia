import 'dart:ui';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../widgets/browse_grid.dart';
import '../../widgets/freshness_header.dart';
import '../../widgets/load_more_listener.dart';
import '../../widgets/quality_download_dialog.dart';
import '../../widgets/source_artwork.dart';
import '../../widgets/toast/toaster.dart';
import '../../../core/downloads/collection_sync_providers.dart';
import '../../../core/downloads/collection_sync_service.dart';
import '../../../core/downloads/download_providers.dart';
import '../../../core/downloads/download_service.dart' show isDownloadSupported;
import '../../../core/downloads/summary_download_metadata.dart';
import '../../../core/focus/focus_memory.dart';
import '../../../core/layout/breakpoints.dart';
import '../../../core/layout/dock_insets.dart';
import '../../../core/layout/window_chrome_inset.dart';
import '../../../core/player/input_capabilities.dart';
import '../../../core/sources/capabilities.dart';
import '../../../core/sources/source.dart';
import '../../../core/sources/sources_providers.dart';
import '../../../core/theme/colors.dart';
import '../../../core/theme/palette.dart';
import '../../../domain/detail/detail_target.dart';
import '../../../domain/models/download_option.dart';
import '../../../domain/sources/item.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/window_chrome/window_title_row.dart';
import '../detail/detail_links.dart';
import '../sources/source_browse_providers.dart';
import '../sources/source_pages.dart';
import '../../widgets/controls/app_menu_button.dart';

class CollectionDetailScreen extends ConsumerWidget {
  final SourceId sourceId;
  final String collectionId;

  const CollectionDetailScreen({
    super.key,
    required this.sourceId,
    required this.collectionId,
  });

  static const Key backKey = Key('collection-detail-back');

  /// Builds Collection detail's title-bar header.
  ///
  /// A static, `@visibleForTesting` seam rather than inlined in [build]:
  /// `build` also watches the collection's paged provider, expensive to
  /// satisfy in a widget test that only wants to check where the cast button
  /// lands. This is the exact widget [build] puts in `Scaffold.appBar`,
  /// taking [itemsData] already resolved rather than watching the provider
  /// itself.
  @visibleForTesting
  static PreferredSizeWidget header(
    BuildContext context, {
    required SourceId sourceId,
    required String collectionId,
    required AsyncValue<List<ItemSummary>> itemsData,
  }) {
    return WindowTitleBar(
      height: WindowTitleRow.heightOf(context),
      leading: IconButton(
        key: backKey,
        icon: const Icon(Icons.arrow_back_rounded),
        onPressed: () {
          if (context.canPop()) {
            context.pop();
          } else {
            context.go(
              sourceListingLocation(sourceId, SourceListing.collections),
            );
          }
        },
      ),
      title: Text(
        context.l10n.collectionDetailTitle,
        style: const TextStyle(
          fontWeight: FontWeight.bold,
          letterSpacing: -0.5,
        ),
      ),
      actions: [
        if (isDownloadSupported)
          itemsData.whenOrNull(
                data: (items) => items.isNotEmpty
                    ? _CollectionDownloadButton(
                        sourceId: sourceId,
                        collectionId: collectionId,
                        items: items,
                      )
                    : null,
              ) ??
              const SizedBox.shrink(),
      ],
      // The blur and translucent fill this screen always had, kept exactly:
      // only the leading/title/actions now flow through the shared row
      // instead of a plain `AppBar`. The cast button is new here --
      // `WindowTitleRow` always appends one, and this screen never had one
      // before.
      decorate: (row) => ClipRRect(
        child: BackdropFilter(
          filter: ImageFilter.blur(sigmaX: 10, sigmaY: 10),
          child: ColoredBox(
            color: context.palette.background.withValues(alpha: 0.8),
            child: row,
          ),
        ),
      ),
    );
  }

  /// Breathing room between the header's bottom edge and the grid's first
  /// row, on top of the header's own real height.
  ///
  /// Before the header drew into the window-control band it was always a
  /// flat `kToolbarHeight` (56), and the grid's top padding was a flat `100`,
  /// so this gap was baked into that literal rather than named: `100 - 56 ==
  /// 44`. Once the header's height started varying by platform (40 on
  /// macOS, 36 on Linux, still 56 with no window chrome), a flat `100`
  /// stopped tracking it: the gap grew from 44 to 60 on macOS purely because
  /// the header shrank underneath an unchanged literal. Naming the 44 and
  /// adding it to the header's real height (see [gridTopPadding]) keeps the
  /// gap itself constant instead. Mirrors `DownloadsScreen.storageSectionGap`.
  @visibleForTesting
  static const double gridTopGap = 44;

  /// Top padding for the grid's first row.
  ///
  /// [context] must be the one [build] captures in its own `Builder`, above
  /// the `Scaffold`, the same one it passes to [header]: inside the body of
  /// a `Scaffold(extendBodyBehindAppBar: true)` Flutter rewrites
  /// `MediaQuery.paddingOf(context).top` to the app bar's own rendered
  /// bottom edge for any context that is actually a descendant of that body,
  /// so reading it from a context inside the grid's own `LayoutBuilder`
  /// would count the header twice. Reuses the same `freshnessTopInset`
  /// calculation the freshness overlay above the grid already uses, so both
  /// track the header's real height together. Mirrors
  /// `DownloadsScreen.topSpacerHeight`.
  @visibleForTesting
  static double gridTopPadding(BuildContext context) =>
      freshnessTopInset(
        context,
        appBarHeight: WindowTitleRow.heightOf(context),
      ) +
      gridTopGap;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final pages = CollectionPages(sourceId, collectionId);
    final provider = sourcePagesProvider(pages);
    final itemsData = ref.watch(provider).whenData((paged) => paged.items);

    // The route sits in the shell, but this screen draws its own title row, so
    // it owns the title-bar band here: the body has to sit under
    // `removeBand`, or the ambient `MediaQuery.padding.top` still carries the
    // band on top of the app bar's own reserved height.
    return WindowChromeInsets.removeBand(
      child: Builder(
        builder: (context) {
          final barHeight = WindowTitleRow.heightOf(context);
          final gridTop = gridTopPadding(context);
          return Scaffold(
            extendBodyBehindAppBar: true,
            appBar: header(
              context,
              sourceId: sourceId,
              collectionId: collectionId,
              itemsData: itemsData,
            ),
            body: Column(
              children: [
                FreshnessHeader(
                  queryKeys: [pages.key],
                  onRefresh: ref.read(provider.notifier).refresh,
                  topInset: freshnessTopInset(context, appBarHeight: barHeight),
                ),
                Expanded(
                  child: RefreshIndicator(
                    onRefresh: ref.read(provider.notifier).refresh,
                    child: itemsData.when(
                      loading: () =>
                          const Center(child: CircularProgressIndicator()),
                      error: (error, _) => _buildErrorView(
                        context,
                        error,
                        () => ref.invalidate(provider),
                      ),
                      data: (items) {
                        if (items.isEmpty) {
                          return _buildEmptyState(context);
                        }
                        return LoadMoreListener(
                          revision: items,
                          onLoadMore: ref.read(provider.notifier).loadMore,
                          child: _buildGridView(context, items, gridTop),
                        );
                      },
                    ),
                  ),
                ),
              ],
            ),
          );
        },
      ),
    );
  }

  Widget _buildErrorView(
    BuildContext context,
    Object error,
    VoidCallback onRetry,
  ) {
    final palette = context.palette;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            Container(
              padding: const EdgeInsets.all(20),
              decoration: BoxDecoration(
                color: AppColors.error.withValues(alpha: 0.1),
                shape: BoxShape.circle,
              ),
              child: const Icon(
                Icons.error_outline_rounded,
                size: 48,
                color: AppColors.error,
              ),
            ),
            const SizedBox(height: 24),
            Text(
              context.l10n.collectionDetailLoadFailed,
              style: Theme.of(context).textTheme.headlineSmall
                  ?.copyWith(fontWeight: FontWeight.bold),
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 8),
            Text(
              error.toString(),
              style: Theme.of(context).textTheme.bodyMedium
                  ?.copyWith(color: palette.textSecondary),
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 32),
            FilledButton.icon(
              onPressed: onRetry,
              icon: const Icon(Icons.refresh_rounded),
              label: Text(context.l10n.commonTryAgain),
              style: FilledButton.styleFrom(
                padding: const EdgeInsets.symmetric(
                  horizontal: 32,
                  vertical: 16,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildEmptyState(BuildContext context) {
    final palette = context.palette;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            Container(
              padding: const EdgeInsets.all(24),
              decoration: BoxDecoration(
                color: palette.primary.withValues(alpha: 0.1),
                shape: BoxShape.circle,
              ),
              child: Icon(
                Icons.collections_bookmark_outlined,
                size: 56,
                color: palette.primary,
              ),
            ),
            const SizedBox(height: 24),
            Text(
              context.l10n.collectionDetailEmptyTitle,
              style: Theme.of(context).textTheme.headlineSmall
                  ?.copyWith(fontWeight: FontWeight.bold),
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 8),
            Text(
              context.l10n.collectionDetailEmptySubtitle,
              style: Theme.of(context).textTheme.bodyMedium
                  ?.copyWith(color: palette.textSecondary),
              textAlign: TextAlign.center,
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildGridView(
    BuildContext context,
    List<ItemSummary> items,
    double topPadding,
  ) {
    final horizontalPadding = Breakpoints.getHorizontalPadding(context);
    final cardSpacing = Breakpoints.getCardSpacing(context);
    final bottomPadding = DockInsets.bottomOf(context);

    // Not a BrowseGrid (see its class doc), so it joins the television focus
    // rule by hand: the grid is a region and each poster an item keyed by
    // its ref, so focus coming down from the header returns to the poster
    // that left it. Both widgets are inert off the television tier.
    return FocusMemoryRegion(
      landing: true,
      child: LayoutBuilder(
        builder: (context, constraints) {
          final crossAxisCount = _calculateCrossAxisCount(constraints.maxWidth);
          // On the television tier the first row's focused poster grows
          // under the glass bar unless the grid starts lower, as BrowseGrid
          // does.
          final topBleed = InputCapabilities.directionalPrimary
              ? BrowseGrid.posterFocusBleed(
                  width: constraints.maxWidth,
                  columns: crossAxisCount,
                  horizontalPadding: horizontalPadding,
                  spacing: cardSpacing,
                )
              : 0.0;

          return GridView.builder(
            padding: EdgeInsets.fromLTRB(
              horizontalPadding,
              topPadding + topBleed,
              horizontalPadding,
              bottomPadding,
            ),
            gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
              crossAxisCount: crossAxisCount,
              childAspectRatio: BrowseGrid.posterAspectRatio,
              crossAxisSpacing: cardSpacing,
              mainAxisSpacing: cardSpacing + 4,
            ),
            itemCount: items.length,
            itemBuilder: (context, index) {
              final item = items[index];
              return FocusMemoryItem(
                id: item.ref,
                index: index,
                child: SourcePoster(
                  key: ValueKey('source-poster-${item.ref.externalId}'),
                  item: item,
                  onTap: () =>
                      context.push(detailLocation(SourceTarget(item.ref))),
                ),
              );
            },
          );
        },
      ),
    );
  }

  int _calculateCrossAxisCount(double width) {
    if (width > 1400) return 8;
    if (width > 1200) return 7;
    if (width > 1000) return 6;
    if (width > 800) return 5;
    if (width > 600) return 4;
    if (width > 400) return 3;
    return 2;
  }
}

/// Download button for a collection that toggles between download and sync states.
/// The toast text for a finished collection sync. Failures are reported
/// whenever nothing was queued, so they are never hidden behind a
/// "skipped" message.
@visibleForTesting
String collectionSyncResultMessage(
  AppLocalizations l10n,
  CollectionSyncResult result,
) {
  final movies = result.moviesQueued;
  final episodes = result.episodesQueued;
  final skipped = result.skipped;
  if (result.totalQueued == 0 && result.failed > 0) {
    return l10n.collectionSyncNothingQueuedFailed(result.failed, skipped);
  }
  if (result.totalQueued == 0 && skipped > 0) {
    return l10n.collectionSyncAllSkipped(skipped);
  }
  if (movies > 0 && episodes > 0) {
    return l10n.collectionSyncQueuedBoth(movies, episodes, skipped);
  }
  if (episodes > 0) {
    return l10n.collectionSyncQueuedEpisodes(episodes, skipped);
  }
  return l10n.collectionSyncQueuedMovies(movies, skipped);
}

class _CollectionDownloadButton extends ConsumerStatefulWidget {
  final SourceId sourceId;
  final String collectionId;
  final List<ItemSummary> items;

  const _CollectionDownloadButton({
    required this.sourceId,
    required this.collectionId,
    required this.items,
  });

  @override
  ConsumerState<_CollectionDownloadButton> createState() =>
      _CollectionDownloadButtonState();
}

class _CollectionDownloadButtonState
    extends ConsumerState<_CollectionDownloadButton> {
  bool _isSyncing = false;

  /// Look up the collection name from the cached collections list.
  String _getCollectionName() {
    final collectionsAsync = ref.read(
      sourceCollectionsProvider(widget.sourceId),
    );
    if (collectionsAsync.hasValue) {
      for (final c in collectionsAsync.requireValue) {
        if (c.id == widget.collectionId) return c.name;
      }
    }
    return context.l10n.collectionDetailTitle;
  }

  Future<void> _startSync(String optionId) async {
    if (_isSyncing) return;
    final source = ref.read(mediaSourceProvider(widget.sourceId));
    if (source == null) return;
    setState(() => _isSyncing = true);

    final sourceId = widget.sourceId.value;
    final collectionId = widget.collectionId;
    final name = _getCollectionName();
    final save = ref.read(saveCollectionSyncProvider);
    final remove = ref.read(removeCollectionSyncProvider);
    final wasSynced = ref.read(
      isCollectionSyncedProvider(sourceId, collectionId).future,
    );

    try {
      final manager = await ref.read(downloadManagerProvider.future);
      final items = await allCollectionItems(source, collectionId);
      final alreadySynced = await wasSynced;
      final syncKey = collectionSyncKey(sourceId, collectionId);
      // Before the save, which may replace a config under an older key that
      // these downloads are still kept by.
      await keepDownloadedMembers(
        manager: manager,
        items: items,
        syncKey: syncKey,
      );
      // Before the first download: automatic cleanup only spares downloads of
      // collections that are saved as synced.
      await save(
        sourceId: sourceId,
        collectionId: collectionId,
        name: name,
        resolution: optionId,
      );
      final CollectionSyncResult result;
      try {
        result = await syncCollectionItems(
          source: source,
          items: items,
          optionId: optionId,
          manager: manager,
          queue: manager.getActiveDownloads(),
          metadataFor: summaryDownloadMetadata,
          syncKey: syncKey,
        );
      } catch (_) {
        if (!alreadySynced) await remove(sourceId, collectionId);
        rethrow;
      }

      if (!mounted) return;

      final message = collectionSyncResultMessage(context.l10n, result);
      final nothingQueuedFailed = !result.hasNewDownloads && result.failed > 0;
      showToast(
        context,
        message,
        icon: result.hasNewDownloads ? Icons.download_rounded : null,
        kind: nothingQueuedFailed ? ToastKind.error : ToastKind.info,
      );
    } catch (e) {
      debugPrint('Collection sync failed: $e');
      if (!mounted) return;
      showToast(
        context,
        context.l10n.collectionSyncFailed(context.l10n.failureDetail(e)),
        kind: ToastKind.error,
      );
    } finally {
      if (mounted) setState(() => _isSyncing = false);
    }
  }

  Future<void> _handleDownloadTap() async {
    final source = ref.read(mediaSourceProvider(widget.sourceId));
    final downloadable = source?.as<Downloadable>();
    if (source == null || downloadable == null) {
      showToast(
        context,
        context.l10n.commonDownloadServerUnavailable,
        kind: ToastKind.error,
      );
      return;
    }

    final List<DownloadOption> options;
    try {
      final probe = await collectionDownloadProbe(source, widget.items);
      options = probe == null
          ? const []
          : await downloadable.downloadOptions(probe);
    } catch (e) {
      if (!mounted) return;
      showToast(
        context,
        context.l10n.collectionDownloadOptionsFailed(
          context.l10n.failureDetail(e),
        ),
        kind: ToastKind.error,
      );
      return;
    }
    if (!mounted) return;
    if (options.isEmpty) {
      showToast(
        context,
        context.l10n.collectionNothingDownloadable,
        kind: ToastKind.error,
      );
      return;
    }

    // One option is no choice to make.
    final selectedOption = options.length == 1
        ? options.first
        : await pickDownloadOption(
            context,
            title: _getCollectionName(),
            options: Future.value(options),
          );

    if (selectedOption == null || !mounted) return;
    await _startSync(selectedOption.resolution);
  }

  Future<void> _handleSyncNow() async {
    final config = await ref.read(
      collectionSyncConfigProvider(
        widget.sourceId.value,
        widget.collectionId,
      ).future,
    );
    if (config == null || !mounted) return;
    await _startSync(config['resolution']!);
  }

  Future<void> _handleStopSyncing() async {
    final remove = ref.read(removeCollectionSyncProvider);
    await remove(widget.sourceId.value, widget.collectionId);
  }

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final isSyncedAsync = ref.watch(
      isCollectionSyncedProvider(widget.sourceId.value, widget.collectionId),
    );

    if (_isSyncing) {
      return const Padding(
        padding: EdgeInsets.only(right: 12),
        child: SizedBox(
          width: 20,
          height: 20,
          child: CircularProgressIndicator(strokeWidth: 2),
        ),
      );
    }

    final isSynced = isSyncedAsync.maybeWhen(
      data: (value) => value,
      orElse: () => false,
    );

    if (isSynced) {
      return AppMenuButton<String>(
        icon: Icon(Icons.sync_rounded, color: palette.primary, size: 22),
        style: const ButtonStyle(
          padding: WidgetStatePropertyAll(EdgeInsets.zero),
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          visualDensity: VisualDensity.compact,
        ),
        onSelected: (value) {
          if (value == 'sync_now') {
            _handleSyncNow();
          } else if (value == 'stop') {
            _handleStopSyncing();
          }
        },
        entries: (context) => [
          AppMenuItem(
            value: 'sync_now',
            label: context.l10n.collectionSyncNow,
            icon: Icons.sync_rounded,
          ),
          AppMenuItem(
            value: 'stop',
            label: context.l10n.collectionStopSyncing,
            icon: Icons.sync_disabled_rounded,
          ),
        ],
      );
    }

    return IconButton(
      icon: Icon(
        Icons.download_rounded,
        color: palette.textSecondary,
        size: 22,
      ),
      padding: EdgeInsets.zero,
      constraints: const BoxConstraints(),
      style: const ButtonStyle(
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        visualDensity: VisualDensity.compact,
      ),
      onPressed: _handleDownloadTap,
    );
  }
}
