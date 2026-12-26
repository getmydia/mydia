/// Owns the streaming session and executes plans against the live player.
///
/// The session-start mutation, its legacy fallback, the playlist readiness
/// probe and the session end all moved here from `PlayerScreen` unchanged in
/// behaviour. What is new is [replaceSource]: a source switch that keeps the
/// `Player`, ends the old session only after the new one has produced a
/// frame, and restores the old session if the new one never does.
library;

import 'dart:async';

import 'package:flutter/foundation.dart' show debugPrint;
import 'package:http/http.dart' as http;

import '../../domain/models/quality_rung.dart';
import '../../domain/sources/source_error.dart';
import '../../graphql/mutations/end_streaming_session.graphql.dart';
import '../../graphql/mutations/start_streaming_session.graphql.dart';
import '../../graphql/schema.graphql.dart';
import '../player/stream_timeline.dart';
import '../player/web_session_limits.dart';
import '../sources/mydia/mydia_client.dart';
import '../sources/mydia/root_typename.dart';
import 'loading_step.dart';
import 'playback_plan.dart';
import 'playback_transport.dart';
import 'stream_urls.dart';

typedef PlaylistProbe = Future<({int status, String body})> Function(
  String url,
  Map<String, String>? headers,
);

Future<({int status, String body})> httpPlaylistProbe(
  String url,
  Map<String, String>? headers,
) async {
  final response = await http.get(Uri.parse(url), headers: headers ?? const {});
  return (status: response.statusCode, body: response.body);
}

/// Everything the screen needs to open a plan on the player.
class PlaybackSource {
  const PlaybackSource({
    required this.url,
    required this.headers,
    required this.timeline,
    required this.fullPlaylist,
    required this.seekOnOpen,
    this.sessionId,
    this.effectiveRung,
  });

  final String url;
  final Map<String, String> headers;
  final StreamTimeline timeline;

  /// True for a FULL-mode session, whose positions are real positions.
  final bool fullPlaylist;

  /// Whether the caller must seek to the real position after opening. False
  /// only for a WINDOW session, whose start offset went into FFmpeg's `-ss`.
  final bool seekOnOpen;

  /// Null for direct play.
  final String? sessionId;

  /// The rung the server said it applied, for the label. A 0.15 server always
  /// echoes the caps, so null means `effectiveRungLabel` could not place them:
  /// a bitrate cap with no positive height.
  final QualityRung? effectiveRung;
}

/// Completes when [positions] reports a value past the first one it reports.
///
/// A seek lands the first value; anything above it means frames are flowing.
///
/// Time during which [isPaused] is true does not count toward [timeout]: a
/// paused player never advances, however healthy its source.
Future<void> awaitFirstAdvance(
  Stream<Duration> positions, {
  required Duration timeout,
  bool Function()? isPaused,
}) => _awaitFirstAdvance(positions, timeout: timeout, isPaused: isPaused);

Future<T> _untilEnded<T>(Future<T> pending, Future<void>? ended) {
  if (ended == null) return pending;
  return Future.any([
    pending,
    ended.then<T>((_) => throw StateError('Playback ended')),
  ]);
}

const _timeoutSteps = 60;

Future<void> _awaitFirstAdvance(
  Stream<Duration> positions, {
  required Duration timeout,
  bool Function()? isPaused,
  Future<void>? ended,
}) async {
  final iterator = StreamIterator(positions);
  Future<void> waitForAdvance() async {
    Duration? first;
    while (await iterator.moveNext()) {
      final position = iterator.current;
      first ??= position;
      if (position > first) return;
    }
    throw StateError('Position stream ended before playback advanced');
  }

  final expired = Completer<void>();
  var unpausedSteps = 0;
  final deadline = Timer.periodic(timeout ~/ _timeoutSteps, (timer) {
    if (isPaused?.call() ?? false) return;
    if (++unpausedSteps < _timeoutSteps) return;
    timer.cancel();
    expired.completeError(
      TimeoutException('Playback did not advance', timeout),
    );
  });

  try {
    await _untilEnded(Future.any([waitForAdvance(), expired.future]), ended);
  } finally {
    deadline.cancel();
    // Future.any does not cancel the loser. Explicitly release the
    // position listener when a failed source never sends another event.
    await iterator.cancel();
  }
}

