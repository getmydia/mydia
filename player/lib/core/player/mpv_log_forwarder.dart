/// mpv's own log messages, copied into the app log so a shared player log
/// shows what libmpv did, not only what the app saw.
///
/// Without them a failed start reads as silence: on iOS the HDR surface
/// timed out with mpv downloading the file but never reporting its tracks,
/// and nothing in the log said why. See player/docs/playback.md.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:media_kit/media_kit.dart';

import 'video_output.dart';

/// How long after a player is created its `info` and `v` lines are kept.
/// Long enough to cover the open and the surface start check (3 s for tracks
/// plus 2 s for the video output) with room for a slow device.
const mpvVerboseWindow = Duration(seconds: 15);

/// How many `info` and `v` lines one player may forward in that window. A
/// normal start writes a few hundred; the cap keeps a chatty demuxer from
/// flooding the uploaded log.
const mpvVerboseLineCap = 600;

/// The `PlayerConfiguration` for a playback on [path].
///
/// mpv sends a client only the messages at or above the level it asked for
/// when the handle was created, so the level is chosen here and cannot be
/// raised later. The surface asks for `v`, which is where mpv reports its
/// video output and demuxer steps; the texture asks for `warn`.
PlayerConfiguration playerConfigurationFor(VideoOutputPath path) =>
    PlayerConfiguration(
      logLevel: path == VideoOutputPath.surface
          ? MPVLogLevel.v
          : MPVLogLevel.warn,
    );

/// Forwards one player's mpv messages to `debugPrint` under the `mpv` tag.
///
/// `warn`, `error` and `fatal` lines are forwarded for the player's whole
/// life. `info` and `v` lines only for [verboseWindow] after [attach], and at
/// most [verboseLineCap] of them, then one line saying the rest are dropped.
/// The subscription ends with the player: `Player.dispose` closes its log
/// stream.
class MpvLogForwarder {
  MpvLogForwarder({
    this.verboseWindow = mpvVerboseWindow,
    this.verboseLineCap = mpvVerboseLineCap,
    DateTime Function()? clock,
    void Function(String line)? sink,
  }) : _clock = clock ?? DateTime.now,
       _sink = sink ?? _debugPrint;

  final Duration verboseWindow;
  final int verboseLineCap;
  final DateTime Function() _clock;
  final void Function(String line) _sink;

  static void _debugPrint(String line) => debugPrint(line);

  /// Starts forwarding [player]'s messages.
  StreamSubscription<PlayerLog> attach(Player player) =>
      listen(player.stream.log);

  /// Starts forwarding [logs]. [attach] for a real player; exposed for tests.
  StreamSubscription<PlayerLog> listen(Stream<PlayerLog> logs) {
    final verboseUntil = _clock().add(verboseWindow);
    var verboseLines = 0;
    var capReported = false;
    return logs.listen(
      (log) {
        if (!_alwaysForwarded.contains(log.level)) {
          if (_clock().isAfter(verboseUntil)) return;
          if (verboseLines >= verboseLineCap) {
            if (!capReported) {
              capReported = true;
              _sink(
                '[mpv] verbose lines capped at $verboseLineCap; '
                'warnings and errors still follow',
              );
            }
            return;
          }
          verboseLines++;
        }
        _sink('[mpv] ${log.level} ${log.prefix}: ${log.text.trimRight()}');
      },
      // A log line is never worth failing playback over.
      onError: (Object _) {},
    );
  }

  static const _alwaysForwarded = {'fatal', 'error', 'warn'};
}
