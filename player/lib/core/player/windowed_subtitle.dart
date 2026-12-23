/// Loading an embedded text subtitle track of a streamed source quickly.
///
/// Reading a whole track out of a large file takes the server tens of
/// seconds, so the HLS session serves it in two forms: a window of cues
/// around one position, `subs_<index>.at_<seconds>.vtt`, ready in a second or
/// two, and the whole track, `subs_<index>.full.vtt`, which answers 503 until
/// it is ready and is filled only while somebody polls it. The player shows a
/// window at once, keeps one around the position, and swaps in the whole
/// track when it arrives.
library;

import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;

import '../../domain/models/subtitle_format.dart';
import '../../domain/models/subtitle_track.dart';
import '../playback/stream_urls.dart';

/// What the server puts in a window: this many seconds before the asked one...
const _windowBefore = 10;

/// ...and this many after it.
const _windowAfter = 120;

/// How many seconds before a window's end the next one is fetched.
const _refreshMargin = 30;

const _tick = Duration(milliseconds: 500);
const _windowRetry = Duration(seconds: 5);
const _fullPoll = Duration(seconds: 2);

/// A 415 says the server could not read the track, and a 404 after a window
/// is a passing server fault or a dead session. Either may work later.
const _fullPollAfterFailure = Duration(seconds: 60);

const _requestTimeout = Duration(seconds: 25);

/// The session file holding the cues around [seconds].
String subtitleWindowName(String trackId, int seconds) =>
    'subs_$trackId.at_$seconds.vtt';

/// The session file holding the whole track.
String subtitleFullName(String trackId) => 'subs_$trackId.full.vtt';

/// An embedded text track, whose id is its stream index.
bool isWindowedSubtitleCandidate(SubtitleTrack track) =>
    track.embedded &&
    track.deliverable &&
    !isImageSubtitleFormat(track.format) &&
    int.tryParse(track.id) != null;

/// One HTTP GET, reduced to what the loader reads. Answers over p2p carry no
/// headers, so there are none here to depend on.
typedef SubtitleGet = Future<({int status, String body})> Function(
  Uri url,
  Map<String, String> headers,
);

/// A body the server sent, and the offset stored for the track when it was
/// asked for, in milliseconds. The server shifts a body by that offset, so it
/// stays true of this body when the stored one changes. Null when the stored
/// offsets were not known.
typedef SubtitleBody = ({String text, int? offsetMs});

/// What the first window came to.
sealed class WindowResult {
  const WindowResult();
}

/// The cues around the position, as WebVTT. A stretch without dialogue is a
/// valid body holding only the `WEBVTT` line.
final class WindowReady extends WindowResult {
  const WindowReady(this.body);

  final SubtitleBody body;
}

/// The server has no window for this track: it predates them, or the track or
/// the session is gone. Load the track with the `subtitleContent` query.
final class WindowUnavailable extends WindowResult {
  const WindowUnavailable();
}

/// A newer pick, or the screen going away, made this one moot.
final class WindowCancelled extends WindowResult {
  const WindowCancelled();
}

/// Loads one track: [first] for something to show now, then [follow] until
/// the whole track is there.
class WindowedSubtitleLoader {
  WindowedSubtitleLoader({
    required this.trackId,
    required this.sessionFile,
    required this.position,
    required this.cancelled,
    this.storedOffset,
    this.offsetRevision,
    SubtitleGet? get,
    Future<void> Function(Duration)? wait,
  }) : _injectedGet = get,
       _wait = wait ?? Future<void>.delayed;

  final String trackId;

  /// Where a file of the current session is, or null without a session.
  final ResolvedSource? Function(String name) sessionFile;
  final Duration Function() position;
  final bool Function() cancelled;

  /// The track's stored offset, read right before each request.
  final int? Function()? storedOffset;

  /// Changes when [storedOffset] does, and is null while it is being changed.
  /// [follow] asks again for a body whose request spans a change, since the
  /// server may have shifted it by either offset.
  final int? Function()? offsetRevision;
  final SubtitleGet? _injectedGet;
  final Future<void> Function(Duration) _wait;

  /// Clients of the default get with a request under way.
  final _clients = <http.Client>{};

  /// The second the window now on screen was asked for, if there is one.
  int? _covered;

  /// Fetches the window at the current position.
  Future<WindowResult> first() async {
    if (cancelled()) return const WindowCancelled();
    final second = _positionSecond();
    final source = sessionFile(subtitleWindowName(trackId, second));
    if (source == null) return const WindowUnavailable();

    final offsetMs = storedOffset?.call();
    final answer = await _fetch(source);
    if (cancelled()) return const WindowCancelled();
    if (answer == null || answer.status != 200) {
      return const WindowUnavailable();
    }
    _covered = second;
    return WindowReady((text: answer.body, offsetMs: offsetMs));
  }

