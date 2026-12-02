// Contract tests for the rail wrapper. Each test pumps the arrangement every
// real call site lives in: a vertically scrolling page with a horizontal rail
// inside it.
//
// The rule they pin: a vertical wheel over a rail scrolls the page. Home is
// almost nothing but rails, so a rail that claims the wheel leaves the page
// reachable only through the gaps between rows (and on the web, where a
// trackpad arrives as wheel events, not even a two-finger swipe gets
// through). Rails move with Shift+wheel, a horizontal wheel, or a drag.

import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/scroll/app_scroll_behavior.dart';
import 'package:player/presentation/widgets/rail_grab_cursor.dart';

const _railHeight = 120.0;
const _cardWidth = 100.0;

Widget _host() {
  return Directionality(
    textDirection: TextDirection.ltr,
    child: MediaQuery(
      data: const MediaQueryData(size: Size(400, 600)),
      child: ScrollConfiguration(
        behavior: const AppScrollBehavior(),
        child: Material(
          child: ListView(
            children: [
              SizedBox(
                height: _railHeight,
                child: RailGrabCursor(
                  child: ListView.builder(
                    scrollDirection: Axis.horizontal,
                    itemCount: 40,
                    itemBuilder: (context, i) =>
                        SizedBox(width: _cardWidth, child: Text('card $i')),
                  ),
                ),
              ),
              for (int i = 0; i < 10; i++)
                const SizedBox(height: 200, child: Text('spacer')),
            ],
          ),
        ),
      ),
    ),
  );
}

/// `skipOffstage: false` so a page scroll that carries the rail off screen
/// cannot turn into a `StateError` that looks like a behavior failure.
ScrollPosition _positionOn(WidgetTester tester, Axis axis) {
  return tester
      .stateList<ScrollableState>(find.byType(Scrollable, skipOffstage: false))
      .map((s) => s.position)
      .firstWhere((p) => p.axis == axis);
}

ScrollPosition _rail(WidgetTester tester) =>
    _positionOn(tester, Axis.horizontal);

ScrollPosition _page(WidgetTester tester) => _positionOn(tester, Axis.vertical);

Future<void> _wheelOverRail(WidgetTester tester, Offset delta) async {
  final pointer = TestPointer(1, PointerDeviceKind.mouse);
  final at = tester.getCenter(find.byType(RailGrabCursor));
  await tester.sendEventToBinding(pointer.hover(at));
  await tester.sendEventToBinding(pointer.scroll(delta));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('a vertical wheel over a rail scrolls the page', (tester) async {
    await tester.pumpWidget(_host());

    await _wheelOverRail(tester, const Offset(0, 120));

    expect(_page(tester).pixels, greaterThan(0));
    expect(
      _rail(tester).pixels,
      0,
      reason: 'a rail that claims the vertical wheel traps the page',
    );
  });

  testWidgets('a mostly vertical swipe with some drift scrolls the page', (
    tester,
  ) async {
    await tester.pumpWidget(_host());

    // A web trackpad swipe arrives as wheel events that rarely have a dx of
    // exactly zero. Left to Flutter, the rail claims any nonzero dx on its
    // own axis and the page never moves.
    await _wheelOverRail(tester, const Offset(3, 120));

    expect(_page(tester).pixels, greaterThan(0));
    expect(_rail(tester).pixels, 0);
  });

  testWidgets('a mostly horizontal swipe with some drift scrolls the rail', (
    tester,
  ) async {
    await tester.pumpWidget(_host());

    await _wheelOverRail(tester, const Offset(120, 3));

    expect(_rail(tester).pixels, greaterThan(0));
    expect(_page(tester).pixels, 0);
  });

  testWidgets('drift goes to the rail once the page cannot move', (
    tester,
  ) async {
    await tester.pumpWidget(_host());

    // Upward at the top: the page has nowhere to go, so the rail is not
    // starved of the sideways part of the gesture.
    await _wheelOverRail(tester, const Offset(30, -120));

    expect(_page(tester).pixels, 0);
    expect(_rail(tester).pixels, greaterThan(0));
  });

  testWidgets('Shift+wheel over a rail scrolls the rail', (tester) async {
    await tester.pumpWidget(_host());

    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await _wheelOverRail(tester, const Offset(0, 120));
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);

    expect(_rail(tester).pixels, greaterThan(0));
    expect(_page(tester).pixels, 0);
  });

  testWidgets('a horizontal wheel scrolls the rail', (tester) async {
    await tester.pumpWidget(_host());

    await _wheelOverRail(tester, const Offset(120, 0));

    expect(_rail(tester).pixels, greaterThan(0));
    expect(_page(tester).pixels, 0);
  });

  testWidgets('a mouse drag scrolls the rail', (tester) async {
    await tester.pumpWidget(_host());

    await tester.drag(
      find.byType(RailGrabCursor),
      const Offset(-200, 0),
      kind: PointerDeviceKind.mouse,
    );
    await tester.pumpAndSettle();

    expect(_rail(tester).pixels, greaterThan(0));
  });

  testWidgets('the rail shows a grab cursor', (tester) async {
    await tester.pumpWidget(_host());

    final gesture = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await gesture.addPointer(location: Offset.zero);
    addTearDown(gesture.removePointer);
    await tester.pump();

    await gesture.moveTo(tester.getCenter(find.byType(RailGrabCursor)));
    await tester.pump();

    expect(
      RendererBinding.instance.mouseTracker.debugDeviceActiveCursor(1),
      SystemMouseCursors.grab,
    );
  });
}
