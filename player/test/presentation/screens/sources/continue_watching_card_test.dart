import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/presentation/screens/sources/continue_watching_card.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/presentation/widgets/focus_emphasis.dart';
import 'package:player/presentation/widgets/focus_highlight.dart';
import 'package:player/presentation/widgets/poster_frame.dart';
import 'package:player/presentation/widgets/source_artwork.dart';
import 'package:player/presentation/widgets/media_context_menu.dart'
    show CardContextMenuCallback;

import '../../../test_utils/poster_contract.dart';
import 'fake_media_source.dart';

ItemSummary _item({int duration = 3600, int progress = 2280}) => ItemSummary(
  ref: const ItemRef(
    sourceId: fakeSourceId,
    kind: ItemKind.movie,
    externalId: 'night-ferry',
  ),
  title: 'Night Ferry',
  durationSeconds: duration,
  userState: UserState(watched: false, progressSeconds: progress),
);

Future<void> _pump(
  WidgetTester tester,
  ItemSummary item, {
  VoidCallback? onTap,
  CardContextMenuCallback? onContextMenu,
}) async {
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        sourceArtworkProvider.overrideWith((ref, key) async => null),
        mediaSourceProvider(fakeSourceId).overrideWithValue(FakeMediaSource()),
      ],
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: Center(
            child: ContinueWatchingCard(
              item: item,
              onTap: onTap ?? () {},
              onContextMenu: onContextMenu,
            ),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

void main() {
  runPosterDepthContract(
    description: 'ContinueWatchingCard',
    // No duration, so no localized time left: the contract's host has no
    // localizations.
    build: () => ContinueWatchingCard(
      item: _item(duration: 0, progress: 0),
      onTap: () {},
    ),
  );

  testWidgets('shows the title, progress and time left', (tester) async {
    await _pump(tester, _item());

    expect(find.text('Night Ferry'), findsOneWidget);
    // A movie's caption is its time left.
    expect(find.text('22m left'), findsOneWidget);
    final bar = tester.widget<LinearProgressIndicator>(
      find.byKey(const Key('continue-card-progress')),
    );
    expect(bar.value, closeTo(0.633, 0.001));
    expect(bar.color, Palettes.projectionBooth.primary);
    expect(
      tester.getSize(find.byType(ContinueWatchingCard)).width,
      ContinueWatchingCard.artSize.width,
    );
  });

  ItemSummary episode() => const ItemSummary(
    ref: ItemRef(
      sourceId: fakeSourceId,
      kind: ItemKind.episode,
      externalId: 'saltmarsh-2',
    ),
    title: 'The Low Tide',
    showTitle: 'Saltmarsh',
    subtitle: 'S1 · E2',
    durationSeconds: 3600,
    userState: UserState(watched: false, progressSeconds: 600),
  );

  testWidgets('an episode shows its series, its place and its title', (
    tester,
  ) async {
    await _pump(tester, episode());
    expect(find.text('Saltmarsh'), findsOneWidget);
    expect(find.text('S1 · E2 · The Low Tide · 50m left'), findsOneWidget);

    await _pump(tester, _item());
    expect(find.text('Night Ferry'), findsOneWidget);
    expect(find.textContaining('S1 · E2'), findsNothing);
  });

  testWidgets(
    'an episode without a show title keeps its place in the caption',
    (tester) async {
      await _pump(
        tester,
        const ItemSummary(
          ref: ItemRef(
            sourceId: fakeSourceId,
            kind: ItemKind.episode,
            externalId: 'saltmarsh-2',
          ),
          title: 'The Low Tide',
          subtitle: 'S1 · E2',
          durationSeconds: 3600,
          userState: UserState(watched: false, progressSeconds: 600),
        ),
      );
      expect(find.text('The Low Tide'), findsOneWidget);
      expect(find.text('S1 · E2 · 50m left'), findsOneWidget);
    },
  );

  testWidgets('the trailing label renders when given and not otherwise', (
    tester,
  ) async {
    await _pump(tester, _item());
    expect(find.text('Server a'), findsNothing);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          sourceArtworkProvider.overrideWith((ref, key) async => null),
          mediaSourceProvider(fakeSourceId)
              .overrideWithValue(FakeMediaSource()),
        ],
        child: MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: Center(
              child: ContinueWatchingCard(
                item: _item(),
                onTap: () {},
                trailingLabel: 'Server a +2',
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    expect(find.text('22m left · Server a +2'), findsOneWidget);
  });

  Future<void> pumpScaled(
    WidgetTester tester,
    ItemSummary item, {
    String? label,
    double scale = 1.0,
    bool fixedHeight = false,
  }) async {
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          sourceArtworkProvider.overrideWith((ref, key) async => null),
          mediaSourceProvider(fakeSourceId)
              .overrideWithValue(FakeMediaSource()),
        ],
        child: MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          builder: (context, child) => MediaQuery(
            data: MediaQuery.of(context)
                .copyWith(textScaler: TextScaler.linear(scale)),
            child: child!,
          ),
          home: Scaffold(
            body: Align(
              alignment: Alignment.topLeft,
              child: Builder(
                builder: (context) {
                  final card = ContinueWatchingCard(
                    item: item,
                    onTap: () {},
                    trailingLabel: label,
                  );
                  if (!fixedHeight) return card;
                  return SizedBox(
                    height: ContinueWatchingCard.heightFor(
                      context,
                      hasCaption: ContinueWatchingCard.hasCaptionFor(
                        item,
                        trailingLabel: label,
                      ),
                    ),
                    child: card,
                  );
                },
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
  }

  testWidgets('heightFor fits the content exactly, movie and episode', (
    tester,
  ) async {
    // No duration and no label: no time left, so no caption line.
    final bare = _item(duration: 0, progress: 0);
    expect(ContinueWatchingCard.hasCaptionFor(bare), isFalse);
    expect(ContinueWatchingCard.hasCaptionFor(_item()), isTrue);
    for (final item in [_item(), episode(), bare]) {
      await pumpScaled(tester, item);
      final context = tester.element(find.byType(ContinueWatchingCard));
      expect(
        tester.getSize(find.byType(ContinueWatchingCard)).height,
        closeTo(
          ContinueWatchingCard.heightFor(
            context,
            hasCaption: ContinueWatchingCard.hasCaptionFor(item),
          ),
          0.01,
        ),
      );
    }
  });

  testWidgets('the progress bar sits inside the artwork bottom edge', (
    tester,
  ) async {
    await _pump(tester, _item());
    final art = tester.getRect(find.byType(PosterFrame));
    final bar = tester.getRect(find.byKey(const Key('continue-card-progress')));
    expect(bar.bottom, art.bottom);
    expect(bar.width, art.width);
    expect(art.size, ContinueWatchingCard.artSize);
  });

  testWidgets('an episode card is taller than a movie card by its caption', (
    tester,
  ) async {
    await pumpScaled(tester, _item());
    final context = tester.element(find.byType(ContinueWatchingCard));
    expect(
      ContinueWatchingCard.heightFor(context, hasCaption: true),
      greaterThan(ContinueWatchingCard.heightFor(context, hasCaption: false)),
    );
    expect(
      ContinueWatchingCard.heightFor(context, hasCaption: true),
      lessThan(250),
    );
  });

  testWidgets('scaled text up to 2.0 does not overflow', (tester) async {
    for (final scale in [1.3, 2.0]) {
      for (final (item, label) in [
        (episode(), null),
        (_item(), null),
        (episode(), 'A Rather Long Server Name +12'),
        (_item(), 'A Rather Long Server Name +12'),
      ]) {
        await pumpScaled(
          tester,
          item,
          label: label,
          scale: scale,
          fixedHeight: true,
        );
        expect(tester.takeException(), isNull);
      }
    }
  });

  testWidgets('time left rolls over to hours', (tester) async {
    await _pump(tester, _item(duration: 7200, progress: 3360));
    expect(find.text('1h 4m left'), findsOneWidget);
  });

  testWidgets('tap and long press reach their callbacks', (tester) async {
    var taps = 0;
    var menus = 0;
    await _pump(
      tester,
      _item(),
      onTap: () => taps++,
      onContextMenu: (_, {at}) => menus++,
    );

    await tester.tap(find.byType(ContinueWatchingCard));
    await tester.longPress(find.byType(ContinueWatchingCard));

    expect(taps, 1);
    expect(menus, 1);
  });

  testWidgets('grows by the tile class on the television tier', (tester) async {
    await _pump(tester, _item());
    final highlight = tester.widget<FocusHighlight>(
      find.byType(FocusHighlight),
    );
    expect(highlight.emphasis, isTrue);
    expect(highlight.emphasisSize, FocusSize.tile);
  });
}
