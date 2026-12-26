import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../../core/cache/poster_cache_manager.dart';
import '../../../core/focus/focus_memory.dart';
import '../../../core/layout/dock_insets.dart';
import '../../../core/layout/window_chrome_inset.dart';
import '../../../core/player/input_capabilities.dart';
import '../../widgets/ambient_backdrop_provider.dart';
import '../../widgets/controls/app_select.dart';
import '../../widgets/controls/app_switch.dart';
import '../../widgets/focus_highlight.dart';
import '../../widgets/freshness_header.dart';
import '../../widgets/glass_surface.dart';
import '../../widgets/rail_grab_cursor.dart';
import '../../widgets/toast/toaster.dart';
import '../../widgets/window_chrome/window_title_row.dart';
import '../../../core/downloads/download_providers.dart';
import '../../../core/downloads/download_queue_providers.dart';
import '../../../core/downloads/download_service.dart';
import '../../../core/downloads/storage_quota_providers.dart';
import '../../../core/sources/source.dart';
import '../../../core/sources/sources_providers.dart';
import '../../../domain/models/download.dart';
import '../../../domain/models/download_settings.dart';
import '../../../domain/models/storage_settings.dart';
import '../../../core/theme/colors.dart';
import '../../../core/theme/palette.dart';
import '../../../l10n/l10n.dart';
import 'download_locations.dart';
import 'series_downloads_screen.dart';
import 'widgets/download_artwork.dart';
import 'widgets/download_recovery_banner.dart';

export 'widgets/download_recovery_banner.dart'
    show DownloadRecoveryBanner, downloadStateLabel;

/// The action list shown for an active download in the options sheet.
///
/// Extracted from the sheet so its status logic can be widget-tested without
/// standing up a provider scope or a populated database.
Widget activeDownloadSheetActions({
  required BuildContext context,
  required String status,
  required VoidCallback onPause,
  required VoidCallback onResume,
  required VoidCallback onRestart,
  required VoidCallback onCancel,
}) {
  const resumable = {'paused', 'interrupted', 'stalled'};
  final canResume = resumable.contains(status);
  final palette = context.palette;

  return Column(
    mainAxisSize: MainAxisSize.min,
    children: [
      if (canResume)
        ListTile(
          key: const Key('downloads-sheet-resume'),
          leading: Icon(Icons.play_arrow_rounded, color: palette.primary),
          title: Text(context.l10n.downloadsResumeDownload),
          onTap: onResume,
        )
      else
        ListTile(
          key: const Key('downloads-sheet-pause'),
          leading: Icon(Icons.pause_rounded, color: palette.primary),
          title: Text(context.l10n.downloadsPauseDownload),
          onTap: onPause,
        ),
      ListTile(
        key: const Key('downloads-sheet-restart'),
        leading: Icon(Icons.refresh_rounded, color: palette.primary),
        title: Text(context.l10n.downloadsRestartDownload),
        subtitle: Text(context.l10n.downloadsRestartDownloadSubtitle),
        onTap: onRestart,
      ),
      ListTile(
        key: const Key('downloads-sheet-cancel'),
        leading: const Icon(Icons.cancel_outlined, color: AppColors.error),
        title: Text(context.l10n.downloadsCancelDownloadAction),
        onTap: onCancel,
      ),
    ],
  );
}

class DownloadsScreen extends ConsumerWidget {
  const DownloadsScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final storageQuotaAsync = ref.watch(storageQuotaStatusProvider);
    final downloadedMediaAsync = ref.watch(downloadedMediaProvider);
    final downloadQueueAsync = ref.watch(downloadQueueProvider);
    final failedDownloadsAsync = ref.watch(failedDownloadsProvider);
    final directional = InputCapabilities.directionalPrimary;

    // Downloads uses the calm static backdrop (no per-title artwork).
    publishBackdropSource(ref, BackdropSource.none);

    // Grouping Logic
    final items = <String, DownloadGroup>{};

    // Helper to safely get show ID/Title
    // Ids are only unique within a source, so the key carries the source.
    String getGroupKey(
      SourceId source,
      bool isEpisode,
      String? showId,
      String mediaId,
    ) {
      return '${source.value}|${isEpisode && showId != null ? showId : mediaId}';
    }

    String groupItemId(bool isEpisode, String? showId, String mediaId) =>
        isEpisode && showId != null ? showId : mediaId;

    // Process Active Downloads
    if (downloadQueueAsync.hasValue) {
      for (final task in downloadQueueAsync.value!) {
        final isEpisode = task.mediaType == 'episode';
        final key = getGroupKey(
          task.source,
          isEpisode,
          task.showId,
          task.mediaId,
        );

        if (!items.containsKey(key)) {
          items[key] = DownloadGroup(
            id: key,
            sourceId: task.source,
            itemId: groupItemId(isEpisode, task.showId, task.mediaId),
            title: isEpisode
                ? (task.showTitle ?? context.l10n.downloadsUnknownSeries)
                : task.title,
            posterUrl: isEpisode ? task.showPosterUrl : task.posterUrl,
            backdropUrl: task.backdropUrl,
            posterPath: task.posterPath,
            backdropPath: task.backdropPath,
            type: isEpisode ? GroupType.series : GroupType.movie,
            updatedAt: task.createdAt,
          );
        }
        items[key]!.activeTasks.add(task);
        if (task.createdAt.isAfter(items[key]!.updatedAt)) {
          items[key]!.updatedAt = task.createdAt;
        }
      }
    }

    // Process Completed Downloads
    if (downloadedMediaAsync.hasValue) {
      for (final media in downloadedMediaAsync.value!) {
        final isEpisode = media.mediaType == 'episode';
        final key = getGroupKey(
          media.source,
          isEpisode,
          media.showId,
          media.mediaId,
        );

        if (!items.containsKey(key)) {
          items[key] = DownloadGroup(
            id: key,
            sourceId: media.source,
            itemId: groupItemId(isEpisode, media.showId, media.mediaId),
            title: isEpisode
                ? (media.showTitle ?? context.l10n.downloadsUnknownSeries)
                : media.title,
            posterUrl: isEpisode ? media.showPosterUrl : media.posterUrl,
            backdropUrl: media.backdropUrl,
            posterPath: media.posterPath,
            backdropPath: media.backdropPath,
            type: isEpisode ? GroupType.series : GroupType.movie,
            updatedAt: media.downloadedAt,
          );
        }
        items[key]!.downloads.add(media);
        if (media.downloadedAt.isAfter(items[key]!.updatedAt)) {
          items[key]!.updatedAt = media.downloadedAt;
        }
      }
    }

    final sortedItems = items.values.toList()
      ..sort((a, b) => b.updatedAt.compareTo(a.updatedAt));

