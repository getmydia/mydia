import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/cast/cast_providers.dart';
import '../../l10n/l10n.dart';
import 'cast_bar/cast_bar_state.dart';
import 'cast_visuals.dart';

/// The cast affordance, drawn flat at the end of every `WindowTitleRow`.
///
/// Renders nothing when the current build has no cast capability at all
/// (e.g. web), so unsupported builds show no dead affordance.
///
/// Every visual comes from [castVisualsFor]. Glyphs are the bare Material
/// family, which is what the app bars this sits in use; the playback chrome's
/// own affordance is `CastChromeIcon`, which draws the `_rounded` family
/// instead.
class CastButton extends ConsumerWidget {
  final VoidCallback onPressed;

  /// Draw as a `GlassIconButton`, for title rows that float over a hero.
  final bool glass;

  const CastButton({super.key, required this.onPressed, this.glass = false});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (!ref.watch(castCapabilitiesProvider).any) {
      return const SizedBox.shrink();
    }

    final connection = ref.watch(castConnectionProvider);
    final device = ref.watch(castDisplayDeviceProvider);
    final visuals = castVisualsFor(context.l10n, connection, device?.name);
    final glyph = visuals.connected ? Icons.cast_connected : Icons.cast;

    final glyphIcon = connection == CastConnection.connecting
        ? Stack(
            alignment: Alignment.center,
            children: [
              Icon(glyph, color: visuals.color, size: 16),
              const SizedBox(
                width: 24,
                height: 24,
                child: CircularProgressIndicator(
                  strokeWidth: 2,
                  color: Colors.blue,
                ),
              ),
            ],
          )
        : Icon(glyph, color: visuals.color);

    // A "Playing on X" banner the user hid is still current. The dot is the
    // only hint; opening the picker is what brings the banner back.
    final icon = ref.watch(castBarAmbientHiddenProvider)
        ? Badge(
            key: const Key('cast-button-ambient-dot'),
            smallSize: 6,
            backgroundColor: visuals.color,
            child: glyphIcon,
          )
        : glyphIcon;

    if (glass) {
      return GlassIconButton(
        key: const Key('cast-button'),
        icon: icon,
        diameter: LiquidGeometry.toolbarButton,
        onPressed: onPressed,
        tooltip: visuals.tooltip,
      );
    }
    return IconButton(
      key: const Key('cast-button'),
      icon: icon,
      onPressed: onPressed,
      tooltip: visuals.tooltip,
    );
  }
}
