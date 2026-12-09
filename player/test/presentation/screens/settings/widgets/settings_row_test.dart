import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoIcons, CupertinoSwitch;
import 'package:material_ui/material_ui.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/widgets/controls/app_switch.dart';
import 'package:player/presentation/widgets/focus_highlight.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/presentation/screens/settings/widgets/settings_idiom.dart';
import 'package:player/presentation/screens/settings/widgets/settings_row.dart';

Future<void> _pump(WidgetTester tester, Widget row) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(body: ListView(children: [row])),
    ),
  );
  await tester.pump();
}

/// The focus node FocusHighlight owns for [title]'s row. Asked from the ring,
/// which sits directly under the detector's Focus, so the lookup does not land
/// on the InkWell's own (non-focusable) node.
FocusNode _node(WidgetTester tester, String title) {
  final ring = find.ancestor(
    of: find.text(title),
    matching: find.byKey(FocusHighlight.ringKey),
  );
  return Focus.of(tester.element(ring.first));
}

void main() {
  _focusTests();
  _appleTests();
  group('SettingsRow.navigation', () {
    testWidgets('shows its title, subtitle, and chevron', (tester) async {
      await _pump(
        tester,
        SettingsRow.navigation(
          title: 'Default quality',
          subtitle: 'Used when a title has no saved preference',
          onTap: () {},
        ),
      );

      expect(find.text('Default quality'), findsOneWidget);
      expect(
        find.text('Used when a title has no saved preference'),
        findsOneWidget,
      );
      expect(find.byIcon(Icons.chevron_right), findsOneWidget);
    });

    testWidgets('draws a status dot before the subtitle when given a colour', (
      tester,
    ) async {
      await _pump(
        tester,
        SettingsRow.navigation(
          title: 'Connection details',
          subtitle: 'Connected through a relay',
          subtitleDotColor: const Color(0xFFE8722C),
          onTap: () {},
        ),
      );

      final dot = tester.widget<Container>(
        find.byKey(const Key('settings-row-status-dot')),
      );
      final decoration = dot.decoration as BoxDecoration;

      expect(decoration.color, const Color(0xFFE8722C));
      expect(find.text('Connected through a relay'), findsOneWidget);
    });

    testWidgets('draws no dot when no colour is given', (tester) async {
      await _pump(
        tester,
        SettingsRow.navigation(
          title: 'Connection details',
          subtitle: 'Connected through a relay',
          onTap: () {},
        ),
      );

      expect(find.byKey(const Key('settings-row-status-dot')), findsNothing);
    });

    testWidgets('draws no dot when there is no subtitle to sit beside', (
      tester,
    ) async {
      await _pump(
        tester,
        SettingsRow.navigation(
          title: 'Connection details',
          subtitleDotColor: const Color(0xFFE8722C),
          onTap: () {},
        ),
      );

      expect(find.byKey(const Key('settings-row-status-dot')), findsNothing);
    });

    testWidgets('a null onTap dims the row', (tester) async {
      await _pump(
        tester,
        const SettingsRow.navigation(title: 'Default quality', onTap: null),
      );

      final opacity = tester.widget<Opacity>(
        find
            .descendant(
              of: find.byType(SettingsRow),
              matching: find.byType(Opacity),
            )
            .first,
      );
      expect(opacity.opacity, lessThan(1.0));
    });

    testWidgets('calls onTap when tapped', (tester) async {
      var taps = 0;
      await _pump(
        tester,
        SettingsRow.navigation(title: 'Paired devices', onTap: () => taps++),
      );

      await tester.tap(find.text('Paired devices'));
      await tester.pump();

      expect(taps, 1);
    });
  });

  group('SettingsRow restyle', () {
    testWidgets('rows are at least 52 tall', (tester) async {
      for (final row in <Widget>[
        SettingsRow.navigation(title: 'Nav', onTap: () {}),
        SettingsRow.toggle(title: 'Tog', value: false, onChanged: (_) {}),
        SettingsRow.action(title: 'Act', onTap: () {}),
      ]) {
        await _pump(tester, row);
        expect(
          tester.getSize(find.byType(SettingsRow)).height,
          greaterThanOrEqualTo(52),
        );
      }
    });
  });

  group('SettingsRow switch adaptivity', () {
    // The Material idiom's switch under an iOS target platform. The idiom
    // follows the target platform, so it is pinned here, or iOS would draw
    // the Apple row instead.
    Future<void> pumpOn(WidgetTester tester, {required bool liquid}) async {
      await tester.pumpWidget(
        MaterialApp(
          theme: AppTheme.build(Palettes.oledBlack, liquid: liquid),
          home: SettingsIdiomScope(
            idiom: SettingsIdiom.material,
            child: Scaffold(
              body: ListView(
                children: [
                  SettingsRow.toggle(
                    title: 'Tog',
                    value: true,
                    onChanged: (_) {},
                  ),
                ],
              ),
            ),
          ),
        ),
      );
      await tester.pump();
    }

    testWidgets('Liquid asks for the adaptive (Cupertino on iOS) switch', (
      tester,
    ) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      addTearDown(() => debugDefaultTargetPlatformOverride = null);
      await pumpOn(tester, liquid: true);
      expect(tester.widget<AppSwitch>(find.byType(AppSwitch)).adaptive, isTrue);
      expect(find.byType(Switch), findsOneWidget);
    });

    testWidgets('Frosted on iOS keeps the custom switch', (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      addTearDown(() => debugDefaultTargetPlatformOverride = null);
      await pumpOn(tester, liquid: false);
      expect(find.byType(Switch), findsNothing);
      expect(find.byKey(AppSwitch.trackKey), findsOneWidget);
    });
  });

  group('SettingsRow switch size', () {
    testWidgets('the switch lays out 40x24 and a title-only toggle is 52', (
      tester,
    ) async {
      await _pump(
        tester,
        SettingsRow.toggle(title: 'Tog', value: false, onChanged: (_) {}),
      );
      expect(
        tester.getSize(find.byKey(const Key('settings-row-switch-box'))),
        const Size(40, 24),
      );
      expect(tester.getSize(find.byType(SettingsRow)).height, 52);
    });

    testWidgets('a long select value is ellipsized within 200', (tester) async {
      await _pump(
        tester,
        SettingsRow.select(
          title: 'Default quality',
          value: 'A very long value ' * 10,
          onTap: () {},
        ),
      );
      expect(tester.takeException(), isNull);
      expect(
        tester
            .getSize(find.byKey(const Key('settings-row-select-value')))
            .width,
        lessThanOrEqualTo(200),
      );
    });
  });

  group('SettingsRow.select', () {
    testWidgets('the value is 30 tall and grows with large text', (
      tester,
    ) async {
      Size valueSize() =>
          tester.getSize(find.byKey(const Key('settings-row-select-value')));
      final row = SettingsRow.select(
        title: 'Default quality',
        value: 'Auto',
        onTap: () {},
      );

      await _pump(tester, row);
      expect(valueSize().height, 30);

      await tester.pumpWidget(
        MaterialApp(
          home: MediaQuery(
            data: const MediaQueryData(textScaler: TextScaler.linear(3)),
            child: Scaffold(body: ListView(children: [row])),
          ),
        ),
      );
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(valueSize().height, greaterThan(30));
    });

    testWidgets('a null value draws no value button', (tester) async {
      await _pump(
        tester,
        const SettingsRow.select(
          title: 'Default quality',
          value: null,
          onTap: null,
        ),
      );
      expect(find.byKey(const Key('settings-row-select-value')), findsNothing);
      expect(find.byIcon(Icons.expand_more), findsNothing);
    });

    testWidgets('shows value and chevron-down', (tester) async {
      await _pump(
        tester,
        SettingsRow.select(
          title: 'Default quality',
          value: 'Auto',
          onTap: () {},
        ),
      );
      expect(find.text('Auto'), findsOneWidget);
      expect(find.byIcon(Icons.expand_more), findsOneWidget);
      expect(find.byIcon(Icons.chevron_right), findsNothing);
      expect(
        find.byKey(const Key('settings-row-select-value')),
        findsOneWidget,
      );
    });

    testWidgets('activates by tap and by Enter', (tester) async {
      var taps = 0;
      await _pump(
        tester,
        SettingsRow.select(
          title: 'Default quality',
          value: 'Auto',
          onTap: () => taps++,
        ),
      );
      await tester.tap(find.text('Default quality'));
      await tester.pump();
      _node(tester, 'Default quality').requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(taps, 2);
    });

    testWidgets('value button is not a second focus stop', (tester) async {
      await _pump(
        tester,
        SettingsRow.select(
          title: 'Default quality',
          value: 'Auto',
          onTap: () {},
        ),
      );
      final scope = FocusScope.of(
        tester.element(find.byKey(const Key('settings-row-select-value'))),
      );
      final stops = scope.traversalDescendants.where((n) => n.canRequestFocus);
      expect(stops.length, 1);
      expect(
        stops.single,
        _node(tester, 'Default quality'),
        reason: 'the only stop is the row itself',
      );
    });

    testWidgets('null onTap dims select', (tester) async {
      await _pump(
        tester,
        const SettingsRow.select(
          title: 'Default quality',
          value: 'Auto',
          onTap: null,
        ),
      );
      final opacity = tester.widget<Opacity>(
        find
            .descendant(
              of: find.byType(SettingsRow),
              matching: find.byType(Opacity),
            )
            .first,
      );
      expect(opacity.opacity, 0.45);
    });
  });

  group('SettingsRow.toggle', () {
    testWidgets('reports its value and reports changes', (tester) async {
      bool? received;
      await _pump(
        tester,
        SettingsRow.toggle(
          title: 'Skip intros and credits',
          value: false,
          onChanged: (next) => received = next,
        ),
      );

      expect(tester.widget<AppSwitch>(find.byType(AppSwitch)).value, isFalse);

      await tester.tap(find.byType(AppSwitch));
      await tester.pump();

      expect(received, isTrue);
    });

    testWidgets('a null onChanged disables the switch', (tester) async {
      await _pump(
        tester,
        const SettingsRow.toggle(
          title: 'Skip intros and credits',
          value: false,
          onChanged: null,
        ),
      );

      expect(
        tester.widget<AppSwitch>(find.byType(AppSwitch)).onChanged,
        isNull,
      );
    });
  });

  group('SettingsRow.action', () {
    testWidgets('renders a trailing widget instead of a chevron', (
      tester,
    ) async {
      await _pump(
        tester,
        SettingsRow.action(
          title: 'Check for updates',
          trailing: const Text('Check now'),
          onTap: () {},
        ),
      );

      expect(find.text('Check now'), findsOneWidget);
      expect(find.byIcon(Icons.chevron_right), findsNothing);
    });

    testWidgets('a danger row tints its title with the error colour', (
      tester,
    ) async {
      await _pump(
        tester,
        SettingsRow.action(title: 'Sign out', danger: true, onTap: () {}),
      );

      final context = tester.element(find.text('Sign out'));
      final title = tester.widget<Text>(find.text('Sign out'));

      expect(title.style?.color, Theme.of(context).colorScheme.error);
    });

    testWidgets('a null onTap makes the row inert but not dimmed', (
      tester,
    ) async {
      // Diagnostics is built almost entirely from informational action rows.
      // Dimming those would make a healthy screen look broken, which is why
      // `.action` and `.navigation` treat a null onTap differently.
      await _pump(
        tester,
        const SettingsRow.action(title: 'Check for updates', onTap: null),
      );

      final inkWell = tester.widget<InkWell>(find.byType(InkWell));
      expect(inkWell.onTap, isNull);

      final opacity = tester.widget<Opacity>(
        find
            .descendant(
              of: find.byType(SettingsRow),
              matching: find.byType(Opacity),
            )
            .first,
      );
      expect(opacity.opacity, 1.0);
    });
  });
}

