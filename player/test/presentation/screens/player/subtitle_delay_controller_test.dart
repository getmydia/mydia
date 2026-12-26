import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:player/domain/models/subtitle_track.dart' as app_models;
import 'package:player/presentation/screens/player/session/playback_session_types.dart';
import 'package:player/presentation/screens/player/subtitle_delay_controller.dart';
import 'package:player/presentation/screens/player/subtitle_track_builder.dart'
    show SubtitleDelayNotice;
import 'package:player/presentation/widgets/toast/toaster.dart';

const _server = app_models.SubtitleTrack(id: 'track-1', language: 'en');
const _other = app_models.SubtitleTrack(id: 'track-2', language: 'fr');
const _mpv = app_models.SubtitleTrack(id: 'mk_0', language: 'en');

class _Harness {
  _Harness({this.outcome = WriteOutcome.done, this.persist = true}) {
    controller = SubtitleDelayController(
      selectedTrack: () => selected,
      applyDelay: (ms) async => applied.add(ms),
      saveOffset: ({required trackRef, required offsetMs}) async {
        saved.add((trackRef, offsetMs));
        revisionsDuringSave.add(controller.offsetRevision);
        return outcome;
      },
      canPersist: () => persist,
      toast: (message, {kind = ToastKind.info}) => toasts.add((message, kind)),
      mounted: () => true,
      onChanged: () => changes++,
    );
  }

  final WriteOutcome outcome;
  final bool persist;
  late final SubtitleDelayController controller;
  app_models.SubtitleTrack? selected = _server;
  final applied = <int>[];
  final saved = <(String, int)>[];
  final revisionsDuringSave = <int?>[];
  final toasts = <(SubtitleDelayNotice, ToastKind)>[];
  var changes = 0;
}

