// U8 — ambient backdrop tint + hover-follow (plan R5, R9).
//
// Hovering a poster publishes its artwork as a backdrop override on top of the
// screen default; moving off reverts to the default (R9). Real-blur chrome over
// that backdrop tints with it for free (R5) — asserted structurally elsewhere
// (U3 sidebar BackdropFilter). Here we verify the controller's default/hover
// layering and that the poster widgets drive it on hover.

import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/theme/depth_tokens.dart';
import 'package:player/presentation/widgets/ambient_backdrop_provider.dart';
import 'package:player/presentation/widgets/media_card.dart';

import '../../test_utils/mock_network_images.dart';
import '../../test_utils/poster_contract.dart';

const _settle = AmbientBackdropController.hoverSettle;

/// The shell always watches the controller; without a listener the autoDispose
/// provider drops the hover, and its settle timer, between writes.
ProviderContainer _watchedContainer() {
  final container = ProviderContainer();
  addTearDown(container.dispose);
  container.listen(ambientBackdropControllerProvider, (_, _) {});
  return container;
}

void main() {
  group('AmbientBackdropController default/hover layering (R9)', () {
    testWidgets('hover overrides the screen default; clearHover reverts', (
      tester,
    ) async {
      final container = _watchedContainer();
      final notifier = container.read(
        ambientBackdropControllerProvider.notifier,
      );

      notifier.setDefault(const BackdropSource(imageUrl: 'd', id: 'd'));
      expect(container.read(ambientBackdropControllerProvider).id, 'd');

      notifier.setHover(const BackdropSource(imageUrl: 'h', id: 'h'));
      await tester.pump(_settle);
      expect(container.read(ambientBackdropControllerProvider).id, 'h');

      // Updating the default while hovering keeps the hover override visible...
      notifier.setDefault(const BackdropSource(imageUrl: 'd2', id: 'd2'));
      expect(container.read(ambientBackdropControllerProvider).id, 'h');

      // ...and clearing the hover reveals the latest default.
      notifier.clearHover();
      await tester.pump(_settle);
      expect(container.read(ambientBackdropControllerProvider).id, 'd2');
    });

    testWidgets('clearHover with no hover set is a no-op', (tester) async {
      final container = _watchedContainer();
      final notifier = container.read(
        ambientBackdropControllerProvider.notifier,
      );

      notifier.setDefault(const BackdropSource(imageUrl: 'd', id: 'd'));
      notifier.clearHover();
      await tester.pump(_settle);
      expect(container.read(ambientBackdropControllerProvider).id, 'd');
    });

    testWidgets('clearHoverIf clears the override when it still matches', (
      tester,
    ) async {
      final container = _watchedContainer();
      final notifier = container.read(
        ambientBackdropControllerProvider.notifier,
      );

      const a = BackdropSource(imageUrl: 'a', id: 'a');
      notifier.setHover(a);
      await tester.pump(_settle);
      expect(container.read(ambientBackdropControllerProvider), a);

      notifier.clearHoverIf(a);
      await tester.pump(_settle);
      expect(
        container.read(ambientBackdropControllerProvider),
        BackdropSource.none,
      );
    });

    testWidgets('clearHoverIf leaves a newer, different override untouched '
        '(regression: scroll-recycling race)', (tester) async {
      // A poster unmounting while hovered defers its clear to a post-frame
      // callback (PosterFrame.dispose). During a scroll under a stationary
      // cursor, a different poster can already have published its own hover
      // override by the time that deferred clear runs. A bare clearHover()
      // would wipe the fresh override and strand the backdrop on the default
      // while a poster is visibly hovered — the same staleness bug this
      // whole file exists to fix, polarity reversed. clearHoverIf is the
      // guard against that: it must only clear the override it was asked to
      // clear, not whatever happens to be there now.
      final container = _watchedContainer();
      final notifier = container.read(
        ambientBackdropControllerProvider.notifier,
      );

      const posterA = BackdropSource(imageUrl: 'a', id: 'a');
      const posterB = BackdropSource(imageUrl: 'b', id: 'b');

      // Poster A is hovered...
      notifier.setHover(posterA);
      // ...scrolls out of the cached area and is disposed while still
      // hovered (onExit never fired — that's the bug), so its clear targets
      // posterA specifically...
      //
      // ...but before that deferred clear runs, poster B scrolls in under
      // the same stationary cursor and fires its own onEnter.
      notifier.setHover(posterB);

      // A's late clear arrives. It must not touch B's override.
      notifier.clearHoverIf(posterA);
      await tester.pump(_settle);

      expect(container.read(ambientBackdropControllerProvider), posterB);
    });

    testWidgets('posters passing under a resting pointer never show', (
      tester,
    ) async {
      final container = _watchedContainer();
      final notifier = container.read(
        ambientBackdropControllerProvider.notifier,
      );
      notifier.setDefault(const BackdropSource(imageUrl: 'd', id: 'd'));
      final shown = <String?>[];
      container.listen(
        ambientBackdropControllerProvider,
        (_, next) => shown.add(next.id),
      );

      for (var i = 0; i < 5; i++) {
        notifier.setHover(BackdropSource(imageUrl: '$i', id: '$i'));
        await tester.pump(_settle ~/ 2);
        notifier.clearHover();
        await tester.pump(_settle ~/ 2);
      }
      expect(shown, isEmpty);

      // The scroll stops on one of them.
      notifier.setHover(const BackdropSource(imageUrl: 'rest', id: 'rest'));
      await tester.pump(_settle);
      expect(shown, ['rest']);
    });

    testWidgets('crossing to the next poster skips the default', (
      tester,
    ) async {
      final container = _watchedContainer();
      final notifier = container.read(
        ambientBackdropControllerProvider.notifier,
      );
      notifier.setHover(const BackdropSource(imageUrl: 'a', id: 'a'));
      await tester.pump(_settle);
      final shown = <String?>[];
      container.listen(
        ambientBackdropControllerProvider,
        (_, next) => shown.add(next.id),
      );

      notifier.clearHover();
      await tester.pump(_settle ~/ 2);
      notifier.setHover(const BackdropSource(imageUrl: 'b', id: 'b'));
      await tester.pump(_settle);
      expect(shown, ['b']);
    });
  });

  group('poster hover drives the backdrop (R5/R9)', () {
    testWidgets('hovering a card publishes its artwork; off-hover reverts', (
      tester,
    ) async {
      await mockNetworkImages(() async {
        final container = ProviderContainer();
        addTearDown(container.dispose);
        // The shell always watches this provider; keep it alive here so the
        // autoDispose controller doesn't drop the hover state between writes.
        container.listen(ambientBackdropControllerProvider, (_, _) {});

        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: const MaterialApp(
              home: Scaffold(
                // MediaCard's Column is MainAxisSize.max, so an unbounded host
                // stretches it to the full viewport while the poster occupies
                // only the top ~195px, putting getCenter in dead space. Hover is
                // scoped to the poster itself, so the host must be bounded.
                body: Center(
                  child: SizedBox(
                    width: 130,
                    height: 260,
                    child: MediaCard(
                      title: 'Movie',
                      posterUrl: 'https://example.com/p.jpg',
                      action: MediaCardAction.open,
                    ),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pump();

        final gesture = await tester.createGesture(
          kind: PointerDeviceKind.mouse,
        );
        await gesture.addPointer(location: Offset.zero);
        addTearDown(gesture.removePointer);

        // Hover enters the card.
        await gesture.moveTo(tester.getCenter(find.byType(MediaCard)));
        await tester.pumpAndSettle();
        expect(
          container.read(ambientBackdropControllerProvider).imageUrl,
          'https://example.com/p.jpg',
        );

        // Move off the card -> revert to the screen default (none).
        await gesture.moveTo(const Offset(-100, -100));
        await tester.pumpAndSettle();
        expect(
          container.read(ambientBackdropControllerProvider),
          BackdropSource.none,
        );
      });
    });

    testWidgets('a card with no artwork leaves the backdrop at the default', (
      tester,
    ) async {
      final container = ProviderContainer();
      addTearDown(container.dispose);
      container.listen(ambientBackdropControllerProvider, (_, _) {});

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const MaterialApp(
            home: Scaffold(
              body: Center(
                child: SizedBox(
                  width: 130,
                  height: 260,
                  child: MediaCard(
                    title: 'No Art',
                    action: MediaCardAction.open,
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pump();

      final gesture = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await gesture.addPointer(location: Offset.zero);
      addTearDown(gesture.removePointer);
      await gesture.moveTo(tester.getCenter(find.byType(MediaCard)));
      await tester.pumpAndSettle();

      // A card with no artwork publishes nothing whether or not the gesture
      // actually landed on the poster, so that alone can't prove hit-testing
      // still works. Assert the hover landed — the shadow deepened to the
      // hover token — before trusting the negative below.
      expect(shadowDecoration(tester).boxShadow, DepthTokens.posterHover);

      // No artwork -> no override -> backdrop stays on the calm default.
      expect(
        container.read(ambientBackdropControllerProvider),
        BackdropSource.none,
      );
    });
  });

  group('default updates are not masked by a matching hover (regression)', () {
    testWidgets('a published default is recorded even when it equals the '
        'active hover; clearHover then settles on it', (tester) async {
      final container = ProviderContainer();
      addTearDown(container.dispose);
      container.listen(ambientBackdropControllerProvider, (_, _) {});
      final notifier = container.read(
        ambientBackdropControllerProvider.notifier,
      );

      const art = BackdropSource(imageUrl: 'u', id: 'a');

      // Hover the same artwork the screen is about to publish as its default.
      notifier.setHover(art);
      await tester.pump(_settle);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const MaterialApp(home: _DefaultPublisher(art)),
        ),
      );
      // Let the post-frame publish run.
      await tester.pump();
      await tester.pump();

      // The default was recorded despite equaling the active hover...
      expect(notifier.defaultSource, art);
      // ...so clearing the hover settles on it, not a stale fallback.
      notifier.clearHover();
      await tester.pump(_settle);
      expect(container.read(ambientBackdropControllerProvider), art);
    });
  });
}

/// Publishes a fixed source as the screen default from `build`, like a real
/// browse screen.
class _DefaultPublisher extends ConsumerWidget {
  final BackdropSource source;

  const _DefaultPublisher(this.source);

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    publishBackdropSource(ref, source);
    return const SizedBox.shrink();
  }
}