void _focusTests() {
  group('SettingsRow focus', () {
    testWidgets('Enter on a navigation row calls onTap', (tester) async {
      var taps = 0;
      await _pump(
        tester,
        SettingsRow.navigation(title: 'Default quality', onTap: () => taps++),
      );
      _node(tester, 'Default quality').requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyEvent(LogicalKeyboardKey.select);
      expect(taps, 2);
    });

    testWidgets('a navigation row with null onTap is not focusable', (
      tester,
    ) async {
      await _pump(
        tester,
        const SettingsRow.navigation(title: 'Default quality', onTap: null),
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(_node(tester, 'Default quality').hasFocus, isFalse);
    });

    testWidgets('key activation flips a toggle row', (tester) async {
      bool? received;
      await _pump(
        tester,
        SettingsRow.toggle(
          title: 'Skip intros',
          value: false,
          onChanged: (v) => received = v,
        ),
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(received, isTrue);
    });

    testWidgets('the Switch is not a separate traversal stop', (tester) async {
      await _pump(
        tester,
        Column(
          children: [
            SettingsRow.toggle(title: 'First', value: false, onChanged: (_) {}),
            SettingsRow.navigation(title: 'Second', onTap: () {}),
          ],
        ),
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      final first = FocusManager.instance.primaryFocus;
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      final second = FocusManager.instance.primaryFocus;
      expect(second, isNot(first));
      expect(
        find.descendant(
          of: find.ancestor(
            of: find.text('Second'),
            matching: find.byType(FocusHighlight),
          ),
          matching: find.text('Second'),
        ),
        findsOneWidget,
      );
      expect(_node(tester, 'Second').hasPrimaryFocus, isTrue);
    });

    testWidgets('a disabled toggle row is not focusable', (tester) async {
      await _pump(
        tester,
        const SettingsRow.toggle(
          title: 'Skip intros',
          value: false,
          onChanged: null,
        ),
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(_node(tester, 'Skip intros').hasFocus, isFalse);
    });
  });
}

Future<void> _pumpApple(
  WidgetTester tester,
  Widget row, {
  SettingsIdiom idiom = SettingsIdiom.ios,
  double textScale = 1,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: MediaQuery(
        data: MediaQueryData(textScaler: TextScaler.linear(textScale)),
        child: SettingsIdiomScope(
          idiom: idiom,
          child: Scaffold(body: ListView(children: [row])),
        ),
      ),
    ),
  );
  await tester.pump();
}

/// ColoredBoxes under the row painting the palette's pressed fill.
Finder _pressFill(WidgetTester tester) {
  final fill = tester.element(find.byType(SettingsRow)).palette.surfaceHigh;
  return find.descendant(
    of: find.byType(SettingsRow),
    matching: find.byWidgetPredicate((w) => w is ColoredBox && w.color == fill),
  );
}

void _appleTests() {
  group('SettingsRow apple idiom', () {
    testWidgets('no ink under Apple', (tester) async {
      for (final row in <Widget>[
        SettingsRow.navigation(title: 'Nav', onTap: () {}),
        SettingsRow.select(title: 'Sel', value: 'Auto', onTap: () {}),
        SettingsRow.action(title: 'Act', onTap: () {}),
      ]) {
        await _pumpApple(tester, row);
        expect(find.byType(InkWell), findsNothing);
      }
    });

    testWidgets('toggle draws a CupertinoSwitch and the row flips it', (
      tester,
    ) async {
      final received = <bool>[];
      await _pumpApple(
        tester,
        SettingsRow.toggle(
          title: 'Skip intros',
          value: false,
          onChanged: received.add,
        ),
      );
      expect(find.byType(CupertinoSwitch), findsOneWidget);
      // AppSwitch in its cupertino mode: no Frosted track, no Material switch.
      expect(
        tester.widget<AppSwitch>(find.byType(AppSwitch)).cupertino,
        isTrue,
      );
      expect(find.byKey(AppSwitch.trackKey), findsNothing);
      expect(find.byType(Switch), findsNothing);
      expect(
        tester.getSize(find.byKey(const Key('settings-row-switch-box'))),
        const Size(51, 31),
      );

      await tester.tap(find.byType(CupertinoSwitch));
      await tester.pumpAndSettle();
      expect(received, [true]);

      _node(tester, 'Skip intros').requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(received, [true, true]);
    });

    testWidgets('macOS toggle is the small switch in a scaled box', (
      tester,
    ) async {
      await _pumpApple(
        tester,
        SettingsRow.toggle(title: 'Tog', value: true, onChanged: (_) {}),
        idiom: SettingsIdiom.macos,
      );
      final box = tester.getSize(
        find.byKey(const Key('settings-row-switch-box')),
      );
      expect(box.width, closeTo(51 * 0.8, 0.01));
      expect(box.height, closeTo(31 * 0.8, 0.01));
      expect(
        find.descendant(
          of: find.byKey(const Key('settings-row-switch-box')),
          matching: find.byType(Transform),
        ),
        findsOneWidget,
      );
    });

    testWidgets('navigation and select still call onTap', (tester) async {
      var taps = 0;
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', onTap: () => taps++),
      );
      await tester.tap(find.text('Nav'));
      await tester.pump();
      expect(taps, 1);

      await _pumpApple(
        tester,
        SettingsRow.select(title: 'Sel', value: 'Auto', onTap: () => taps++),
      );
      await tester.tap(find.text('Auto'));
      await tester.pump();
      expect(taps, 2);
    });

    testWidgets('tile only on navigation with icon, never under material', (
      tester,
    ) async {
      final row = SettingsRow.navigation(
        title: 'Playback',
        icon: const SettingsTile(Icons.play_arrow, Color(0xFFFF453A)),
        onTap: () {},
      );
      expect(row.icon, isNotNull);
      expect(const SettingsRow.action(title: 'A').icon, isNull);

      await _pumpApple(tester, row);
      expect(find.byKey(const ValueKey('settings-tile')), findsOneWidget);
      expect(
        tester.getSize(find.byKey(const ValueKey('settings-tile'))),
        const Size(29, 29),
      );

      await _pumpApple(tester, row, idiom: SettingsIdiom.macos);
      expect(
        tester.getSize(find.byKey(const ValueKey('settings-tile'))),
        const Size(20, 20),
      );

      await _pumpApple(tester, row, idiom: SettingsIdiom.material);
      expect(find.byKey(const ValueKey('settings-tile')), findsNothing);
    });

    testWidgets('iOS navigation uses chevron_forward and SF text', (
      tester,
    ) async {
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', subtitle: 'Sub', onTap: () {}),
      );
      expect(find.byIcon(CupertinoIcons.chevron_forward), findsOneWidget);
      expect(find.byIcon(Icons.chevron_right), findsNothing);
      final title = tester.widget<Text>(find.text('Nav')).style!;
      expect(title.fontFamily, kAppleSystemFont);
      expect(title.fontSize, 17);
      final sub = tester.widget<Text>(find.text('Sub')).style!;
      expect(sub.fontFamily, kAppleSystemFont);
      expect(sub.fontSize, 15);

      // The spec's 44 is a minimum; the rendered height depends on the font's
      // line height, so assert the floor rather than an exact value.
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', onTap: () {}),
      );
      expect(
        tester.getSize(find.byType(SettingsRow)).height,
        greaterThanOrEqualTo(44),
      );
    });

    testWidgets('macOS navigation uses chevron_right and 13px text', (
      tester,
    ) async {
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', onTap: () {}),
        idiom: SettingsIdiom.macos,
      );
      expect(find.byIcon(CupertinoIcons.chevron_right), findsOneWidget);
      expect(tester.widget<Text>(find.text('Nav')).style!.fontSize, 13);
      final height = tester.getSize(find.byType(SettingsRow)).height;
      expect(height, greaterThanOrEqualTo(36));
      expect(height, lessThan(44), reason: 'macOS rows are denser than iOS');
    });

    testWidgets('iOS select shows value and chevron_forward, no expand_more', (
      tester,
    ) async {
      await _pumpApple(
        tester,
        SettingsRow.select(title: 'Sel', value: 'Auto', onTap: () {}),
      );
      expect(find.text('Auto'), findsOneWidget);
      expect(find.byIcon(CupertinoIcons.chevron_forward), findsOneWidget);
      expect(find.byIcon(Icons.expand_more), findsNothing);
      expect(
        find.byKey(const Key('settings-row-select-value')),
        findsOneWidget,
      );
      expect(tester.widget<Text>(find.text('Auto')).style!.fontSize, 15);
    });

    testWidgets('macOS select shows the popup chevrons', (tester) async {
      await _pumpApple(
        tester,
        SettingsRow.select(title: 'Sel', value: 'Auto', onTap: () {}),
        idiom: SettingsIdiom.macos,
      );
      expect(
        find.byIcon(CupertinoIcons.chevron_up_chevron_down),
        findsOneWidget,
      );
      expect(find.byIcon(Icons.expand_more), findsNothing);
      expect(
        find.byKey(const Key('settings-row-select-value')),
        findsOneWidget,
      );
      expect(tester.widget<Text>(find.text('Auto')).style!.fontSize, 13);
    });

    testWidgets('select value is not a second focus stop', (tester) async {
      await _pumpApple(
        tester,
        SettingsRow.select(title: 'Sel', value: 'Auto', onTap: () {}),
        idiom: SettingsIdiom.macos,
      );
      final scope = FocusScope.of(
        tester.element(find.byKey(const Key('settings-row-select-value'))),
      );
      final stops = scope.traversalDescendants.where((n) => n.canRequestFocus);
      expect(stops.single, _node(tester, 'Sel'));
    });

    testWidgets('a danger row keeps the error colour', (tester) async {
      await _pumpApple(
        tester,
        SettingsRow.action(title: 'Sign out', danger: true, onTap: () {}),
      );
      final context = tester.element(find.text('Sign out'));
      expect(
        tester.widget<Text>(find.text('Sign out')).style?.color,
        Theme.of(context).colorScheme.error,
      );
    });

    testWidgets('disabled rows dim and draw no press fill', (tester) async {
      await _pumpApple(
        tester,
        const SettingsRow.navigation(title: 'Nav', onTap: null),
      );
      final opacity = tester.widget<Opacity>(
        find
            .descendant(
              of: find.byType(SettingsRow),
              matching: find.byType(Opacity),
            )
            .first,
      );
      expect(opacity.opacity, 0.45);

      final gesture = await tester.startGesture(
        tester.getCenter(find.text('Nav')),
      );
      // Past the press delay, when an enabled row would show its fill.
      await tester.pump(kPressTimeout);
      expect(_pressFill(tester), findsNothing);
      await gesture.up();
    });

    testWidgets('press highlights an enabled row', (tester) async {
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', onTap: () {}),
      );
      expect(_pressFill(tester), findsNothing);
      final gesture = await tester.startGesture(
        tester.getCenter(find.text('Nav')),
      );
      await tester.pump(kPressTimeout);
      expect(_pressFill(tester), findsOneWidget);
      await gesture.up();
      await tester.pump();
      expect(_pressFill(tester), findsNothing);
    });

    testWidgets('Tab focuses an Apple row and Enter activates it', (
      tester,
    ) async {
      var taps = 0;
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', onTap: () => taps++),
        idiom: SettingsIdiom.macos,
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(_node(tester, 'Nav').hasPrimaryFocus, isTrue);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(taps, 1);
    });

    testWidgets('text scale 2.0 grows the row instead of clipping', (
      tester,
    ) async {
      await _pumpApple(
        tester,
        SettingsRow.select(
          title: 'Default quality',
          subtitle: 'Used when a title has no saved preference',
          value: 'A very long value ' * 10,
          onTap: () {},
        ),
        textScale: 2,
      );
      expect(tester.takeException(), isNull);
      expect(tester.getSize(find.byType(SettingsRow)).height, greaterThan(44));
      expect(
        tester
            .getSize(find.byKey(const Key('settings-row-select-value')))
            .width,
        lessThanOrEqualTo(200),
      );
    });

    testWidgets('dragging a row into a scroll draws no press fill', (
      tester,
    ) async {
      await tester.pumpWidget(
        MaterialApp(
          home: SettingsIdiomScope(
            idiom: SettingsIdiom.ios,
            child: Scaffold(
              body: ListView(
                children: [
                  for (var i = 0; i < 30; i++)
                    SettingsRow.navigation(title: 'Row $i', onTap: () {}),
                ],
              ),
            ),
          ),
        ),
      );
      final fill = tester.element(find.byType(ListView)).palette.surfaceHigh;
      final pressed = find.byWidgetPredicate(
        (w) => w is ColoredBox && w.color == fill,
      );

      final gesture = await tester.startGesture(
        tester.getCenter(find.text('Row 2')),
      );
      await gesture.moveBy(const Offset(0, -(kTouchSlop + 20)));
      await tester.pump(kPressTimeout);
      await tester.pump(const Duration(milliseconds: 300));
      expect(pressed, findsNothing);
      await gesture.up();
      await tester.pumpAndSettle();
      expect(pressed, findsNothing);

      // Held long enough to light, then dragged: the scroll cancels the tap.
      final held = await tester.startGesture(
        tester.getCenter(find.text('Row 4')),
      );
      await tester.pump(kPressTimeout);
      expect(pressed, findsOneWidget);
      await held.moveBy(const Offset(0, -(kTouchSlop + 20)));
      await tester.pump();
      expect(pressed, findsNothing);
      await held.up();
      await tester.pumpAndSettle();
    });

    testWidgets('a secondary click does not light the row', (tester) async {
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', onTap: () {}),
      );
      final gesture = await tester.startGesture(
        tester.getCenter(find.text('Nav')),
        kind: PointerDeviceKind.mouse,
        buttons: kSecondaryMouseButton,
      );
      await tester.pump(kPressTimeout);
      expect(_pressFill(tester), findsNothing);
      await gesture.up();
    });

    testWidgets('navigation and select rows expose a tap action', (
      tester,
    ) async {
      final handle = tester.ensureSemantics();
      await _pumpApple(
        tester,
        SettingsRow.navigation(title: 'Nav', onTap: () {}),
      );
      expect(
        tester.getSemantics(find.text('Nav')),
        isSemantics(hasTapAction: true),
      );
      await _pumpApple(
        tester,
        SettingsRow.select(title: 'Sel', value: 'Auto', onTap: () {}),
      );
      expect(
        tester.getSemantics(find.text('Sel')),
        isSemantics(hasTapAction: true),
      );
      handle.dispose();
    });
  });
}
