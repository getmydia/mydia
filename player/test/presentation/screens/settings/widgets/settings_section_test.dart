import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/theme/app_theme.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:player/core/theme/palette.dart';
import 'package:player/presentation/screens/settings/widgets/settings_idiom.dart';
import 'package:player/presentation/screens/settings/widgets/settings_row.dart';
import 'package:player/presentation/screens/settings/widgets/settings_section.dart';

Future<void> _pump(WidgetTester tester, Widget child) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(body: ListView(children: [child])),
    ),
  );
  await tester.pump();
}

Future<void> _pumpThemed(
  WidgetTester tester, {
  required bool liquid,
  required Widget child,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: AppTheme.build(Palettes.projectionBooth, liquid: liquid),
      home: Scaffold(body: ListView(children: [child])),
    ),
  );
  await tester.pump();
}

Future<void> _pumpApple(
  WidgetTester tester,
  Widget child, {
  SettingsIdiom idiom = SettingsIdiom.ios,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      home: SettingsIdiomScope(
        idiom: idiom,
        child: Scaffold(body: ListView(children: [child])),
      ),
    ),
  );
  await tester.pump();
}

void main() {
  _appleTests();
  testWidgets('SettingsSection renders its label above its card', (
    tester,
  ) async {
    await _pump(
      tester,
      SettingsSection(
        label: 'Playback',
        children: [
          SettingsRow.navigation(title: 'Default quality', onTap: () {}),
        ],
      ),
    );

    expect(find.text('Playback'), findsOneWidget);
    expect(find.byType(SettingsCard), findsOneWidget);

    final labelY = tester.getTopLeft(find.text('Playback')).dy;
    final cardY = tester.getTopLeft(find.byType(SettingsCard)).dy;
    expect(labelY, lessThan(cardY));
  });

  testWidgets('header is sentence styled', (tester) async {
    await _pump(
      tester,
      const SettingsSection(label: 'Playback', children: [SizedBox()]),
    );

    final style = tester.widget<Text>(find.text('Playback')).style;
    expect(style?.fontSize, 13);
    expect(style?.fontWeight, FontWeight.w600);
    expect(style?.letterSpacing ?? 0, 0);
  });

  testWidgets('footer renders under the card', (tester) async {
    await _pump(
      tester,
      const SettingsSection(
        label: 'Skipping',
        footer: 'When off, a skip button appears instead.',
        children: [SizedBox(height: 40)],
      ),
    );

    final footer = find.text('When off, a skip button appears instead.');
    expect(footer, findsOneWidget);
    expect(
      tester.getTopLeft(footer).dy,
      greaterThan(tester.getBottomLeft(find.byType(SettingsCard)).dy),
    );
  });

  testWidgets('no footer, no extra text', (tester) async {
    await _pump(
      tester,
      const SettingsSection(label: 'Skipping', children: [Text('Row')]),
    );

    expect(find.byType(Text), findsNWidgets(2));
  });

  testWidgets('card dividers are inset 16', (tester) async {
    await _pump(
      tester,
      const SettingsCard(
        children: [SizedBox(height: 40), SizedBox(height: 40)],
      ),
    );

    expect(tester.widget<Divider>(find.byType(Divider)).indent, 16);
  });

  testWidgets('header is 13/600 textSecondary without tracking in Frosted', (
    tester,
  ) async {
    await _pumpThemed(
      tester,
      liquid: false,
      child: const SettingsSection(label: 'Playback', children: [SizedBox()]),
    );

    final label = tester.widget<Text>(find.text('Playback'));
    expect(label.data, 'Playback');
    expect(label.style?.fontSize, 13);
    expect(label.style?.fontWeight, FontWeight.w600);
    expect(label.style?.letterSpacing ?? 0, 0);
    expect(label.style?.color, Palettes.projectionBooth.textSecondary);
  });

  testWidgets('header keeps textPrimary at 80% in Liquid', (tester) async {
    await _pumpThemed(
      tester,
      liquid: true,
      child: const SettingsSection(label: 'Playback', children: [SizedBox()]),
    );

    final label = tester.widget<Text>(find.text('Playback'));
    expect(label.style?.fontSize, 13);
    expect(label.style?.fontWeight, FontWeight.w600);
    expect(
      label.style?.color,
      Palettes.projectionBooth.textPrimary.withValues(alpha: 0.8),
    );
  });

  testWidgets(
    'SettingsCard draws a divider between rows but not after the last',
    (tester) async {
      await _pump(
        tester,
        SettingsCard(
          children: [
            SettingsRow.navigation(title: 'One', onTap: () {}),
            SettingsRow.navigation(title: 'Two', onTap: () {}),
            SettingsRow.navigation(title: 'Three', onTap: () {}),
          ],
        ),
      );

      expect(find.byType(Divider), findsNWidgets(2));
    },
  );

  testWidgets('SettingsCard uses the settings card radius', (tester) async {
    await _pump(tester, const SettingsCard(children: [SizedBox(height: 40)]));

    final clip = tester.widget<ClipRRect>(find.byType(ClipRRect).first);
    expect(
      clip.borderRadius,
      BorderRadius.circular(AppTheme.radiusSettingsCard),
    );
  });
}

