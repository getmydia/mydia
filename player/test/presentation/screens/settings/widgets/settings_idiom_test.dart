import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/presentation/screens/settings/dialog/settings_dialog.dart';
import 'package:player/presentation/screens/settings/widgets/settings_idiom.dart';

void main() {
  test('resolve picks the Apple idioms only off TV', () {
    expect(
      SettingsIdiom.resolve(isIOS: true, isMacOS: false, isTv: false),
      SettingsIdiom.ios,
    );
    expect(
      SettingsIdiom.resolve(isIOS: false, isMacOS: true, isTv: false),
      SettingsIdiom.macos,
    );
    expect(
      SettingsIdiom.resolve(isIOS: false, isMacOS: false, isTv: false),
      SettingsIdiom.material,
    );
    expect(
      SettingsIdiom.resolve(isIOS: true, isMacOS: false, isTv: true),
      SettingsIdiom.material,
    );
  });

  test('isApple', () {
    expect(SettingsIdiom.ios.isApple, isTrue);
    expect(SettingsIdiom.macos.isApple, isTrue);
    expect(SettingsIdiom.material.isApple, isFalse);
  });

  testWidgets('of reads the scope, else the platform default', (tester) async {
    late SettingsIdiom scoped;
    late SettingsIdiom bare;
    await tester.pumpWidget(
      Builder(
        builder: (context) {
          bare = SettingsIdiom.of(context);
          return SettingsIdiomScope(
            idiom: SettingsIdiom.macos,
            child: Builder(
              builder: (context) {
                scoped = SettingsIdiom.of(context);
                return const SizedBox();
              },
            ),
          );
        },
      ),
    );
    expect(scoped, SettingsIdiom.macos);
    expect(bare, SettingsIdiom.material);
  });

  test('every category has a distinct-glyph tile', () {
    final glyphs = SettingsCategory.values.map((c) => c.tile.glyph).toSet();
    expect(glyphs.length, SettingsCategory.values.length);
    expect(
      SettingsCategory.playback.tile,
      const SettingsTile(CupertinoIcons.play_rectangle, Color(0xFFFF453A)),
    );
  });
}
