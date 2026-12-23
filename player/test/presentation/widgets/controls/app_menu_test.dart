import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/player/input_capabilities.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/colors.dart';
import 'package:player/core/theme/depth_tokens.dart';
import 'package:player/core/theme/glass_material.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/widgets/controls/app_menu.dart';
import 'package:player/presentation/widgets/controls/app_menu_panel.dart';
import 'package:player/presentation/widgets/glass_surface.dart';

final _palette = Palettes.projectionBooth;

const _entries = <AppMenuEntry<String>>[
  AppMenuItem(value: 'play', label: 'Play', icon: Icons.play_arrow_rounded),
  AppMenuDivider(),
  AppMenuItem(value: 'off', label: 'Off', enabled: false),
  AppMenuItem(value: 'remove', label: 'Remove', destructive: true),
];

/// The outcome of one [showAppMenu] call, filled when its future completes.
class _Result {
  bool done = false;
  String? value;
}

/// A page with one button that opens the menu under itself.
Widget _host(
  GlassMaterial material, {
  required _Result result,
  List<AppMenuEntry<String>> entries = _entries,
  FocusNode? opener,
  Alignment alignment = Alignment.center,
}) {
  return MaterialApp(
    theme: AppTheme.build(_palette, liquid: material == GlassMaterial.liquid),
    home: Scaffold(
      body: Align(
        alignment: alignment,
        child: Builder(
          builder: (context) => TextButton(
            key: const Key('opener'),
            focusNode: opener,
            onPressed: () {
              showAppMenu<String>(
                context,
                anchor: AppMenuAnchor.below(context),
                entries: entries,
              ).then((v) {
                result
                  ..done = true
                  ..value = v;
              });
            },
            child: const Text('Open'),
          ),
        ),
      ),
    ),
  );
}

Future<_Result> _open(
  WidgetTester tester,
  GlassMaterial material, {
  List<AppMenuEntry<String>> entries = _entries,
  FocusNode? opener,
}) async {
  final result = _Result();
  await tester.pumpWidget(
    _host(material, result: result, entries: entries, opener: opener),
  );
  await tester.tap(find.byKey(const Key('opener')));
  await tester.pumpAndSettle();
  return result;
}

Finder _row(String label) =>
    find.ancestor(of: find.text(label), matching: find.byType(AppMenuRow));

