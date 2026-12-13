import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../../../core/theme/depth_tokens.dart';
import 'app_menu_panel.dart';

/// Where a menu of [menuSize] goes for an anchor at [anchorRect], both in
/// the coordinates of an overlay of [overlaySize].
///
/// Opens below the anchor, left edges aligned. A menu that would cross the
/// bottom [margin] flips above the anchor, and one with no room above
/// either sits against the top margin. One that would cross the right margin
/// slides left until it fits, but never past the left margin.
///
/// [anchorRect] is the anchor's box for [AppMenuAnchor.below] and a
/// zero-size rect at the pointer for [AppMenuAnchor.at].
Rect appMenuRect({
  required Rect anchorRect,
  required Size menuSize,
  required Size overlaySize,
  double margin = 8,
}) {
  var top = anchorRect.bottom;
  if (top + menuSize.height > overlaySize.height - margin) {
    top = anchorRect.top - menuSize.height;
    if (top < margin) top = margin;
  }
  var left = anchorRect.left;
  if (left + menuSize.width > overlaySize.width - margin) {
    left = overlaySize.width - margin - menuSize.width;
  }
  left = math.max(left, margin);
  return Offset(left, top) & menuSize;
}

/// One line of an [showAppMenu] menu: an [AppMenuItem] or an
/// [AppMenuDivider].
sealed class AppMenuEntry<T> {
  const AppMenuEntry();
}

/// A choice in an [showAppMenu] menu. Picking it resolves the menu's future
/// to [value].
class AppMenuItem<T> extends AppMenuEntry<T> {
  const AppMenuItem({
    required this.value,
    required this.label,
    this.icon,
    this.destructive = false,
    this.checked = false,
    this.enabled = true,
    this.key,
  });

  final T value;

  /// The row's text. Wraps to a second line, then ellipsizes.
  final String label;

  /// Drawn before [label].
  final IconData? icon;

  /// Paints the icon and label in the error colour, for actions that remove
  /// or delete something.
  final bool destructive;

  /// Draws a check after the label, for the current choice of a set.
  final bool checked;

  /// When false the row is dimmed, cannot take focus and ignores taps.
  final bool enabled;

  /// Put on the row, so a test can find and pick it.
  final Key? key;
}

/// A hairline between groups of [AppMenuItem]s. Never takes focus.
class AppMenuDivider<T> extends AppMenuEntry<T> {
  const AppMenuDivider();
}

/// Where a menu opens.
sealed class AppMenuAnchor {
  const AppMenuAnchor._();

  /// Under the laid-out box of [context], left edges aligned. [context] must
  /// be inside the widget the menu belongs to, such as a card or a field.
  const factory AppMenuAnchor.below(BuildContext context) = _BelowAnchor;

  /// At a pointer position in global coordinates, as a secondary click
  /// reports it.
  const factory AppMenuAnchor.at(Offset globalPosition) = _PointAnchor;

  /// The anchor's box in [overlay]'s coordinates, or null when it has no
  /// laid-out box.
  Rect? _rectIn(RenderBox overlay);
}

final class _BelowAnchor extends AppMenuAnchor {
  const _BelowAnchor(this.context) : super._();

  final BuildContext context;

  @override
  Rect? _rectIn(RenderBox overlay) {
    final anchor = context.findRenderObject();
    if (anchor is! RenderBox || !anchor.hasSize) return null;
    final topLeft = anchor.localToGlobal(Offset.zero, ancestor: overlay);
    return topLeft & anchor.size;
  }
}

final class _PointAnchor extends AppMenuAnchor {
  const _PointAnchor(this.globalPosition) : super._();

  final Offset globalPosition;

  @override
  Rect? _rectIn(RenderBox overlay) =>
      overlay.globalToLocal(globalPosition) & Size.zero;
}

/// Finder handles for tests.
abstract final class AppMenuKeys {
  static const panel = ValueKey('app-menu-panel');
  static const check = ValueKey('app-menu-check');
}

