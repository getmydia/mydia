import 'package:flutter/foundation.dart' show clampDouble;
import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

/// Wraps a horizontal rail so a vertical wheel over it scrolls the page, and
/// shows a grab cursor because `AppScrollBehavior` makes the rail draggable
/// with a mouse.
///
/// An earlier wrapper here turned a vertical wheel over a rail into
/// horizontal rail movement, which trapped the page: Home is almost nothing
/// but rails, so the page only scrolled with the pointer between rows, and on
/// the web, where a trackpad arrives as wheel events, a two-finger swipe was
/// caught too. Rails now move with Shift+wheel (Flutter's
/// `ScrollBehavior.pointerAxisModifiers`), a horizontal wheel or swipe, a
/// drag, or `HorizontalRail`'s hover arrows.
///
/// A plain vertical wheel (dx of zero) needs nothing from this widget: the
/// rail finds no delta on its axis and declines it. A web trackpad swipe is
/// different. Its dx is rarely exactly zero, and Flutter hands a scroll to the
/// deepest scrollable that wants it, so the rail would claim the swipe for
/// its sliver of sideways drift and the page would not move. This widget sees
/// the event before the rail does and gives a mostly vertical one to the page
/// whenever the page can move.
///
/// The cards' own InkWells set `click` on their own regions and are
/// descendants, so a card reads as clickable and the gaps read as grabbable.
class RailGrabCursor extends StatefulWidget {
  final Widget child;

  const RailGrabCursor({super.key, required this.child});

  @override
  State<RailGrabCursor> createState() => _RailGrabCursorState();
}

class _RailGrabCursorState extends State<RailGrabCursor> {
  /// The page this rail sits in, resolved once per dependency change.
  ScrollableState? _page;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _page = Scrollable.maybeOf(context, axis: Axis.vertical);
  }

  void _onScroll(PointerScrollEvent event) {
    final dx = event.scrollDelta.dx;
    final dy = event.scrollDelta.dy;
    // No sideways part: the rail declines it and the page gets it anyway.
    if (dx == 0) return;
    // Mostly sideways: the rail's.
    if (dy.abs() <= dx.abs()) return;
    // Shift+wheel is the rail's too, flipped onto its axis by Flutter.
    if (event.kind == PointerDeviceKind.mouse &&
        HardwareKeyboard.instance.logicalKeysPressed.any(
          ScrollConfiguration.of(context).pointerAxisModifiers.contains,
        )) {
      return;
    }

    final page = _page;
    if (page == null) return;
    final position = page.position;
    if (!position.physics.shouldAcceptUserOffset(position)) return;
    final delta = axisDirectionIsReversed(page.widget.axisDirection) ? -dy : dy;
    final target = clampDouble(
      position.pixels + delta,
      position.minScrollExtent,
      position.maxScrollExtent,
    );
    // A page with nowhere to go leaves the swipe's drift to the rail.
    if (target == position.pixels) return;

    // Registered ahead of the rail (see _ScrollFirst), so this wins.
    GestureBinding.instance.pointerSignalResolver.register(event, (resolved) {
      position.pointerScroll(delta);
      (resolved as PointerScrollEvent).respond(allowPlatformDefault: false);
    });
  }

  @override
  Widget build(BuildContext context) => _ScrollFirst(
    onScroll: _onScroll,
    child: MouseRegion(cursor: SystemMouseCursors.grab, child: widget.child),
  );
}

/// Sees pointer scrolls before anything inside it.
///
/// A `Listener` would not do: an ancestor's handler runs after its
/// descendants', and the pointer-signal resolver keeps the first registration,
/// so the rail's own `Scrollable` would always win. This render object puts
/// itself ahead of its child in the hit-test path instead.
class _ScrollFirst extends SingleChildRenderObjectWidget {
  final ValueChanged<PointerScrollEvent> onScroll;

  const _ScrollFirst({required this.onScroll, super.child});

  @override
  _RenderScrollFirst createRenderObject(BuildContext context) =>
      _RenderScrollFirst(onScroll);

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderScrollFirst renderObject,
  ) {
    renderObject.onScroll = onScroll;
  }
}

class _RenderScrollFirst extends RenderProxyBox {
  _RenderScrollFirst(this.onScroll);

  ValueChanged<PointerScrollEvent> onScroll;

  @override
  bool hitTest(BoxHitTestResult result, {required Offset position}) {
    if (!size.contains(position)) return false;
    // Added before the child, so dispatch reaches this entry first.
    result.add(BoxHitTestEntry(this, position));
    hitTestChildren(result, position: position);
    return true;
  }

  @override
  void handleEvent(PointerEvent event, BoxHitTestEntry entry) {
    if (event is PointerScrollEvent) onScroll(event);
  }
}
