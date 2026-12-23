import 'package:flutter/services.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/player/input_capabilities.dart';
import '../../../core/theme/app_theme.dart';
import '../../../core/theme/colors.dart';
import '../../../core/theme/depth_tokens.dart';
import '../../../core/theme/palette.dart';
import '../../../core/theme/surface_roles.dart';
import '../focus_emphasis.dart';
import '../glass_surface.dart';
import 'app_menu.dart';

/// The panel [showAppMenu] opens: the rows for its entries on the active
/// material's surface.
///
/// Liquid draws modal glass with the button radius and the chrome shadow;
/// Frosted draws the high surface with a hairline edge, the menu radius and
/// an elevation 8 shadow, as its Material popup menus did.
///
/// Escape and the television Back key call [onDismiss]; system Back and a tap
/// outside are the route's. Focus starts on the row at [focusIndex], which
/// the caller has already resolved to an enabled item.
class AppMenuPanel<T> extends StatelessWidget {
  const AppMenuPanel({
    super.key,
    required this.entries,
    required this.focusIndex,
    required this.onSelected,
    required this.onDismiss,
    this.minWidth,
  });

  final List<AppMenuEntry<T>> entries;
  final int focusIndex;
  final ValueChanged<T> onSelected;
  final VoidCallback onDismiss;

  /// A floor above [defaultMinWidth], such as a select field's own width.
  final double? minWidth;

  static const double defaultMinWidth = 200;
  static const double defaultMaxWidth = 300;
  static const double padding = 6;

  /// The panel's inset on the television tier: room for [FocusEmphasis]'s
  /// grown ring around the widest row the panel can hold, [maxWidth], on
  /// every side. The pill is off there, so the ring is the only sign of
  /// focus, and the plain 6px inset would clip both its sides.
  static double tvPadding(double maxWidth) =>
      FocusEmphasis.bleed(maxWidth, FocusSize.control).ceilToDouble();

  @override
  Widget build(BuildContext context) {
    final minW = (minWidth ?? 0) > defaultMinWidth
        ? minWidth!
        : defaultMinWidth;
    final maxW = minW > defaultMaxWidth ? minW : defaultMaxWidth;

    // IntrinsicWidth sizes the panel to its widest row, within the bounds;
    // a label wider than the cap wraps instead.
    final list = ConstrainedBox(
      constraints: BoxConstraints(minWidth: minW, maxWidth: maxW),
      child: IntrinsicWidth(
        child: SingleChildScrollView(
          padding: EdgeInsets.all(
            InputCapabilities.directionalPrimary ? tvPadding(maxW) : padding,
          ),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (var i = 0; i < entries.length; i++)
                switch (entries[i]) {
                  final AppMenuItem<T> item => AppMenuRow(
                    key: item.key,
                    label: item.label,
                    icon: item.icon,
                    destructive: item.destructive,
                    checked: item.checked,
                    enabled: item.enabled,
                    autofocus: i == focusIndex,
                    onActivate: () => onSelected(item.value),
                  ),
                  AppMenuDivider<T>() => const _AppMenuDividerLine(),
                },
            ],
          ),
        ),
      ),
    );

    return Semantics(
      key: AppMenuKeys.panel,
      scopesRoute: true,
      namesRoute: true,
      explicitChildNodes: true,
      label: MaterialLocalizations.of(context).popupMenuLabel,
      child: Shortcuts(
        shortcuts: const {
          SingleActivator(LogicalKeyboardKey.escape): DismissIntent(),
          SingleActivator(LogicalKeyboardKey.goBack): DismissIntent(),
          SingleActivator(LogicalKeyboardKey.browserBack): DismissIntent(),
        },
        child: Actions(
          actions: {
            DismissIntent: CallbackAction<DismissIntent>(
              onInvoke: (_) {
                onDismiss();
                return null;
              },
            ),
          },
          child: FocusTraversalGroup(child: _surface(context, list)),
        ),
      ),
    );
  }

  Widget _surface(BuildContext context, Widget child) {
    if (GlassStyle.of(context)) {
      const radius = BorderRadius.all(Radius.circular(AppTheme.radiusButton));
      return MydiaGlassSurface.modal(
        borderRadius: radius,
        shadows: DepthTokens.chrome,
        // Transparent Material: text inside a route has no Material
        // ancestor, and without one it takes the debug underline.
        child: Material(type: MaterialType.transparency, child: child),
      );
    }
    final roles = context.surfaceRoles;
    return Material(
      color: context.palette.surfaceHigh,
      surfaceTintColor: Colors.transparent,
      elevation: 8,
      shadowColor: Colors.black,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(roles.radiusMenu),
        side: BorderSide(color: roles.hairline),
      ),
      clipBehavior: Clip.antiAlias,
      child: child,
    );
  }
}

