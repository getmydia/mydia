/// Control and bar sizes from the iOS 27 kit that Mydia's own Liquid Glass
/// layouts use (the tab bar, the hero's Play pill), read only when
/// `GlassStyle.liquid` is on. The glass kit in `liquid_glass_lens` keeps its
/// own copy for its controls; these must match it.
abstract final class LiquidKitGeometry {
  static const double buttonLarge = 50; // kit Buttons / Large
  static const double minHitTarget = 44;
  static const double tabBarHeight = 62; // kit Tab Bars / iPhone
  static const double tabSelectionHeight = 54;
  static const double tabSelectionInset = 4;
}
