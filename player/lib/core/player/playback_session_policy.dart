/// The playback rules that hold whichever video output draws the picture:
/// the screen stays on while playing, and playback pauses when the app goes
/// to the background.
///
/// media_kit's `Video` applies both itself, but the mpv surface (iOS 16+,
/// macOS, Windows) never builds `Video`, and lost them. `PlayerScreen` owns
/// one of these per `Player` and builds `Video` with its own copies off. See
/// `design/specs/2026-12-06-player-playback-session-policy-design.md`.
library;

import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:media_kit/media_kit.dart';

import 'screen_wakelock.dart';

class PlaybackSessionPolicy {
  PlaybackSessionPolicy({
    required Player player,
    ScreenWakelockCounter? wakelock,
  }) : _player = player,
       _wakelock = wakelock ?? ScreenWakelockCounter.shared {
    _playing = player.stream.playing.listen(_onPlaying);
    _lifecycle = AppLifecycleListener(onStateChange: handleLifecycle);
    _onPlaying(player.state.playing);
  }

  final Player _player;
  final ScreenWakelockCounter _wakelock;
  late final StreamSubscription<bool> _playing;
  late final AppLifecycleListener _lifecycle;
  bool _holding = false;
  bool _disposed = false;

  void _onPlaying(bool playing) {
    if (_disposed || playing == _holding) return;
    _holding = playing;
    if (playing) {
      _wakelock.acquire();
      debugPrint('[Playback] wakelock on');
    } else {
      _wakelock.release();
      debugPrint('[Playback] wakelock off');
    }
  }

  /// Pauses on `paused` and `detached`, the states `Video` reacts to.
  /// `inactive` fires for Control Center and call banners, and desktop
  /// minimize reports `hidden`, so neither pauses. Nothing resumes playback.
  void handleLifecycle(AppLifecycleState state) {
    if (_disposed) return;
    if (state != AppLifecycleState.paused &&
        state != AppLifecycleState.detached) {
      return;
    }
    if (!_player.state.playing) return;
    debugPrint('[Playback] paused for background');
    unawaited(_player.pause());
  }

  void dispose() {
    if (_disposed) return;
    _onPlaying(false);
    _disposed = true;
    unawaited(_playing.cancel());
    _lifecycle.dispose();
  }
}
