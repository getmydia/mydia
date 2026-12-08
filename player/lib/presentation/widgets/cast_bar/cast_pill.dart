import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/theme/palette.dart';
import '../glass_surface.dart';
import '../nav/dock_glass.dart';

/// The glass pill every cast bar state renders in, matching the dock it
/// floats above. Radius 18 rather than the dock's 22 because it is shorter.
class CastPill extends StatelessWidget {
  const CastPill({super.key, required this.child});

  static const radius = BorderRadius.all(Radius.circular(18));

  static const double _padding = 8;

  /// Liquid Glass: a capsule the height of the standard row, a 48 point
  /// action button (the tallest part of a row) inside [_padding] on both
  /// sides. The pill is held at that minimum so its radius is half its height.
  static const double liquidMinHeight = kMinInteractiveDimension + 2 * _padding;
  static const liquidRadius = BorderRadius.all(
    Radius.circular(liquidMinHeight / 2),
  );

  /// Widest the bar grows beside the desktop sidebar, including this pill's
  /// own side margins. Wider than this the scrubber gains nothing and the
  /// bar only covers more content.
  static const double maxWidth = 720;

  final Widget child;

  @override
  Widget build(BuildContext context) {
    // Inside a surface that is already glass (the native accessory's cast
    // sheet), a second glass pill would draw a frame inside the sheet's own.
    if (CastPillBare.of(context)) {
      return Material(
        type: MaterialType.transparency,
        child: Padding(padding: const EdgeInsets.all(_padding), child: child),
      );
    }
    final liquid = GlassStyle.of(context);
    final shape = liquid ? liquidRadius : radius;
    final body = Padding(padding: const EdgeInsets.all(_padding), child: child);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: DockGlass.sideMargin),
      child: DecoratedBox(
        decoration: BoxDecoration(
          borderRadius: shape,
          boxShadow: DockGlass.shadow,
        ),
        child: MydiaGlassSurface.chrome(
          opacity: DockGlass.fillOpacity,
          borderRadius: shape,
          border: DockGlass.border(context.palette),
          // Transparent Material so IconButton ink and tooltips still work
          // on glass.
          child: Material(
            type: MaterialType.transparency,
            child: liquid
                ? ConstrainedBox(
                    constraints: const BoxConstraints(
                      minHeight: liquidMinHeight,
                    ),
                    // A Row centres its child in the height the minimum
                    // forces, so a short state does not sit at the top.
                    child: Row(
                      crossAxisAlignment: CrossAxisAlignment.center,
                      children: [Expanded(child: body)],
                    ),
                  )
                : body,
          ),
        ),
      ),
    );
  }
}

/// Makes every [CastPill] below it drop its own glass, border, shadow and side
/// margin, for a host that is already a framed surface.
class CastPillBare extends InheritedWidget {
  const CastPillBare({super.key, required super.child});

  static bool of(BuildContext context) =>
      context.getInheritedWidgetOfExactType<CastPillBare>() != null;

  @override
  bool updateShouldNotify(CastPillBare oldWidget) => false;
}
