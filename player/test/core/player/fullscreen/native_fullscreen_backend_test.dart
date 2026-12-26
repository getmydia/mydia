import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/fullscreen/fullscreen_backend_native.dart';
import 'package:player/core/player/fullscreen/fullscreen_mode.dart';

void main() {
  group('NativeFullscreenBackend', () {
    test('on Windows, enter and exit update state and window signal optimistically', () {
      final changes = <bool>[];
      final windowSignal = ValueNotifier<bool>(false);
      var nativeEnterCalls = 0;
      var nativeExitCalls = 0;

      final backend = NativeFullscreenBackend(
        onChange: changes.add,
        isDesktop: true,
        windowSignal: windowSignal,
        isWindows: true,
        onEnterNative: () => nativeEnterCalls++,
        onExitNative: () => nativeExitCalls++,
      );
      addTearDown(backend.dispose);

      expect(backend.mode, FullscreenMode.osWindow);

      backend.enter();
      expect(nativeEnterCalls, 1);
      expect(windowSignal.value, isTrue);
      expect(changes, [true]);

      backend.exit();
      expect(nativeExitCalls, 1);
      expect(windowSignal.value, isFalse);
      expect(changes, [true, false]);
    });

    test(
      'on Windows with player attached, each transition reports exactly once',
      () {
        final changes = <bool>[];
        final windowSignal = ValueNotifier<bool>(false);
        var nativeEnterCalls = 0;
        var nativeExitCalls = 0;

        final backend = NativeFullscreenBackend(
          onChange: changes.add,
          isDesktop: true,
          windowSignal: windowSignal,
          isWindows: true,
          onEnterNative: () => nativeEnterCalls++,
          onExitNative: () => nativeExitCalls++,
        );
        addTearDown(backend.dispose);

        final player = Player(platformPlayer: _FakePlatformPlayer());
        backend.attach(player);
        expect(changes, isEmpty);

        backend.enter();
        expect(nativeEnterCalls, 1);
        expect(windowSignal.value, isTrue);
        // exactly once for enter (republished via windowSignal)
        expect(changes, [true]);

        backend.exit();
        expect(nativeExitCalls, 1);
        expect(windowSignal.value, isFalse);
        // exactly once for exit (republished via windowSignal)
        expect(changes, [true, false]);
      },
    );

    test('on non-Windows desktop, enter does not optimistically report', () {
      final changes = <bool>[];
      final windowSignal = ValueNotifier<bool>(false);
      var nativeEnterCalls = 0;

      final backend = NativeFullscreenBackend(
        onChange: changes.add,
        isDesktop: true,
        windowSignal: windowSignal,
        isWindows: false,
        onEnterNative: () => nativeEnterCalls++,
      );
      addTearDown(backend.dispose);

      backend.enter();
      expect(nativeEnterCalls, 1);
      // Non-Windows desktop waits for the OS event through windowFullscreen
      expect(changes, isEmpty);
      expect(windowSignal.value, isFalse);
    });

    test('follows windowSignal', () {
      final changes = <bool>[];
      final windowSignal = ValueNotifier<bool>(false);

      final backend = NativeFullscreenBackend(
        onChange: changes.add,
        isDesktop: true,
        windowSignal: windowSignal,
        isWindows: false,
        onEnterNative: () {},
        onExitNative: () {},
      );
      addTearDown(backend.dispose);

      final player = Player(platformPlayer: _FakePlatformPlayer());
      backend.attach(player);

      expect(changes, isEmpty);

      windowSignal.value = true;
      expect(changes, [true]);

      windowSignal.value = false;
      expect(changes, [true, false]);
    });

    test('built inside a fullscreen window, reports it before any player is '
        'attached', () {
      final changes = <bool>[];
      final windowSignal = ValueNotifier<bool>(true);

      final backend = NativeFullscreenBackend(
        onChange: changes.add,
        isDesktop: true,
        windowSignal: windowSignal,
        isWindows: false,
        onEnterNative: () {},
        onExitNative: () {},
      );
      addTearDown(backend.dispose);

      expect(changes, [true]);

      windowSignal.value = false;
      expect(changes, [true, false]);
    });

    test('dispose removes listener from windowSignal', () {
      final changes = <bool>[];
      final windowSignal = ValueNotifier<bool>(false);

      final backend = NativeFullscreenBackend(
        onChange: changes.add,
        isDesktop: true,
        windowSignal: windowSignal,
        isWindows: false,
        onEnterNative: () {},
        onExitNative: () {},
      );

      final player = Player(platformPlayer: _FakePlatformPlayer());
      backend.attach(player);

      backend.dispose();

      windowSignal.value = true;
      // Should not have received the update after dispose
      expect(changes, isEmpty);
    });

    test('on macOS, toggle exits when the window is fullscreen even though '
        'the signal missed the transition', () async {
      final windowSignal = ValueNotifier<bool>(false);
      var nativeEnterCalls = 0;
      var nativeExitCalls = 0;

      final backend = NativeFullscreenBackend(
        onChange: (_) {},
        isDesktop: true,
        windowSignal: windowSignal,
        isWindows: false,
        onEnterNative: () => nativeEnterCalls++,
        onExitNative: () => nativeExitCalls++,
        readWindowFullscreen: () async => true,
      );
      addTearDown(backend.dispose);

      backend.toggle(windowSignal.value);
      await pumpEventQueue();

      expect(nativeExitCalls, 1);
      expect(nativeEnterCalls, 0);
    });

    test('toggle enters when the live window is not fullscreen', () async {
      var nativeEnterCalls = 0;
      var nativeExitCalls = 0;

      final backend = NativeFullscreenBackend(
        onChange: (_) {},
        isDesktop: true,
        windowSignal: ValueNotifier<bool>(true),
        isWindows: false,
        onEnterNative: () => nativeEnterCalls++,
        onExitNative: () => nativeExitCalls++,
        readWindowFullscreen: () async => false,
      );
      addTearDown(backend.dispose);

      backend.toggle(true);
      await pumpEventQueue();

      expect(nativeEnterCalls, 1);
      expect(nativeExitCalls, 0);
    });

    test('toggle falls back to the observed state when the window cannot be '
        'read', () async {
      var nativeEnterCalls = 0;
      var nativeExitCalls = 0;

      final backend = NativeFullscreenBackend(
        onChange: (_) {},
        isDesktop: true,
        windowSignal: ValueNotifier<bool>(true),
        isWindows: false,
        onEnterNative: () => nativeEnterCalls++,
        onExitNative: () => nativeExitCalls++,
        readWindowFullscreen: () async => throw StateError('no window'),
      );
      addTearDown(backend.dispose);

      backend.toggle(true);
      await pumpEventQueue();

      expect(nativeExitCalls, 1);
      expect(nativeEnterCalls, 0);
    });

    test(
      'a toggle whose window read lands after dispose does nothing',
      () async {
        final read = Completer<bool>();
        var nativeCalls = 0;

        final backend = NativeFullscreenBackend(
          onChange: (_) {},
          isDesktop: true,
          windowSignal: ValueNotifier<bool>(false),
          isWindows: false,
          onEnterNative: () => nativeCalls++,
          onExitNative: () => nativeCalls++,
          readWindowFullscreen: () => read.future,
        );

        backend.toggle(false);
        backend.dispose();
        read.complete(true);
        await pumpEventQueue();

        expect(nativeCalls, 0);
      },
    );

    test('on Windows, toggle goes by the observed state: nativeapi never '
        'sees media_kit\'s fullscreen and always reads false', () async {
      var nativeEnterCalls = 0;
      var nativeExitCalls = 0;

      final backend = NativeFullscreenBackend(
        onChange: (_) {},
        isDesktop: true,
        windowSignal: ValueNotifier<bool>(true),
        isWindows: true,
        onEnterNative: () => nativeEnterCalls++,
        onExitNative: () => nativeExitCalls++,
        readWindowFullscreen: () async => false,
      );
      addTearDown(backend.dispose);

      backend.toggle(true);
      await pumpEventQueue();

      expect(nativeExitCalls, 1);
      expect(nativeEnterCalls, 0);
    });

    test('on native mobile there is no fullscreen route: the player is '
        'already immersive, so the button must not draw', () {
      final changes = <bool>[];
      var nativeEnterCalls = 0;
      var nativeExitCalls = 0;

      final backend = NativeFullscreenBackend(
        onChange: changes.add,
        isDesktop: false,
        isWindows: false,
        onEnterNative: () => nativeEnterCalls++,
        onExitNative: () => nativeExitCalls++,
      );
      addTearDown(backend.dispose);

      expect(backend.mode, FullscreenMode.unsupported);
      expect(backend.ready.value, isFalse);

      backend.enter();
      backend.exit();

      expect(nativeEnterCalls, 0);
      expect(nativeExitCalls, 0);
      expect(changes, isEmpty);
    });
  });
}

class _FakePlatformPlayer extends PlatformPlayer {
  _FakePlatformPlayer() : super(configuration: const PlayerConfiguration());
}
