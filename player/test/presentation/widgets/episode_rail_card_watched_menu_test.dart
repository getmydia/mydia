import 'package:material_ui/material_ui.dart';
import 'package:player/presentation/widgets/controls/app_menu_button.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/downloads/download_providers.dart';
import 'package:player/domain/detail/detail_views.dart';
import 'package:player/domain/models/progress.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/widgets/episode_rail_card.dart';

import '../../test_utils/episode_views.dart';

EpisodeView _episode({required bool? watched}) {
  return testEpisodeView(
    // No thumbnail URL → placeholder, so the card needs no network mocking.
    progress: watched == null
        ? null
        : Progress(positionSeconds: 0, percentage: 0, watched: watched),
  );
}

Future<void> _pumpCard(WidgetTester tester, EpisodeView episode) async {
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        // Keep the card hermetic — no real download-state lookups.
        isItemDownloadedProvider(episode.target.ref)
            .overrideWith((ref) => false),
      ],
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: EpisodeRailCard(
            episode: episode,
            onWatchedAction: (_) async {},
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

void main() {
  testWidgets('overflow menu renders on the rail card', (tester) async {
    await _pumpCard(tester, _episode(watched: null));

    expect(find.byIcon(Icons.more_vert_rounded), findsOneWidget);
  });

  // The toggle item is the opposite of the card's current watched state.
  testWidgets('an unwatched episode offers "Mark watched"', (tester) async {
    await _pumpCard(tester, _episode(watched: null));

    await tester.tap(find.byIcon(Icons.more_vert_rounded));
    await tester.pumpAndSettle();

    expect(find.text('Mark watched'), findsOneWidget);
    expect(find.text('Mark unwatched'), findsNothing);
    expect(find.text('Mark this and previous watched'), findsOneWidget);
  });

  testWidgets('a watched episode offers "Mark unwatched"', (tester) async {
    await _pumpCard(tester, _episode(watched: true));

    await tester.tap(find.byIcon(Icons.more_vert_rounded));
    await tester.pumpAndSettle();

    expect(find.text('Mark unwatched'), findsOneWidget);
    expect(find.text('Mark watched'), findsNothing);
    expect(find.text('Mark this and previous watched'), findsOneWidget);
  });

  testWidgets('the overflow trigger keeps its pre-migration size', (
    tester,
  ) async {
    await _pumpCard(tester, _episode(watched: null));
    // Shrink-wrapped and compact: the pre-migration PopupMenuButton rendered
    // 32x32 with these parameters, so the AppMenuButton must match.
    expect(
      tester.getSize(find.byType(AppMenuButton<String>)),
      const Size(32, 32),
    );
  });
}
