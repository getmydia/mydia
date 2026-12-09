import 'package:cupertino_ui/cupertino_ui.dart'
    show CupertinoIcons, CupertinoSwitch;
import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../core/theme/palette.dart';
import '../../../widgets/controls/app_switch.dart';
import '../../../widgets/focus_highlight.dart';
import 'settings_idiom.dart';

enum _RowKind { navigation, toggle, action, select }

/// One row inside a [SettingsCard].
///
/// Four named constructors rather than a pile of optional flags, so a call
/// site reads as its intent: navigate somewhere, flip something, pick a value, or do
/// something.
class SettingsRow extends StatelessWidget {
  final _RowKind _kind;

  final String title;
  final String? subtitle;

  /// The select button's text on `.select`. Null draws no button.
  final String? valueLabel;

  /// Colour of a small status dot drawn before the subtitle. `.navigation`
  /// only, and only meaningful alongside a subtitle. Null draws no dot, which
  /// is every row that is not reporting live state.
  final Color? subtitleDotColor;

  /// Arbitrary trailing widget. `.action` only.
  final Widget? trailing;

  final VoidCallback? onTap;
  final bool danger;
  final bool toggleValue;
  final ValueChanged<bool>? onChanged;

  /// Takes focus when first built. `.navigation` only, for a screen whose
  /// first row is where a remote should land.
  final bool autofocus;

  /// The coloured glyph tile drawn before the title under the Apple idiom.
  /// `.navigation` only; the Material idiom ignores it.
  final SettingsTile? icon;

  /// A row that opens another screen.
  ///
  /// A null [onTap] dims the row.
  const SettingsRow.navigation({
    super.key,
    required this.title,
    this.subtitle,
    this.subtitleDotColor,
    required this.onTap,
    this.autofocus = false,
    this.icon,
  }) : _kind = _RowKind.navigation,
       valueLabel = null,
       trailing = null,
       danger = false,
       toggleValue = false,
       onChanged = null;

  /// A row that flips a boolean.
  ///
  /// A null [onChanged] disables the switch and dims the row, which is how the
  /// degraded Playback section is expressed when preferences fail to load.
  const SettingsRow.toggle({
    super.key,
    required this.title,
    this.subtitle,
    required bool value,
    required this.onChanged,
  }) : _kind = _RowKind.toggle,
       valueLabel = null,
       trailing = null,
       onTap = null,
       danger = false,
       toggleValue = value,
       subtitleDotColor = null,
       autofocus = false,
       icon = null;

  /// A row that does something in place, or that simply states a fact.
  ///
  /// Unlike `.navigation`, a null [onTap] here does *not* dim: diagnostics is
  /// built almost entirely from informational action rows, and dimming those
  /// would make a healthy screen look broken.
  const SettingsRow.action({
    super.key,
    required this.title,
    this.subtitle,
    this.trailing,
    this.onTap,
    this.danger = false,
  }) : _kind = _RowKind.action,
       valueLabel = null,
       toggleValue = false,
       onChanged = null,
       subtitleDotColor = null,
       autofocus = false,
       icon = null;

  /// A row that picks one value from a list, shown as a button at the trailing
  /// edge. Activating the row (not just the button) opens the picker.
  ///
  /// A null [onTap] dims the row, like `.navigation`.
  const SettingsRow.select({
    super.key,
    required this.title,
    this.subtitle,
    required String? value,
    required this.onTap,
  }) : _kind = _RowKind.select,
       valueLabel = value,
       trailing = null,
       danger = false,
       toggleValue = false,
       onChanged = null,
       subtitleDotColor = null,
       autofocus = false,
       icon = null;

  @override
  Widget build(BuildContext context) {
    final idiom = SettingsIdiom.of(context);
    if (idiom.isApple) return _buildApple(context, idiom);
    return _buildMaterial(context);
  }

