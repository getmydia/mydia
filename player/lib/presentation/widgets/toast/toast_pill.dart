import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/theme/colors.dart';
import '../../../core/theme/depth_tokens.dart';
import '../../../core/theme/palette.dart';
import '../../../core/theme/surface_roles.dart';
import 'toast_models.dart';

/// The glass pill a toast renders as.
///
/// Pure presentation. Timing, hover, swipe and placement live in
/// `ToastLayer`. Every kind shares the same neutral glass; only the leading
/// glyph carries severity, the way the palette keeps chrome neutral and lets
/// poster art carry the colour.
class ToastPill extends StatelessWidget {
  const ToastPill({super.key, required this.entry, this.onAction});

  final ToastEntry entry;

  /// Called when the action button is pressed. The button renders whenever
  /// [ToastEntry.action] is set.
  final VoidCallback? onAction;

  /// Liquid only (Frosted uses an opaque `surfaceHigh`). Browse-chrome density: at or above
  /// [DepthTokens.glassLegibilityFloor], so text stays legible over bright
  /// artwork behind the blur.
  static Color fill(MydiaPalette p) =>
      p.surfaceHigh.withValues(alpha: DepthTokens.chromeFillOpacity);

  /// Liquid Glass: a capsule. The pill is held at [liquidMinHeight] so its
  /// radius is half its height for a single line.
  static const double liquidMinHeight = 48;
  static const BorderRadius liquidRadius = BorderRadius.all(
    Radius.circular(liquidMinHeight / 2),
  );

  /// Frosted: fully rounded, any line count.
  static const BorderRadius _frostedRadius = BorderRadius.all(
    Radius.circular(999),
  );

  static const List<BoxShadow> _frostedShadow = [
    BoxShadow(color: Color(0x8C000000), blurRadius: 32, offset: Offset(0, 12)),
    BoxShadow(color: Color(0x66000000), blurRadius: 6, offset: Offset(0, 2)),
  ];

  static const double _padHorizontal = 16;
  static const double _padVertical = 12;

  static const EdgeInsets _padding = EdgeInsets.symmetric(
    horizontal: _padHorizontal,
    vertical: _padVertical,
  );

  /// The action never takes more than half the pill's content width.
  ///
  /// [ToastMetrics.maxWidth] governs the pill, so a long or localised label
  /// must yield to the cap rather than run past it and be silently cut off by
  /// `GlassSurface`'s `ClipRRect`. Wrapping the button in a [Flexible] would
  /// bound it too, but a [Row] splits space by flex factor rather than by
  /// need: two flexible children split the free width evenly, so a short
  /// label would silently shrink the message with it. Bounding the button's
  /// intrinsic width instead leaves the message the whole remainder, so a
  /// short-label pill lays out exactly as an unbounded action would. The row
  /// then fits any parent at least 234 wide (a 194 cap plus the 28 glyph and
  /// 12 gap), which is narrower than any supported window once the layer's
  /// 16px gutters are taken off it.
  static const double _maxActionWidth =
      (ToastMetrics.maxWidth - 2 * _padHorizontal) / 2;

  @override
  Widget build(BuildContext context) {
    final palette = context.palette;
    final leading = _leading(palette);
    final action = entry.action;
    final liquid = GlassStyle.of(context);
    final shape = liquid ? liquidRadius : _frostedRadius;
    // The layer sits above the Navigator, outside any Scaffold, so the pill
    // brings its own Material for the text style and the action button's ink.
    final body = Material(
      type: MaterialType.transparency,
      child: Container(
        constraints: BoxConstraints(minHeight: liquid ? liquidMinHeight : 0),
        padding: _padding,
        // The outer Row centres the content in the height the minimum
        // forces; it stays as narrow as its content.
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Flexible(
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (leading != null) ...[leading, const SizedBox(width: 10)],
                  Flexible(
                    child: Text(
                      entry.message,
                      maxLines: ToastMetrics.maxLines,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: palette.textPrimary,
                        fontSize: 14,
                      ),
                    ),
                  ),
                  if (action != null) ...[
                    const SizedBox(width: 12),
                    ConstrainedBox(
                      constraints: const BoxConstraints(
                        maxWidth: _maxActionWidth,
                      ),
                      child: TextButton(
                        key: const Key('toast-action'),
                        onPressed: onAction,
                        style: TextButton.styleFrom(
                          // The OSD-legible accent: the pill's fill is
                          // lighter than the window, and a macOS system
                          // accent kept exact for the window (blue, 3.8:1)
                          // falls short of 4.5:1 on it.
                          foregroundColor: palette.primaryOnOsd,
                          minimumSize: const Size(0, 32),
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                        ),
                        child: Text(
                          action.label,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
          ],
        ),
      ),
    );
    return Semantics(
      container: true,
      liveRegion: true,
      child: ConstrainedBox(
        key: const Key('toast-pill'),
        constraints: const BoxConstraints(maxWidth: ToastMetrics.maxWidth),
        child: liquid
            ? DecoratedBox(
                // The shadow lives on an outer box because GlassSurface clips
                // its own blurred fill, the same split `BottomNav` uses.
                decoration: BoxDecoration(
                  borderRadius: shape,
                  boxShadow: DepthTokens.chrome,
                ),
                child: GlassSurface(
                  blurSigma: DepthTokens.blurChrome,
                  fillColor: fill(palette),
                  borderRadius: shape,
                  border: Border.all(
                    color: DepthTokens.rimColor,
                    width: DepthTokens.rimWidth,
                  ),
                  child: body,
                ),
              )
            : DecoratedBox(
                key: const Key('toast-pill-frosted'),
                // Frosted: an opaque card with a hairline edge and a
                // two-layer shadow (ambient plus direct). No backdrop blur.
                decoration: BoxDecoration(
                  color: palette.surfaceHigh,
                  borderRadius: shape,
                  border: Border.all(color: context.surfaceRoles.hairline),
                  boxShadow: _frostedShadow,
                ),
                child: body,
              ),
      ),
    );
  }

  Widget? _leading(MydiaPalette palette) {
    switch (entry.kind) {
      case ToastKind.info:
        final icon = entry.icon;
        if (icon == null) return null;
        return Icon(icon, size: 18, color: palette.textSecondary);
      case ToastKind.success:
        return const Icon(
          Icons.check_circle_rounded,
          size: 18,
          color: AppColors.success,
        );
      case ToastKind.error:
        return const Icon(
          Icons.error_rounded,
          size: 18,
          color: AppColors.error,
        );
      case ToastKind.progress:
        return SizedBox(
          width: 16,
          height: 16,
          child: CircularProgressIndicator(
            strokeWidth: 2,
            color: palette.primary,
          ),
        );
    }
  }
}
