import 'package:cupertino_ui/cupertino_ui.dart' show CupertinoIcons;
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/screens/settings/dialog/settings_dialog.dart';
import 'package:player/presentation/screens/settings/dialog/settings_dialog_sidebar.dart';
import 'package:player/presentation/screens/settings/dialog/settings_panes.dart';
import 'package:player/presentation/screens/settings/widgets/settings_idiom.dart';

Widget _page(SettingsCategory c) => Builder(
  builder: (context) => SettingsPane(
    title: c.label(context.l10n),
    description: c.description(context.l10n),
    child: TextButton(
      key: Key('push-${c.name}'),
      onPressed: () => Navigator.of(context).push(
        MaterialPageRoute<void>(
          builder: (_) => SettingsPane(
            title: '${c.label(context.l10n)} detail',
            child: const SizedBox.shrink(),
          ),
        ),
      ),
      child: Text('root ${c.name}'),
    ),
  ),
);

Future<SettingsDialogController> _open(
  WidgetTester tester, {
  Size size = const Size(1280, 800),
  SettingsCategory initial = SettingsCategory.playback,
  SettingsIdiom idiom = SettingsIdiom.material,
}) async {
  // setSurfaceSize leaves MediaQuery at the default 800x600, so drive the
  // view itself.
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final controller = SettingsDialogController(initial);
  await tester.pumpWidget(
    MaterialApp(
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      builder: (context, child) =>
          SettingsIdiomScope(idiom: idiom, child: child!),
      home: Builder(
        builder: (context) => TextButton(
          onPressed: () => showDialog<void>(
            context: context,
            builder: (_) =>
                SettingsDialog(controller: controller, rootPage: _page),
          ),
          child: const Text('open'),
        ),
      ),
    ),
  );
  await tester.tap(find.text('open'));
  await tester.pumpAndSettle();
  return controller;
}

