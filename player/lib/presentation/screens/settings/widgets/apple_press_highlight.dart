import 'package:material_ui/material_ui.dart';

import '../../../../core/theme/palette.dart';

/// Paints the pressed-cell fill while a tappable Apple row or sidebar item
/// is pressed, as UIKit and AppKit highlight a cell, and forwards the tap.
/// Focus is not this widget's job: the enclosing `FocusHighlight` owns it.
class ApplePressHighlight extends StatefulWidget {
  const ApplePressHighlight({
    super.key,
    required this.onTap,
    required this.child,
    this.fill,
  });

  final VoidCallback? onTap;
  final Widget child;

  /// A fill that stands in place of the pressed one, such as a selected
  /// sidebar item's accent. Null leaves the resting state transparent.
  final Color? fill;

  @override
  State<ApplePressHighlight> createState() => _ApplePressHighlightState();
}

class _ApplePressHighlightState extends State<ApplePressHighlight> {
  bool _pressed = false;

  void _set(bool pressed) {
    if (_pressed != pressed) setState(() => _pressed = pressed);
  }

  @override
  void didUpdateWidget(ApplePressHighlight oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.onTap == null) _pressed = false;
  }

  @override
  Widget build(BuildContext context) {
    final enabled = widget.onTap != null;
    // The tap recognizer, not raw pointer events, drives the fill: it only
    // reports a primary-button press, and cancels when a scroll wins the
    // gesture, so a row never stays lit while the list is dragged.
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: widget.onTap,
      onTapDown: enabled ? (_) => _set(true) : null,
      onTapUp: enabled ? (_) => _set(false) : null,
      onTapCancel: enabled ? () => _set(false) : null,
      // Always a ColoredBox, so pressing never reparents the content.
      child: ColoredBox(
        color:
            widget.fill ??
            (_pressed && enabled
                ? context.palette.surfaceHigh
                : const Color(0x00000000)),
        child: widget.child,
      ),
    );
  }
}