  // Must match the dimming rule in _buildMaterial.
  bool get _dimmed =>
      ((_kind == _RowKind.navigation || _kind == _RowKind.select) &&
          onTap == null) ||
      (_kind == _RowKind.toggle && onChanged == null);

  /// Apple Settings: SF type, no ripple, a pressed-cell fill, Cupertino
  /// chevrons and switch, and the optional coloured tile on navigation rows.
  Widget _buildApple(BuildContext context, SettingsIdiom idiom) {
    final palette = context.palette;
    final scheme = Theme.of(context).colorScheme;
    final ios = idiom == SettingsIdiom.ios;
    final isToggle = _kind == _RowKind.toggle;
    final subtitleText = subtitle;
    final tile = _kind == _RowKind.navigation ? icon : null;
    final vertical = ios ? 11.0 : 8.0;

    final content = Padding(
      padding: EdgeInsets.symmetric(horizontal: 16, vertical: vertical),
      child: ConstrainedBox(
        constraints: BoxConstraints(minHeight: (ios ? 44 : 36) - vertical * 2),
        child: Row(
          children: [
            if (tile != null) ...[
              SettingsTileBox(tile: tile, size: ios ? 29 : 20),
              SizedBox(width: ios ? 12 : 8),
            ],
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    title,
                    style: TextStyle(
                      fontFamily: kAppleSystemFont,
                      fontSize: ios ? 17 : 13,
                      fontWeight: FontWeight.w400,
                      color: danger ? scheme.error : palette.textPrimary,
                    ),
                  ),
                  if (subtitleText != null) ...[
                    const SizedBox(height: 2),
                    _Subtitle(
                      text: subtitleText,
                      dotColor: subtitleDotColor,
                      style: TextStyle(
                        fontFamily: kAppleSystemFont,
                        fontSize: ios ? 15 : 11,
                        color: palette.textSecondary,
                      ),
                    ),
                  ],
                ],
              ),
            ),
            if (_kind == _RowKind.select && valueLabel != null) ...[
              const SizedBox(width: 12),
              // The row is the focus target; the value is only a look.
              ExcludeFocus(child: _AppleSelectValue(valueLabel!, idiom: idiom)),
            ],
            if (trailing != null) ...[const SizedBox(width: 12), trailing!],
            if (isToggle) ...[
              const SizedBox(width: 12),
              ExcludeFocus(
                child: SizedBox(
                  key: const Key('settings-row-switch-box'),
                  width: ios ? 51 : 51 * 0.8,
                  height: ios ? 31 : 31 * 0.8,
                  child: _appleSwitch(palette, ios: ios),
                ),
              ),
            ],
            if (_kind == _RowKind.navigation ||
                (ios && _kind == _RowKind.select)) ...[
              const SizedBox(width: 6),
              _AppleChevron(ios: ios),
            ],
          ],
        ),
      ),
    );

    final toggleCallback = onChanged;

    // Focus and activation belong to FocusHighlight, exactly as on Material.
    // A toggle row's pointer affordance stays the switch, so only tappable
    // rows get the pressed fill.
    return Opacity(
      opacity: _dimmed ? 0.45 : 1.0,
      child: isToggle
          ? FocusHighlight(
              onActivate: toggleCallback == null
                  ? null
                  : () => toggleCallback(!toggleValue),
              child: MergeSemantics(child: content),
            )
          : FocusHighlight(
              onActivate: onTap,
              autofocus: autofocus,
              child: _PressHighlight(onTap: onTap, child: content),
            ),
    );
  }

  Widget _appleSwitch(MydiaPalette palette, {required bool ios}) {
    final control = CupertinoSwitch(
      value: toggleValue,
      onChanged: onChanged,
      activeTrackColor: palette.primary,
    );
    if (ios) return control;
    // AppKit's small switch. The scale is paint-only, so the switch is laid
    // out at full size inside an unconstrained box and centred in the 0.8 box.
    return OverflowBox(
      maxWidth: 51,
      maxHeight: 31,
      child: Transform.scale(scale: 0.8, child: control),
    );
  }

  Widget _buildMaterial(BuildContext context) {
    final palette = context.palette;
    final scheme = Theme.of(context).colorScheme;
    final isToggle = _kind == _RowKind.toggle;
    final dimmed =
        ((_kind == _RowKind.navigation || _kind == _RowKind.select) &&
            onTap == null) ||
        (isToggle && onChanged == null);
    final subtitleText = subtitle;

    final content = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 52 - 24),
        child: Row(
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    title,
                    style: TextStyle(
                      fontSize: 14,
                      fontWeight: FontWeight.w500,
                      color: danger ? scheme.error : palette.textPrimary,
                    ),
                  ),
                  if (subtitleText != null) ...[
                    const SizedBox(height: 2),
                    _Subtitle(text: subtitleText, dotColor: subtitleDotColor),
                  ],
                ],
              ),
            ),
            if (_kind == _RowKind.select && valueLabel != null) ...[
              const SizedBox(width: 12),
              // The row is the focus target; the button is only a look.
              ExcludeFocus(child: _SelectValue(valueLabel!)),
            ],
            if (trailing != null) ...[const SizedBox(width: 12), trailing!],
            if (isToggle) ...[
              const SizedBox(width: 12),
              // The row is the focus target, so the switch stays out of the
              // traversal order. It remains clickable by pointer: ExcludeFocus
              // only removes focusability, not hit testing.
              ExcludeFocus(
                // A real 40x24 layout box, so the row keeps its 52px
                // height. Frosted's AppSwitch already draws a 40x24 track;
                // Liquid's themed switch is shrunk into the box by FittedBox.
                child: SizedBox(
                  key: const Key('settings-row-switch-box'),
                  width: 40,
                  height: 24,
                  child: GlassStyle.of(context)
                      ? FittedBox(
                          child: AppSwitch(
                            value: toggleValue,
                            onChanged: onChanged,
                            adaptive: true,
                          ),
                        )
                      : AppSwitch(value: toggleValue, onChanged: onChanged),
                ),
              ),
            ],
            if (_kind == _RowKind.navigation) ...[
              const SizedBox(width: 4),
              Icon(Icons.chevron_right, size: 20, color: palette.textDisabled),
            ],
          ],
        ),
      ),
    );

    final toggleCallback = onChanged;

    return Opacity(
      opacity: dimmed ? 0.45 : 1.0,
      // FocusHighlight draws the ring for keyboard and D-pad traversal and
      // activates on Enter, Space or select. A null callback makes it
      // unfocusable, so dimmed and purely informational rows are skipped.
      //
      // A toggle row's pointer affordance is the switch, not the row. Wrapping
      // it in an InkWell would make the whole row look tappable by mouse while
      // doing nothing. Under a remote the whole row is one stop and activating
      // it flips the switch.
      //
      // MergeSemantics folds the title, subtitle and switch into one node so a
      // screen reader names the setting when it announces the switch.
      child: isToggle
          ? FocusHighlight(
              onActivate: toggleCallback == null
                  ? null
                  : () => toggleCallback(!toggleValue),
              child: MergeSemantics(child: content),
            )
          : FocusHighlight(
              onActivate: onTap,
              autofocus: autofocus,
              // The InkWell keeps the pointer ripple. Focus belongs to
              // FocusHighlight, so the InkWell must not also be a stop.
              child: InkWell(
                canRequestFocus: false,
                onTap: onTap,
                child: content,
              ),
            ),
    );
  }
}

