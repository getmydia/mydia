import 'package:material_ui/material_ui.dart';
import 'package:go_router/go_router.dart';

import '../../domain/detail/detail_target.dart';
import '../../domain/sources/item.dart';
import '../../l10n/l10n.dart';
import '../screens/detail/detail_links.dart';
import 'controls/app_menu.dart';

/// What a card's long-press menu can offer.
enum MediaContextAction {
  play,
  goToShow,
  movieDetails,
  removeFromContinueWatching,
}

/// The subject of a long-press menu, flattened out of whichever rail item the
/// card was built from.
///
/// The menu deliberately knows nothing about the item type a card was built
/// from. Each card converts its item into one of these where it is built, so
/// a new item type needs no change here.
class MediaContextTarget {
  /// What the card depicts: a movie, a show or an episode.
  final ItemRef item;

  /// The owning series, when the target is an episode that knows it.
  final ItemRef? show;

  /// Whether the target has a playable file.
  final bool hasFile;

  /// Whether the card body already starts playback. Only a card that plays
  /// earns a details entry, because a card that already opens the title would
  /// be offering a second route to where its own tap goes.
  final bool tapPlays;

  /// The media item to hide when the card sits on a Continue Watching surface,
  /// or null when it does not.
  ///
  /// For a movie this is [item]. For an episode it is the *show*: the rail
  /// shows one card per series and that card stands for the series, so hiding
  /// only the episode would hand the show straight back with the next one.
  final ItemRef? continueWatching;

  const MediaContextTarget({
    required this.item,
    this.show,
    this.hasFile = false,
    this.tapPlays = false,
    this.continueWatching,
  });

  bool get isEpisode => item.kind == ItemKind.episode;
  bool get isMovie => item.kind == ItemKind.movie;
}

/// The entries [target] earns, in display order.
///
/// Pure, so the visibility rules are unit-testable without pumping a menu.
/// An empty result means the card gets no menu at all.
List<MediaContextAction> mediaContextActionsFor(MediaContextTarget target) {
  // A card whose own tap opens the title earns no *navigation* entry. Gating
  // only `movieDetails` on this left two holes: an episode target got
  // a details entry regardless, duplicating what its tap already did, and any
  // target with a file got `play` even where the rail had no play handler to
  // run, since `_openMenu` routes Play through a nullable `onItemActivate`.
  // That is a Play entry that silently does nothing.
  //
  // The gate stops at navigation. Removing a title is not a navigation entry
  // and duplicates nothing a tap does, so it is never gated by `tapPlays`;
  // gating it would strip the action from the surfaces that most need it.
  final navigation = target.tapPlays
      ? [
          if (target.hasFile) MediaContextAction.play,
          // An episode's own location opens its show with it selected, so
          // the show need not be known.
          if (target.show != null || target.isEpisode)
            MediaContextAction.goToShow,
          if (target.isMovie) MediaContextAction.movieDetails,
        ]
      : const <MediaContextAction>[];

  return [
    ...navigation,
    if (target.continueWatching != null)
      MediaContextAction.removeFromContinueWatching,
  ];
}

/// Menu copy for [action].
String mediaContextLabel(AppLocalizations l10n, MediaContextAction action) =>
    switch (action) {
      MediaContextAction.play => l10n.commonPlay,
      MediaContextAction.goToShow => l10n.mediaMenuGoToShow,
      MediaContextAction.movieDetails => l10n.mediaMenuMovieDetails,
      MediaContextAction.removeFromContinueWatching =>
        l10n.mediaMenuRemoveFromContinueWatching,
    };

/// Menu glyph for [action].
IconData mediaContextIcon(MediaContextAction action) => switch (action) {
  MediaContextAction.play => Icons.play_arrow_rounded,
  MediaContextAction.goToShow => Icons.tv_rounded,
  MediaContextAction.movieDetails => Icons.info_outline_rounded,
  MediaContextAction.removeFromContinueWatching =>
    Icons.remove_circle_outline_rounded,
};

