import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:player/core/cache/watcher_registry.dart';
import 'package:player/core/sources/cache/source_rules.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/presentation/screens/continue_watching/continue_watching_screen.dart';
import 'package:player/presentation/widgets/browse_grid.dart';
import 'package:player/presentation/widgets/media_poster.dart';
import 'package:player/presentation/widgets/progress_overlay.dart';

import '../sources/fake_capable_source.dart';
import '../sources/fake_media_source.dart';
import '../sources/listing_harness.dart';

ItemSummary _inProgress(int n) => fakeMovie(n, progress: 1200);

Future<PushedLocations> _pump(
  WidgetTester tester,
  FakeCapableSource source, {
  List<FakeCapableSource> others = const [],
}) => pumpListing(
  tester,
  ContinueWatchingScreen(sourceId: source.id),
  sources: [source, ...others],
);

Future<void> _removeFirstCard(WidgetTester tester) async {
  await tester.longPress(find.byType(MediaPoster).first);
  await tester.pumpAndSettle();
  await tester.tap(find.text('Remove from Continue Watching'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('lists what is in progress and plays an item from that source', (
    tester,
  ) async {
    final a = FakeCapableSource()
      ..continueWatchingResult = [_inProgress(1), _inProgress(2)];
    final pushed = await _pump(tester, a);

    expect(find.text('Continue Watching'), findsOneWidget);
    expect(find.byType(BrowseGrid), findsOneWidget);
    expect(find.byType(MediaPoster), findsNWidgets(2));

    await tester.tap(find.text('Invented Film 2'));
    await tester.pumpAndSettle();
    final played = Uri.parse(pushed.last);
    expect(played.path, '/s/acc1:owner:aa11/player/m2');
    expect(played.queryParameters['fileId'], 'part-1');
  });

  testWidgets('a removed title comes back once it is played again', (
    tester,
  ) async {
    final source = FakeCapableSource()
      ..continueWatchingResult = [_inProgress(1), _inProgress(2)];
    await _pump(tester, source);
    Future<void> refresh(List<ItemSummary> items) async {
      source.continueWatchingResult = items;
      await ProviderScope.containerOf(
            tester.element(find.byType(ContinueWatchingScreen)),
          )
          .read(invalidatorProvider)
          .invalidate(SourceRules.watchedChanged(source.id));
      await tester.pumpAndSettle();
    }

    await _removeFirstCard(tester);
    expect(find.byType(MediaPoster), findsOneWidget);
    await refresh([_inProgress(2)]);

    await refresh([_inProgress(1), _inProgress(2)]);
    expect(find.byType(MediaPoster), findsNWidgets(2));
  });

  testWidgets('shows the listing of the source it is scoped to', (
    tester,
  ) async {
    final a = FakeCapableSource()..continueWatchingResult = [_inProgress(1)];
    final b = FakeCapableSource(id: otherSourceId)
      ..continueWatchingResult = [
        listingMovie(otherSourceId, 'b1', 'Other Resume Film'),
      ];
    await _pump(tester, b, others: [a]);

    expect(find.text('Other Resume Film'), findsOneWidget);
    expect(find.text('Invented Film 1'), findsNothing);
    expect(a.calls, isNot(contains('continueWatching()')));
  });

  testWidgets('renders the empty state when nothing is in progress', (
    tester,
  ) async {
    await _pump(tester, FakeCapableSource());

    expect(find.text('Nothing in progress.'), findsOneWidget);
  });

  testWidgets('draws a progress bar for a part-played item', (tester) async {
    await _pump(
      tester,
      FakeCapableSource()..continueWatchingResult = [_inProgress(1)],
    );

    expect(find.byType(ProgressOverlay), findsOneWidget);
  });

  testWidgets('draws no bar for an item already marked watched', (
    tester,
  ) async {
    await _pump(
      tester,
      FakeCapableSource()
        ..continueWatchingResult = [
          fakeMovie(1, watched: true, progress: 3600),
        ],
    );

    expect(find.byType(ProgressOverlay), findsNothing);
  });

  testWidgets('removing a card calls the source and takes it off the grid', (
    tester,
  ) async {
    final a = FakeCapableSource()
      ..continueWatchingResult = [_inProgress(1), _inProgress(2)];
    await _pump(tester, a);

    await _removeFirstCard(tester);

    expect(a.removed.map((r) => r.externalId), ['m1']);
    expect(find.text('Invented Film 1'), findsNothing);
    expect(find.text('Invented Film 2'), findsOneWidget);
  });

  testWidgets('a failed removal puts the card back', (tester) async {
    final a = FakeCapableSource()
      ..continueWatchingResult = [_inProgress(1), _inProgress(2)]
      ..removeError = StateError('refused');
    await _pump(tester, a);

    await _removeFirstCard(tester);

    expect(a.removed.map((r) => r.externalId), ['m1']);
    expect(find.text('Invented Film 1'), findsOneWidget);
    expect(find.text('Invented Film 2'), findsOneWidget);
    expect(
      find.text('Could not remove from Continue Watching'),
      findsOneWidget,
    );
  });

  ItemSummary episodeOf(ItemSummary base, String id, String title) =>
      ItemSummary(
        ref: ItemRef(
          sourceId: fakeSourceId,
          kind: ItemKind.episode,
          externalId: id,
        ),
        title: title,
        showRef: fakeShow.ref,
        userState: const UserState(progressSeconds: 60),
        durationSeconds: 1800,
      );

  testWidgets('removing an episode dismisses its show and hides its siblings', (
    tester,
  ) async {
    final a = FakeCapableSource()
      ..continueWatchingResult = [
        episodeOf(fakeMovie(1), 'e1', 'Invented Episode 1'),
        _inProgress(1),
        episodeOf(fakeMovie(1), 'e2', 'Invented Episode 2'),
      ];
    await _pump(tester, a);

    await _removeFirstCard(tester);

    expect(a.removed, [fakeShow.ref]);
    expect(find.text('Invented Episode 1'), findsNothing);
    expect(find.text('Invented Episode 2'), findsNothing);
    expect(find.text('Invented Film 1'), findsOneWidget);
  });

  testWidgets('a failed episode removal brings every sibling back', (
    tester,
  ) async {
    final a = FakeCapableSource()
      ..continueWatchingResult = [
        episodeOf(fakeMovie(1), 'e1', 'Invented Episode 1'),
        episodeOf(fakeMovie(1), 'e2', 'Invented Episode 2'),
      ]
      ..removeError = StateError('refused');
    await _pump(tester, a);

    await _removeFirstCard(tester);

    expect(find.text('Invented Episode 1'), findsOneWidget);
    expect(find.text('Invented Episode 2'), findsOneWidget);
  });

  testWidgets('an episode poster names its series and its place', (
    tester,
  ) async {
    await _pump(
      tester,
      FakeCapableSource()
        ..continueWatchingResult = [
          const ItemSummary(
            ref: ItemRef(
              sourceId: fakeSourceId,
              kind: ItemKind.episode,
              externalId: 'e3',
            ),
            title: 'Invented Episode 3',
            showTitle: 'Invented Series',
            subtitle: 'S1 · E3',
            userState: UserState(progressSeconds: 60),
            durationSeconds: 1800,
          ),
        ],
    );
    expect(find.text('Invented Series · S1 · E3'), findsOneWidget);
  });

  testWidgets('the menu offers details, and removal only where allowed', (
    tester,
  ) async {
    final a = FakeCapableSource()
      ..continueWatchingResult = [_inProgress(1)]
      ..removable = false;
    final pushed = await _pump(tester, a);

    await tester.longPress(find.byType(MediaPoster).first);
    await tester.pumpAndSettle();
    expect(find.text('Remove from Continue Watching'), findsNothing);

    await tester.tap(find.text('Movie details'));
    await tester.pumpAndSettle();
    expect(pushed.last, '/s/acc1:owner:aa11/movie/m1');
  });
}
