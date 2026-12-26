import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/fullscreen/fullscreen_backend.dart';
import 'package:player/core/player/fullscreen/fullscreen_controller.dart';
import 'package:player/core/player/fullscreen/fullscreen_mode.dart';
import 'package:player/core/player/fullscreen/fullscreen_report.dart';
import 'package:player/core/player/fullscreen/fullscreen_session.dart';

void main() {
  late List<VoidCallback> deferred;
  late FullscreenSession session;

  setUp(() {
    deferred = [];
    session = FullscreenSession(afterFrame: deferred.add);
  });

  void endFrame() {
    final callbacks = [...deferred];
    deferred.clear();
    for (final callback in callbacks) {
      callback();
    }
  }

  (FullscreenController, _Backend) joined({
    FullscreenMode mode = FullscreenMode.osWindow,
    bool fullscreen = true,
  }) {
    late _Backend backend;
    final controller = FullscreenController(
      backendFactory: (onChange, _) => backend = _Backend(mode),
      state: ValueNotifier(fullscreen),
    );
    session.join(controller);
    return (controller, backend);
  }

  test('a screen that was replaced leaves fullscreen alone', () {
    final (first, firstBackend) = joined();
    final (_, secondBackend) = joined();

    session.leave(first);
    endFrame();

    expect(firstBackend.log, ['dispose']);
    expect(secondBackend.log, isEmpty);
  });

  test('the last screen exits fullscreen before it is disposed', () {
    final (controller, backend) = joined();

    session.leave(controller);
    expect(backend.log, isEmpty);
    endFrame();

    expect(backend.log, ['exit', 'dispose']);
  });

  test('a screen joining before the frame ends takes fullscreen over', () {
    final (first, firstBackend) = joined();

    session.leave(first);
    joined();
    endFrame();

    expect(firstBackend.log, ['dispose']);
  });

  test('closing a windowed player exits nothing', () {
    final (controller, backend) = joined(fullscreen: false);

    session.leave(controller);
    endFrame();

    expect(backend.log, ['dispose']);
  });

  test('the video element route is never handed over', () {
    final (first, firstBackend) = joined(
      mode: FullscreenMode.nativeVideoElement,
    );
    joined(mode: FullscreenMode.nativeVideoElement);

    session.leave(first);

    expect(firstBackend.log, ['exit', 'dispose']);
  });
}

class _Backend implements FullscreenBackend {
  _Backend(this.mode);

  @override
  final FullscreenMode mode;

  final List<String> log = [];

  @override
  final ValueNotifier<bool> ready = ValueNotifier(true);

  @override
  FullscreenReport get report => FullscreenReport(mode: mode, ready: true);

  @override
  void attach(Player player) {}

  @override
  void enter() => log.add('enter');

  @override
  void exit() => log.add('exit');

  @override
  void toggle(bool observed) => observed ? exit() : enter();

  @override
  void dispose() => log.add('dispose');
}
