/// One landscape Continue Watching card: 16:9 artwork with its progress along
/// the bottom edge, and the title and a caption line beneath it.
library;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../widgets/media_context_menu.dart' show CardContextMenuCallback;
import '../../../core/theme/depth_tokens.dart';
import '../../../core/theme/palette.dart';
import '../../../domain/sources/item.dart';
import '../../../l10n/l10n.dart';
import '../../widgets/ambient_backdrop_provider.dart';
import '../../widgets/focus_emphasis.dart';
import '../../widgets/focus_highlight.dart';
import '../../widgets/poster_frame.dart';
import '../../widgets/source_artwork.dart';

class ContinueWatchingCard extends ConsumerWidget {
  const ContinueWatchingCard({
    super.key,
    required this.item,
    required this.onTap,
    this.onContextMenu,
    this.trailingLabel,
  });

  /// Muted text at the end of the caption line, such as the server name on
  /// All servers. Null on a source's own home.
  final String? trailingLabel;

  /// The artwork's size. The card is this wide; its height adds the text
  /// beneath (see [heightFor]).
  static const Size artSize = Size(320, 180);

  static const double _titleGap = 8;
  static const double _captionGap = 2;
  static const double _barHeight = 3;

  /// Whether the card shows a caption line: an episode's place in its series
  /// and its title, the time left, or a [trailingLabel] such as a server name.
  static bool hasCaptionFor(ItemSummary item, {String? trailingLabel}) =>
      _episodeCaption(item).isNotEmpty ||
      _timeLeft(item) != null ||
      (trailingLabel?.isNotEmpty ?? false);

  /// The card's height: the artwork, the title line and, when [hasCaption],
  /// the caption line, measured with the theme's text styles at the current
  /// text scale. A row of cards uses the tallest.
  static double heightFor(BuildContext context, {required bool hasCaption}) {
    final textTheme = Theme.of(context).textTheme;
    // Text merges its style into the ambient DefaultTextStyle, so measure the
    // same way or the font family and weight would differ from what renders.
    final base = DefaultTextStyle.of(context).style;
    final scaler = MediaQuery.textScalerOf(context);
    final direction = Directionality.of(context);

    double line(TextStyle? style) {
      final painter = TextPainter(
        // Measured for its height, never shown.
        text: TextSpan(text: 'Xg', style: base.merge(style)), // l10n-ignore
        textDirection: direction,
        textScaler: scaler,
        maxLines: 1,
      )..layout();
      final height = painter.height;
      painter.dispose();
      return height;
    }

    return artSize.height +
        _titleGap +
        line(_titleStyle(textTheme)) +
        (hasCaption ? _captionGap + line(textTheme.bodySmall) : 0);
  }

  static TextStyle? _titleStyle(TextTheme textTheme) =>
      textTheme.bodyMedium?.copyWith(fontWeight: FontWeight.w600);

  /// An episode's place in its series and, under a show title, its own title.
  static List<String> _episodeCaption(ItemSummary item) => [
    if (item.ref.kind == ItemKind.episode) ...[
      ?item.subtitle,
      // The title line is the show title only when the item has one.
      if (item.showTitle != null) item.title,
    ],
  ].where((s) => s.isNotEmpty).toList();

  final ItemSummary item;
  final VoidCallback onTap;

  /// Long-press on touch, secondary tap on desktop.
  final CardContextMenuCallback? onContextMenu;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final palette = context.palette;
    final textTheme = Theme.of(context).textTheme;
    final status = watchStatusFor(item.userState, item.durationSeconds);
    final left = _timeLeft(item);
    final art = item.backdrop ?? item.poster;
    final request = art == null
        ? null
        : ref
              .watch(
                sourceArtworkProvider((
                  sourceId: item.ref.sourceId,
                  art: art,
                  width: SourcePoster.artworkWidth,
                )),
              )
              .value;
    final caption = [
      ..._episodeCaption(item),
      if (left != null) _timeLeftText(context.l10n, left),
      trailingLabel,
    ].whereType<String>().where((s) => s.isNotEmpty).join(' · ');
    final menu = onContextMenu;
    final placeholder = ColoredBox(
      color: palette.surfaceVariant,
      child: Center(
        child: Icon(
          Icons.movie_outlined,
          size: 36,
          color: palette.textSecondary,
        ),
      ),
    );

    // PosterFrame publishes hovered artwork to the ambient backdrop only when
    // it loads without headers; this region covers artwork that needs them
    // (a Plex or Jellyfin credential), which BackdropSource can carry.
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) {
        if (request != null) {
          publishBackdropHover(
            ref,
            BackdropSource(
              imageUrl: request.url,
              id: request.url,
              headers: request.headers,
              cacheKey: request.cacheKey,
            ),
          );
        }
      },
      onExit: (_) => clearBackdropHover(ref),
      // On the television tier it grows by the tile class, the room
      // Continue Watching's rail leaves (`SourcePosterRow.landscapeFocusSize`).
      child: FocusHighlight(
        onActivate: onTap,
        emphasis: true,
        emphasisSize: FocusSize.tile,
        borderRadius: BorderRadius.circular(DepthTokens.radiusPoster),
        child: GestureDetector(
          onTap: onTap,
          onLongPress: menu == null ? null : () => menu(context),
          onSecondaryTapUp: menu == null
              ? null
              : (details) => menu(context, at: details.globalPosition),
          child: SizedBox(
            width: artSize.width,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                SizedBox.fromSize(
                  size: artSize,
                  child: PosterFrame(
                    imageUrl: request?.url,
                    imageHeaders: request?.headers,
                    imageCacheKey: request?.cacheKey,
                    placeholder: placeholder,
                    loadingPlaceholder: ColoredBox(
                      color: palette.surfaceVariant,
                    ),
                    overlays: [
                      // Inside the artwork's bottom edge, clipped by its
                      // corners. The dark track keeps the bar readable over
                      // bright artwork.
                      Positioned(
                        left: 0,
                        right: 0,
                        bottom: 0,
                        child: LinearProgressIndicator(
                          key: const Key('continue-card-progress'),
                          value: (status?.percentage ?? 0) / 100,
                          minHeight: _barHeight,
                          color: palette.primary,
                          backgroundColor: Colors.black.withValues(alpha: 0.45),
                        ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: _titleGap),
                Text(
                  item.showTitle ?? item.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: _titleStyle(textTheme),
                ),
                // One line whatever it carries, so the card never grows.
                if (caption.isNotEmpty) ...[
                  const SizedBox(height: _captionGap),
                  Text(
                    caption,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: textTheme.bodySmall?.copyWith(
                      color: palette.textSecondary,
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// Whole minutes left, or null without a duration.
int? _timeLeft(ItemSummary item) {
  final duration = item.durationSeconds;
  final progress = item.userState.progressSeconds ?? 0;
  if (duration == null || duration <= 0) return null;
  return ((duration - progress).clamp(0, duration) / 60).round();
}

/// `22m left`, `1h 4m left`.
String _timeLeftText(AppLocalizations l10n, int minutes) => minutes >= 60
    ? l10n.timeHoursMinutesLeft(minutes ~/ 60, minutes % 60)
    : l10n.timeMinutesLeft(minutes);
