// Every menu in the player is drawn by `AppMenu`
// (lib/presentation/widgets/controls/app_menu.dart). Material's `showMenu`,
// `PopupMenuButton`, `PopupMenuItem`, `PopupMenuDivider` and `PopupMenuEntry` ignore the active
// material: they cannot take the Liquid glass surface, and they miss the
// focus and TV handling `AppMenu` provides. This keeps one from creeping back
// in by copy-paste. `popupMenuTheme` in app_theme.dart is not matched: it only
// styles popups that third-party widgets draw.

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

final RegExp _materialPopup = RegExp(
  r'\b(showMenu\s*[<(]|PopupMenu(Button|Item|Divider|Entry)\b)',
);

void main() {
  test('the regex flags Material popup calls and ignores the theme', () {
    expect(_materialPopup.hasMatch('PopupMenuButton<String>('), isTrue);
    expect(_materialPopup.hasMatch('showMenu<int>('), isTrue);
    expect(
      _materialPopup.hasMatch('class A extends PopupMenuEntry<String>'),
      isTrue,
    );
    expect(_materialPopup.hasMatch('showMenuButton: true'), isFalse);
    expect(
      _materialPopup.hasMatch('popupMenuTheme: PopupMenuThemeData('),
      isFalse,
    );
  });

  test('lib/ opens no Material popup menus', () {
    final offenders = <String>[];
    final files = Directory('lib').listSync(recursive: true).whereType<File>();
    for (final file in files.where((f) => f.path.endsWith('.dart'))) {
      final lines = file.readAsLinesSync();
      for (var i = 0; i < lines.length; i++) {
        final line = lines[i].trimLeft();
        // Doc and line comments may name the old widgets when explaining why
        // the replacement exists.
        if (line.startsWith('//')) continue;
        if (_materialPopup.hasMatch(line)) {
          offenders.add('${file.path}:${i + 1}: ${line.trim()}');
        }
      }
    }
    expect(
      offenders,
      isEmpty,
      reason:
          'Use AppMenu / AppMenuButton (widgets/controls/) instead:\n'
          '${offenders.join('\n')}',
    );
  });
}