void main() {
  for (final m in GlassMaterial.values) {
    group(m.name, () {
      tearDown(() => InputCapabilities.debugTouchPrimaryOverride = null);

      testWidgets('pick resolves to value', (tester) async {
        final result = await _open(tester, m);
        expect(find.byKey(AppMenuKeys.panel), findsOneWidget);

        await tester.tap(find.text('Play'));
        // The frame that pops, the 90ms close, then one more frame for the
        // finished route to leave the overlay. No pumpAndSettle: a close
        // slower than 90ms would leave the panel up and fail here.
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 90));
        await tester.pump(const Duration(milliseconds: 16));
        expect(result.done, isTrue);
        expect(result.value, 'play');
        expect(find.byKey(AppMenuKeys.panel), findsNothing);
      });

      // The first frame of the open is drawn at scale 0.96; the corner at
      // the anchor must already sit where the settled panel's does.
      Future<(Rect, Rect)> openingAndSettled(
        WidgetTester tester,
        Alignment alignment,
      ) async {
        await tester.pumpWidget(
          _host(m, result: _Result(), alignment: alignment),
        );
        await tester.tap(find.byKey(const Key('opener')));
        await tester.pump();
        final opening = tester.getRect(find.byKey(AppMenuKeys.panel));
        await tester.pumpAndSettle();
        final settled = tester.getRect(find.byKey(AppMenuKeys.panel));
        expect(opening.width, lessThan(settled.width));
        return (opening, settled);
      }

      testWidgets('opening below grows from the top-left corner', (
        tester,
      ) async {
        final (opening, settled) = await openingAndSettled(
          tester,
          Alignment.center,
        );
        final opener = tester.getRect(find.byKey(const Key('opener')));
        expect(settled.topLeft, opener.bottomLeft);
        expect(opening.topLeft.dx, moreOrLessEquals(settled.topLeft.dx));
        expect(opening.topLeft.dy, moreOrLessEquals(settled.topLeft.dy));
      });

      testWidgets('flipped above grows from the bottom-left corner', (
        tester,
      ) async {
        final (opening, settled) = await openingAndSettled(
          tester,
          Alignment.bottomCenter,
        );
        final opener = tester.getRect(find.byKey(const Key('opener')));
        expect(settled.bottom, opener.top);
        expect(opening.bottomLeft.dx, moreOrLessEquals(settled.bottomLeft.dx));
        expect(opening.bottomLeft.dy, moreOrLessEquals(settled.bottomLeft.dy));
      });

      testWidgets('tap outside resolves null', (tester) async {
        final result = await _open(tester, m);
        await tester.tapAt(const Offset(5, 5));
        await tester.pumpAndSettle();
        expect(result.done, isTrue);
        expect(result.value, isNull);
        expect(find.byKey(AppMenuKeys.panel), findsNothing);
      });

      testWidgets('escape resolves null', (tester) async {
        final result = await _open(tester, m);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(result.done, isTrue);
        expect(result.value, isNull);
        expect(find.byKey(AppMenuKeys.panel), findsNothing);
      });

      testWidgets('system back closes menu only', (tester) async {
        final result = await _open(tester, m);
        await tester.binding.handlePopRoute();
        await tester.pumpAndSettle();
        expect(result.done, isTrue);
        expect(result.value, isNull);
        expect(find.byKey(AppMenuKeys.panel), findsNothing);
        expect(find.byKey(const Key('opener')), findsOneWidget);
      });

      testWidgets('arrow traversal skips divider and disabled', (tester) async {
        final result = await _open(tester, m);
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
        await tester.pumpAndSettle();
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        expect(result.done, isTrue);
        expect(result.value, 'remove');
      });

      testWidgets('focus returns to opener', (tester) async {
        final opener = FocusNode(debugLabel: 'opener');
        addTearDown(opener.dispose);
        final result = _Result();
        await tester.pumpWidget(_host(m, result: result, opener: opener));
        opener.requestFocus();
        await tester.pump();
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        expect(find.byKey(AppMenuKeys.panel), findsOneWidget);
        expect(opener.hasFocus, isFalse);

        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(result.done, isTrue);
        expect(opener.hasFocus, isTrue);
      });

      testWidgets('destructive row uses error colour', (tester) async {
        await _open(tester, m);
        final text = tester.widget<Text>(find.text('Remove'));
        expect(text.style?.color, AppColors.error);
      });

      testWidgets('checked row shows check', (tester) async {
        await _open(
          tester,
          m,
          entries: const [
            AppMenuItem(value: 'a', label: 'Alpha'),
            AppMenuItem(value: 'b', label: 'Bravo', checked: true),
          ],
        );
        expect(find.byKey(AppMenuKeys.check), findsOneWidget);
        expect(
          find.descendant(
            of: _row('Bravo'),
            matching: find.byKey(AppMenuKeys.check),
          ),
          findsOneWidget,
        );
      });

      testWidgets('no enabled items returns null without opening', (
        tester,
      ) async {
        final result = await _open(
          tester,
          m,
          entries: const [AppMenuDivider()],
        );
        expect(result.done, isTrue);
        expect(result.value, isNull);
        expect(find.byKey(AppMenuKeys.panel), findsNothing);
      });

      testWidgets('surface: glass only under Liquid, one chrome shadow', (
        tester,
      ) async {
        await _open(tester, m);
        // The panel key sits inside the surface, so look the glass up
        // from the route, not from the key.
        final glass = find.byType(MydiaGlassSurface);
        if (m == GlassMaterial.liquid) {
          expect(glass, findsOneWidget);
          expect(
            tester.widget<MydiaGlassSurface>(glass).shadows,
            DepthTokens.chrome,
          );
          // No second shadow painted by a wrapper around the glass.
          final shadowedBox = find.ancestor(
            of: glass,
            matching: find.byWidgetPredicate(
              (w) =>
                  w is DecoratedBox &&
                  w.decoration is BoxDecoration &&
                  ((w.decoration as BoxDecoration).boxShadow?.isNotEmpty ??
                      false),
            ),
          );
          expect(shadowedBox, findsNothing);
        } else {
          expect(glass, findsNothing);
          expect(
            find.byWidgetPredicate(
              (w) => w is Material && w.color == _palette.surfaceHigh,
            ),
            findsOneWidget,
          );
        }
      });

      testWidgets('focused row exposes focusable and focused semantics', (
        tester,
      ) async {
        final handle = tester.ensureSemantics();
        await _open(tester, m);
        // The first enabled row takes focus when the menu opens.
        expect(
          tester.getSemantics(_row('Play')),
          isSemantics(isButton: true, isFocusable: true, isFocused: true),
        );
        expect(
          tester.getSemantics(_row('Remove')),
          isSemantics(isButton: true, isFocusable: true, isFocused: false),
        );
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
        await tester.pump();
        expect(
          tester.getSemantics(_row('Remove')),
          isSemantics(isButton: true, isFocusable: true, isFocused: true),
        );
        handle.dispose();
      });

      testWidgets('row height is 36 with a pointer', (tester) async {
        InputCapabilities.debugTouchPrimaryOverride = false;
        await _open(tester, m);
        expect(tester.getSize(_row('Play')).height, 36);
      });

      testWidgets('row height is 44 under touch', (tester) async {
        InputCapabilities.debugTouchPrimaryOverride = true;
        await _open(tester, m);
        expect(tester.getSize(_row('Play')).height, 44);
      });
    });
  }
}