    // Ids repeat across servers, so once downloads come from more than one
    // each card names its server.
    final sources = ref.watch(sourcesProvider);
    final labelled = items.values.map((g) => g.sourceId).toSet().length > 1;
    String? serverLabel(DownloadGroup group) => labelled
        ? sources
                  .where((s) => s.id == group.sourceId)
                  .firstOrNull
                  ?.displayName ??
              context.l10n.downloadsRemovedServer
        : null;

    // This screen's own `WindowTitleRow` (built by `header`) draws into the
    // title-bar band, so the body has to sit under `removeBand`: otherwise
    // the ambient `MediaQuery.padding.top` still carries the band and every
    // inset below double-counts it.
    return WindowChromeInsets.removeBand(
      child: Builder(
        builder: (context) => Scaffold(
          backgroundColor: Colors.transparent,
          extendBodyBehindAppBar: true,
          appBar: header(context, ref),
          body: CustomScrollView(
            slivers: [
              // Top padding for the app bar. Computed here, outside the
              // Scaffold, for the same reason browse_scaffold.dart/
              // library_screen.dart do: `topSpacerHeight` reads
              // `MediaQuery.paddingOf(context)`, and the body of a
              // `Scaffold(extendBodyBehindAppBar: true)` rewrites that to the
              // app bar's own rendered height, so reading it from inside the
              // body would count the header twice.
              SliverToBoxAdapter(
                child: SizedBox(height: topSpacerHeight(context)),
              ),

              // Storage usage section
              SliverToBoxAdapter(
                child: storageQuotaAsync.when(
                  data: (status) => _buildStorageHeader(context, ref, status),
                  loading: () => const SizedBox.shrink(),
                  error: (_, _) => const SizedBox.shrink(),
                ),
              ),

              // Failed downloads section (keep as list for visibility)
              SliverToBoxAdapter(
                child: failedDownloadsAsync.when(
                  data: (failed) {
                    if (failed.isEmpty) return const SizedBox.shrink();
                    return _buildFailedSection(context, ref, failed);
                  },
                  loading: () => const SizedBox.shrink(),
                  error: (_, _) => const SizedBox.shrink(),
                ),
              ),

              // Main Grid
              if (sortedItems.isEmpty &&
                  !downloadQueueAsync.isLoading &&
                  !downloadedMediaAsync.isLoading)
                SliverFillRemaining(child: _buildEmptyState(context))
              else
                SliverLayoutBuilder(
                  builder: (context, constraints) {
                    final crossAxisCount = _calculateCrossAxisCount(
                      constraints.crossAxisExtent,
                    );
                    final grid = SliverGrid(
                      gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
                        crossAxisCount: crossAxisCount,
                        childAspectRatio: 0.48,
                        crossAxisSpacing: 12,
                        mainAxisSpacing: 16,
                      ),
                      delegate: SliverChildBuilderDelegate((context, index) {
                        final group = sortedItems[index];
                        final item = _buildGridItem(
                          context,
                          ref,
                          group,
                          serverLabel: serverLabel(group),
                        );
                        return directional
                            ? _tvGridItem(context, ref, group, index, item)
                            : item;
                      }, childCount: sortedItems.length),
                    );
                    return SliverPadding(
                      padding: const EdgeInsets.all(16),
                      // The page scrolls as one, so a first visit lands on
                      // the first title on screen, not one scrolled past.
                      sliver: directional
                          ? FocusMemoryRegion(
                              entry: FocusMemoryEntry.firstVisible,
                              debugLabel: 'downloads-grid',
                              child: grid,
                            )
                          : grid,
                    );
                  },
                ),

              const SliverDockGap(),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildFailedSection(
    BuildContext context,
    WidgetRef ref,
    List<DownloadTask> failed,
  ) {
    final palette = context.palette;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(20, 24, 20, 12),
          child: Row(
            children: [
              const Icon(Icons.error_outline_rounded, color: AppColors.error),
              const SizedBox(width: 8),
              Text(
                context.l10n.downloadsFailedTitle(failed.length),
                style: Theme.of(context).textTheme.titleMedium?.copyWith(
                  color: AppColors.error,
                  fontWeight: FontWeight.bold,
                ),
              ),
              const Spacer(),
              TextButton.icon(
                onPressed: () async {
                  final manager = await ref.read(
                    downloadManagerProvider.future,
                  );
                  await manager.retryAllFailed();
                },
                icon: const Icon(Icons.refresh_rounded, size: 16),
                label: Text(
                  context.l10n.downloadsRetryAll,
                  style: const TextStyle(fontSize: 12),
                ),
                style: TextButton.styleFrom(
                  foregroundColor: palette.primary,
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 4,
                  ),
                  minimumSize: const Size(0, 32),
                ),
              ),
              TextButton.icon(
                onPressed: () async {
                  final manager = await ref.read(
                    downloadManagerProvider.future,
                  );
                  await manager.dismissAllFailed();
                },
                icon: const Icon(Icons.clear_rounded, size: 16),
                label: Text(
                  context.l10n.downloadsDismissAll,
                  style: const TextStyle(fontSize: 12),
                ),
                style: TextButton.styleFrom(
                  foregroundColor: palette.textSecondary,
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 4,
                  ),
                  minimumSize: const Size(0, 32),
                ),
              ),
            ],
          ),
        ),
        SizedBox(
          height: 160,
          child: RailGrabCursor(
            child: Builder(
              builder: (context) {
                final directional = InputCapabilities.directionalPrimary;
                final list = ListView.builder(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  scrollDirection: Axis.horizontal,
                  itemCount: failed.length,
                  itemBuilder: (context, index) {
                    final task = failed[index];
                    final card = Container(
                      key: ValueKey('failed-download-${task.id}'),
                      width: 300,
                      margin: const EdgeInsets.only(right: 12),
                      child: _buildFailedDownloadCard(context, ref, task),
                    );
                    return directional
                        ? FocusMemoryItem(
                            id: task.id,
                            index: index,
                            child: card,
                          )
                        : card;
                  },
                );
                // A row: entering it from the grid below returns to the card
                // that left it.
                return directional
                    ? FocusMemoryRegion(
                        debugLabel: 'downloads-failed',
                        child: list,
                      )
                    : list;
              },
            ),
          ),
        ),
      ],
    );
  }

  /// What a tap on a grid title does: a series opens its episodes, an active
  /// movie offers to cancel, a downloaded movie plays.
  Future<void> _openGroup(
    BuildContext context,
    WidgetRef ref,
    DownloadGroup group,
  ) async {
    final activeTask = group.activeTasks.firstOrNull;
    if (group.type == GroupType.series) {
      Navigator.of(context).push(
        MaterialPageRoute<void>(
          builder: (context) => SeriesDownloadsScreen(
            sourceId: group.sourceId,
            showId: group.itemId,
            showTitle: group.title,
            showPosterUrl: group.posterUrl,
            backdropUrl: group.backdropUrl,
          ),
        ),
      );
    } else if (activeTask != null) {
      await _showCancelDialog(context, ref, activeTask);
    } else if (group.downloads.isNotEmpty) {
      await context.push<void>(downloadedPlayLocation(group.downloads.first));
    }
  }

  /// One title of the grid on a television: a focus stop (the
  /// `GestureDetector` alone takes no focus, so a remote could not reach the
  /// grid at all) and an item of the grid's [FocusMemoryRegion], keyed by the
  /// download group.
  Widget _tvGridItem(
    BuildContext context,
    WidgetRef ref,
    DownloadGroup group,
    int index,
    Widget child,
  ) => FocusMemoryItem(
    key: ValueKey('download-group-${group.id}'),
    id: group.id,
    index: index,
    child: FocusHighlight(
      onActivate: () => _openGroup(context, ref, group),
      borderRadius: BorderRadius.circular(12),
      child: child,
    ),
  );

  Widget _buildGridItem(
    BuildContext context,
    WidgetRef ref,
    DownloadGroup group, {
    String? serverLabel,
  }) {
    final palette = context.palette;
    final isActive = group.activeTasks.isNotEmpty;
    final DownloadTask? activeTask = isActive ? group.activeTasks.first : null;

    double progress = 0.0;
    if (activeTask != null) {
      progress = activeTask.isProgressive
          ? activeTask.combinedProgress
          : activeTask.progress;
    }

    // Build episode code for active series downloads (e.g. "S01E05")
    String? activeEpisodeCode;
    if (activeTask != null && group.type == GroupType.series) {
      final s = activeTask.seasonNumber?.toString().padLeft(2, '0') ?? '??';
      final e = activeTask.episodeNumber?.toString().padLeft(2, '0') ?? '??';
      activeEpisodeCode = 'S${s}E$e';
    }

    return GestureDetector(
      onTap: () => _openGroup(context, ref, group),
      onLongPress: () => _showItemOptions(context, ref, group),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          // Poster area
          Expanded(
            child: Stack(
              fit: StackFit.expand,
              children: [
                // Poster image
                ClipRRect(
                  borderRadius: BorderRadius.circular(12),
                  child: DownloadArtwork(
                    localPath: group.posterPath,
                    fallbackUrl: group.posterUrl,
                    cacheManager: PosterCacheManager(),
                    placeholder: (_) => Container(
                      color: palette.surfaceVariant,
                      child: Icon(Icons.movie, color: palette.textSecondary),
                    ),
                  ),
                ),

                // Active overlay + progress ring
                if (isActive) ...[
                  Container(
                    decoration: BoxDecoration(
                      color: Colors.black.withValues(alpha: 0.55),
                      borderRadius: BorderRadius.circular(12),
                    ),
                  ),
                  Center(
                    child: Stack(
                      alignment: Alignment.center,
                      children: [
                        SizedBox(
                          width: 48,
                          height: 48,
                          child: CircularProgressIndicator(
                            value: progress,
                            color: palette.primary,
                            backgroundColor: Colors.white.withValues(
                              alpha: 0.15,
                            ),
                            strokeWidth: 4,
                            strokeCap: StrokeCap.round,
                          ),
                        ),
                        Text(
                          '${(progress * 100).toStringAsFixed(0)}%',
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 13,
                            fontWeight: FontWeight.bold,
                          ),
                        ),
                      ],
                    ),
                  ),
                ],

                // Episode code strip on poster for active series downloads
                if (isActive && activeEpisodeCode != null)
                  Positioned(
                    left: 0,
                    right: 0,
                    bottom: 0,
                    child: ClipRRect(
                      borderRadius: const BorderRadius.only(
                        bottomLeft: Radius.circular(12),
                        bottomRight: Radius.circular(12),
                      ),
                      child: Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 8,
                          vertical: 5,
                        ),
                        decoration: BoxDecoration(
                          gradient: LinearGradient(
                            begin: Alignment.topCenter,
                            end: Alignment.bottomCenter,
                            colors: [
                              Colors.transparent,
                              Colors.black.withValues(alpha: 0.85),
                            ],
                          ),
                        ),
                        child: Text(
                          activeEpisodeCode,
                          textAlign: TextAlign.center,
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 11,
                            fontWeight: FontWeight.bold,
                            letterSpacing: 0.5,
                          ),
                        ),
                      ),
                    ),
                  ),

                // Series episode count badge (always visible)
                if (group.type == GroupType.series)
                  Positioned(
                    top: 8,
                    right: 8,
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 6,
                        vertical: 3,
                      ),
                      decoration: BoxDecoration(
                        color: palette.primary,
                        borderRadius: BorderRadius.circular(6),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          const Icon(
                            Icons.video_library_rounded,
                            color: Colors.white,
                            size: 10,
                          ),
                          const SizedBox(width: 3),
                          Text(
                            '${group.downloads.length + group.activeTasks.length}',
                            style: const TextStyle(
                              color: Colors.white,
                              fontSize: 10,
                              fontWeight: FontWeight.bold,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
              ],
            ),
          ),

          // Info area below poster
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                // Title
                Text(
                  group.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),

                if (serverLabel != null)
                  Text(
                    serverLabel,
                    key: Key('download-group-source-${group.sourceId.value}'),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: palette.textSecondary,
                      fontSize: 10,
                    ),
                  ),

                // Episode title for active series downloads
                if (activeTask != null && group.type == GroupType.series)
                  Text(
                    activeTask.title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: palette.textSecondary,
                      fontSize: 10,
                    ),
                  ),

                if (activeTask != null &&
                    downloadStateLabel(context.l10n, activeTask).isNotEmpty)
                  Builder(
                    builder: (context) {
                      final task = activeTask;
                      return Consumer(
                        builder: (context, ref, _) => DownloadRecoveryBanner(
                          task: task,
                          onResume: () async {
                            final manager = await ref.read(
                              downloadManagerProvider.future,
                            );
                            await manager.resumeDownload(task.id);
                          },
                        ),
                      );
                    },
                  ),

                // Download stats (only when active and not recovering)
                if (isActive &&
                    activeTask != null &&
                    downloadStateLabel(context.l10n, activeTask).isEmpty)
                  Builder(
                    builder: (context) {
                      final task = activeTask;
                      final bytesText =
                          task.progressBytesDisplay ??
                          context.l10n.downloadTaskSize(task);

                      return Consumer(
                        builder: (context, ref, _) {
                          final speedAsync = ref.watch(
                            downloadSpeedInfoProvider,
                          );
                          String? speedText;
                          speedAsync.when(
                            data: (speedMap) {
                              final info = speedMap[task.id];
                              if (info != null && info.bytesPerSecond > 0) {
                                speedText = info.speedDisplay;
                              }
                            },
                            loading: () {},
                            error: (_, _) {},
                          );

                          final parts = <String>[bytesText];
                          final speed = speedText;
                          if (speed != null) parts.add(speed);

                          return Text(
                            parts.join(' \u00B7 '),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: palette.textSecondary,
                              fontSize: 10,
                            ),
                          );
                        },
                      );
                    },
                  ),

                // File size for completed downloads
                if (!isActive && group.downloads.isNotEmpty)
                  Text(
                    group.type == GroupType.series
                        ? context.l10n.downloadsEpisodeCount(
                            group.downloads.length,
                          )
                        : group.downloads.first.fileSizeDisplay,
                    maxLines: 1,
                    style: TextStyle(
                      color: palette.textSecondary,
                      fontSize: 10,
                    ),
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _showCancelDialog(
    BuildContext context,
    WidgetRef ref,
    DownloadTask task,
  ) async {
    final manager = await ref.read(downloadManagerProvider.future);

    if (!context.mounted) return;

    await showDialog<void>(
      context: context,
      builder: (context) => GlassDialog(
        backgroundColor: context.palette.surface,
        destructive: true,
        title: Text(context.l10n.downloadsCancelDownloadTitle),
        content: Text(context.l10n.downloadsCancelBody(task.title)),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: Text(
              context.l10n.downloadsKeep,
              style: TextStyle(color: context.palette.textSecondary),
            ),
          ),
          FilledButton(
            onPressed: () {
              manager.cancelDownload(task.id);
              Navigator.pop(context);
            },
            style: GlassDialog.liquidOnly(
              context,
              FilledButton.styleFrom(backgroundColor: AppColors.error),
            ),
            child: Text(context.l10n.downloadsCancelDownloadAction),
          ),
        ],
      ),
    );
  }

  void _showItemOptions(
    BuildContext context,
    WidgetRef ref,
    DownloadGroup group,
  ) {
    final isActive = group.activeTasks.isNotEmpty;

    showGlassSheet<void>(
      context: context,
      backgroundColor: context.palette.surface,
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(20)),
      ),
      builder: (sheetContext) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 8),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              // Handle bar
              Container(
                width: 36,
                height: 4,
                margin: const EdgeInsets.only(bottom: 16),
                decoration: BoxDecoration(
                  color: sheetContext.palette.textSecondary.withValues(
                    alpha: 0.3,
                  ),
                  borderRadius: BorderRadius.circular(2),
                ),
              ),
              // Title
              Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 20,
                  vertical: 4,
                ),
                child: Text(
                  group.title,
                  style: Theme.of(context).textTheme.titleMedium
                      ?.copyWith(fontWeight: FontWeight.bold),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              const SizedBox(height: 8),

              if (isActive) ...[
                Builder(
                  builder: (_) {
                    final task = group.activeTasks.first;
                    return activeDownloadSheetActions(
                      context: context,
                      status: task.status,
                      onPause: () async {
                        Navigator.pop(sheetContext);
                        final manager = await ref.read(
                          downloadManagerProvider.future,
                        );
                        await manager.pauseDownload(task.id);
                      },
                      onResume: () async {
                        Navigator.pop(sheetContext);
                        final manager = await ref.read(
                          downloadManagerProvider.future,
                        );
                        await manager.resumeDownload(task.id);
                      },
                      onRestart: () async {
                        Navigator.pop(sheetContext);
                        final manager = await ref.read(
                          downloadManagerProvider.future,
                        );
                        await manager.restartDownload(task.id);
                      },
                      onCancel: () {
                        Navigator.pop(sheetContext);
                        _showCancelDialog(context, ref, task);
                      },
                    );
                  },
                ),
              ] else if (group.type == GroupType.movie) ...[
                // Completed movie: play + delete
                ListTile(
                  leading: Icon(
                    Icons.play_arrow_rounded,
                    color: sheetContext.palette.primary,
                  ),
                  title: Text(context.l10n.commonPlay),
                  onTap: () {
                    Navigator.pop(sheetContext);
                    if (group.downloads.isNotEmpty) {
                      context.push<void>(
                        downloadedPlayLocation(group.downloads.first),
                      );
                    }
                  },
                ),
                ListTile(
                  leading: const Icon(
                    Icons.delete_outline_rounded,
                    color: AppColors.error,
                  ),
                  title: Text(
                    context.l10n.commonDelete,
                    style: const TextStyle(color: AppColors.error),
                  ),
                  onTap: () {
                    Navigator.pop(sheetContext);
                    _showDeleteMovieDialog(context, ref, group);
                  },
                ),
              ] else if (group.type == GroupType.series) ...[
                // Completed series: view episodes + delete all
                ListTile(
                  leading: Icon(
                    Icons.list_rounded,
                    color: sheetContext.palette.primary,
                  ),
                  title: Text(context.l10n.downloadsViewEpisodes),
                  onTap: () {
                    Navigator.pop(sheetContext);
                    Navigator.of(context).push(
                      MaterialPageRoute<void>(
                        builder: (context) => SeriesDownloadsScreen(
                          sourceId: group.sourceId,
                          showId: group.itemId,
                          showTitle: group.title,
                          showPosterUrl: group.posterUrl,
                          backdropUrl: group.backdropUrl,
                        ),
                      ),
                    );
                  },
                ),
                ListTile(
                  leading: const Icon(
                    Icons.delete_outline_rounded,
                    color: AppColors.error,
                  ),
                  title: Text(
                    context.l10n.downloadsDeleteAllEpisodesTitle,
                    style: const TextStyle(color: AppColors.error),
                  ),
                  onTap: () {
                    Navigator.pop(sheetContext);
                    _showDeleteSeriesDialog(context, ref, group);
                  },
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  Future<void> _showDeleteMovieDialog(
    BuildContext context,
    WidgetRef ref,
    DownloadGroup group,
  ) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => GlassDialog(
        backgroundColor: context.palette.surface,
        destructive: true,
        title: Text(context.l10n.downloadsDeleteDownloadTitle),
        content: Text(context.l10n.downloadsDeleteDownloadBody(group.title)),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: Text(
              context.l10n.commonCancel,
              style: TextStyle(color: context.palette.textSecondary),
            ),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            style: GlassDialog.liquidOnly(
              context,
              FilledButton.styleFrom(backgroundColor: AppColors.error),
            ),
            child: Text(context.l10n.commonDelete),
          ),
        ],
      ),
    );

    if (confirmed == true && context.mounted) {
      final manager = await ref.read(downloadManagerProvider.future);
      // Deleting an item removes every copy of it.
      for (final item in {for (final d in group.downloads) d.itemRef}) {
        await manager.deleteDownload(item);
      }
    }
  }

  Future<void> _showDeleteSeriesDialog(
    BuildContext context,
    WidgetRef ref,
    DownloadGroup group,
  ) async {
    final episodeCount = group.downloads.length + group.activeTasks.length;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => GlassDialog(
        backgroundColor: context.palette.surface,
        destructive: true,
        title: Text(context.l10n.downloadsDeleteAllEpisodesTitle),
        content: Text(
          context.l10n.downloadsDeleteAllEpisodesBody(
            episodeCount,
            group.title,
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: Text(
              context.l10n.commonCancel,
              style: TextStyle(color: context.palette.textSecondary),
            ),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            style: GlassDialog.liquidOnly(
              context,
              FilledButton.styleFrom(backgroundColor: AppColors.error),
            ),
            child: Text(context.l10n.downloadsDeleteAllAction),
          ),
        ],
      ),
    );

    if (confirmed == true && context.mounted) {
      final manager = await ref.read(downloadManagerProvider.future);
      await manager.deleteSeriesDownloads(group.sourceId, group.itemId);
    }
  }

  static Future<void> _showCancelAllQueuedDialog(
    BuildContext context,
    WidgetRef ref,
    int queuedCount,
  ) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => GlassDialog(
        backgroundColor: context.palette.surface,
        destructive: true,
        title: Text(context.l10n.downloadsCancelAllQueuedTitle),
        content: Text(context.l10n.downloadsCancelAllQueuedBody(queuedCount)),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: Text(
              context.l10n.downloadsKeep,
              style: TextStyle(color: context.palette.textSecondary),
            ),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            style: GlassDialog.liquidOnly(
              context,
              FilledButton.styleFrom(backgroundColor: AppColors.error),
            ),
            child: Text(context.l10n.downloadsCancelAllAction),
          ),
        ],
      ),
    );

    if (confirmed == true && context.mounted) {
      final manager = await ref.read(downloadManagerProvider.future);
      await manager.cancelAllQueued();
    }
  }

  /// Breathing room between the header's bottom edge and the storage
  /// section, on top of the header's own height.
  ///
  /// Before the title row drew into the band, the header was always a flat
  /// `kToolbarHeight` (56) and the space above the storage section was a flat
  /// `100`, so this gap was baked into that literal rather than named:
  /// `100 - 56 == 44`. Once the header's height started varying by platform
  /// (40 on macOS, 36 on Linux, still 56 with no window chrome), a flat
  /// `100` stopped tracking it: the gap grew
  /// from 44 to 60 on macOS purely because the header shrank underneath an
  /// unchanged spacer. Naming the 44 and adding it to the header's real
  /// height (see [topSpacerHeight]) keeps the gap itself constant instead.
  @visibleForTesting
  static const double storageSectionGap = 44;

  /// Height of the blank sliver above the storage section.
  ///
  /// [context] must be read inside the same `WindowChromeInsets.removeBand`
  /// builder [build] evaluates this from (see the call site): `removeBand`
  /// has already taken the band back out of `MediaQuery.paddingOf(context)`,
  /// so adding the header's own height here counts it exactly once, the same
  /// way every other converted screen's `chromeTop`/`scrollTopPadding` does.
  /// On mobile (zero window-chrome insets) this reduces to the header's old
  /// flat value: `statusBar + kToolbarHeight (56) + storageSectionGap (44)`,
  /// which is exactly the old flat `100` whenever the status bar is 0 (the
  /// `flutter_test` default), and now also correctly grows with a real
  /// device's status bar instead of ignoring it, matching every other
  /// screen's own chrome math.
  @visibleForTesting
  static double topSpacerHeight(BuildContext context) =>
      freshnessTopInset(
        context,
        appBarHeight: WindowTitleRow.heightOf(context),
      ) +
      storageSectionGap;

  /// Builds the screen's title-bar header.
  ///
  /// A static, `@visibleForTesting` seam rather than a private instance
  /// method: `DownloadsScreen.build` stands up the queue, storage-quota and
  /// downloaded-media providers together, which is expensive to satisfy in a
  /// widget test just to check where the cast button lands. A test can
  /// override only [downloadQueueProvider] (the one provider this header
  /// reads) and call this directly, exercising the exact code path [build]
  /// uses rather than a mirror of it.
  @visibleForTesting
  static PreferredSizeWidget header(BuildContext context, WidgetRef ref) {
    final palette = context.palette;
    final queueAsync = ref.watch(downloadQueueProvider);
    final queuedCount =
        queueAsync.whenOrNull(
          data: (tasks) => tasks
              .where((t) => t.status == 'queued' || t.status == 'pending')
              .length,
        ) ??
        0;

    return PreferredSize(
      preferredSize: Size.fromHeight(WindowTitleRow.heightOf(context)),
      child: MydiaGlassSurface.appBar(
        opacity: 0.85,
        child: WindowTitleRow(
          title: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(Icons.download_rounded, color: palette.primary, size: 24),
              const SizedBox(width: 10),
              Text(
                context.l10n.navDownloads,
                style: Theme.of(context).textTheme.headlineSmall?.copyWith(
                  fontWeight: FontWeight.bold,
                  letterSpacing: -0.3,
                ),
              ),
            ],
          ),
          actions: [
            if (queuedCount > 0) ...[
              IconButton(
                onPressed: () =>
                    _showCancelAllQueuedDialog(context, ref, queuedCount),
                tooltip: context.l10n.downloadsCancelAllQueuedTooltip,
                icon: Icon(
                  Icons.clear_all_rounded,
                  color: palette.textSecondary,
                ),
              ),
              const SizedBox(width: 4),
            ],
          ],
        ),
      ),
    );
  }

  Widget _buildStorageHeader(
    BuildContext context,
    WidgetRef ref,
    StorageQuotaStatus status,
  ) {
    final palette = context.palette;
    // Determine colors based on status
    final isWarning = status.isWarningExceeded;
    final isFull = status.isFull;
    final iconColor = isFull
        ? AppColors.error
        : (isWarning ? AppColors.warning : palette.primary);
    final progressColor = isFull
        ? AppColors.error
        : (isWarning ? AppColors.warning : palette.primary);

    final hasActiveDownloads =
        status.inProgressBytes > 0 || status.queuedBytes > 0;

    return Container(
      margin: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      padding: const EdgeInsets.all(20),
      decoration: BoxDecoration(
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: [
            palette.surface,
            palette.surfaceVariant.withValues(alpha: 0.5),
          ],
        ),
        borderRadius: BorderRadius.circular(16),
        border: Border.all(
          color: isWarning
              ? iconColor.withValues(alpha: 0.5)
              : palette.divider.withValues(alpha: 0.3),
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                padding: const EdgeInsets.all(12),
                decoration: BoxDecoration(
                  color: iconColor.withValues(alpha: 0.15),
                  borderRadius: BorderRadius.circular(12),
                ),
                child: Icon(
                  isFull
                      ? Icons.storage_rounded
                      : (isWarning
                            ? Icons.warning_amber_rounded
                            : Icons.storage_rounded),
                  color: iconColor,
                  size: 28,
                ),
              ),
              const SizedBox(width: 16),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      context.l10n.downloadsStorageUsed,
                      style: Theme.of(context).textTheme.bodyMedium
                          ?.copyWith(color: palette.textSecondary),
                    ),
                    const SizedBox(height: 4),
                    Text(
                      status.settings.hasLimit
                          ? '${status.usedDisplay} / ${status.maxDisplay}'
                          : status.usedDisplay,
                      style: Theme.of(context).textTheme.headlineSmall
                          ?.copyWith(fontWeight: FontWeight.bold),
                    ),
                    if (status.freeDisplay case final free?) ...[
                      const SizedBox(height: 2),
                      Text(
                        context.l10n.downloadsStorageFree(free),
                        key: const Key('downloads-storage-free'),
                        style: Theme.of(context).textTheme.bodySmall
                            ?.copyWith(color: palette.textSecondary),
                      ),
                    ],
                  ],
                ),
              ),
              // Settings button
              Material(
                color: palette.surfaceVariant.withValues(alpha: 0.5),
                borderRadius: BorderRadius.circular(8),
                child: InkWell(
                  key: const ValueKey('downloads-storage-settings'),
                  borderRadius: BorderRadius.circular(8),
                  onTap: () => _showStorageSettings(context, ref, status),
                  child: Padding(
                    padding: const EdgeInsets.all(8),
                    child: Icon(
                      Icons.settings_rounded,
                      size: 20,
                      color: palette.textSecondary,
                    ),
                  ),
                ),
              ),
            ],
          ),
          // Segmented progress bar if limit is set
          if (status.settings.hasLimit) ...[
            const SizedBox(height: 16),
            _buildSegmentedProgressBar(
              status: status,
              completedColor: progressColor,
              remainingColor: palette.surfaceVariant,
            ),
          ],
          if (status.waitingCount > 0) ...[
            const SizedBox(height: 12),
            Text(
              context.l10n.downloadsWaitingForSpace(status.waitingCount),
              key: const Key('downloads-storage-waiting'),
              style: Theme.of(context).textTheme.bodySmall
                  ?.copyWith(color: iconColor, fontWeight: FontWeight.w600),
            ),
          ],
          // Breakdown of in-progress and queued downloads
          if (hasActiveDownloads) ...[
            const SizedBox(height: 12),
            _buildStorageBreakdown(context, status, progressColor),
          ],
        ],
      ),
    );
  }

  Widget _buildSegmentedProgressBar({
    required StorageQuotaStatus status,
    required Color completedColor,
    required Color remainingColor,
  }) {
    final maxBytes = status.maxBytes ?? 1;
    final completedFrac = (status.usedBytes / maxBytes).clamp(0.0, 1.0);
    final inProgressFrac = (status.inProgressBytes / maxBytes).clamp(
      0.0,
      1.0 - completedFrac,
    );
    final queuedFrac = (status.queuedBytes / maxBytes).clamp(
      0.0,
      1.0 - completedFrac - inProgressFrac,
    );
    final remainingFrac = (1.0 - completedFrac - inProgressFrac - queuedFrac)
        .clamp(0.0, 1.0);

    return ClipRRect(
      borderRadius: BorderRadius.circular(4),
      child: SizedBox(
        height: 8,
        child: Row(
          children: [
            if (completedFrac > 0)
              Flexible(
                flex: (completedFrac * 1000).round(),
                child: Container(color: completedColor),
              ),
            if (inProgressFrac > 0)
              Flexible(
                flex: (inProgressFrac * 1000).round(),
                child: Container(color: completedColor.withValues(alpha: 0.45)),
              ),
            if (queuedFrac > 0)
              Flexible(
                flex: (queuedFrac * 1000).round(),
                child: Container(color: completedColor.withValues(alpha: 0.2)),
              ),
            if (remainingFrac > 0)
              Flexible(
                flex: (remainingFrac * 1000).round(),
                child: Container(color: remainingColor),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildStorageBreakdown(
    BuildContext context,
    StorageQuotaStatus status,
    Color baseColor,
  ) {
    return Wrap(
      spacing: 16,
      runSpacing: 4,
      children: [
        if (status.inProgressBytes > 0)
          _buildBreakdownChip(
            context,
            color: baseColor.withValues(alpha: 0.45),
            label: context.l10n.downloadsBreakdownDownloading(
              status.inProgressDisplay,
            ),
          ),
        if (status.queuedBytes > 0)
          _buildBreakdownChip(
            context,
            color: baseColor.withValues(alpha: 0.2),
            label: context.l10n.downloadsBreakdownQueued(status.queuedDisplay),
          ),
      ],
    );
  }

  Widget _buildBreakdownChip(
    BuildContext context, {
    required Color color,
    required String label,
  }) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Container(
          width: 8,
          height: 8,
          decoration: BoxDecoration(
            color: color,
            borderRadius: BorderRadius.circular(2),
          ),
        ),
        const SizedBox(width: 6),
        Text(
          label,
          style: Theme.of(context).textTheme.bodySmall
              ?.copyWith(color: context.palette.textSecondary, fontSize: 11),
        ),
      ],
    );
  }

  void _showStorageSettings(
    BuildContext context,
    WidgetRef ref,
    StorageQuotaStatus status,
  ) {
    showGlassSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: context.palette.surface,
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(20)),
      ),
      builder: (context) => _StorageSettingsSheet(
        currentSettings: status.settings,
        currentUsage: status.usedBytes,
        watchedBytes: status.watchedBytes,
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
                Icons.cloud_download_rounded,
                size: 56,
                color: palette.primary,
              ),
            ),
            const SizedBox(height: 24),
            Text(
              context.l10n.downloadsEmptyTitle,
              style: Theme.of(context).textTheme.headlineSmall
                  ?.copyWith(fontWeight: FontWeight.bold),
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 8),
            Text(
              context.l10n.downloadsEmptySubtitle,
              style: Theme.of(context).textTheme.bodyMedium
                  ?.copyWith(color: palette.textSecondary),
              textAlign: TextAlign.center,
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildFailedDownloadCard(
    BuildContext context,
    WidgetRef ref,
    DownloadTask task,
  ) {
    final palette = context.palette;
    final posterUrl = task.mediaType == 'episode'
        ? (task.showPosterUrl ?? task.posterUrl)
        : task.posterUrl;

    return Container(
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        color: palette.surface,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: AppColors.error.withValues(alpha: 0.3)),
      ),
      child: Row(
        children: [
          // Poster
          SizedBox(
            width: 90,
            height: 160,
            child: DownloadArtwork(
              localPath: task.posterPath,
              fallbackUrl: posterUrl,
              cacheManager: PosterCacheManager(),
              placeholder: (_) => Container(
                color: palette.surfaceVariant,
                child: Icon(Icons.movie, color: palette.textSecondary),
              ),
            ),
          ),
          // Info
          Expanded(
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    task.title,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(
                      fontWeight: FontWeight.bold,
                      fontSize: 13,
                    ),
                  ),
                  const SizedBox(height: 4),
                  Row(
                    children: [
                      const Icon(
                        Icons.error_outline_rounded,
                        color: AppColors.error,
                        size: 14,
                      ),
                      const SizedBox(width: 4),
                      Expanded(
                        child: Text(
                          switch (task.failure) {
                            final failure? => context.l10n.downloadFailureText(
                              failure,
                            ),
                            null => context.l10n.downloadsFailedFallback,
                          },
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            color: AppColors.error,
                            fontSize: 12,
                          ),
                        ),
                      ),
                    ],
                  ),
                  const Spacer(),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.end,
                    children: [
                      TextButton(
                        onPressed: () async {
                          final manager = await ref.read(
                            downloadManagerProvider.future,
                          );
                          await manager.cancelDownload(task.id);
                        },
                        style: TextButton.styleFrom(
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          minimumSize: const Size(0, 32),
                        ),
                        child: Text(
                          context.l10n.commonDismiss,
                          style: const TextStyle(fontSize: 12),
                        ),
                      ),
                      const SizedBox(width: 4),
                      FilledButton(
                        onPressed: () async {
                          final manager = await ref.read(
                            downloadManagerProvider.future,
                          );
                          await manager.retryDownload(task.id);
                        },
                        style: FilledButton.styleFrom(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 0,
                          ),
                          backgroundColor: palette.primary,
                          minimumSize: const Size(0, 32),
                        ),
                        child: Text(
                          context.l10n.commonRetry,
                          style: const TextStyle(fontSize: 12),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// Storage settings bottom sheet.
class _StorageSettingsSheet extends ConsumerStatefulWidget {
  final StorageSettings currentSettings;
  final int currentUsage;

  /// What removing the watched downloads would free.
  final int watchedBytes;

  const _StorageSettingsSheet({
    required this.currentSettings,
    required this.currentUsage,
    required this.watchedBytes,
  });

  @override
  ConsumerState<_StorageSettingsSheet> createState() =>
      _StorageSettingsSheetState();
}

class _StorageSettingsSheetState extends ConsumerState<_StorageSettingsSheet> {
  late int? _selectedLimit;
  late double _warningThreshold;
  late bool _autoCleanupEnabled;
  late CleanupPolicy _cleanupPolicy;
  late int _maxConcurrentDownloads;
  late bool _autoStartQueued;

  static const List<int?> _limitOptions = [
    null, // No limit
    StorageSettings.gb1,
    StorageSettings.gb2,
    StorageSettings.gb5,
    StorageSettings.gb10,
    StorageSettings.gb20,
    StorageSettings.gb50,
    StorageSettings.gb100,
    StorageSettings.gb200,
  ];

  static const List<int> _concurrentOptions = [1, 2, 3, 4, 5];

  @override
  void initState() {
    super.initState();
    _selectedLimit = widget.currentSettings.maxStorageBytes;
    _warningThreshold = widget.currentSettings.warningThreshold;
    _autoCleanupEnabled = widget.currentSettings.autoCleanupEnabled;
    _cleanupPolicy = widget.currentSettings.cleanupPolicy;
    _maxConcurrentDownloads = 2; // Default, will be loaded async
    _autoStartQueued = true;
    _loadDownloadSettings();
  }

  Future<void> _loadDownloadSettings() async {
    final downloadSettings = await ref.read(downloadSettingsProvider.future);
    if (mounted) {
      setState(() {
        _maxConcurrentDownloads = downloadSettings.maxConcurrentDownloads;
        _autoStartQueued = downloadSettings.autoStartQueued;
      });
    }
  }

  String _formatLimit(int? limit) {
    if (limit == null) return context.l10n.downloadsSettingsNoLimit;
    return StorageSettings.formatBytes(limit);
  }

  Future<void> _saveSettings() async {
    // Save storage settings
    final updateStorageSettings = ref.read(updateStorageSettingsProvider);
    final newStorageSettings = StorageSettings(
      maxStorageBytes: _selectedLimit,
      warningThreshold: _warningThreshold,
      autoCleanupEnabled: _autoCleanupEnabled,
      cleanupPolicyValue: _cleanupPolicy.name,
    );
    await updateStorageSettings(newStorageSettings);

    // Save download settings
    final updateDownloadSettings = ref.read(updateDownloadSettingsProvider);
    final newDownloadSettings = DownloadSettings(
      maxConcurrentDownloads: _maxConcurrentDownloads,
      autoStartQueued: _autoStartQueued,
    );
    await updateDownloadSettings(newDownloadSettings);

    if (mounted) {
      Navigator.of(context).pop();
    }
  }

  Future<void> _removeWatched() async {
    final l10n = context.l10n;
    await _confirmAndDelete(
      title: l10n.downloadsRemoveWatchedTitle,
      body: l10n.downloadsRemoveWatchedBody(
        StorageSettings.formatBytes(widget.watchedBytes),
      ),
      action: l10n.downloadsRemoveWatchedAction,
      delete: (manager) => manager.removeWatchedDownloads(),
    );
  }

  Future<void> _deleteAll() async {
    final l10n = context.l10n;
    final manager = await ref.read(downloadManagerProvider.future);
    if (!mounted) return;
    final total = manager.getTotalStorageUsed();
    if (total == 0) {
      showToast(context, l10n.downloadsCleanupNothing);
      return;
    }
    await _confirmAndDelete(
      title: l10n.downloadsCleanupTitle,
      body: l10n.downloadsCleanupBody(StorageSettings.formatBytes(total)),
      action: l10n.downloadsDeleteAllAction,
      delete: (manager) => manager.deleteAllDownloads(),
    );
  }

  Future<void> _confirmAndDelete({
    required String title,
    required String body,
    required String action,
    required Future<StorageCleanup> Function(DownloadService) delete,
  }) async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => GlassDialog(
        backgroundColor: context.palette.surface,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(16)),
        destructive: true,
        title: Text(title),
        content: Text(body),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: Text(
              context.l10n.commonCancel,
              style: TextStyle(color: context.palette.textSecondary),
            ),
          ),
          FilledButton(
            onPressed: () => Navigator.of(context).pop(true),
            style: GlassDialog.liquidOnly(
              context,
              FilledButton.styleFrom(backgroundColor: AppColors.error),
            ),
            child: Text(action),
          ),
        ],
      ),
    );
    if (confirmed != true || !mounted) return;

    final manager = await ref.read(downloadManagerProvider.future);
    final removed = await delete(manager);
    if (!mounted) return;
    showToast(
      context,
      context.l10n.downloadsCleanupFreed(
        StorageSettings.formatBytes(removed.bytes),
      ),
      kind: ToastKind.success,
    );
    Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    return SingleChildScrollView(
      padding: EdgeInsets.only(
        left: 20,
        right: 20,
        top: 20,
        bottom: MediaQuery.of(context).viewInsets.bottom + 20,
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          // Header
          Row(
            children: [
              Container(
                padding: const EdgeInsets.all(8),
                decoration: BoxDecoration(
                  color: palette.primary.withValues(alpha: 0.15),
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Icon(
                  Icons.settings_rounded,
                  color: palette.primary,
                  size: 20,
                ),
              ),
              const SizedBox(width: 12),
              Text(
                context.l10n.downloadsSettingsTitle,
                style: Theme.of(context).textTheme.titleLarge
                    ?.copyWith(fontWeight: FontWeight.bold),
              ),
            ],
          ),
          const SizedBox(height: 24),

          // Storage limit dropdown
          Text(
            context.l10n.downloadsSettingsMaxStorage,
            style: Theme.of(context).textTheme.titleSmall
                ?.copyWith(fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 8),
          SizedBox(
            width: double.infinity,
            child: AppSelect<int?>(
              semanticLabel: context.l10n.downloadsSettingsMaxStorage,
              value: _limitOptions.contains(_selectedLimit)
                  ? _selectedLimit
                  : null,
              items: [
                for (final limit in _limitOptions)
                  AppSelectItem(
                    value: limit,
                    label: limit != null && widget.currentUsage > limit
                        ? '${_formatLimit(limit)} '
                              '${context.l10n.downloadsSettingsFull}'
                        : _formatLimit(limit),
                  ),
              ],
              onChanged: (value) => setState(() => _selectedLimit = value),
            ),
          ),

          const SizedBox(height: 16),

          // Concurrent downloads
          Text(
            context.l10n.downloadsSettingsConcurrent,
            style: Theme.of(context).textTheme.titleSmall
                ?.copyWith(fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 8),
          SizedBox(
            width: double.infinity,
            child: AppSelect<int>(
              semanticLabel: context.l10n.downloadsSettingsConcurrent,
              value: _maxConcurrentDownloads,
              items: [
                for (final count in _concurrentOptions)
                  AppSelectItem(value: count, label: '$count'),
              ],
              onChanged: (value) =>
                  setState(() => _maxConcurrentDownloads = value),
            ),
          ),

          const SizedBox(height: 16),

          // Auto start switch
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Text(
                context.l10n.downloadsSettingsAutoStart,
                style: Theme.of(context).textTheme.titleSmall
                    ?.copyWith(fontWeight: FontWeight.w600),
              ),
              AppSwitch(
                value: _autoStartQueued,
                onChanged: (value) => setState(() => _autoStartQueued = value),
                activeThumbColor: palette.primary,
              ),
            ],
          ),

          const SizedBox(height: 16),

          // Auto cleanup switch
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Text(
                context.l10n.downloadsSettingsAutoCleanup,
                style: Theme.of(context).textTheme.titleSmall
                    ?.copyWith(fontWeight: FontWeight.w600),
              ),
              AppSwitch(
                value: _autoCleanupEnabled,
                onChanged: (value) =>
                    setState(() => _autoCleanupEnabled = value),
                activeThumbColor: palette.primary,
              ),
            ],
          ),

          const SizedBox(height: 4),
          Text(
            context.l10n.downloadsSettingsAutoCleanupHint,
            style: Theme.of(context).textTheme.bodySmall
                ?.copyWith(color: palette.textSecondary),
          ),

          if (_autoCleanupEnabled) ...[
            const SizedBox(height: 16),
            Text(
              context.l10n.downloadsSettingsCleanupPolicy,
              style: Theme.of(context).textTheme.titleSmall
                  ?.copyWith(fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 8),
            SizedBox(
              width: double.infinity,
              child: AppSelect<CleanupPolicy>(
                semanticLabel: context.l10n.downloadsSettingsCleanupPolicy,
                value: _cleanupPolicy,
                items: [
                  for (final policy in CleanupPolicy.values)
                    AppSelectItem(
                      value: policy,
                      label: context.l10n.cleanupPolicyName(policy),
                    ),
                ],
                onChanged: (value) => setState(() => _cleanupPolicy = value),
              ),
            ),
          ],

          const SizedBox(height: 24),

          if (widget.watchedBytes > 0) ...[
            SizedBox(
              width: double.infinity,
              child: OutlinedButton(
                key: const Key('downloads-remove-watched'),
                onPressed: _removeWatched,
                style: _actionStyle,
                child: Text(
                  context.l10n.downloadsSettingsRemoveWatched(
                    StorageSettings.formatBytes(widget.watchedBytes),
                  ),
                ),
              ),
            ),
            const SizedBox(height: 12),
          ],
          SizedBox(
            width: double.infinity,
            child: OutlinedButton(
              key: const Key('downloads-delete-all'),
              onPressed: _deleteAll,
              style: _actionStyle.copyWith(
                foregroundColor: const WidgetStatePropertyAll(AppColors.error),
                side: const WidgetStatePropertyAll(
                  BorderSide(color: AppColors.error),
                ),
              ),
              child: Text(context.l10n.downloadsSettingsDeleteAll),
            ),
          ),
          const SizedBox(height: 12),
          SizedBox(
            width: double.infinity,
            child: FilledButton(
              onPressed: _saveSettings,
              style: FilledButton.styleFrom(
                padding: const EdgeInsets.symmetric(vertical: 16),
                backgroundColor: palette.primary,
                shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(12),
                ),
              ),
              child: Text(context.l10n.commonSave),
            ),
          ),
        ],
      ),
    );
  }

  static final _actionStyle = OutlinedButton.styleFrom(
    padding: const EdgeInsets.symmetric(vertical: 16),
    shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(12)),
  );
}

// Group Types
enum GroupType { movie, series }

// Helper class for grouping downloads
class DownloadGroup {
  /// Composite `source|item` key, unique across sources.
  final String id;
  final SourceId sourceId;

  /// The raw show id (series) or media id (movie) within [sourceId].
  final String itemId;
  final String title;
  final String? posterUrl;
  final String? backdropUrl;
  final String? posterPath;
  final String? backdropPath;
  final GroupType type;
  DateTime updatedAt;
  final List<DownloadTask> activeTasks = [];
  final List<DownloadedMedia> downloads = [];

  DownloadGroup({
    required this.id,
    required this.sourceId,
    required this.itemId,
    required this.title,
    this.posterUrl,
    this.backdropUrl,
    this.posterPath,
    this.backdropPath,
    required this.type,
    required this.updatedAt,
  });
}
