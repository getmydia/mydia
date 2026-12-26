import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';

import '../../window/window_controller_native.dart';
import '../../window/window_fullscreen.dart';
import '../platform_features.dart';
import 'fullscreen_backend.dart';
import 'fullscreen_mode.dart';
import 'fullscreen_report.dart';

FullscreenBackend createFullscreenBackend({
  required ValueChanged<bool> onChange,
  required FullscreenFailureSink onFailure,
}) => NativeFullscreenBackend(onChange: onChange);

/// Native desktop fullscreen. It calls the two media_kit helpers, which drive
/// the OS window through a method channel (`video_texture.dart:479`). On native
/// mobile it reports [FullscreenMode.unsupported]: there
/// `PlayerPresentationLeaseController` hides the system bars for the whole
/// player session, so there is nothing to toggle.
///
/// What is new is where state comes from. On desktop it republishes the
/// existing `windowFullscreen` signal rather than assuming, so the green
/// button, the View menu and Cmd+Ctrl+F are all reflected — the exact reason
/// `WindowFullscreenController` was written. That controller stays the only
/// writer of the signal; this only listens.
///
/// It takes no `onFailure`: neither `defaultEnterNativeFullscreen` nor
/// `defaultExitNativeFullscreen` reports one, so inventing failures here would
/// be the same guessing the web backend was fixed to stop doing.
class NativeFullscreenBackend implements FullscreenBackend {
  NativeFullscreenBackend({
    required this.onChange,
    @visibleForTesting this._windowSignal,
    @visibleForTesting this._isDesktop,
    @visibleForTesting this._isWindows,
    @visibleForTesting VoidCallback? onEnterNative,
    @visibleForTesting VoidCallback? onExitNative,
    @visibleForTesting Future<bool> Function()? readWindowFullscreen,
  }) : _onEnterNative = onEnterNative ?? defaultEnterNativeFullscreen,
       _onExitNative = onExitNative ?? defaultExitNativeFullscreen,
       _readWindowFullscreen =
           readWindowFullscreen ?? nativeWindowController().isFullScreen {
    if (mode != FullscreenMode.osWindow) return;
    // From construction, not from [attach]: the window can already be
    // fullscreen when an episode advance builds a new screen, and that screen
    // must know it while its own player is still loading.
    _effectiveWindowSignal.addListener(_republish);
    if (_effectiveWindowSignal.value) _republish();
  }

  final ValueChanged<bool> onChange;
  final ValueNotifier<bool>? _windowSignal;
  final bool? _isDesktop;
  final bool? _isWindows;
  final VoidCallback _onEnterNative;
  final VoidCallback _onExitNative;
  final Future<bool> Function() _readWindowFullscreen;

  bool get _effectiveIsDesktop => _isDesktop ?? PlatformFeatures.isDesktop;
  bool get _effectiveIsWindows => _isWindows ?? PlatformFeatures.isWindows;
  ValueNotifier<bool> get _effectiveWindowSignal =>
      _windowSignal ?? windowFullscreenSignal;

  /// Fixed for the life of the backend: desktop always has a window to
  /// fullscreen, and native mobile never has a route. It is a notifier rather
  /// than a constant only because the interface is shaped for web, where
  /// readiness genuinely changes.
  late final ValueNotifier<bool> _ready = ValueNotifier<bool>(
    _effectiveIsDesktop,
  );

  @override
  ValueListenable<bool> get ready => _ready;

  @override
  FullscreenMode get mode => _effectiveIsDesktop
      ? FullscreenMode.osWindow
      : FullscreenMode.unsupported;

  @override
  FullscreenReport get report =>
      FullscreenReport(mode: mode, ready: _ready.value);

  /// Nothing to bind: the OS window is the route, not the player.
  @override
  void attach(Player player) {}

  void _republish() => onChange(_effectiveWindowSignal.value);

  @override
  void enter() {
    if (mode == FullscreenMode.unsupported) return;
    _onEnterNative();
    // Windows has no OS-level fullscreen event callback (Win32 borderless
    // fullscreen is just a resized style-stripped window, and media_kit_video
    // does not emit window events), so it reports optimistically and keeps
    // the app-wide `windowFullscreenSignal` in sync.
    if (_effectiveIsWindows) {
      _effectiveWindowSignal.value = true;
    }
  }

  @override
  void exit() {
    if (mode == FullscreenMode.unsupported) return;
    _onExitNative();
    if (_effectiveIsWindows) {
      _effectiveWindowSignal.value = false;
    }
  }

  /// Asks the window rather than trusting [observed].
  ///
  /// On macOS the fullscreen signal can miss a transition, and then the
  /// observed state stays false while the window is fullscreen. Choosing from
  /// it turned every tap into another enter, which AppKit ignores, so the
  /// viewer had no way out during playback. The live read costs nothing that
  /// matters here: unlike web, nothing on native needs user activation.
  ///
  /// Not on Windows. There nativeapi's `IsFullScreen` only knows windows it
  /// fullscreened itself, and media_kit fullscreens through its own Win32
  /// channel, so the read is always false and every tap would enter again.
  /// The optimistic bookkeeping in [enter] and [exit] keeps [observed] right.
  @override
  void toggle(bool observed) {
    if (mode == FullscreenMode.unsupported) return;
    if (_effectiveIsWindows) {
      observed ? exit() : enter();
      return;
    }
    unawaited(_toggleFromWindow(observed));
  }

  Future<void> _toggleFromWindow(bool observed) async {
    var fullscreen = observed;
    try {
      fullscreen = await _readWindowFullscreen();
    } catch (e) {
      debugPrint('[NativeFullscreen] Failed to read window state: $e');
    }
    if (_disposed) return;
    fullscreen ? exit() : enter();
  }

  bool _disposed = false;

  @override
  void dispose() {
    _disposed = true;
    if (mode == FullscreenMode.osWindow) {
      _effectiveWindowSignal.removeListener(_republish);
    }
    _ready.dispose();
  }
}