class PlaybackController implements PlaybackTransport {
  PlaybackController({
    required this._client,
    required this._urls,
    required this._relayed,
    this._probe = httpPlaylistProbe,
    this._wait = Future.delayed,
    this.firstAdvanceTimeout = const Duration(seconds: 60),
  });

  final MydiaClient _client;
  final StreamUrls _urls;
  final bool _relayed;
  final PlaylistProbe _probe;
  final Future<void> Function(Duration) _wait;
  final Duration firstAdvanceTimeout;

  String? _sessionId;
  bool _switching = false;
  Completer<void> _lifetime = Completer<void>();

  // Includes the previous source retained during a switch. A pending start
  // joins this set as soon as the server gives it an ID, even after teardown.
  final _ownedSessions = <String>{};
  final _endingSessions = <String, Future<void>>{};

  @override
  String? get sessionId => _sessionId;

  /// A file inside the live HLS session, addressed and authorized the way
  /// its playlist is. Null while no session is live: direct play, or
  /// between one session ending and the next starting.
  @override
  ResolvedSource? sessionFile(String name) {
    final sessionId = _sessionId;
    return sessionId == null ? null : _urls.hlsFile(sessionId, name);
  }

  /// True for the whole of [replaceSource], including while it awaits.
  @override
  bool get switching => _switching;

  @override
  Future<PlaybackSource> open(
    PlaybackPlan plan, {
    required String fileId,
    required Duration startAt,
    Duration? totalDuration,
    void Function(LoadingStep step)? onProgress,
  }) async {
    final lifetime = _lifetime;
    switch (plan) {
      case DirectPlayPlan():
        final resolved = await _untilEnded(
          _urls.directPlay(fileId),
          lifetime.future,
        );
        _requireActive(lifetime);
        debugPrint('[PlaybackController] Direct play for file_id=$fileId');
        return PlaybackSource(
          url: resolved.url,
          headers: resolved.headers,
          timeline: StreamTimeline(totalDuration: totalDuration),
          fullPlaylist: false,
          seekOnOpen: true,
        );
      case HlsPlan():
        return _untilEnded(
          _openHls(
            plan,
            fileId: fileId,
            startAt: startAt,
            totalDuration: totalDuration,
            onProgress: onProgress,
            lifetime: lifetime,
          ),
          lifetime.future,
        );
    }
  }

  Future<PlaybackSource> _openHls(
    HlsPlan plan, {
    required String fileId,
    required Duration startAt,
    required Duration? totalDuration,
    required void Function(LoadingStep step)? onProgress,
    required Completer<void> lifetime,
  }) async {
    _requireActive(lifetime);
    onProgress?.call(const LoadingStep(LoadingStepKind.startingStream));
    // Do not abandon the mutation itself on teardown: a late response can
    // still create a server session, and must be observed and ended here.
    final session = await _startSession(
      plan,
      fileId: fileId,
      startAt: startAt,
      lifetime: lifetime,
    );
    _ownedSessions.add(session.sessionId);
    try {
      _requireActive(lifetime);
      _sessionId = session.sessionId;
      debugPrint(
        '[PlaybackController] HLS session started: ${session.sessionId}',
      );

      final claimsFull = session.playlistMode == Enum$PlaylistMode.FULL;
      final echoedDuration = session.duration;
      final duration =
          totalDuration ??
          (echoedDuration == null
              ? null
              : Duration(milliseconds: (echoedDuration * 1000).round()));
      final effective = effectiveRungLabel(
        maxHeight: session.maxHeight,
        maxBitrateKbps: session.maxBitrate,
      );

      final resolved = _urls.hls(session.sessionId);
      debugPrint('[PlaybackController] HLS URL: ${resolved.url}');
      // Even though a FULL playlist is complete on arrival, the probe's retries
      // absorb transient failures on the session URL (auth blip, proxy or relay
      // hiccup) before the player opens it. Without it, these failures become
      // hard errors. A dead session is ended here rather than surfacing downstream.
      // The probe's body is also what tells a genuinely full playlist from one
      // that only claims to be: whether it ends.
      final terminated = await _awaitPlaylist(
        resolved.url,
        headers: resolved.probeHeaders,
        onProgress: onProgress,
        lifetime: lifetime,
      );
      _requireActive(lifetime);

      // A full playlist covers the whole file and ends. Some servers answer
      // FULL over p2p while serving the encoder's own growing playlist, which
      // begins at the resume point: positions there are relative to it, the
      // way a window's are. Believing the mode put the bar at zero on the
      // resume point and saved that over the real position.
      final full = claimsFull && terminated;
      if (claimsFull && !terminated) {
        debugPrint(
          '[PlaybackController] Session ${session.sessionId} answered '
          'FULL but its playlist does not end; treating it as a window at '
          '$startAt',
        );
      }
      // The echoed offset, not the requested one: the server clamps it, and a
      // copied stream can only begin on a keyframe, which the server finds and
      // echoes for MKV and MP4 sources (MPEG-TS still echoes the requested
      // offset). A FULL playlist starts at zero regardless. A mislabelled one
      // echoes zero too, so the requested position is the best figure there
      // is; the encoder began on the segment grid, at most one segment before.
      final timeline = full
          ? StreamTimeline(totalDuration: duration)
          : StreamTimeline(
              startOffset: claimsFull
                  ? startAt
                  : Duration(seconds: session.startPosition ?? 0),
              totalDuration: duration,
            );

      return PlaybackSource(
        url: resolved.url,
        headers: resolved.headers,
        timeline: timeline,
        fullPlaylist: full,
        seekOnOpen: full,
        sessionId: session.sessionId,
        effectiveRung: effective,
      );
    } catch (_) {
      if (identical(lifetime, _lifetime) && _sessionId == session.sessionId) {
        _sessionId = null;
      }
      await _endOwned(session.sessionId);
      rethrow;
    }
  }

