import 'package:material_ui/material_ui.dart';

import '../../core/focus/focus_memory.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/player/input_capabilities.dart';
import '../../core/theme/palette.dart';
import '../../l10n/l10n.dart';
import 'focus_emphasis.dart';
import 'rail_grab_cursor.dart';
import 'rail_focus_scroller.dart';

/// The scroll-and-fade shell shared by the app's horizontal rails.
///
/// Owns the [ScrollController], the left/right edge-fade visibility, and the
/// post-frame recompute that has to run whenever the scrollable extent
/// changes. Callers supply the item count, an item builder, and the rail
/// height; inter-card spacing and horizontal padding come from [Breakpoints]
/// so every rail lines up with every other.
///
/// Fade keys are caller-supplied so a screen showing several rails keeps each
/// one's fades individually assertable in tests.
class HorizontalRail extends StatefulWidget {
  final int itemCount;
  final Widget Function(BuildContext context, int index) itemBuilder;
  final double height;
  final Key leftFadeKey;
  final Key rightFadeKey;

  /// The stable identity of the item at an index, which the rail remembers
  /// on the television tier so focus entering the rail returns to the item
  /// that last had it (see `FocusMemoryRegion`).
  ///
  /// Pass the item's identity (`ItemSummary.ref`), never its position: a
  /// rail that reorders, as Continue Watching does, must return to the title
  /// rather than the slot. Without it the index stands in, which still
  /// remembers a place in a rail whose order does not change.
  final Object Function(int index)? itemId;

  /// The [FocusSize] of the emphasized cards this rail holds, if any.
  ///
  /// The rail clips at its own bounds, and on the television tier a focused
  /// card grows and draws its ring outside itself, so the top and bottom of
  /// the ring would be cut off. With this set the rail adds that much room
  /// above and below its items on the television tier, growing taller by it;
  /// [height] stays the items' height. Elsewhere it changes nothing.
  final FocusSize? focusSize;

  const HorizontalRail({
    super.key,
    required this.itemCount,
    required this.itemBuilder,
    required this.height,
    required this.leftFadeKey,
    required this.rightFadeKey,
    this.itemId,
    this.focusSize,
  });

  /// The room this rail leaves above and below its items for a focused
  /// card's growth and ring. Zero off the television tier.
  static double focusBleed(double height, FocusSize? focusSize) {
    if (focusSize == null || !InputCapabilities.directionalPrimary) return 0;
    return FocusEmphasis.bleed(height, focusSize).ceilToDouble();
  }

  /// The hover arrows' keys. Keys need only be unique among siblings, so
  /// every rail on a screen can share them; scope a finder to one rail with
  /// `find.descendant`.
  static const previousArrowKey = ValueKey('horizontal-rail-previous');
  static const nextArrowKey = ValueKey('horizontal-rail-next');

  /// How much of the visible width one arrow click moves. Less than a whole
  /// page, so the card cut off at the edge stays in view and the viewer keeps
  /// their place.
  static const double arrowPageFraction = 0.8;

  @override
  State<HorizontalRail> createState() => _HorizontalRailState();
}

