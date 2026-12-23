/// Posters and backdrops for third-party items: the source turns an
/// `ArtworkRef` into a URL, headers and a cache key.
library;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/cache/poster_cache_manager.dart';
import '../../core/sources/media_source.dart';
import '../../core/sources/source.dart';
import '../../core/sources/sources_providers.dart';
import '../../domain/models/watch_status.dart';
import '../../domain/sources/item.dart';
import '../../l10n/l10n.dart';
import 'artwork_image.dart';
import 'controls/app_menu.dart' show CardContextMenuCallback;
import 'focus_emphasis.dart';
import 'focus_highlight.dart';
import 'media_poster.dart';

final sourceArtworkProvider = FutureProvider.autoDispose
    .family<ArtworkRequest?, ({SourceId sourceId, ArtworkRef art, int width})>((
      ref,
      key,
    ) async {
      final source = ref.watch(mediaSourceProvider(key.sourceId));
      if (source == null) return null;
      return source.artwork(key.art, width: key.width);
    });

/// Null when there is nothing to show: unwatched with no progress.
WatchStatus? watchStatusFor(UserState state, int? durationSeconds) {
  if (state.watched) return const WatchStatus(watched: true);
  final unwatched = state.unwatchedCount ?? 0;
  if (unwatched > 0) {
    return WatchStatus(watched: false, unwatchedEpisodeCount: unwatched);
  }
  final progress = state.progressSeconds ?? 0;
  if (progress <= 0 || durationSeconds == null || durationSeconds <= 0) {
    return null;
  }
  return WatchStatus(
    watched: false,
    percentage: (progress / durationSeconds * 100).clamp(0, 100).toDouble(),
  );
}

ArtworkRequest? _resolved(
  WidgetRef ref,
  SourceId sourceId,
  ArtworkRef? art,
  int width,
) {
  if (art == null) return null;
  return switch (ref.watch(
    sourceArtworkProvider((sourceId: sourceId, art: art, width: width)),
  )) {
    AsyncData(:final value) => value,
    _ => null,
  };
}

/// The line under an item's title: how many titles a collection holds, else
/// the item's subtitle or year.
String? itemCaption(BuildContext context, ItemSummary item) {
  final count = item.childCount;
  if (item.ref.kind == ItemKind.collection && count != null) {
    return context.l10n.collectionItemCount(count);
  }
  return item.subtitle ?? item.year?.toString();
}

class SourcePoster extends ConsumerWidget {
  const SourcePoster({
    super.key,
    required this.item,
    this.onTap,
    this.subtitle,
    this.onContextMenu,
    this.showMenuButton = false,
  });

  /// One width for every poster, so one cache entry serves the grid, the
  /// rails and search.
  static const artworkWidth = 400;

  final ItemSummary item;
  final VoidCallback? onTap;

  /// Replaces the item's own [itemCaption].
  final String? subtitle;

  /// Long-press on touch, secondary tap on desktop.
  final CardContextMenuCallback? onContextMenu;

  /// A visible kebab that opens the same menu, for a grid whose menu carries
  /// an action people would not find by long-pressing.
  final bool showMenuButton;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final request = _resolved(
      ref,
      item.ref.sourceId,
      item.poster,
      artworkWidth,
    );
    // MediaPoster is a GestureDetector, which a D-pad cannot reach.
    // FocusHighlight makes each poster a focus stop with the app's ring,
    // and OK on a remote activates it like a tap. On the television tier it
    // grows by the poster class instead of taking the thin ring. No glow:
    // the poster has no tint of its own to give it.
    return FocusHighlight(
      onActivate: onTap,
      emphasis: true,
      emphasisSize: FocusSize.poster,
      child: MediaPoster(
        posterUrl: request?.url,
        posterHeaders: request?.headers,
        posterCacheKey: request?.cacheKey,
        title: item.title,
        subtitle: subtitle ?? itemCaption(context, item),
        watchStatus: watchStatusFor(item.userState, item.durationSeconds),
        onTap: onTap,
        onContextMenu: onContextMenu,
        showMenuButton: showMenuButton,
      ),
    );
  }
}

/// One poster-sized picture, for a tile that is not a poster card, such as
/// a collection's mosaic. [fallback] shows until the request resolves and
/// when the picture fails.
class SourceArtworkImage extends ConsumerWidget {
  const SourceArtworkImage({
    super.key,
    required this.sourceId,
    required this.art,
    required this.fallback,
  });

  final SourceId sourceId;
  final ArtworkRef art;
  final Widget fallback;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final request = _resolved(ref, sourceId, art, SourcePoster.artworkWidth);
    if (request == null) return fallback;
    return ArtworkImage(
      imageUrl: request.url,
      headers: request.headers,
      cacheKey: request.cacheKey,
      cacheManager: PosterCacheManager(),
      fit: BoxFit.cover,
      placeholder: (_) => fallback,
      errorWidget: (_) => fallback,
    );
  }
}

class SourceBackdrop extends ConsumerWidget {
  const SourceBackdrop({
    super.key,
    required this.sourceId,
    required this.art,
    this.height,
    this.fallback,
  });

  static const artworkWidth = 1280;

  final SourceId sourceId;
  final ArtworkRef? art;
  final double? height;

  /// Shown while the picture loads, when it fails, and when there is nothing
  /// to load. Without one, those states are an empty box, as before.
  final Widget? fallback;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final request = _resolved(ref, sourceId, art, artworkWidth);
    if (request == null) {
      return fallback ?? SizedBox(height: height, width: double.infinity);
    }
    return ArtworkImage(
      imageUrl: request.url,
      headers: request.headers,
      cacheKey: request.cacheKey,
      cacheManager: BackdropCacheManager(),
      fit: BoxFit.cover,
      width: double.infinity,
      height: height,
      placeholder: fallback == null ? null : (_) => fallback!,
      errorWidget: fallback == null ? null : (_) => fallback!,
    );
  }
}