  void _requireActive(Completer<void> lifetime) {
    if (lifetime.isCompleted) throw StateError('Playback ended');
  }

  /// Starts the server-side HLS session for [plan].
  Future<Mutation$StartStreamingSession$startStreamingSession> _startSession(
    HlsPlan plan, {
    required String fileId,
    required Duration startAt,
    required Completer<void> lifetime,
  }) async {
    _requireActive(lifetime);
    final strategy = plan.strategy == HlsStrategy.copy
        ? Enum$StreamingStrategy.HLS_COPY
        : Enum$StreamingStrategy.TRANSCODE;
    final startPosition = startAt.inSeconds > 0 ? startAt.inSeconds : null;
    final limits = webSessionLimits(relayed: _relayed);
    final maxBitrate = tighterCap(plan.rung.maxBitrateKbps, limits.maxBitrate);
    final maxHeight = tighterCap(plan.rung.height, limits.maxHeight);

    final variables = Variables$Mutation$StartStreamingSession(
      fileId: fileId,
      strategy: strategy,
      maxBitrate: maxBitrate,
      maxHeight: maxHeight,
      startPosition: startPosition,
      playlistMode: Enum$PlaylistMode.FULL,
    ).toJson();

    final Map<String, dynamic> response;
    try {
      response = await _client.request(
        documentNodeMutationStartStreamingSession,
        variables,
      );
    } on SourceException catch (e) {
      // Rethrown unchanged so the screen can word the failure by kind.
      debugPrint(
        '[PlaybackController] Failed to start streaming session: ${e.logText}',
      );
      rethrow;
    }
    final data = Mutation$StartStreamingSession.fromJson(
      rootMutation(response),
    );
    final session = data.startStreamingSession;
    if (session == null) {
      throw Exception('No session data returned from server');
    }
    return session;
  }