class _HorizontalRailState extends State<HorizontalRail>
    with AutomaticKeepAliveClientMixin {
  /// On the television tier a rail stays built while a vertical list scrolls
  /// it out of view.
  ///
  /// Home is a lazy `ListView` of rails. On a television's logical height
  /// (960x540 on a Chromecast) a few rows down is past its build cache, and a
  /// rail dropped there loses both its `FocusMemoryRegion`, so focus coming
  /// back lands on its first card, and its scroll offset, so that card is at
  /// the start again. Keeping it alive is what lets a row remember its place
  /// however far the viewer went. Elsewhere a rail is dropped as before:
  /// pointer and touch have no memory to keep.
  @override
  bool get wantKeepAlive => InputCapabilities.directionalPrimary;

  /// How far past the viewport the list keeps items built.
  ///
  /// Focus traversal can only reach a widget that exists, and
  /// `ListView.builder`'s 250px default is narrower than a single episode
  /// still. Two viewport widths guarantee at least one built item past each
  /// edge, applied only in the directional tier.
  static const double _directionalCacheExtent = 2400;

  final ScrollController _scrollController = ScrollController();

  // Both fades start hidden and are turned on once layout reports how far the
  // rail can actually scroll. Assuming a right fade up front would leave one
  // stranded over a rail whose items already fit on screen.
  bool _showLeftFade = false;
  bool _showRightFade = false;

  /// Whether a mouse is over the rail. The arrows only show then, which keeps
  /// them off touch screens entirely: a touch never hovers.
  bool _hovered = false;

  @override
  void initState() {
    super.initState();
    _scrollController.addListener(_updateFadeState);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    // Runs once on mount and again whenever the width changes (rotation,
    // resize, window drag), both of which change how far the rail can scroll.
    _scheduleFadeUpdate();
  }

  @override
  void didUpdateWidget(covariant HorizontalRail oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.itemCount != widget.itemCount) {
      _scheduleFadeUpdate();
    }
  }

  @override
  void dispose() {
    _scrollController.removeListener(_updateFadeState);
    _scrollController.dispose();
    super.dispose();
  }

  /// Scroll extent is only known once the list has been laid out, so anything
  /// that changes it has to defer the recompute to the end of the frame.
  void _scheduleFadeUpdate() {
    WidgetsBinding.instance.addPostFrameCallback((_) => _updateFadeState());
  }

  void _updateFadeState() {
    if (!mounted || !_scrollController.hasClients) return;

    final position = _scrollController.position;
    final showLeft = position.pixels > 10;
    final showRight = position.pixels < position.maxScrollExtent - 10;

    if (showLeft != _showLeftFade || showRight != _showRightFade) {
      setState(() {
        _showLeftFade = showLeft;
        _showRightFade = showRight;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    if (widget.itemCount == 0) {
      return const SizedBox.shrink();
    }

    final horizontalPadding = Breakpoints.getHorizontalPadding(context);
    final cardSpacing = Breakpoints.getCardSpacing(context);
    final directional = InputCapabilities.directionalPrimary;
    final bleed = HorizontalRail.focusBleed(widget.height, widget.focusSize);

    // On the television tier each slot is keyed by its item, so a reorder
    // moves the slot's element with the item instead of handing it to
    // another. The app's cards carry their item's key, so without this a
    // reorder replaces the focused card, and its focus node, and the ring
    // vanishes: back from playing a title, Continue Watching moves it to the
    // front while its card holds focus. Only when every id is distinct,
    // since two slots with one key would fight over one element.
    final itemId = directional ? widget.itemId : null;
    final indexById = itemId == null
        ? null
        : {for (var i = 0; i < widget.itemCount; i++) itemId(i): i};
    final slotId = indexById?.length == widget.itemCount ? itemId : null;

    // The controller stays owned here because the edge fades and the arrows
    // listen to it.
    final list = RailGrabCursor(
      child: ListView.builder(
        controller: _scrollController,
        scrollDirection: Axis.horizontal,
        scrollCacheExtent: directional
            ? const ScrollCacheExtent.pixels(_directionalCacheExtent)
            : null,
        padding: EdgeInsets.symmetric(
          horizontal: horizontalPadding,
          vertical: bleed,
        ),
        itemCount: widget.itemCount,
        findChildIndexCallback: slotId == null
            ? null
            : (key) => key is _RailSlotKey ? (indexById?[key.value]) : null,
        itemBuilder: (context, index) {
          final card = RailFocusScroller(
            child: widget.itemBuilder(context, index),
          );
          return Padding(
            key: slotId == null ? null : _RailSlotKey(slotId(index)),
            padding: EdgeInsets.only(
              right: index < widget.itemCount - 1 ? cardSpacing : 0,
            ),
            // Gated here as well as inside the widget so the tree off the
            // television tier is exactly what it was, not merely inert.
            child: directional
                ? FocusMemoryItem(
                    id: widget.itemId?.call(index) ?? index,
                    index: index,
                    child: card,
                  )
                : card,
          );
        },
      ),
    );

    // A vertical wheel scrolls the page, never a rail (see RailGrabCursor),
    // so a mouse with no tilt wheel needs another way along: arrows on hover.
    // Never on the television tier, where focus moves the rail.
    final arrows = !directional && _hovered;

    final rail = SizedBox(
      height: widget.height + bleed * 2,
      child: Stack(
        children: [
          if (directional) FocusMemoryRegion(child: list) else list,
          if (_showLeftFade) _buildFade(widget.leftFadeKey, atStart: true),
          if (_showRightFade) _buildFade(widget.rightFadeKey, atStart: false),
          if (arrows && _showLeftFade) _buildArrow(forward: false),
          if (arrows && _showRightFade) _buildArrow(forward: true),
        ],
      ),
    );
    if (directional) return rail;
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: rail,
    );
  }

  void _page({required bool forward}) {
    if (!_scrollController.hasClients) return;
    final position = _scrollController.position;
    final step = position.viewportDimension * HorizontalRail.arrowPageFraction;
    final target = (position.pixels + (forward ? step : -step)).clamp(
      position.minScrollExtent,
      position.maxScrollExtent,
    );
    _scrollController.animateTo(
      target,
      duration: const Duration(milliseconds: 350),
      curve: Curves.easeOutCubic,
    );
  }

  Widget _buildArrow({required bool forward}) {
    final palette = context.palette;
    final l10n = context.l10n;
    final button = Material(
      color: palette.surfaceHigh.withValues(alpha: 0.92),
      shape: CircleBorder(side: BorderSide(color: palette.border)),
      elevation: 2,
      child: IconButton(
        key: forward
            ? HorizontalRail.nextArrowKey
            : HorizontalRail.previousArrowKey,
        tooltip: forward ? l10n.railScrollForward : l10n.railScrollBack,
        color: palette.textPrimary,
        // Mirrored under RTL by the icon itself, as the list's axis is.
        icon: Icon(
          forward ? Icons.chevron_right_rounded : Icons.chevron_left_rounded,
        ),
        onPressed: () => _page(forward: forward),
      ),
    );
    // Start and end, not left and right, so RTL puts "forward" where the
    // list continues.
    return PositionedDirectional(
      start: forward ? null : 4,
      end: forward ? 4 : null,
      top: 0,
      bottom: 0,
      child: Center(child: button),
    );
  }

  Widget _buildFade(Key key, {required bool atStart}) {
    final palette = context.palette;
    return Positioned(
      left: atStart ? 0 : null,
      right: atStart ? null : 0,
      top: 0,
      bottom: 0,
      child: IgnorePointer(
        child: Container(
          key: key,
          width: 40,
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: atStart ? Alignment.centerLeft : Alignment.centerRight,
              end: atStart ? Alignment.centerRight : Alignment.centerLeft,
              colors: [
                palette.background,
                palette.background.withValues(alpha: 0),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// A rail slot's key on the television tier: its item's id, in a type of its
/// own so `findChildIndexCallback` never mistakes a caller's key for one.
class _RailSlotKey extends ValueKey<Object> {
  const _RailSlotKey(super.value);
}
