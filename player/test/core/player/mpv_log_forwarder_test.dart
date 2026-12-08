import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:media_kit/media_kit.dart';
import 'package:player/core/player/mpv_log_forwarder.dart';
import 'package:player/core/player/video_output.dart';

void main() {
  PlayerLog log(String level, String text, {String prefix = 'cplayer'}) =>
      PlayerLog(prefix: prefix, level: level, text: text);

  group('playerConfigurationFor', () {
    test('asks mpv for verbose messages on the surface', () {
      expect(
        playerConfigurationFor(VideoOutputPath.surface).logLevel,
        MPVLogLevel.v,
      );
    });

    test('asks mpv for warnings on the texture', () {
      expect(
        playerConfigurationFor(VideoOutputPath.texture).logLevel,
        MPVLogLevel.warn,
      );
    });
  });

  group('MpvLogForwarder', () {
    late StreamController<PlayerLog> logs;
    late List<String> lines;
    late DateTime now;

    MpvLogForwarder forwarder({int cap = 600}) => MpvLogForwarder(
      verboseWindow: const Duration(seconds: 15),
      verboseLineCap: cap,
      clock: () => now,
      sink: lines.add,
    );

    setUp(() {
      logs = StreamController<PlayerLog>();
      lines = [];
      now = DateTime(2026, 12, 7, 12);
    });

    tearDown(() => logs.close());

    test('tags each line with mpv, its level and its sender', () async {
      forwarder().listen(logs.stream);
      logs.add(log('v', 'Opening done: file\n', prefix: 'demux'));
      await pumpEventQueue();

      expect(lines, ['[mpv] v demux: Opening done: file']);
    });

    test('drops info and v lines after the verbose window', () async {
      forwarder().listen(logs.stream);
      now = now.add(const Duration(seconds: 16));
      logs
        ..add(log('v', 'late detail'))
        ..add(log('info', 'late info'))
        ..add(log('warn', 'still shown'))
        ..add(log('error', 'also shown'));
      await pumpEventQueue();

      expect(lines, [
        '[mpv] warn cplayer: still shown',
        '[mpv] error cplayer: also shown',
      ]);
    });

    test('caps verbose lines once, and keeps warnings past the cap', () async {
      forwarder(cap: 2).listen(logs.stream);
      logs
        ..add(log('v', 'one'))
        ..add(log('v', 'two'))
        ..add(log('v', 'three'))
        ..add(log('info', 'four'))
        ..add(log('warn', 'problem'));
      await pumpEventQueue();

      expect(lines, [
        '[mpv] v cplayer: one',
        '[mpv] v cplayer: two',
        '[mpv] verbose lines capped at 2; warnings and errors still follow',
        '[mpv] warn cplayer: problem',
      ]);
    });

    test('ignores an error on the log stream', () async {
      forwarder().listen(logs.stream);
      logs
        ..addError(StateError('closed'))
        ..add(log('warn', 'after'));
      await pumpEventQueue();

      expect(lines, ['[mpv] warn cplayer: after']);
    });
  });
}