/// Opens the player's themed popup menu at [anchor] and resolves to the
/// picked item's value, or null when it is dismissed.
///
/// Replaces Material's `showMenu` so menus take the active material: glass
/// on Liquid, the frosted panel elsewhere, and the television focus ring on
/// a D-pad. Tapping outside, Escape, the television Back key and system Back
/// all dismiss it, and focus goes back to where it was when it opened.
///
/// [minWidth] widens the panel past its 200px floor, as a select field does
/// to match its own width. [initialFocusIndex] is an index into [entries];
/// when it names no enabled item, focus starts on the first enabled one.
/// With no enabled item at all, nothing opens and the result is null.
Future<T?> showAppMenu<T>(
  BuildContext context, {
  required AppMenuAnchor anchor,
  required List<AppMenuEntry<T>> entries,
  double? minWidth,
  int? initialFocusIndex,
}) async {
  bool enabledAt(int i) =>
      i >= 0 &&
      i < entries.length &&
      switch (entries[i]) {
        AppMenuItem<T>(:final enabled) => enabled,
        AppMenuDivider<T>() => false,
      };
  final firstEnabled = Iterable<int>.generate(entries.length)
      .where(enabledAt)
      .firstOrNull;
  if (firstEnabled == null) return null;
  final focusIndex = initialFocusIndex != null && enabledAt(initialFocusIndex)
      ? initialFocusIndex
      : firstEnabled;

  final navigator = Navigator.of(context);
  final overlay = navigator.overlay?.context.findRenderObject();
  if (overlay is! RenderBox) return null;
  final anchorRect = anchor._rectIn(overlay);
  if (anchorRect == null) return null;

  // Focus goes back to the opener on its own: popping hands it to the page
  // route's focus scope, which remembers its last focused node.
  return navigator.push(
    _AppMenuRoute<T>(
      anchorRect: anchorRect,
      entries: List.of(entries),
      minWidth: minWidth,
      focusIndex: focusIndex,
      instant: MediaQuery.maybeDisableAnimationsOf(context) ?? false,
      barrierLabel: MaterialLocalizations.of(context).modalBarrierDismissLabel,
      capturedThemes: InheritedTheme.capture(
        from: context,
        to: navigator.context,
      ),
    ),
  );
}

class _AppMenuRoute<T> extends PopupRoute<T> {
  _AppMenuRoute({
    required this.anchorRect,
    required this.entries,
    required this.minWidth,
    required this.focusIndex,
    required this.instant,
    required this.barrierLabel,
    required this.capturedThemes,
  });

  final Rect anchorRect;
  final List<AppMenuEntry<T>> entries;
  final double? minWidth;
  final int focusIndex;

  /// Whether the platform asked for no animation, read when the menu opened.
  final bool instant;
  final CapturedThemes capturedThemes;

  @override
  final String barrierLabel;

  @override
  Color? get barrierColor => null;

  @override
  bool get barrierDismissible => true;

  @override
  Duration get transitionDuration =>
      instant ? Duration.zero : const Duration(milliseconds: 120);

  @override
  Duration get reverseTransitionDuration =>
      instant ? Duration.zero : const Duration(milliseconds: 90);

  /// Pops this route only while it is the top one, so a second tap or key
  /// during the close animation cannot pop the page underneath.
  void _close([T? value]) {
    if (isCurrent) navigator?.pop(value);
  }

  @override
  Widget buildPage(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
  ) {
    return CustomSingleChildLayout(
      delegate: _AppMenuLayout(anchorRect),
      child: capturedThemes.wrap(
        _AppMenuTransition(
          animation: animation,
          child: AppMenuPanel<T>(
            entries: entries,
            minWidth: minWidth,
            focusIndex: focusIndex,
            onSelected: _close,
            onDismiss: _close,
          ),
        ),
      ),
    );
  }
}

/// Places the panel with [appMenuRect], inside an 8px margin.
class _AppMenuLayout extends SingleChildLayoutDelegate {
  _AppMenuLayout(this.anchorRect);

  final Rect anchorRect;

  static const double _margin = 8;

  @override
  BoxConstraints getConstraintsForChild(BoxConstraints constraints) =>
      BoxConstraints.loose(constraints.biggest)
          .deflate(const EdgeInsets.all(_margin));

  @override
  Offset getPositionForChild(Size size, Size childSize) => appMenuRect(
    anchorRect: anchorRect,
    menuSize: childSize,
    overlaySize: size,
    margin: _margin,
  ).topLeft;

  @override
  bool shouldRelayout(_AppMenuLayout oldDelegate) =>
      anchorRect != oldDelegate.anchorRect;
}

/// Opening fades in over 120ms and grows from 0.96; closing only fades,
/// over 90ms. The route's durations are zero when animations are off.
class _AppMenuTransition extends StatefulWidget {
  const _AppMenuTransition({required this.animation, required this.child});

  final Animation<double> animation;
  final Widget child;

  @override
  State<_AppMenuTransition> createState() => _AppMenuTransitionState();
}

class _AppMenuTransitionState extends State<_AppMenuTransition> {
  late final CurvedAnimation _curve = CurvedAnimation(
    parent: widget.animation,
    curve: DepthTokens.curveStandard,
    reverseCurve: Curves.linear,
  );

  @override
  void dispose() {
    _curve.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return FadeTransition(
      opacity: _curve,
      child: AnimatedBuilder(
        animation: _curve,
        builder: (context, child) {
          final closing = widget.animation.status == AnimationStatus.reverse;
          return Transform.scale(
            scale: closing ? 1 : 0.96 + 0.04 * _curve.value,
            child: child,
          );
        },
        child: widget.child,
      ),
    );
  }
}
