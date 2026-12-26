import 'package:flutter/scheduler.dart';

import 'fullscreen_controller.dart';
import 'fullscreen_mode.dart';

/// Keeps fullscreen across a change of player screen.
///
/// The source player route and the queue player build a new `PlayerScreen`,
/// with a new [FullscreenController], for every item. The incoming screen
/// joins before the outgoing one leaves (see
/// `test/core/router/player_route_handoff_test.dart`), so a screen that leaves
/// others behind was replaced and must not touch fullscreen. Only when the
/// last one leaves, and a frame passes with nobody joining, has the viewer
/// closed the player.
///
/// The same shape as `PlayerWindowSession`, which does this for the window's
/// size.
class FullscreenSession {
  FullscreenSession({void Function(VoidCallback callback)? afterFrame})
    : _afterFrame = afterFrame ?? _runAfterFrame;

  final void Function(VoidCallback callback) _afterFrame;
  final Set<FullscreenController> _members = {};

  void join(FullscreenController controller) => _members.add(controller);

  /// Takes [controller] over from its screen: exits fullscreen if the player
  /// is closing, and disposes it. The caller must already have removed its
  /// listeners, because an exit can report synchronously.
  void leave(FullscreenController controller) {
    if (!_members.remove(controller)) return;

    // This fullscreen belongs to the outgoing media element, which the next
    // screen does not reuse, so there is nothing to hand over.
    if (controller.mode == FullscreenMode.nativeVideoElement) {
      _exitAndDispose(controller);
      return;
    }
    if (_members.isNotEmpty) {
      controller.dispose();
      return;
    }
    _afterFrame(() {
      if (_members.isEmpty) {
        _exitAndDispose(controller);
      } else {
        controller.dispose();
      }
    });
  }

  void _exitAndDispose(FullscreenController controller) {
    if (controller.isFullscreen.value) controller.exit();
    controller.dispose();
  }

  static void _runAfterFrame(VoidCallback callback) {
    SchedulerBinding.instance
      ..addPostFrameCallback((_) => callback())
      ..ensureVisualUpdate();
  }
}

/// The session every `PlayerScreen` shares.
final FullscreenSession playerFullscreenSession = FullscreenSession();