  /// Polls the manifest until it lists three segments, with the backoff the
  /// screen used, and returns whether the playlist is terminated. A FULL
  /// playlist is complete, and terminated, on the first poll.
  Future<bool> _awaitPlaylist(
    String url, {
    required Map<String, String>? headers,
    required void Function(LoadingStep step)? onProgress,
    required Completer<void> lifetime,
  }) async {
    const maxRetries = 20;
    const minSegments = 3;
    const baseDelay = Duration(milliseconds: 500);
    const maxDelay = Duration(milliseconds: 3000);

    for (var i = 0; i < maxRetries; i++) {
      _requireActive(lifetime);
      try {
        final response = await _untilEnded(
          _probe(url, headers),
          lifetime.future,
        );
        _requireActive(lifetime);
        if (response.status == 200) {
          final segments = '.ts'.allMatches(response.body).length;
          if (segments >= minSegments) {
            return response.body.contains('#EXT-X-ENDLIST');
          }
          final percentage = (segments / minSegments * 100).round();
          onProgress?.call(
            LoadingStep(LoadingStepKind.preparingStream, percent: percentage),
          );
        } else {
          onProgress?.call(
            LoadingStep(
              LoadingStepKind.startingTranscode,
              attempt: i + 1,
              maxAttempts: maxRetries,
            ),
          );
        }
      } catch (e) {
        if (lifetime.isCompleted) rethrow;
        debugPrint(
          '[PlaybackController] Playlist probe failed '
          '(attempt ${i + 1}/$maxRetries): $e',
        );
        onProgress?.call(
          LoadingStep(
            LoadingStepKind.startingTranscode,
            attempt: i + 1,
            maxAttempts: maxRetries,
          ),
        );
      }
      final delay = Duration(
        milliseconds: (baseDelay.inMilliseconds * (1.5 * i + 1))
            .clamp(baseDelay.inMilliseconds, maxDelay.inMilliseconds)
            .toInt(),
      );
      await _untilEnded(_wait(delay), lifetime.future);
    }
    throw Exception('Playlist not ready after maximum retry attempts');
  }

  /// Switches to [plan] at [realPosition] without disposing the player.
  ///
  /// [attach] opens the source on the player and returns its position
  /// stream. The old session is ended only after that stream advances, so
  /// the frames still on screen are never cut. If the new source fails to
  /// open or never advances within [firstAdvanceTimeout] (time spent paused,
  /// per [isPaused], not counted), its session is
  /// ended, the old one is kept, and the error is rethrown.
  @override
  Future<PlaybackSource> replaceSource(
    PlaybackPlan plan, {
    required String fileId,
    required Duration realPosition,
    Duration? totalDuration,
    required Future<Stream<Duration>> Function(PlaybackSource source) attach,
    bool Function()? isPaused,
    void Function(LoadingStep step)? onProgress,
  }) async {
    if (_switching) throw StateError('a source switch is already in flight');
    _switching = true;
    final lifetime = _lifetime;
    final previous = _sessionId;
    _sessionId = null;
    PlaybackSource? source;
    try {
      source = await open(
        plan,
        fileId: fileId,
        startAt: realPosition,
        totalDuration: totalDuration,
        onProgress: onProgress,
      );
      _requireActive(lifetime);
      final positions = await _untilEnded(attach(source), lifetime.future);
      _requireActive(lifetime);
      await _awaitFirstAdvance(
        positions,
        timeout: firstAdvanceTimeout,
        isPaused: isPaused,
        ended: lifetime.future,
      );
      _requireActive(lifetime);
      if (previous != null) await _endOwned(previous);
      _requireActive(lifetime);
      return source;
    } catch (_) {
      if (!lifetime.isCompleted) _sessionId = previous;
      final failed = source?.sessionId;
      if (failed != null) await _endOwned(failed);
      rethrow;
    } finally {
      if (identical(lifetime, _lifetime)) _switching = false;
    }
  }

  /// Invalidates pending work and ends every owned session, including the
  /// previous source retained by a switch. A late start cleans itself up
  /// when its response arrives; it cannot attach or become current.
  ///
  /// Safe to call more than once. A later open starts a fresh lifetime.
  @override
  Future<void> endSession() async {
    _lifetime.complete();
    _lifetime = Completer<void>();
    _sessionId = null;
    _switching = false;
    await Future.wait([
      ..._endingSessions.values,
      for (final id in _ownedSessions.toList()) _endOwned(id),
    ]);
  }

  Future<void> _endOwned(String sessionId) {
    final ending = _endingSessions[sessionId];
    if (ending != null) return ending;
    if (!_ownedSessions.remove(sessionId)) return Future.value();
    final ended = _end(sessionId).whenComplete(() {
      _endingSessions.remove(sessionId);
    });
    _endingSessions[sessionId] = ended;
    return ended;
  }

  Future<void> _end(String sessionId) async {
    debugPrint('[PlaybackController] Terminating HLS session: $sessionId');
    try {
      await _client.request(documentNodeMutationEndStreamingSession, {
        'sessionId': sessionId,
      });
    } catch (e) {
      debugPrint('[PlaybackController] Could not end session $sessionId: $e');
    }
  }
}