/// One choice of the panel: an optional icon, a label of up to two lines,
/// and a check when it is the current value.
///
/// 36px tall with a pointer and 44px under touch, so a finger gets a target
/// and a mouse gets a dense list. The highlight is a rounded pill on hover
/// and keyboard focus; on the television tier [FocusEmphasis] draws the
/// accent ring instead.
class AppMenuRow extends StatefulWidget {
  const AppMenuRow({
    super.key,
    required this.label,
    required this.onActivate,
    this.icon,
    this.destructive = false,
    this.checked = false,
    this.enabled = true,
    this.autofocus = false,
  });

  final String label;
  final VoidCallback onActivate;
  final IconData? icon;
  final bool destructive;
  final bool checked;
  final bool enabled;
  final bool autofocus;

  static const double pointerHeight = 36;
  static const double touchHeight = 44;
  static const double disabledOpacity = 0.38;
  static const double highlightAlpha = 0.08;
  static const BorderRadius radius = BorderRadius.all(Radius.circular(8));

  @override
  State<AppMenuRow> createState() => _AppMenuRowState();
}

class _AppMenuRowState extends State<AppMenuRow> {
  bool _focusHighlight = false;
  bool _focused = false;
  bool _hovered = false;

  void _activate() {
    if (widget.enabled) widget.onActivate();
  }

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final enabled = widget.enabled;
    final tv = InputCapabilities.directionalPrimary;
    final height = InputCapabilities.touchPrimary
        ? AppMenuRow.touchHeight
        : AppMenuRow.pointerHeight;
    final labelColor = widget.destructive
        ? AppColors.error
        : palette.textPrimary;
    final iconColor = widget.destructive
        ? AppColors.error
        : palette.textSecondary;
    final highlight = enabled && !tv && (_focusHighlight || _hovered);
    final icon = widget.icon;

    Widget row = Container(
      constraints: BoxConstraints(minHeight: height),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
      decoration: BoxDecoration(
        color: highlight
            ? palette.textPrimary.withValues(alpha: AppMenuRow.highlightAlpha)
            : null,
        borderRadius: AppMenuRow.radius,
      ),
      child: Row(
        children: [
          if (icon != null) ...[
            Icon(icon, size: 18, color: iconColor),
            const SizedBox(width: 12),
          ],
          Expanded(
            child: Text(
              widget.label,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontFamily: kAppFontFamily,
                fontSize: 14,
                fontWeight: FontWeight.w500,
                color: labelColor,
              ),
            ),
          ),
          if (widget.checked) ...[
            const SizedBox(width: 12),
            Icon(
              Icons.check_rounded,
              key: AppMenuKeys.check,
              size: 18,
              color: palette.primary,
            ),
          ],
        ],
      ),
    );
    if (!enabled) {
      row = Opacity(opacity: AppMenuRow.disabledOpacity, child: row);
    }

    return FocusEmphasis(
      borderRadius: AppMenuRow.radius,
      child: Semantics(
        button: true,
        enabled: enabled,
        focusable: enabled,
        focused: _focused,
        selected: widget.checked,
        label: widget.label,
        onTap: enabled ? _activate : null,
        child: ExcludeSemantics(
          child: FocusableActionDetector(
            enabled: enabled,
            autofocus: widget.autofocus && enabled,
            mouseCursor: enabled
                ? SystemMouseCursors.click
                : SystemMouseCursors.basic,
            onFocusChange: (v) => setState(() => _focused = v),
            onShowFocusHighlight: (v) => setState(() => _focusHighlight = v),
            onShowHoverHighlight: (v) => setState(() => _hovered = v),
            shortcuts: const {
              SingleActivator(LogicalKeyboardKey.select): ActivateIntent(),
              SingleActivator(LogicalKeyboardKey.enter): ActivateIntent(),
              SingleActivator(LogicalKeyboardKey.space): ActivateIntent(),
              SingleActivator(LogicalKeyboardKey.gameButtonA): ActivateIntent(),
            },
            actions: {
              ActivateIntent: CallbackAction<ActivateIntent>(
                onInvoke: (_) {
                  _activate();
                  return null;
                },
              ),
            },
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: enabled ? _activate : null,
              child: row,
            ),
          ),
        ),
      ),
    );
  }
}

/// The hairline an [AppMenuDivider] draws between groups.
class _AppMenuDividerLine extends StatelessWidget {
  const _AppMenuDividerLine();

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 5, horizontal: 6),
    child: SizedBox(
      height: 1,
      child: ColoredBox(color: context.surfaceRoles.hairline),
    ),
  );
}
