import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:liquid_glass_lens/liquid_glass_lens.dart';

/// Whether the video is drawn to a native surface the shader cannot sample.
final videoSurfaceOutputProvider =
    NotifierProvider<VideoSurfaceOutputNotifier, bool>(
      VideoSurfaceOutputNotifier.new,
    );

class VideoSurfaceOutputNotifier extends Notifier<bool> {
  /// Screens whose native surface currently holds the video. Tracked here, not
  /// per screen, so an outgoing screen that installs or disposes late can only
  /// retract its own claim and never the incoming screen's.
  final Set<Object> _owners = {};

  @override
  bool build() => false;

  void claim(Object owner) {
    _owners.add(owner);
    _publish();
  }

  void release(Object owner) {
    _owners.remove(owner);
    _publish();
  }

  void _publish() {
    // The player's dispose microtask can land after the container is gone.
    if (!ref.mounted) return;
    state = _owners.isNotEmpty;
  }
}

/// Resolves the playback OSD's [OsdGlassMode] from the app's glass style, the
/// Reduce Transparency flag, the shader and [videoSurfaceOutputProvider], and
/// provides it to `OsdGlass.of` through the package's [OsdGlassScope].
///
/// Mounted once in `MaterialApp.router`'s builder, below
/// [GlassAccessibilityHost] so it sees the accessibility flags.
class OsdGlassHost extends ConsumerWidget {
  const OsdGlassHost({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context, WidgetRef ref) => OsdGlassScope(
    mode: resolveOsdGlassMode(
      liquidStyle: GlassStyle.of(context),
      isWeb: kIsWeb,
      platform: defaultTargetPlatform,
      reduceTransparency: GlassAccessibilityScope.of(context)
          .reduceTransparency,
      shaderAvailable: LiquidGlassSupport.available,
      surfaceOutput: ref.watch(videoSurfaceOutputProvider),
    ),
    child: child,
  );
}
