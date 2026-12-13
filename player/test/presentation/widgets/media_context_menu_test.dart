// The card context menu: its visibility rules and the menu a card opens.
//
// mediaContextActionsFor is deliberately a plain function rather than a widget
// concern: what a card's menu offers depends only on the target, so those
// rules are asserted as pure logic with no menu pumped. The card-menu tests
// below pump a real card and check the menu it opens, which is where
// showMediaContextMenu's presentation and routing are covered.

import 'package:flutter/gestures.dart' show kSecondaryButton;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/colors.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/widgets/controls/app_menu.dart';
import 'package:player/presentation/widgets/media_card.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/domain/detail/detail_target.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/presentation/screens/detail/detail_links.dart';
import 'package:player/presentation/widgets/media_context_menu.dart';

const _source = SourceId('a:b:c');

ItemRef _ref(ItemKind kind, String id) =>
    ItemRef(sourceId: _source, kind: kind, externalId: id);

final _show = _ref(ItemKind.show, 'show-1');

void main() {
  group('mediaContextActionsFor', () {
    test('an Up Next episode offers play and its show', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.episode, 'ep-1'),
        show: _show,
        hasFile: true,
        tapPlays: true,
      );

      expect(mediaContextActionsFor(target), [
        MediaContextAction.play,
        MediaContextAction.goToShow,
      ]);
    });

    test('a Continue Watching movie offers play and its own details', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.movie, 'mv-1'),
        hasFile: true,
        tapPlays: true,
      );

      expect(mediaContextActionsFor(target), [
        MediaContextAction.play,
        MediaContextAction.movieDetails,
      ]);
    });

    test('a target with no playable file offers no play', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.episode, 'ep-2'),
        show: _show,
        tapPlays: true,
      );

      expect(
        mediaContextActionsFor(target),
        isNot(contains(MediaContextAction.play)),
      );
    });

    // An episode's location opens its show, so the show need not be known.
    test('an episode with no known show still offers Go to show', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.episode, 'ep-3'),
        hasFile: true,
        tapPlays: true,
      );

      expect(
        mediaContextActionsFor(target),
        contains(MediaContextAction.goToShow),
      );
    });

    // A card whose tap already opens the title earns nothing from a menu that
    // would only offer to open the title, so it gets no menu at all. This is
    // what keeps the Recently Added and Favorites rails untouched.
    test('a movie whose tap already navigates earns an empty menu', () {
      final target = MediaContextTarget(item: _ref(ItemKind.movie, 'mv-2'));

      expect(mediaContextActionsFor(target), isEmpty);
    });

    // Regression for the two holes left by gating only movieDetails on
    // tapPlays. A playable episode on a rail with no play handler used to be
    // offered Play, which routes through a nullable onItemActivate and would
    // have done nothing, plus a details entry duplicating its own tap.
    test('a playable episode whose tap navigates earns an empty menu', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.episode, 'ep-4'),
        show: _show,
        hasFile: true,
      );

      expect(mediaContextActionsFor(target), isEmpty);
    });

    test('no target that navigates on tap is ever offered Play', () {
      for (final kind in [ItemKind.movie, ItemKind.show, ItemKind.episode]) {
        final target = MediaContextTarget(
          item: _ref(kind, 'x'),
          show: _show,
          hasFile: true,
        );

        expect(
          mediaContextActionsFor(target),
          isEmpty,
          reason: '${kind.name} with tapPlays false must earn no menu',
        );
      }
    });

    test('every action has a label and an icon', () {
      for (final action in MediaContextAction.values) {
        expect(
          mediaContextLabel(lookupAppLocalizations(const Locale('en')), action),
          isNotEmpty,
        );
        expect(mediaContextIcon(action), isNotNull);
      }
    });
  });

  group('mediaContextActionsFor removal', () {
    test('a card with no dismissal target is offered no removal', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.movie, 'mv-1'),
        hasFile: true,
        tapPlays: true,
      );

      expect(
        mediaContextActionsFor(target),
        isNot(contains(MediaContextAction.removeFromContinueWatching)),
      );
    });

    // The case the tapPlays early return used to swallow. The
    // `/continue-watching` grid opens the title on tap rather than playing it,
    // so every target it builds has tapPlays false, and it is the surface
    // where removal matters most.
    test('a card that navigates on tap is still offered removal', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.episode, 'ep-1'),
        show: _show,
        hasFile: true,
        continueWatching: _show,
      );

      expect(mediaContextActionsFor(target), [
        MediaContextAction.removeFromContinueWatching,
      ]);
    });

    test('removal comes last, after the navigation entries', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.episode, 'ep-1'),
        show: _show,
        hasFile: true,
        tapPlays: true,
        continueWatching: _show,
      );

      expect(mediaContextActionsFor(target), [
        MediaContextAction.play,
        MediaContextAction.goToShow,
        MediaContextAction.removeFromContinueWatching,
      ]);
    });

    test('a movie card is offered removal keyed on itself', () {
      final movie = _ref(ItemKind.movie, 'mv-1');
      final target = MediaContextTarget(
        item: movie,
        hasFile: true,
        tapPlays: true,
        continueWatching: movie,
      );

      expect(mediaContextActionsFor(target), [
        MediaContextAction.play,
        MediaContextAction.movieDetails,
        MediaContextAction.removeFromContinueWatching,
      ]);
    });
  });

  group('mediaContextLocation', () {
    test('Go to show on an episode opens the episode on its show', () {
      final episode = _ref(ItemKind.episode, 'ep-1');
      final target = MediaContextTarget(item: episode, show: _show);

      expect(
        mediaContextLocation(MediaContextAction.goToShow, target),
        detailLocation(SourceTarget(episode)),
      );
    });

    test('Go to show on an episode with no known show opens the episode', () {
      final episode = _ref(ItemKind.episode, 'ep-9');
      final target = MediaContextTarget(item: episode);

      expect(
        mediaContextLocation(MediaContextAction.goToShow, target),
        detailLocation(SourceTarget(episode)),
      );
    });

    test('Go to show on a non-episode opens the show', () {
      final target = MediaContextTarget(
        item: _ref(ItemKind.season, 'se-1'),
        show: _show,
      );

      expect(
        mediaContextLocation(MediaContextAction.goToShow, target),
        detailLocation(SourceTarget(_show)),
      );
    });

    test('Movie details opens the movie', () {
      final movie = _ref(ItemKind.movie, 'mv-1');
      expect(
        mediaContextLocation(
          MediaContextAction.movieDetails,
          MediaContextTarget(item: movie),
        ),
        detailLocation(SourceTarget(movie)),
      );
    });

    test('non-navigation entries have no location', () {
      final target = MediaContextTarget(item: _ref(ItemKind.movie, 'mv-1'));
      expect(mediaContextLocation(MediaContextAction.play, target), isNull);
      expect(
        mediaContextLocation(
          MediaContextAction.removeFromContinueWatching,
          target,
        ),
        isNull,
      );
    });
  });

  group('card menu', () {
    final target = MediaContextTarget(
      item: _ref(ItemKind.movie, 'mv-lantern'),
      hasFile: true,
      tapPlays: true,
      continueWatching: _ref(ItemKind.movie, 'mv-lantern'),
    );
    const cardKey = Key('lantern-card');

    Widget host({required bool showCard, required VoidCallback onPlay}) {
      return ProviderScope(
        child: MaterialApp(
          theme: AppTheme.build(Palettes.projectionBooth, liquid: false),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: Align(
              alignment: Alignment.topLeft,
              child: Padding(
                padding: const EdgeInsets.only(left: 250, top: 100),
                child: showCard
                    ? SizedBox(
                        // Tight, so the card is no taller than its content and
                        // its centre lands on the poster.
                        width: 130,
                        height: 260,
                        child: MediaCard(
                          key: cardKey,
                          title: 'The Lantern Keeper',
                          width: 130,
                          action: MediaCardAction.play,
                          onContextMenu: (cardContext, {at}) =>
                              showMediaContextMenu(
                                cardContext,
                                target: target,
                                onPlay: onPlay,
                                onRemoveFromContinueWatching: () {},
                                at: at,
                              ),
                        ),
                      )
                    : const SizedBox(),
              ),
            ),
          ),
        ),
      );
    }

    testWidgets('right-click opens at the pointer', (tester) async {
      await tester.pumpWidget(host(showCard: true, onPlay: () {}));
      const p = Offset(300, 200);
      await tester.tapAt(p, buttons: kSecondaryButton);
      await tester.pumpAndSettle();

      final panel = find.byKey(AppMenuKeys.panel);
      expect(panel, findsOneWidget);
      final topLeft = tester.getTopLeft(panel);
      expect((topLeft.dx - p.dx).abs(), lessThanOrEqualTo(1));
      expect((topLeft.dy - p.dy).abs(), lessThanOrEqualTo(1));
    });

    testWidgets('long press opens below the card', (tester) async {
      await tester.pumpWidget(host(showCard: true, onPlay: () {}));
      await tester.longPress(find.byKey(cardKey));
      await tester.pumpAndSettle();

      final panel = find.byKey(AppMenuKeys.panel);
      expect(panel, findsOneWidget);
      expect(
        tester.getTopLeft(panel).dy,
        closeTo(tester.getBottomLeft(find.byKey(cardKey)).dy, 1),
      );
    });

    testWidgets('remove is destructive', (tester) async {
      await tester.pumpWidget(host(showCard: true, onPlay: () {}));
      await tester.longPress(find.byKey(cardKey));
      await tester.pumpAndSettle();

      final text = tester.widget<Text>(
        find.text('Remove from Continue Watching'),
      );
      expect(text.style?.color, AppColors.error);
    });

    testWidgets('a card unmounted while its menu is open does nothing', (
      tester,
    ) async {
      var played = 0;
      await tester.pumpWidget(host(showCard: true, onPlay: () => played++));
      await tester.longPress(find.byKey(cardKey));
      await tester.pumpAndSettle();

      await tester.pumpWidget(host(showCard: false, onPlay: () => played++));
      await tester.pump();
      await tester.tap(find.text('Play'));
      await tester.pumpAndSettle();

      expect(played, 0);
      expect(tester.takeException(), isNull);
    });
  });
}
