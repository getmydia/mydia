import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/presentation/widgets/load_more_listener.dart';

void main() {
  testWidgets('looks again for another list of the same length', (
    tester,
  ) async {
    var calls = 0;
    Widget list(Object revision) => MaterialApp(
      home: LoadMoreListener(
        revision: revision,
        onLoadMore: () => calls++,
        child: ListView(children: const [SizedBox(height: 10)]),
      ),
    );

    await tester.pumpWidget(list('a'));
    await tester.pump();
    final laidOut = calls;
    expect(laidOut, greaterThan(0));

    await tester.pumpWidget(list('a'));
    await tester.pump();
    expect(calls, laidOut, reason: 'a failed load is not repeated');

    await tester.pumpWidget(list('b'));
    await tester.pump();
    expect(calls, greaterThan(laidOut));
  });
}
