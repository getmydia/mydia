import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/player/subtitle_gap.dart';

void main() {
  test('returns at once when nothing is on screen', () {
    fakeAsync((async) {
      bool? result;
      waitForSubtitleGap(
        onScreen: () => const ['', ' \n'],
        cancelled: () => false,
      ).then((r) => result = r);
      async.flushMicrotasks();

      expect(result, isTrue);
    });
  });

  test('waits for the cue on screen to end, however long it stays', () {
    fakeAsync((async) {
      var onScreen = const ['Mind the kettle.', ''];
      bool? result;
      waitForSubtitleGap(
        onScreen: () => onScreen,
        cancelled: () => false,
      ).then((r) => result = r);
      async.elapse(const Duration(hours: 1));
      expect(result, isNull);

      onScreen = const ['', ''];
      async.elapse(const Duration(milliseconds: 100));
      expect(result, isTrue);
    });
  });

  test('gives up when cancelled, with the cue still there', () {
    fakeAsync((async) {
      var cancelled = false;
      bool? result;
      waitForSubtitleGap(
        onScreen: () => const ['Mind the kettle.'],
        cancelled: () => cancelled,
      ).then((r) => result = r);
      async.elapse(const Duration(seconds: 1));
      cancelled = true;
      async.elapse(const Duration(milliseconds: 100));

      expect(result, isFalse);
      expect(async.pendingTimers, isEmpty);
    });
  });
}