void _appleTests() {
  group('SettingsSection apple idiom', () {
    testWidgets('Apple card has no faux glass', (tester) async {
      await _pumpApple(
        tester,
        const SettingsCard(children: [SizedBox(height: 40)]),
      );
      expect(find.byType(GlassSurface), findsNothing);
    });

    testWidgets('card fill, radius and border per idiom', (tester) async {
      for (final (idiom, radius, bordered) in [
        (SettingsIdiom.ios, 10.0, false),
        (SettingsIdiom.macos, 8.0, true),
      ]) {
        await _pumpApple(
          tester,
          const SettingsCard(children: [SizedBox(height: 40)]),
          idiom: idiom,
        );
        final palette = tester.element(find.byType(SettingsCard)).palette;
        final box = tester.widget<DecoratedBox>(
          find
              .descendant(
                of: find.byType(SettingsCard),
                matching: find.byType(DecoratedBox),
              )
              .first,
        );
        final d = box.decoration as BoxDecoration;
        expect(d.color, palette.surfaceVariant);
        expect(d.borderRadius, BorderRadius.circular(radius));
        if (bordered) {
          expect(d.border, Border.all(color: palette.border, width: 0.5));
        } else {
          expect(d.border, isNull);
        }
        final clip = tester.widget<ClipRRect>(find.byType(ClipRRect).first);
        expect(clip.borderRadius, BorderRadius.circular(radius));
      }
    });

    testWidgets('header and footer render as given', (tester) async {
      await _pumpApple(
        tester,
        const SettingsSection(
          label: 'Video quality',
          footer: 'A note.',
          children: [SizedBox(height: 40)],
        ),
      );
      expect(find.text('Video quality'), findsOneWidget);
      expect(find.text('VIDEO QUALITY'), findsNothing);
      final header = tester.widget<Text>(find.text('Video quality')).style!;
      expect(header.fontSize, 13);
      expect(header.fontWeight, FontWeight.w400);
      expect(header.fontFamily, kAppleSystemFont);
      final footer = tester.widget<Text>(find.text('A note.')).style!;
      expect(footer.fontSize, 13);
      expect(footer.fontFamily, kAppleSystemFont);
    });

    testWidgets('macOS header and footer', (tester) async {
      await _pumpApple(
        tester,
        const SettingsSection(
          label: 'Video quality',
          footer: 'A note.',
          children: [SizedBox(height: 40)],
        ),
        idiom: SettingsIdiom.macos,
      );
      final header = tester.widget<Text>(find.text('Video quality')).style!;
      expect(header.fontSize, 13);
      expect(header.fontWeight, FontWeight.w600);
      expect(
        header.color,
        tester.element(find.byType(SettingsCard)).palette.textPrimary,
      );
      expect(tester.widget<Text>(find.text('A note.')).style!.fontSize, 11);
    });

    testWidgets('divider under a tiled row is inset past the tile', (
      tester,
    ) async {
      await _pumpApple(
        tester,
        SettingsCard(
          children: [
            SettingsRow.navigation(
              title: 'One',
              icon: const SettingsTile(Icons.play_arrow, Color(0xFFFF453A)),
              onTap: () {},
            ),
            SettingsRow.navigation(title: 'Two', onTap: () {}),
            SettingsRow.navigation(title: 'Three', onTap: () {}),
          ],
        ),
      );
      final dividers = tester
          .widgetList<Divider>(find.byType(Divider))
          .toList();
      expect(dividers[0].indent, 57);
      expect(dividers[1].indent, 16);
      expect(dividers[0].height, 0.5);
      expect(dividers[0].thickness, 0.5);
    });

    testWidgets('macOS tiled divider inset is 44', (tester) async {
      await _pumpApple(
        tester,
        SettingsCard(
          children: [
            SettingsRow.navigation(
              title: 'One',
              icon: const SettingsTile(Icons.play_arrow, Color(0xFFFF453A)),
              onTap: () {},
            ),
            SettingsRow.navigation(title: 'Two', onTap: () {}),
          ],
        ),
        idiom: SettingsIdiom.macos,
      );
      expect(tester.widget<Divider>(find.byType(Divider)).indent, 44);
    });

    testWidgets('text a caller passes in reads in SF, only under Apple', (
      tester,
    ) async {
      String? fontOf(String text) => tester
          .widget<RichText>(
            find.descendant(
              of: find.text(text),
              matching: find.byType(RichText),
            ),
          )
          .text
          .style
          ?.fontFamily;
      const section = SettingsSection(
        label: 'Section',
        children: [SettingsRow.action(title: 'Row', trailing: Text('x'))],
      );

      await _pumpApple(tester, section);
      expect(fontOf('x'), kAppleSystemFont);

      await _pump(tester, section);
      expect(fontOf('x'), isNot(kAppleSystemFont));
    });
  });
}
