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
    bool Function()? deferPause,
  }) : _player = player,
       _wakelock = wakelock ?? ScreenWakelockCounter.shared,
       _deferPause = deferPause ?? _never {
    _backgrounded = _isBackground(WidgetsBinding.instance.lifecycleState);
    _playing = player.stream.playing.listen(_onPlaying);
    _lifecycle = AppLifecycleListener(onStateChange: handleLifecycle);
    _onPlaying(player.state.playing);
  }

  static bool _never() => false;

  final Player _player;
  final ScreenWakelockCounter _wakelock;

  /// True while a source switch is in flight. The switch plays its
  /// replacement and waits for the position to move past the first value it
  /// sees; a pause landing on that value would time the switch out and end
  /// the new source's session. So playback that started in the background
  /// is paused on the first position event after the switch has landed.
  final bool Function() _deferPause;
  late final StreamSubscription<bool> _playing;
  late final AppLifecycleListener _lifecycle;
  bool _holding = false;
  bool _disposed = false;

  /// Whether the app is in the background now. Playback that starts then (a
  /// load that finishes after the phone locked, a retry, an auto-advance, a
  /// source switch) had no transition left to pause it on, so it is paused
  /// once its position first moves. Not sooner: a source switch waits for
  /// that advance before it lands, and a player paused at its first frame
  /// would time the switch out and end the new source's session.
  bool _backgrounded = false;

  /// Waiting for playback that started in the background to advance.
  StreamSubscription<Duration>? _pauseOnAdvance;

  static bool _isBackground(AppLifecycleState? state) =>
      state == AppLifecycleState.paused || state == AppLifecycleState.detached;

  void _onPlaying(bool playing) {
    if (_disposed || playing == _holding) return;
    if (playing && _backgrounded) _armPauseOnAdvance();
    if (!playing) _cancelPauseOnAdvance();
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
  ///
  /// `hidden` sits between `inactive` and `paused` in both directions, so it
  /// leaves the background flag as it was.
  void handleLifecycle(AppLifecycleState state) {
    if (_disposed) return;
    if (state == AppLifecycleState.inactive ||
        state == AppLifecycleState.resumed) {
      _backgrounded = false;
      _cancelPauseOnAdvance();
    }
    if (!_isBackground(state)) return;
    _backgrounded = true;
    if (!_player.state.playing) return;
    // Mid-switch, the replacement may not have advanced yet: pausing now
    // would stall the switch, so pause once it has landed.
    if (_deferPause()) {
      _armPauseOnAdvance();
    } else {
      _pauseForBackground();
    }
  }

  void _armPauseOnAdvance() {
    _cancelPauseOnAdvance();
    final start = _player.state.position;
    _pauseOnAdvance = _player.stream.position.listen((position) {
      if (position == start || _deferPause()) return;
      _cancelPauseOnAdvance();
      if (_backgrounded && _player.state.playing) _pauseForBackground();
    });
  }

  void _cancelPauseOnAdvance() {
    unawaited(_pauseOnAdvance?.cancel());
    _pauseOnAdvance = null;
  }

  void _pauseForBackground() {
    debugPrint('[Playback] paused for background');
    unawaited(_player.pause());
  }

  void dispose() {
    if (_disposed) return;
    _onPlaying(false);
    _disposed = true;
    _cancelPauseOnAdvance();
    unawaited(_playing.cancel());
    _lifecycle.dispose();
  }
}
