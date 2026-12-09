/// Which look the settings screens draw: Apple's on iOS and macOS, the
/// existing Material look everywhere else (Android, Linux, Windows, web, TV).
library;

import 'package:material_ui/material_ui.dart';

import '../../../../core/player/input_capabilities.dart';
import '../../../../core/player/platform_features.dart';

/// CoreText's system font name, which renders SF on iOS and macOS.
const kAppleSystemFont = '.AppleSystemUIFont';

enum SettingsIdiom {
  material,
  ios,
  macos;

  bool get isApple => this != material;

  /// The nearest [SettingsIdiomScope]'s idiom, else [platformDefault].
  static SettingsIdiom of(BuildContext context) {
    final scope = context
        .dependOnInheritedWidgetOfExactType<SettingsIdiomScope>();
    return scope?.idiom ?? platformDefault;
  }

  static SettingsIdiom get platformDefault => resolve(
    isIOS: PlatformFeatures.isIOS,
    isMacOS: PlatformFeatures.isMacOS,
    isTv: InputCapabilities.directionalPrimary,
  );

  @visibleForTesting
  static SettingsIdiom resolve({
    required bool isIOS,
    required bool isMacOS,
    required bool isTv,
  }) {
    if (isTv) return material;
    if (isIOS) return ios;
    if (isMacOS) return macos;
    return material;
  }
}

class SettingsIdiomScope extends InheritedWidget {
  const SettingsIdiomScope({
    super.key,
    required this.idiom,
    required super.child,
  });

  final SettingsIdiom idiom;

  @override
  bool updateShouldNotify(SettingsIdiomScope oldWidget) =>
      idiom != oldWidget.idiom;
}

/// A glyph on a coloured rounded square, the Apple Settings row icon.
@immutable
class SettingsTile {
  const SettingsTile(this.glyph, this.color);

  final IconData glyph;
  final Color color;

  @override
  bool operator ==(Object other) =>
      other is SettingsTile && other.glyph == glyph && other.color == color;

  @override
  int get hashCode => Object.hash(glyph, color);
}

class SettingsTileBox extends StatelessWidget {
  const SettingsTileBox({super.key, required this.tile, required this.size});

  final SettingsTile tile;
  final double size;

  @override
  Widget build(BuildContext context) {
    return Container(
      key: const ValueKey('settings-tile'),
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: tile.color,
        borderRadius: BorderRadius.circular(size * 0.24),
      ),
      alignment: Alignment.center,
      child: Icon(
        tile.glyph,
        size: size * 0.62,
        color: const Color(0xFFFFFFFF),
      ),
    );
  }
}