void main() {
  testWidgets('lists every category and shows the selected one', (
    tester,
  ) async {
    await _open(tester);
    for (final c in SettingsCategory.values) {
      expect(find.byKey(Key('settings-category-${c.name}')), findsOneWidget);
    }
    expect(find.text('root playback'), findsOneWidget);

    await tester.tap(find.byKey(const Key('settings-category-about')));
    await tester.pumpAndSettle();
    expect(find.text('root about'), findsOneWidget);
  });

  testWidgets('connections is the first sidebar category', (tester) async {
    await _open(tester);
    expect(SettingsCategory.values.first, SettingsCategory.connections);
    final items =
        SettingsCategory.values
            .map((c) => Key('settings-category-${c.name}'))
            .toList()
          ..sort(
            (a, b) => tester
                .getTopLeft(find.byKey(a))
                .dy
                .compareTo(tester.getTopLeft(find.byKey(b)).dy),
          );
    expect(items.first, const Key('settings-category-connections'));
    expect(find.text('Servers & devices'), findsWidgets);
    final icon = find.descendant(
      of: find.byKey(const Key('settings-category-connections')),
      matching: find.byIcon(Icons.hub_outlined),
    );
    expect(icon, findsOneWidget);
  });

  testWidgets('each category keeps its own stack', (tester) async {
    await _open(tester, initial: SettingsCategory.connections);
    await tester.tap(find.byKey(const Key('push-connections')));
    await tester.pumpAndSettle();
    expect(find.text('Servers & devices detail'), findsOneWidget);

    await tester.tap(find.byKey(const Key('settings-category-diagnostics')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('settings-category-connections')));
    await tester.pumpAndSettle();
    expect(find.text('Servers & devices detail'), findsOneWidget);
  });

  testWidgets('Esc pops the pane first, then closes', (tester) async {
    await _open(tester);
    await tester.tap(find.byKey(const Key('push-playback')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('settings-dialog-back')), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('root playback'), findsOneWidget);
    expect(find.byKey(const Key('settings-dialog')), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('settings-dialog')), findsNothing);
  });

  testWidgets('pane title is large with its description', (tester) async {
    await _open(tester);
    final title = tester.widget<Text>(
      find.descendant(
        of: find.byType(SettingsPane),
        matching: find.text('Playback'),
      ),
    );
    expect(title.style?.fontSize, 26);
    expect(title.style?.fontWeight, FontWeight.w700);
    expect(find.text('How titles play on this device.'), findsOneWidget);
  });

  testWidgets('close is a compact round button', (tester) async {
    await _open(tester);
    expect(
      tester.getSize(find.byKey(const Key('settings-dialog-close'))),
      const Size(30, 30),
    );
  });

  testWidgets('the close button closes', (tester) async {
    await _open(tester);
    await tester.tap(find.byKey(const Key('settings-dialog-close')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('settings-dialog')), findsNothing);
  });

  testWidgets('the controller retargets the open dialog', (tester) async {
    final controller = await _open(tester);
    controller.value = SettingsCategory.diagnostics;
    await tester.pumpAndSettle();
    expect(find.text('root diagnostics'), findsOneWidget);
  });

  testWidgets('sizes to 880x600 with room, fills a small window', (
    tester,
  ) async {
    await _open(tester);
    expect(
      tester.getSize(find.byKey(const Key('settings-dialog'))),
      const Size(880, 600),
    );
    await tester.tap(find.byKey(const Key('settings-dialog-close')));
    await tester.pumpAndSettle();

    await _open(tester, size: const Size(600, 400));
    expect(
      tester.getSize(find.byKey(const Key('settings-dialog'))),
      const Size(600, 400),
    );
    expect(
      find.byKey(const Key('settings-category-label-playback')),
      findsNothing,
      reason: 'the sidebar collapses to icons',
    );
  });

  group('macOS', () {
    testWidgets(
      'macOS dialog: selecting a category switches panes and Esc closes',
      (tester) async {
        await _open(tester, idiom: SettingsIdiom.macos);
        expect(find.text('root playback'), findsOneWidget);
        expect(
          find.descendant(
            of: find.byType(SettingsDialogSidebar),
            matching: find.byType(InkWell),
          ),
          findsNothing,
        );

        await tester.tap(find.byKey(const Key('settings-category-about')));
        await tester.pumpAndSettle();
        expect(find.text('root about'), findsOneWidget);

        await tester.tap(find.byKey(const Key('push-about')));
        await tester.pumpAndSettle();
        final back = find.byKey(const Key('settings-dialog-back'));
        expect(back, findsOneWidget);
        expect(
          find.descendant(
            of: back,
            matching: find.byIcon(CupertinoIcons.chevron_left),
          ),
          findsOneWidget,
        );
        await tester.tap(back);
        await tester.pumpAndSettle();
        expect(find.text('root about'), findsOneWidget);

        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(find.byKey(const Key('settings-dialog')), findsNothing);
      },
    );

    testWidgets('macOS pane: compact title, description and close', (
      tester,
    ) async {
      final semantics = tester.ensureSemantics();
      await _open(tester, idiom: SettingsIdiom.macos);
      final pane = find.byType(SettingsPane);
      final title = tester.widget<Text>(
        find.descendant(of: pane, matching: find.text('Playback')),
      );
      expect(title.style?.fontSize, 15);
      expect(title.style?.fontWeight, FontWeight.w600);
      expect(title.style?.fontFamily, kAppleSystemFont);
      final blurb = tester.widget<Text>(
        find.text('How titles play on this device.'),
      );
      final palette = tester.element(pane).palette;
      expect(blurb.style?.fontSize, 11);
      expect(blurb.style?.color, palette.textSecondary);
      // The title starts 20 in from the pane's edge.
      expect(
        tester.getTopLeft(find.text('Playback').last).dx -
            tester.getTopLeft(pane).dx,
        20,
      );

      final close = find.byKey(const Key('settings-dialog-close'));
      expect(tester.getSize(close), const Size(24, 24));
      expect(
        tester.getSize(find.byKey(const Key('settings-dialog-close-circle'))),
        const Size(14, 14),
      );
      expect(
        find.descendant(
          of: close,
          matching: find.byKey(const Key('settings-dialog-close-circle')),
        ),
        findsOneWidget,
      );
      // The Tooltip alone names the button, so the name is announced once.
      final closeSemantics = tester.getSemantics(
        find.descendant(of: close, matching: find.byType(GestureDetector)),
      );
      expect(closeSemantics.tooltip, 'Close');
      expect(closeSemantics.label, isEmpty);
      expect(closeSemantics.flagsCollection.isButton, isTrue);
      semantics.dispose();
      expect(
        find.descendant(of: close, matching: find.byIcon(CupertinoIcons.xmark)),
        findsOneWidget,
      );
      await tester.tap(close);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('settings-dialog')), findsNothing);
    });

    testWidgets('settingsBodyPadding is 20 on macOS, 40 otherwise', (
      tester,
    ) async {
      late EdgeInsets mac;
      late EdgeInsets material;
      await tester.pumpWidget(
        Column(
          children: [
            SettingsIdiomScope(
              idiom: SettingsIdiom.macos,
              child: Builder(
                builder: (context) {
                  mac = settingsBodyPadding(context);
                  return const SizedBox();
                },
              ),
            ),
            SettingsIdiomScope(
              idiom: SettingsIdiom.material,
              child: Builder(
                builder: (context) {
                  material = settingsBodyPadding(context);
                  return const SizedBox();
                },
              ),
            ),
          ],
        ),
      );
      expect(mac, const EdgeInsets.fromLTRB(20, 4, 20, 24));
      expect(material, const EdgeInsets.fromLTRB(40, 4, 40, 24));
    });
  });
}
