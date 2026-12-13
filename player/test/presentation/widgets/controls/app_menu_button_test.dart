import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/glass_material.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/widgets/controls/app_menu.dart';
import 'package:player/presentation/widgets/controls/app_menu_button.dart';

Widget _app(Widget body, {GlassMaterial material = GlassMaterial.frosted}) =>
    MaterialApp(
      theme: AppTheme.build(
        Palettes.projectionBooth,
        liquid: material == GlassMaterial.liquid,
      ),
      home: Scaffold(body: Center(child: body)),
    );

List<AppMenuEntry<String>> _entries(BuildContext _) => const [
  AppMenuItem(value: 'edit', label: 'Edit'),
  AppMenuItem(value: 'remove', label: 'Remove', destructive: true),
];

void main() {
  testWidgets('tooltip defaults to the Material show-menu label', (
    tester,
  ) async {
    await tester.pumpWidget(
      _app(AppMenuButton<String>(entries: _entries, onSelected: (_) {})),
    );
    expect(
      tester.widget<IconButton>(find.byType(IconButton)).tooltip,
      'Show menu',
    );
    await tester.pumpWidget(
      _app(
        AppMenuButton<String>(
          entries: _entries,
          onSelected: (_) {},
          child: const Text('Trigger'),
        ),
      ),
    );
    expect(tester.widget<Tooltip>(find.byType(Tooltip)).message, 'Show menu');
  });

  testWidgets('onCanceled fires on Escape and outside tap, not on a pick', (
    tester,
  ) async {
    final picked = <String>[];
    var canceled = 0;
    await tester.pumpWidget(
      _app(
        AppMenuButton<String>(
          entries: _entries,
          onSelected: picked.add,
          onCanceled: () => canceled++,
        ),
      ),
    );
    await tester.tap(find.byType(IconButton));
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(canceled, 1);
    expect(picked, isEmpty);

    await tester.tap(find.byType(IconButton));
    await tester.pumpAndSettle();
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
    expect(canceled, 2);
    expect(picked, isEmpty);

    await tester.tap(find.byType(IconButton));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Edit'));
    await tester.pumpAndSettle();
    expect(picked, ['edit']);
    expect(canceled, 2);
  });

  testWidgets('opens and selects', (tester) async {
    final picked = <String>[];
    await tester.pumpWidget(
      _app(AppMenuButton<String>(entries: _entries, onSelected: picked.add)),
    );
    await tester.tap(find.byType(IconButton));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Edit'));
    await tester.pumpAndSettle();
    expect(picked, ['edit']);
    expect(find.byKey(AppMenuKeys.panel), findsNothing);
  });

  testWidgets('dismissing does not call onSelected', (tester) async {
    final picked = <String>[];
    await tester.pumpWidget(
      _app(AppMenuButton<String>(entries: _entries, onSelected: picked.add)),
    );
    await tester.tap(find.byType(IconButton));
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(picked, isEmpty);
  });

  testWidgets('entries are built once per open', (tester) async {
    var builds = 0;
    await tester.pumpWidget(
      _app(
        AppMenuButton<String>(
          entries: (c) {
            builds++;
            return _entries(c);
          },
          onSelected: (_) {},
        ),
      ),
    );
    expect(builds, 0);
    for (var i = 1; i <= 2; i++) {
      await tester.tap(find.byType(IconButton));
      await tester.pumpAndSettle();
      expect(builds, i);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
    }
  });

  testWidgets('disabled does not open', (tester) async {
    await tester.pumpWidget(
      _app(
        AppMenuButton<String>(
          entries: _entries,
          onSelected: (_) {},
          enabled: false,
        ),
      ),
    );
    await tester.tap(find.byType(IconButton), warnIfMissed: false);
    await tester.pumpAndSettle();
    expect(find.byKey(AppMenuKeys.panel), findsNothing);
  });

  testWidgets('child mode opens from the child', (tester) async {
    final picked = <String>[];
    await tester.pumpWidget(
      _app(
        AppMenuButton<String>(
          entries: _entries,
          onSelected: picked.add,
          child: const Text('Sort'),
        ),
      ),
    );
    expect(find.byType(IconButton), findsNothing);
    await tester.tap(find.text('Sort'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove'));
    await tester.pumpAndSettle();
    expect(picked, ['remove']);
  });

  testWidgets('menu opens below the button', (tester) async {
    await tester.pumpWidget(
      _app(AppMenuButton<String>(entries: _entries, onSelected: (_) {})),
    );
    final button = tester.getRect(find.byType(IconButton));
    await tester.tap(find.byType(IconButton));
    await tester.pumpAndSettle();
    final panel = tester.getRect(find.byKey(AppMenuKeys.panel));
    expect(panel.top, button.bottom);
  });

  testWidgets('style and iconSize reach the IconButton', (tester) async {
    await tester.pumpWidget(
      _app(
        AppMenuButton<String>(
          entries: _entries,
          onSelected: (_) {},
          iconSize: 30,
          style: IconButton.styleFrom(
            fixedSize: const Size(44, 44),
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          ),
        ),
      ),
    );
    expect(tester.getSize(find.byType(IconButton)).height, 44);
    final btn = tester.widget<IconButton>(find.byType(IconButton));
    expect(btn.iconSize, 30);
  });

  testWidgets('single focus stop', (tester) async {
    final a = FocusNode(debugLabel: 'a');
    final b = FocusNode(debugLabel: 'b');
    addTearDown(a.dispose);
    addTearDown(b.dispose);
    await tester.pumpWidget(
      _app(
        Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            AppMenuButton<String>(
              entries: _entries,
              onSelected: (_) {},
              focusNode: a,
            ),
            AppMenuButton<String>(
              entries: _entries,
              onSelected: (_) {},
              focusNode: b,
            ),
          ],
        ),
      ),
    );
    a.requestFocus();
    await tester.pump();
    expect(a.hasPrimaryFocus, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(b.hasPrimaryFocus, isTrue);
  });

  for (final m in GlassMaterial.values) {
    for (final key in [
      LogicalKeyboardKey.enter,
      LogicalKeyboardKey.select,
      LogicalKeyboardKey.space,
    ]) {
      testWidgets('${m.name} ${key.keyLabel} opens, Escape returns focus', (
        tester,
      ) async {
        final node = FocusNode();
        addTearDown(node.dispose);
        await tester.pumpWidget(
          _app(
            material: m,
            AppMenuButton<String>(
              entries: _entries,
              onSelected: (_) {},
              focusNode: node,
            ),
          ),
        );
        node.requestFocus();
        await tester.pump();
        await tester.sendKeyEvent(key);
        await tester.pumpAndSettle();
        expect(find.byKey(AppMenuKeys.panel), findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(find.byKey(AppMenuKeys.panel), findsNothing);
        expect(node.hasPrimaryFocus, isTrue);
      });
    }

    testWidgets('${m.name} child mode opens with Enter', (tester) async {
      final node = FocusNode();
      addTearDown(node.dispose);
      await tester.pumpWidget(
        _app(
          material: m,
          AppMenuButton<String>(
            entries: _entries,
            onSelected: (_) {},
            focusNode: node,
            child: const Padding(
              padding: EdgeInsets.all(8),
              child: Text('Sort'),
            ),
          ),
        ),
      );
      node.requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(find.byKey(AppMenuKeys.panel), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(node.hasPrimaryFocus, isTrue);
    });
  }
}
