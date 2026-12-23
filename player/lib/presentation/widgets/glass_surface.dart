import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';

import '../../core/theme/depth_tokens.dart';

/// Mydia's own glass roles, built on the package's [GlassSurface]: the app
/// bar, modal, chrome, sidebar, hover overlay and the playback OSD.
///
/// Plain `GlassSurface(...)`, `GlassSurface.control` and `GlassSurface.faux`
/// come from `liquid_glass_lens`; only these named treatments carry Mydia
/// semantics, so they live here. Colours resolve through the app's
/// `GlassTheme` (see `mydiaGlassTheme` in `app_theme.dart`): the ambient tint
/// for [MydiaGlassSurface.appBar], [MydiaGlassSurface.modal],
/// [MydiaGlassSurface.chrome] and [MydiaGlassSurface.sidebar], the palette
/// border for the modal edge.
///
/// [MydiaGlassSurface.osd] and [MydiaGlassSurface.osdPill] follow
/// `OsdGlass.of`: off keeps the dark card, sampled takes the Liquid Glass
/// recipe, and dry (macOS surface output, no shader) paints dry glass. Their
/// shadows are kept in every mode.
class MydiaGlassSurface extends GlassSurface {
  /// App-bar chrome glass: chrome blur sigma, the ambient ground fill at the
  /// chrome fill opacity, no border, square corners. Pass [opacity] to override
  /// the fill alpha (0.85 for the library/downloads bars, the chrome token
  /// elsewhere). The default fill clears the R10 legibility floor. On Liquid
  /// Glass it is Apple's scroll edge, not glass.
  const MydiaGlassSurface.appBar({
    super.key,
    double opacity = DepthTokens.chromeFillOpacity,
    super.grouped,
    super.child,
  }) : super(
         blurSigma: DepthTokens.blurChrome,
         tint: GlassTint.ground,
         tintOpacity: opacity,
         liquidTintOpacity: GlassTokens.chromeTintOpacity,
         liquidScrollEdge: true,
       );

  /// Modal / sheet glass: modal blur sigma, the ambient surface at the modal
  /// fill opacity, the palette border @0.2 border, radius 20. Takes the panel
  /// Liquid Glass profile, whose frost is the fill: like the kit's dialogs
  /// and sheets it does not darken adaptively. Its content takes the
  /// theme's modal content builder through [GlassModalContent], as the
  /// kit's sheets do.
  MydiaGlassSurface.modal({
    super.key,
    BorderRadius? borderRadius,
    super.shadows,
    super.grouped,
    Widget? child,
  }) : super(
         child: child == null ? null : GlassModalContent(child: child),
         blurSigma: DepthTokens.blurModal,
         tint: GlassTint.surface,
         tintOpacity: DepthTokens.modalFillOpacity,
         liquidTintOpacity: GlassTokens.modalTintOpacity,
         liquidProfile: LiquidGlassProfile.panel,
         borderRadius: borderRadius ?? BorderRadius.circular(20),
         borderAlpha: 0.2,
       );

  /// Chrome glass that follows the ambient tint: the bottom dock pill and the
  /// cast pill. Fill is the tint's surface at [opacity].
  const MydiaGlassSurface.chrome({
    super.key,
    double opacity = DepthTokens.chromeFillOpacity,
    super.borderRadius,
    super.border,
    super.shadows,
    super.grouped,
    super.child,
  }) : super(
         blurSigma: DepthTokens.blurChrome,
         tint: GlassTint.surface,
         tintOpacity: opacity,
         liquidTintOpacity: GlassTokens.chromeTintOpacity,
         liquidAdaptiveMax: GlassTokens.chromeAdaptiveMax,
       );

  /// The floating sidebar and drawer: [MydiaGlassSurface.chrome]'s recipe on
  /// the panel Liquid Glass profile, so a full-height pane reads as frosted
  /// glass rather than a lit lens. Keep its tint, opacity and blur in step
  /// with [MydiaGlassSurface.chrome].
  const MydiaGlassSurface.sidebar({
    super.key,
    double opacity = DepthTokens.chromeFillOpacity,
    super.borderRadius,
    super.border,
    super.shadows,
    super.grouped,
    super.child,
  }) : super(
         blurSigma: DepthTokens.blurChrome,
         tint: GlassTint.surface,
         tintOpacity: opacity,
         liquidTintOpacity: GlassTokens.chromeTintOpacity,
         liquidAdaptiveMax: GlassTokens.chromeAdaptiveMax,
         liquidProfile: LiquidGlassProfile.panel,
       );

