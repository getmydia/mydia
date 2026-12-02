import 'package:material_ui/material_ui.dart';

/// Shows a grab cursor over a horizontal rail, which `AppScrollBehavior`
/// makes draggable with a mouse.
///
/// The cards' own InkWells set `click` on their own regions and are
/// descendants, so a card reads as clickable and the gaps read as grabbable.
///
/// This deliberately leaves the vertical wheel alone. An earlier wrapper here
/// turned a vertical wheel over a rail into horizontal rail movement, which
/// trapped the page: Home is almost nothing but rails, so the page only
/// scrolled with the pointer between rows, and on the web, where a trackpad
/// arrives as wheel events, a two-finger swipe was caught too. A vertical
/// wheel now always scrolls the page. Rails move with Shift+wheel (Flutter's
/// `ScrollBehavior.pointerAxisModifiers`), a horizontal wheel or swipe, a
/// drag, or `HorizontalRail`'s hover arrows.
class RailGrabCursor extends StatelessWidget {
  final Widget child;

  const RailGrabCursor({super.key, required this.child});

  @override
  Widget build(BuildContext context) =>
      MouseRegion(cursor: SystemMouseCursors.grab, child: child);
}
