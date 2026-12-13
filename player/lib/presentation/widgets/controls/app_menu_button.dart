import 'package:material_ui/material_ui.dart';

import 'app_menu.dart';

/// A button that opens an [showAppMenu] menu under itself and reports the
/// picked value: the declarative stand-in for Material's `PopupMenuButton`.
///
/// It is one focus stop, the button itself, so a D-pad or Tab walks past it
/// in a single step. [entries] is called each time the menu opens, so rows
/// reflect the state at that moment rather than at build time.
///
/// Give [icon] for an icon button (the default is a kebab) or [child] to
/// make any widget the trigger; [style] and [iconSize] go straight to the
/// [IconButton], for callers that size their button themselves.
class AppMenuButton<T> extends StatefulWidget {
  const AppMenuButton({
    super.key,
    required this.entries,
    required this.onSelected,
    this.icon,
    this.child,
    this.tooltip,
    this.enabled = true,
    this.focusNode,
    this.style,
    this.iconSize,
    this.onCanceled,
  }) : assert(
         icon == null || child == null,
         'Give an icon or a child, not both.',
       );

  /// Built when the menu opens.
  final List<AppMenuEntry<T>> Function(BuildContext context) entries;

  /// Called with the picked value, never for a dismissal.
  final ValueChanged<T> onSelected;

  final Widget? icon;
  final Widget? child;
  final String? tooltip;
  final bool enabled;
  final FocusNode? focusNode;
  final ButtonStyle? style;
  final double? iconSize;

  /// Called when the menu closes without a pick, for callers that revealed
  /// the button only while the menu was relevant.
  final VoidCallback? onCanceled;

  @override
  State<AppMenuButton<T>> createState() => _AppMenuButtonState<T>();
}

class _AppMenuButtonState<T> extends State<AppMenuButton<T>> {
  Future<void> _open() async {
    // This State's own context, so the menu hangs off the button and not an
    // ancestor.
    final value = await showAppMenu<T>(
      context,
      anchor: AppMenuAnchor.below(context),
      entries: widget.entries(context),
    );
    if (!mounted) return;
    if (value != null) {
      widget.onSelected(value);
    } else {
      widget.onCanceled?.call();
    }
  }

  @override
  Widget build(BuildContext context) {
    final onTap = widget.enabled ? _open : null;
    // Material's own default, as PopupMenuButton had, so the trigger keeps an
    // accessible label when a caller gives none.
    final tooltip =
        widget.tooltip ?? MaterialLocalizations.of(context).showMenuTooltip;
    final child = widget.child;
    if (child != null) {
      final trigger = InkWell(
        focusNode: widget.focusNode,
        onTap: onTap,
        child: child,
      );
      return tooltip.isEmpty
          ? trigger
          : Tooltip(message: tooltip, child: trigger);
    }
    return IconButton(
      focusNode: widget.focusNode,
      tooltip: tooltip,
      iconSize: widget.iconSize,
      style: widget.style,
      onPressed: onTap,
      icon: widget.icon ?? const Icon(Icons.more_vert_rounded),
    );
  }
}