/// Paints the pressed-cell fill while a tappable row is pressed,
/// as UIKit and AppKit highlight a cell, and forwards the tap. Focus is not
/// this widget's job: the enclosing [FocusHighlight] owns it.
class _PressHighlight extends StatefulWidget {
  const _PressHighlight({required this.onTap, required this.child});

  final VoidCallback? onTap;
  final Widget child;

  @override
  State<_PressHighlight> createState() => _PressHighlightState();
}

class _PressHighlightState extends State<_PressHighlight> {
  bool _pressed = false;

  void _set(bool pressed) {
    if (_pressed != pressed) setState(() => _pressed = pressed);
  }

  @override
  void didUpdateWidget(_PressHighlight oldWidget) {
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
        color: _pressed && enabled
            ? context.palette.surfaceHigh
            : const Color(0x00000000),
        child: widget.child,
      ),
    );
  }
}

class _AppleChevron extends StatelessWidget {
  const _AppleChevron({required this.ios});

  final bool ios;

  @override
  Widget build(BuildContext context) {
    return Icon(
      ios ? CupertinoIcons.chevron_forward : CupertinoIcons.chevron_right,
      size: ios ? 17 : 13,
      color: context.palette.textDisabled,
    );
  }
}

/// The select value under the Apple idiom: plain secondary text on iOS (the
/// row's chevron follows it), an AppKit popup button on macOS.
class _AppleSelectValue extends StatelessWidget {
  const _AppleSelectValue(this.value, {required this.idiom});