void main() {
  test('nudge is a no-op until offsets have loaded', () async {
    final h = _Harness();
    await h.controller.nudge(100);
    expect(h.applied, isEmpty);
    expect(h.controller.display.value, isNull);
  });

  test('setOffsets catches the baked offset up for a server track', () async {
    final h = _Harness();
    h.controller.setOffsets({'track-1': 300});
    await h.controller.sync();
    // Server already shifted the body by 300, so mpv gets no extra delay.
    expect(h.applied.last, 0);
    expect(h.controller.display.value, 300);
  });

  test('setOffsets leaves an image track unbaked', () async {
    // The server cannot shift a bitmap sidecar, so its stored offset has to
    // reach mpv as a live delay rather than count as already applied.
    final h = _Harness()
      ..selected = const app_models.SubtitleTrack(
        id: 'track-pgs',
        language: 'en',
        format: 'pgs',
      );
    h.controller.setOffsets({'track-pgs': 300});
    await h.controller.sync();
    expect(h.applied.last, 300);
    expect(h.controller.display.value, 300);
  });

  test('the offset revision is unknown during a save and new after', () async {
    for (final outcome in [WriteOutcome.done, WriteOutcome.failed]) {
      final h = _Harness(outcome: outcome);
      h.controller.setOffsets({});
      await h.controller.nudge(250);
      final before = h.controller.offsetRevision;
      expect(before, isNotNull);

      await h.controller.save();
      expect(h.revisionsDuringSave, [null]);
      expect(h.controller.offsetRevision, isNot(anyOf(isNull, before)));
    }
  });

  test('the offset revision stays unknown until every save is done', () async {
    final answers = [Completer<WriteOutcome>(), Completer<WriteOutcome>()];
    var calls = 0;
    final controller = SubtitleDelayController(
      selectedTrack: () => _server,
      applyDelay: (_) async {},
      saveOffset: ({required trackRef, required offsetMs}) =>
          answers[calls++].future,
      canPersist: () => true,
      toast: (message, {kind = ToastKind.info}) {},
      mounted: () => true,
      onChanged: () {},
    )..setOffsets({});

    final first = controller.save();
    final second = controller.save();
    answers[0].complete(WriteOutcome.done);
    await first;
    expect(controller.offsetRevision, isNull);
    answers[1].complete(WriteOutcome.done);
    await second;
    expect(controller.offsetRevision, 2);
  });

  test('nudge applies immediately and shows the total', () async {
    final h = _Harness();
    h.controller.setOffsets({'track-1': 300});
    await h.controller.onTrackChanged();
    await h.controller.nudge(-100);
    expect(h.applied.last, -100);
    expect(h.controller.display.value, 200);
    expect(h.toasts, hasLength(1));
  });

  test('a body asked for before a save keeps the saved delay live', () async {
    final h = _Harness();
    expect(h.controller.storedOffset('track-1'), isNull);
    h.controller.setOffsets({'track-1': 300});
    expect(h.controller.storedOffset('track-1'), 300);
    expect(h.controller.storedOffset('track-2'), 0);
    await h.controller.onTrackChanged();
    await h.controller.nudge(250);
    await h.controller.save();

    await h.controller.onTrackChanged(keepNudge: true, bakedMs: 300);
    expect(h.applied.last, 250);
    expect(h.controller.display.value, 550);

    // Off: a body no longer showing carries nothing.
    h.selected = null;
    await h.controller.onTrackChanged(bakedMs: 300);
    expect(h.applied.last, 0);
  });

  test('save keeps the effective delay constant', () async {
    final h = _Harness();
    h.controller.setOffsets({'track-1': 300});
    await h.controller.onTrackChanged();
    await h.controller.nudge(-100);
    final before = h.applied.last;
    await h.controller.save();
    expect(h.saved.single, ('track-1', 200));
    expect(h.applied.last, before);
    expect(h.controller.display.value, 200);
    expect(h.toasts.last.$2, ToastKind.success);
  });

  group('while a save is in flight', () {
    late List<Completer<WriteOutcome>> answers;
    late List<int> applied;
    late SubtitleDelayController controller;

    setUp(() async {
      answers = [];
      applied = [];
      controller = SubtitleDelayController(
        selectedTrack: () => _server,
        applyDelay: (ms) async => applied.add(ms),
        saveOffset: ({required trackRef, required offsetMs}) {
          final answer = Completer<WriteOutcome>();
          answers.add(answer);
          return answer.future;
        },
        canPersist: () => true,
        toast: (_, {kind = ToastKind.info}) {},
        mounted: () => true,
        onChanged: () {},
      )..setOffsets({'track-1': 0});
      await controller.onTrackChanged();
      await controller.nudge(250);
    });

    test('a further nudge is kept', () async {
      final saving = controller.save();
      await controller.nudge(100);
      answers.single.complete(WriteOutcome.done);
      await saving;

      expect(controller.storedOffset('track-1'), 250);
      expect(controller.display.value, 350);
      expect(applied.last, 350);
    });

    test('a second save of the same nudge does not undo it', () async {
      final first = controller.save();
      final second = controller.save();
      answers[0].complete(WriteOutcome.done);
      await first;
      answers[1].complete(WriteOutcome.done);
      await second;

      expect(controller.storedOffset('track-1'), 250);
      expect(controller.display.value, 250);
    });

    test('picking the track again leaves only the saved delay', () async {
      final saving = controller.save();
      await controller.onTrackChanged();
      answers.single.complete(WriteOutcome.done);
      await saving;

      expect(controller.display.value, 250);
    });
  });

  test('a save for a track no longer selected keeps the live nudge', () async {
    final h = _Harness();
    h.controller.setOffsets({'track-1': 0, 'track-2': 0});
    await h.controller.onTrackChanged();
    await h.controller.nudge(100);
    // The viewer switches tracks while the save is in flight.
    final saving = h.controller.save();
    h.selected = _other;
    await saving;
    expect(h.saved.single, ('track-1', 100));
    // Back on track-1: the stored offset absorbed 100, and the live nudge
    // of 100 was not reset, so the display reads 200.
    h.selected = _server;
    await h.controller.sync();
    expect(h.controller.display.value, 200);
  });

  test('refuses to persist an mpv-native track', () async {
    final h = _Harness()..selected = _mpv;
    h.controller.setOffsets({});
    await h.controller.onTrackChanged();
    await h.controller.nudge(100);
    await h.controller.save();
    expect(h.saved, isEmpty);
  });

  test('refuses to persist when the screen cannot write', () async {
    final h = _Harness(persist: false);
    h.controller.setOffsets({'track-1': 0});
    await h.controller.nudge(100);
    await h.controller.save();
    expect(h.saved, isEmpty);
  });

  test('a failed write toasts an error', () async {
    final h = _Harness(outcome: WriteOutcome.failed);
    h.controller.setOffsets({'track-1': 0});
    await h.controller.nudge(100);
    await h.controller.save();
    expect(h.toasts.last.$2, ToastKind.error);
  });

  test('resetNudge returns to the stored offset', () async {
    final h = _Harness();
    h.controller.setOffsets({'track-1': 300});
    await h.controller.onTrackChanged();
    await h.controller.nudge(200);
    await h.controller.resetNudge();
    expect(h.controller.display.value, 300);
  });

  test('clear forgets offsets and the loaded flag', () async {
    final h = _Harness();
    h.controller.setOffsets({'track-1': 300});
    h.controller.clear();
    await h.controller.nudge(100);
    expect(h.applied, isEmpty);
  });
}
