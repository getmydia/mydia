// HorizontalRail remembers its place: entering a rail vertically lands on the
// card that last had focus in it, whatever the other rail's scroll position,
// and a rail whose items are reordered returns to the same item by id.
//
// Two real HorizontalRails stacked in a column under the policy the shell's
// content region installs (RegionTraversalPolicy routing every move through
// FocusMemory.requestFocus). Each card is a bare `Focus` labelled with its item
// id, so `focused()` reads the id back.
//
// Requires --dart-define=MYDIA_FORCE_TV=true.

import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/focus/focus_memory.dart';
import 'package:player/core/focus/region_traversal_policy.dart';
import 'package:player/core/player/input_capabilities.dart';
import 'package:player/presentation/widgets/horizontal_rail.dart';

const double _cardWidth = 220;
const double _railHeight = 300;

List<String> _ids(String rail, [int count = 14]) => [
  for (var i = 0; i < count; i++) '$rail-$i',
];

void main() {
  final skipReason = InputCapabilities.directionalPrimary
      ? false
      : 'requires --dart-define=MYDIA_FORCE_TV=true to force '
            'InputCapabilities.directionalPrimary; CI runs it in the '
            '"Run television-tier tests" step.';

  String focused() => FocusManager.instance.primaryFocus?.debugLabel ?? '';

  FocusNode nodeFor(String id) => FocusManager.instance.rootScope.descendants
      .singleWhere((n) => n.debugLabel == id);

  Future<void> press(WidgetTester tester, LogicalKeyboardKey key) async {
    await tester.sendKeyEvent(key);
    await tester.pumpAndSettle();
  }

  Future<void> focus(WidgetTester tester, String id) async {
    nodeFor(id).requestFocus();
    await tester.pumpAndSettle();
    expect(focused(), id);
  }

  /// The rail keyed [key]'s own scroll position; HorizontalRail owns its
  /// controller, so the test reaches it through the Scrollable it builds.
  ScrollPosition railPosition(WidgetTester tester, Key key) => tester
      .state<ScrollableState>(
        find.descendant(of: find.byKey(key), matching: find.byType(Scrollable)),
      )
      .position;

  group('HorizontalRail focus memory (requires MYDIA_FORCE_TV=true)', () {
    Widget rail(
      String name,
      List<String> ids, {
      bool withIds = true,
      bool keyed = false,
    }) {
      return HorizontalRail(
        key: ValueKey('rail-$name'),
        itemCount: ids.length,
        height: _railHeight,
        leftFadeKey: ValueKey('$name-left-fade'),
        rightFadeKey: ValueKey('$name-right-fade'),
        itemId: withIds ? (i) => ids[i] : null,
        itemBuilder: (context, i) => Focus(
          key: keyed ? ValueKey('card-${ids[i]}') : null,
          debugLabel: ids[i],
          child: const SizedBox(width: _cardWidth, height: _railHeight),
        ),
      );
    }

    Future<void> pumpRails(
      WidgetTester tester, {
      required List<String> a,
      required List<String> b,
      bool withIds = true,
      bool keyed = false,
    }) async {
      tester.view.physicalSize = const Size(1920, 1080);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: FocusTraversalGroup(
              policy: RegionTraversalPolicy(
                requestFocusCallback: FocusMemory.requestFocus,
              ),
              child: FocusScope(
                child: Column(
                  children: [
                    rail('a', a, withIds: withIds, keyed: keyed),
                    rail('b', b, withIds: withIds, keyed: keyed),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
    }

    testWidgets(
      'down then up returns to the card that left, after the other rail '
      'was scrolled to its end',
      (tester) async {
        // No itemId: the rail falls back to the index, which is still enough
        // to remember a place in a list that did not change.
        await pumpRails(tester, a: _ids('a'), b: _ids('b'), withIds: false);
        await focus(tester, 'a-5');

        final b = railPosition(tester, const ValueKey('rail-b'));
        b.jumpTo(b.maxScrollExtent);
        await tester.pumpAndSettle();

        await press(tester, LogicalKeyboardKey.arrowDown);
        expect(focused(), startsWith('b-'));
        // One card along rail B, off the card DOWN chose from a-5, so UP by
        // geometry alone would now land on a-6 (without this press it lands
        // on a-5 with or without the rail's memory). Flutter's
        // own up/down history is not what this rules out; it never replays
        // across two rails, because `popOrInvalidate` in focus_traversal.dart
        // drops the history when the remembered node and the focused one sit
        // in different Scrollables.
        await press(tester, LogicalKeyboardKey.arrowRight);
        expect(focused(), startsWith('b-'));

        await press(tester, LogicalKeyboardKey.arrowUp);
        expect(focused(), 'a-5');
      },
    );

    testWidgets('a reordered rail returns to the remembered item by id', (
      tester,
    ) async {
      await pumpRails(tester, a: _ids('a'), b: _ids('b'));
      await focus(tester, 'a-5');
      await press(tester, LogicalKeyboardKey.arrowDown);
      expect(focused(), startsWith('b-'));

      // a-5 moves to the front, the way Continue Watching reorders.
      final reordered = _ids('a')..remove('a-5');
      reordered.insert(0, 'a-5');
      await pumpRails(tester, a: reordered, b: _ids('b'));
      await press(tester, LogicalKeyboardKey.arrowRight);
      expect(focused(), startsWith('b-'));

      await press(tester, LogicalKeyboardKey.arrowUp);
      expect(focused(), 'a-5');
    });

    testWidgets('a keyed card keeps focus when the rail reorders around it', (
      tester,
    ) async {
      // The app's cards carry their item's key (Continue Watching's
      // `home-continue-...`), so a slot handed to another item replaces
      // the card, and its focus node with it, unless the slot itself
      // follows the item.
      await pumpRails(tester, a: _ids('a'), b: _ids('b'), keyed: true);
      await focus(tester, 'a-5');

      // Back from playing a-5, Continue Watching moves it to the front.
      final reordered = _ids('a')..remove('a-5');
      reordered.insert(0, 'a-5');
      await pumpRails(tester, a: reordered, b: _ids('b'), keyed: true);

      expect(focused(), 'a-5');
    });

    testWidgets('a hovering mouse shows no arrows on the television tier', (
      tester,
    ) async {
      await pumpRails(tester, a: _ids('a'), b: _ids('b'));
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      await mouse.moveTo(
        tester.getCenter(find.byKey(const ValueKey('rail-a'))),
      );
      await tester.pumpAndSettle();

      expect(find.byKey(HorizontalRail.nextArrowKey), findsNothing);
      expect(find.byKey(HorizontalRail.previousArrowKey), findsNothing);
    });
  }, skip: skipReason);
}