/// Where a navigation entry goes, or null for entries that do not navigate.
///
/// "Go to show" on an episode opens the episode's own location, which shows
/// its series with that episode selected rather than next up.
String? mediaContextLocation(
  MediaContextAction action,
  MediaContextTarget target,
) => switch (action) {
  MediaContextAction.goToShow when target.isEpisode => detailLocation(
    SourceTarget(target.item),
  ),
  MediaContextAction.goToShow => switch (target.show) {
    final show? => detailLocation(SourceTarget(show)),
    null => null,
  },
  MediaContextAction.movieDetails => detailLocation(SourceTarget(target.item)),
  MediaContextAction.play ||
  MediaContextAction.removeFromContinueWatching => null,
};

/// Where a popup menu opens to sit under [context]'s card, or null when
/// [context] has no laid-out box.
RelativeRect? popupPositionBelow(BuildContext context) {
  final anchor = context.findRenderObject();
  final overlay = Overlay.of(context).context.findRenderObject();
  if (anchor is! RenderBox || overlay is! RenderBox) return null;
  final topLeft = anchor.localToGlobal(Offset.zero, ancestor: overlay);
  return RelativeRect.fromLTRB(
    topLeft.dx,
    topLeft.dy + anchor.size.height,
    overlay.size.width - topLeft.dx - anchor.size.width,
    0,
  );
}

/// Opens a card's menu: [cardContext] is a context inside the card, and [at]
/// is the pointer position of a right-click, or null to open under the card.
///
/// Long-press and the kebab button pass no [at], so the menu sits below the
/// card; a secondary tap passes its global position so the menu opens where
/// the pointer is, as a desktop context menu does.
typedef CardContextMenuCallback = void Function(
  BuildContext cardContext, {
  Offset? at,
});

/// Opens the card's secondary menu, below the card or at [at].
///
/// Wired to long-press on touch and to secondary tap on desktop, which is how
/// Infuse exposes the same actions on iOS and on the Mac. [context] must be a
/// context inside the card, since its render object is the anchor when [at]
/// is null.
///
/// One themed `AppMenu` shared with every other surface, so the card menu
/// takes the active material (glass or frosted) and the television focus ring
/// instead of a Material popup that matches neither.
/// [onRemoveFromContinueWatching] is only ever called for a target carrying a
/// [MediaContextTarget.continueWatching], and only the surfaces that can act
/// on it pass one.
Future<void> showMediaContextMenu(
  BuildContext context, {
  required MediaContextTarget target,
  required VoidCallback onPlay,
  VoidCallback? onRemoveFromContinueWatching,
  Offset? at,
}) async {
  final actions = mediaContextActionsFor(target);
  if (actions.isEmpty) return;

  final selected = await showAppMenu<MediaContextAction>(
    context,
    anchor: cardMenuAnchor(context, at),
    entries: [
      for (final action in actions)
        AppMenuItem<MediaContextAction>(
          value: action,
          label: mediaContextLabel(context.l10n, action),
          icon: mediaContextIcon(action),
          destructive: action == MediaContextAction.removeFromContinueWatching,
        ),
    ],
  );

  if (selected == null || !context.mounted) return;

  switch (selected) {
    case MediaContextAction.play:
      onPlay();
    case MediaContextAction.removeFromContinueWatching:
      onRemoveFromContinueWatching?.call();
    case MediaContextAction.goToShow:
    case MediaContextAction.movieDetails:
      final location = mediaContextLocation(selected, target);
      if (location != null) await context.push<void>(location);
  }
}

/// The anchor for a card menu: the pointer when [at] is given, else below the
/// card behind [context].
AppMenuAnchor cardMenuAnchor(BuildContext context, Offset? at) =>
    at == null ? AppMenuAnchor.below(context) : AppMenuAnchor.at(at);