  /// Media-card hover overlay glass: hover blur sigma, vertical black gradient
  /// (0.3 -> 0.6), radius 12.
  MydiaGlassSurface.hoverOverlay({
    super.key,
    BorderRadius? borderRadius,
    super.grouped,
    super.child,
  }) : super(
         blurSigma: DepthTokens.blurHoverOverlay,
         gradient: LinearGradient(
           begin: Alignment.topCenter,
           end: Alignment.bottomCenter,
           colors: [
             Colors.black.withValues(alpha: 0.3),
             Colors.black.withValues(alpha: 0.6),
           ],
         ),
         borderRadius: borderRadius ?? BorderRadius.circular(12),
       );

  /// The on-screen-display material: the playback panel, the top-bar pills,
  /// up next, skip segment, the stats panel, and the pickers opened from
  /// them.
  ///
  /// A dense dark card ([DepthTokens.osdFillOpacity]) over a light backdrop
  /// blur, with a uniform hairline and a drop shadow sized by [elevation].
  /// Without Liquid Glass (see `OsdGlass.of`) it renders this card on every
  /// platform: no quality tiers and no package shaders. On iOS and macOS in
  /// the liquid style it is panel glass instead: the shader over the video,
  /// or dry glass where the video cannot be sampled. The shadow stays.
  ///
  /// The shadow sits outside the clip and also beneath the translucent fill,
  /// so it darkens the video the blur samples. That is part of the look;
  /// `osd_legibility_test.dart` does not count on it.
  ///
  /// On web the video is an `HtmlElementView`, and this blur does not reach
  /// it: web renders the unblurred card. Verified in Chromium on 2026-09-19.
  MydiaGlassSurface.osd({
    super.key,
    BorderRadius? borderRadius,
    OsdElevation elevation = OsdElevation.panel,
    super.child,
  }) : super(
         blurSigma: DepthTokens.osdBlurSigma,
         fillColor: DepthTokens.osdTint.withValues(
           alpha: DepthTokens.osdFillOpacity,
         ),
         borderRadius:
             borderRadius ??
             const BorderRadius.all(
               Radius.circular(DepthTokens.radiusOsdPanel),
             ),
         border: Border.all(
           color: DepthTokens.osdHairline,
           width: DepthTokens.rimWidth,
         ),
         shadows: elevation.shadows,
         liquidProfile: LiquidGlassProfile.panel,
         liquidAdaptiveMax: GlassTokens.modalAdaptiveMax,
         osdRole: OsdRole.panel,
       );

  /// The OSD material for pills (the top bar's pills and the touch
  /// transport's skip pills): the [MydiaGlassSurface.osd] fill, hairline and
  /// radius family with **no** blur.
  ///
  /// The top-bar pills sit over raw video (there is no top scrim) and the
  /// bottom bar has no pills, so a [BackdropFilter] per pill would cost a blur
  /// pass for no visible gain. Sits at the pill elevation
  /// ([OsdElevation.pill]). On Liquid Glass it is lens glass (sampled or dry)
  /// with the same pill shadow.
  MydiaGlassSurface.osdPill({
    super.key,
    BorderRadius? borderRadius,
    super.child,
  }) : super(
         blurSigma: DepthTokens.blurNone,
         live: false,
         fillColor: DepthTokens.osdTint.withValues(
           alpha: DepthTokens.osdFillOpacity,
         ),
         borderRadius:
             borderRadius ??
             const BorderRadius.all(Radius.circular(DepthTokens.radiusOsdPill)),
         border: Border.all(
           color: DepthTokens.osdHairline,
           width: DepthTokens.rimWidth,
         ),
         shadows: OsdElevation.pill.shadows,
         liquidAdaptiveMax: GlassTokens.controlAdaptiveMax,
         osdRole: OsdRole.pill,
       );
}
