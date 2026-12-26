import 'package:material_ui/material_ui.dart';

/// Asks for the next page of the list in [child] while less than
/// [threshold] of it is left below the viewport.
///
/// Scrolling alone is not enough to go by: a page that fits the window has
/// nothing to scroll, so this also looks when the list is laid out and when
/// [revision] changes. A failed load must leave that equal, so that it is not
/// repeated until the viewer scrolls again.
class LoadMoreListener extends StatefulWidget {
  const LoadMoreListener({
    super.key,
    required this.revision,
    required this.onLoadMore,
    required this.child,
  });

  static const double threshold = 800;

  /// Changes with the items shown: the list itself where a failed load keeps
  /// the instance.
  final Object revision;

  /// Called often: it must ignore calls while a page loads or none is left.
  final VoidCallback onLoadMore;
  final Widget child;

  @override
  State<LoadMoreListener> createState() => _LoadMoreListenerState();
}

class _LoadMoreListenerState extends State<LoadMoreListener> {
  ScrollableState? _scrollable;

  bool _onMetrics(BuildContext? context, ScrollMetrics metrics) {
    if (context != null) _scrollable = Scrollable.maybeOf(context);
    _check(metrics);
    return false;
  }

  void _check(ScrollMetrics metrics) {
    if (metrics.extentAfter < LoadMoreListener.threshold) widget.onLoadMore();
  }

  @override
  void didUpdateWidget(LoadMoreListener old) {
    super.didUpdateWidget(old);
    if (widget.revision == old.revision) return;
    // A page that fits the window too leaves the scroll metrics as they
    // were, so no notification follows it.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final scrollable = _scrollable;
      if (!mounted || scrollable == null || !scrollable.mounted) return;
      final position = scrollable.position;
      if (position.hasContentDimensions) _check(position);
    });
  }

  @override
  Widget build(BuildContext context) =>
      NotificationListener<ScrollMetricsNotification>(
        onNotification: (n) => n.depth == 0 && _onMetrics(n.context, n.metrics),
        child: NotificationListener<ScrollNotification>(
          onNotification: (n) =>
              n.depth == 0 && _onMetrics(n.context, n.metrics),
          child: widget.child,
        ),
      );
}
