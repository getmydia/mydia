import 'package:material_ui/material_ui.dart';

import 'app_menu.dart';

export 'app_menu.dart';

/// A button that opens an [showAppMenu] menu under itself and reports the
/// picked value: the declarative stand-in for Material's `PopupMenuButton`.
///
/// It is one focus stop, the button itself, so a D-pad or Tab walks past it
/// in a single step. [entries] is called each time the menu opens, so rows
/// reflect the state at that moment rather than at build time.
///
/// Give [icon] for the button face (the default is a kebab); [style] and
/// [iconSize] go straight to the [IconButton], for callers that size their
/// button themselves.
///
/// [T] is non-nullable because the menu answers null when dismissed, so a row
/// whose value is null could never be told apart from a cancel. A caller that
/// needs a "none" choice gives it a real value, the way `AppSelect` maps its
/// rows to indices.
class AppMenuButton<T extends Object> extends StatefulWidget {
  const AppMenuButton({
    super.key,
    required this.entries,
    required this.onSelected,
    this.icon,
    this.tooltip,
    this.enabled = true,
    this.focusNode,
    this.style,
    this.iconSize,
    this.onCanceled,
  });

  /// Built when the menu opens.
  final List<AppMenuEntry<T>> Function(BuildContext context) entries;

  /// Called with the picked value, never for a dismissal.
  final ValueChanged<T> onSelected;

  final Widget? icon;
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

class _AppMenuButtonState<T extends Object> extends State<AppMenuButton<T>> {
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