  /// Runs until the full body arrives, or null when cancelled.
  ///
  /// Meanwhile hands [onWindow] a new window whenever the position nears the
  /// end of the last one or leaves it. No window is fetched while an
  /// [onWindow] is running, and the full body is returned only after it.
  Future<SubtitleBody?> follow({
    required Future<void> Function(SubtitleBody body) onWindow,
  }) async {
    // Counted in ticks, so a suspended app does not wake up with every
    // deadline passed.
    var elapsed = Duration.zero;
    var ended = false;

    SubtitleBody? full;
    var fullBusy = false;
    var fullDue = Duration.zero;

    var windowBusy = false;
    var applying = false;
    var windowDue = Duration.zero;

    Future<void> pollFull(ResolvedSource source) async {
      fullBusy = true;
      final offsetMs = storedOffset?.call();
      final revision = offsetRevision?.call();
      final answer = await _fetch(source);
      fullBusy = false;
      switch (answer?.status) {
        case 200 when _offsetChangedSince(revision):
          fullDue = elapsed + _fullPoll;
        case 200:
          full = (text: answer!.body, offsetMs: offsetMs);
        case 404 || 415:
          fullDue = elapsed + _fullPollAfterFailure;
        default:
          fullDue = elapsed + _fullPoll;
      }
    }

    Future<void> refreshWindow(ResolvedSource source, int second) async {
      windowBusy = true;
      final offsetMs = storedOffset?.call();
      final revision = offsetRevision?.call();
      final answer = await _fetch(source);
      if (ended || cancelled() || full != null) return;
      if (answer == null || answer.status != 200) {
        windowDue = elapsed + _windowRetry;
      } else if (_offsetChangedSince(revision)) {
        windowDue = elapsed + _tick;
      } else {
        applying = true;
        try {
          await onWindow((text: answer.body, offsetMs: offsetMs));
          _covered = second;
        } catch (e) {
          debugPrint('Subtitle window not applied: ${e.runtimeType}');
          // Which window is on screen now is unknown.
          _covered = null;
          windowDue = elapsed + _windowRetry;
        }
        applying = false;
      }
      windowBusy = false;
    }

    try {
      while (true) {
        if (cancelled()) return null;
        if (full != null) {
          if (!applying) return full;
        } else {
          if (!fullBusy && elapsed >= fullDue) {
            final source = sessionFile(subtitleFullName(trackId));
            if (source != null) unawaited(pollFull(source));
          }
          final second = _positionSecond();
          if (!windowBusy && elapsed >= windowDue && _needsWindow(second)) {
            final source = sessionFile(subtitleWindowName(trackId, second));
            if (source != null) unawaited(refreshWindow(source, second));
          }
        }
        await _wait(_tick);
        elapsed += _tick;
      }
    } finally {
      ended = true;
      for (final client in _clients.toList()) {
        client.close();
      }
    }
  }

  /// Whether the stored offset may have changed since [revision] was read.
  bool _offsetChangedSince(int? revision) {
    final read = offsetRevision;
    return read != null && (revision == null || read() != revision);
  }

  int _positionSecond() {
    final seconds = position().inSeconds;
    return seconds < 0 ? 0 : seconds;
  }

  /// Whether [second] is outside the window on screen, or near its end.
  bool _needsWindow(int second) {
    final covered = _covered;
    if (covered == null) return true;
    return second < covered - _windowBefore ||
        second >= covered + _windowAfter - _refreshMargin;
  }

  /// The answer, or null when the request failed. Failures are not logged:
  /// their text can hold the URL, and the URL can hold credentials.
  Future<({int status, String body})?> _fetch(ResolvedSource source) async {
    try {
      return await (_injectedGet ?? _httpGet)(
        Uri.parse(source.url),
        source.probeHeaders ?? source.headers,
      );
    } catch (_) {
      return null;
    }
  }

  // One client per request, so that closing it abandons a request that timed
  // out or that nobody is waiting for any more.
  Future<({int status, String body})> _httpGet(
    Uri url,
    Map<String, String> headers,
  ) async {
    final client = http.Client();
    _clients.add(client);
    try {
      final response = await client
          .get(url, headers: headers)
          .timeout(_requestTimeout);
      return (
        status: response.statusCode,
        body: utf8.decode(response.bodyBytes, allowMalformed: true),
      );
    } finally {
      _clients.remove(client);
      client.close();
    }
  }
}
