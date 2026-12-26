import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/window/window_controller_native.dart';
import 'package:player/core/window/window_fullscreen.dart';

void main() {
  tearDown(() {
    debugDefaultTargetPlatformOverride = null;
    windowFullscreenSignal.value = false;
  });

  test("on Windows, media_kit's fullscreen counts as fullscreen", () async {
    debugDefaultTargetPlatformOverride = TargetPlatform.windows;
    windowFullscreenSignal.value = true;

    expect(await const WindowManagerController().isFullScreen(), isTrue);
  });
}
