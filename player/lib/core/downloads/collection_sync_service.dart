/// Service for syncing collection items for offline download.
///
/// Orchestrates downloading all movies and TV show episodes
/// in a collection, skipping items already downloaded or queued.
library;

import 'package:flutter/foundation.dart';

import '../../domain/models/download.dart';
import '../../domain/models/download_request.dart';
import '../../domain/sources/item.dart';
import '../../domain/sources/library.dart';
import '../../domain/sources/source_error.dart';
import '../sources/capabilities.dart';
import '../sources/media_source.dart';
import '../sources/source_season_download.dart';
import 'download_service.dart';

/// Result of syncing a collection's items for download.
class CollectionSyncResult {
  final int moviesQueued;
  final int episodesQueued;
  final int skipped;
  final int failed;

  const CollectionSyncResult({
    required this.moviesQueued,
    required this.episodesQueued,
    required this.skipped,
    required this.failed,
  });

  int get totalQueued => moviesQueued + episodesQueued;
  bool get hasNewDownloads => totalQueued > 0;
}

/// Marks every download that belongs to [items] as part of [syncKey]. Done
/// before a sync starts any download: making room for the first one must not
/// delete a later member.
Future<void> keepDownloadedMembers({
  required DownloadService manager,
  required List<ItemSummary> items,
  required String syncKey,
}) async {
  for (final media in manager.getDownloadedMedia()) {
    final isMember = items.any(
      (item) => item.ref.kind == ItemKind.show
          ? media.source == item.ref.sourceId &&
                media.showId == item.ref.externalId
          : media.matches(item.ref),
    );
    if (isMember) await manager.keepForCollection(media.itemRef, syncKey);
  }
}

/// Syncs all items in a collection for offline download.
///
/// A movie is started directly. A show is walked season by season through
/// the source. [optionId] is one the source offered for these items, and
/// [queue] is what is already queued, so nothing is queued twice.
///
/// Every item, downloaded before or now, is marked as part of [syncKey], so
/// automatic cleanup does not delete what the next sync would fetch again.
Future<CollectionSyncResult> syncCollectionItems({
  required MediaSource source,
  required List<ItemSummary> items,
  required String optionId,
  required DownloadService manager,
  required List<DownloadTask> queue,
  required DownloadMetadata Function(ItemSummary item) metadataFor,
  required String syncKey,
}) async {
  var moviesQueued = 0, episodesQueued = 0, skipped = 0, failed = 0;
  await keepDownloadedMembers(manager: manager, items: items, syncKey: syncKey);

  for (final item in items) {
    switch (item.ref.kind) {
      case ItemKind.movie:
        if (manager.isDownloaded(item.ref) ||
            queue.any((t) => t.matches(item.ref))) {
          await manager.keepForCollection(item.ref, syncKey);
          skipped++;
          continue;
        }
        try {
          if (await _movieWithFile(source, item) == null) {
            skipped++;
            continue;
          }
          await manager.start(
            DownloadRequest(
              ref: item.ref,
              optionId: optionId,
              metadata: metadataFor(item),
            ),
          );
          moviesQueued++;
          await manager.keepForCollection(item.ref, syncKey);
        } catch (e) {
          debugPrint('Failed to queue download for movie ${item.title}: $e');
          failed++;
        }
      case ItemKind.show:
        try {
          for (final season in await _seasonsOf(source, item.ref)) {
            final result = await queueSourceSeason(
              source: source,
              season: season.ref,
              manager: manager,
              optionId: optionId,
              syncKey: syncKey,
              metadataFor: (episode) => metadataFor(episode).withShow(
                showId: item.ref.externalId,
                showTitle: item.title,
                showPosterUrl: item.poster?.path,
              ),
            );
            episodesQueued += result.queued;
            skipped += result.skipped;
            failed += result.failed;
          }
        } catch (e) {
          debugPrint('Failed to list seasons for ${item.title}: $e');
          failed++;
        }
      default:
        break;
    }
  }

  return CollectionSyncResult(
    moviesQueued: moviesQueued,
    episodesQueued: episodesQueued,
    skipped: skipped,
    failed: failed,
  );
}

/// The item whose download options stand for every one of [items]: the first
/// movie with a file, else the first episode with one, since a server need not
/// offer options for a show. Null when there is neither.
///
/// An item the source fails to answer for is passed over, as the sync does.
/// Its error is thrown only when no other item has a file.
Future<ItemRef?> collectionDownloadProbe(
  MediaSource source,
  List<ItemSummary> items,
) async {
  (Object, StackTrace)? failure;
  for (final kind in const [ItemKind.movie, ItemKind.show]) {
    for (final item in items.where((i) => i.ref.kind == kind)) {
      try {
        final ref = kind == ItemKind.movie
            ? await _movieWithFile(source, item)
            : await _episodeWithFile(source, item.ref);
        if (ref != null) return ref;
      } catch (e, stack) {
        failure ??= (e, stack);
      }
    }
  }
  if (failure case (final error, final stack)?) {
    Error.throwWithStackTrace(error, stack);
  }
  return null;
}

/// [movie]'s ref, or null when it has no file. A collection listing does not
/// name versions, so the source is asked when the summary has none.
Future<ItemRef?> _movieWithFile(MediaSource source, ItemSummary movie) async =>
    movie.defaultVersionId != null ||
        (await source.item(movie.ref)).versions.isNotEmpty
    ? movie.ref
    : null;

Future<ItemRef?> _episodeWithFile(MediaSource source, ItemRef show) async {
  for (final season in await _seasonsOf(source, show)) {
    final episodes = await source.children(season.ref);
    for (final episode in episodes.items) {
      if (episode.defaultVersionId != null) return episode.ref;
    }
  }
  return null;
}

/// Every item of [collectionId], following pages until the source says there
/// are no more.
Future<List<ItemSummary>> allCollectionItems(
  MediaSource source,
  String collectionId,
) async {
  final collections =
      source.as<Collections>() ?? (throw const SourceException.unsupported());
  final items = <ItemSummary>[];
  Cursor? cursor;
  do {
    final page = await collections.collectionItems(
      collectionId,
      cursor: cursor,
    );
    items.addAll(page.items);
    cursor = page.nextCursor;
  } while (cursor != null);
  return items;
}

Future<List<ItemSummary>> _seasonsOf(MediaSource source, ItemRef show) async {
  final seasons = <ItemSummary>[];
  Cursor? cursor;
  do {
    final page = await source.children(show, cursor: cursor);
    seasons.addAll(page.items.where((i) => i.ref.kind == ItemKind.season));
    cursor = page.nextCursor;
  } while (cursor != null);
  return seasons;
}
