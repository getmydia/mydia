import 'package:flutter/gestures.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/widgets/horizontal_rail.dart';

const _leftKey = ValueKey('test-rail-left-fade');
const _rightKey = ValueKey('test-rail-right-fade');

Future<void> _pump(WidgetTester tester, int itemCount) async {
  await tester.pumpWidget(
    MaterialApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      home: Scaffold(
        body: HorizontalRail(
          itemCount: itemCount,
          height: 120,
          leftFadeKey: _leftKey,
          rightFadeKey: _rightKey,
          itemBuilder: (context, index) => SizedBox(
            key: ValueKey('item-$index'),
            width: 200,
            height: 100,
            child: Text('Item $index'),
          ),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('renders nothing when there are no items', (tester) async {
    await _pump(tester, 0);

    expect(find.byKey(const ValueKey('item-0')), findsNothing);
    expect(find.byKey(_leftKey), findsNothing);
    expect(find.byKey(_rightKey), findsNothing);
  });

  testWidgets('builds one child per item', (tester) async {
    await _pump(tester, 3);

    expect(find.byKey(const ValueKey('item-0')), findsOneWidget);
    expect(find.byKey(const ValueKey('item-1')), findsOneWidget);
    expect(find.byKey(const ValueKey('item-2')), findsOneWidget);
  });

  testWidgets('shows only the right fade before scrolling', (tester) async {
    await _pump(tester, 12);

    expect(find.byKey(_rightKey), findsOneWidget);
    expect(find.byKey(_leftKey), findsNothing);
  });

  testWidgets('shows the left fade once scrolled away from the start', (
    tester,
  ) async {
    await _pump(tester, 12);

    await tester.drag(find.byType(ListView), const Offset(-400, 0));
    await tester.pumpAndSettle();

    expect(find.byKey(_leftKey), findsOneWidget);
  });

  group('hover arrows', () {
    ScrollPosition rail(WidgetTester tester) =>
        tester.state<ScrollableState>(find.byType(Scrollable)).position;

    Future<void> hover(WidgetTester tester) async {
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      await mouse.moveTo(tester.getCenter(find.byType(HorizontalRail)));
      await tester.pumpAndSettle();
    }

    testWidgets('stay hidden until a mouse hovers the rail', (tester) async {
      await _pump(tester, 12);

      expect(find.byKey(HorizontalRail.previousArrowKey), findsNothing);
      expect(find.byKey(HorizontalRail.nextArrowKey), findsNothing);
    });

    testWidgets('show only the way the rail can still go', (tester) async {
      await _pump(tester, 12);
      await hover(tester);

      expect(find.byKey(HorizontalRail.previousArrowKey), findsNothing);
      expect(find.byKey(HorizontalRail.nextArrowKey), findsOneWidget);
    });

    testWidgets('do not show on a rail that fits', (tester) async {
      await _pump(tester, 2);
      await hover(tester);

      expect(find.byKey(HorizontalRail.previousArrowKey), findsNothing);
      expect(find.byKey(HorizontalRail.nextArrowKey), findsNothing);
    });

    testWidgets('next pages the rail forward and previous pages it back', (
      tester,
    ) async {
      await _pump(tester, 12);
      await hover(tester);

      await tester.tap(find.byKey(HorizontalRail.nextArrowKey));
      await tester.pumpAndSettle();

      final viewport = rail(tester).viewportDimension;
      expect(rail(tester).pixels, closeTo(viewport * 0.8, 1));
      expect(find.byKey(HorizontalRail.previousArrowKey), findsOneWidget);

      await tester.tap(find.byKey(HorizontalRail.previousArrowKey));
      await tester.pumpAndSettle();

      expect(rail(tester).pixels, 0);
      expect(find.byKey(HorizontalRail.previousArrowKey), findsNothing);
    });

    testWidgets('hide again when the mouse leaves', (tester) async {
      await _pump(tester, 12);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      await mouse.moveTo(tester.getCenter(find.byType(HorizontalRail)));
      await tester.pumpAndSettle();
      expect(find.byKey(HorizontalRail.nextArrowKey), findsOneWidget);

      await mouse.moveTo(const Offset(5, 590));
      await tester.pumpAndSettle();

      expect(find.byKey(HorizontalRail.nextArrowKey), findsNothing);
    });
  });
}