  final String value;
  final SettingsIdiom idiom;

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    if (idiom == SettingsIdiom.ios) {
      return ConstrainedBox(
        key: const Key('settings-row-select-value'),
        constraints: const BoxConstraints(maxWidth: 200),
        child: Text(
          value,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            fontFamily: kAppleSystemFont,
            fontSize: 15,
            color: palette.textSecondary,
          ),
        ),
      );
    }
    return Container(
      key: const Key('settings-row-select-value'),
      constraints: const BoxConstraints(minHeight: 22, maxWidth: 200),
      padding: const EdgeInsets.only(left: 8, right: 4),
      decoration: BoxDecoration(
        color: palette.surfaceHigh,
        borderRadius: BorderRadius.circular(5),
        border: Border.all(color: palette.border, width: 0.5),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(
            child: Text(
              value,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontFamily: kAppleSystemFont,
                fontSize: 13,
                color: palette.textPrimary,
              ),
            ),
          ),
          const SizedBox(width: 4),
          Icon(
            CupertinoIcons.chevron_up_chevron_down,
            size: 11,
            color: palette.textSecondary,
          ),
        ],
      ),
    );
  }
}

class _SelectValue extends StatelessWidget {
  const _SelectValue(this.value);

  final String value;

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    return Container(
      key: const Key('settings-row-select-value'),
      // A minimum, not a fixed height: at large text scales the value grows
      // instead of clipping.
      constraints: const BoxConstraints(minHeight: 30, maxWidth: 200),
      padding: const EdgeInsets.only(left: 10, right: 6),
      decoration: BoxDecoration(
        color: palette.surfaceHigh,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: palette.border),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(
            child: Text(
              value,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 13, color: palette.textPrimary),
            ),
          ),
          const SizedBox(width: 4),
          Icon(Icons.expand_more, size: 16, color: palette.textSecondary),
        ],
      ),
    );
  }
}

class _Subtitle extends StatelessWidget {
  const _Subtitle({required this.text, this.dotColor, this.style});

  final String text;
  final Color? dotColor;

  /// Overrides the Material subtitle style (the Apple idiom's SF type).
  final TextStyle? style;

  static TextStyle _style(MydiaPalette p) =>
      TextStyle(fontSize: 12.5, height: 1.4, color: p.textSecondary);

  @override
  Widget build(BuildContext context) {
    final style = this.style ?? _style(context.palette);
    final color = dotColor;
    if (color == null) return Text(text, style: style);

    return Row(
      children: [
        Container(
          key: const Key('settings-row-status-dot'),
          width: 8,
          height: 8,
          decoration: BoxDecoration(shape: BoxShape.circle, color: color),
        ),
        const SizedBox(width: 7),
        Flexible(child: Text(text, style: style)),
      ],
    );
  }
}
