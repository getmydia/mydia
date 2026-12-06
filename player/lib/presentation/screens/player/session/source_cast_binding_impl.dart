/// The cast seam for a third-party item, built on its playback session.
library;

import '../../../../core/player/device_profile_provider.dart'
    show deviceProfileHolderProvider;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../../core/cast/cast_backend.dart';
import '../../../../core/cast/cast_content.dart';
import '../../../../core/cast/cast_route_resolver.dart';
import '../../../../core/cast/receiver_profile.dart';
import '../../../../core/cast/source_cast_binding.dart';
import '../../../../core/p2p/local_proxy_service.dart';
import '../../../../core/playback/playback_plan.dart';
import '../../../../core/playback/simple_playback_transport.dart';
import '../../../../core/player/periodic_progress_reporter.dart';
import '../../../../core/sources/files/files_providers.dart';
import '../../../../core/sources/sources_providers.dart';
import '../../../../domain/models/cast_device.dart';
import '../../../../domain/models/quality_rung.dart';
import '../../../../domain/sources/source_error.dart';
import '../../../../l10n/l10n.dart';
import 'playback_problem.dart';
import 'playback_session_types.dart';
import 'source_playback_session.dart';
import 'source_playback_sessions.dart';

class SessionSourceCastBinding implements SourceCastBinding {
  SessionSourceCastBinding(this._session);

  final SourcePlaybackSession _session;

  /// The resolver that started each server session, so [endServerSession]
  /// ends it on the same one.
  final _resolvers = <String, StreamResolver>{};

  @override
  Future<CastRoute> resolve({
    required CastProtocolKind protocol,
    required Duration startPosition,
    required String? subtitleTrackId,
    required bool forceTranscode,
  }) async {
    try {
      // Jellyfin needs its playback info before a resolver exists.
      await _session.candidates(CandidateScope.file);
      final (detail, version) = await _session.pickedVersion();
      if (version == null) {
        throw CastBackendException(
          currentAppLocalizations().playbackIssueText(
            PlaybackIssue.noPlayableFile,
          ),
          CastFailureKind.mediaLoadFailed,
        );
      }

      final isDlna = protocol == CastProtocolKind.dlna;
      final isProgressiveBridge = _session.castsAsProgressive;
      var subtitles = isDlna
          ? const <CastSubtitleTrack>[]
          : await _session.receiverSubtitles(version);
      final burn = subtitles
          .where((t) => t.burnedIn && t.trackId == subtitleTrackId)
          .firstOrNull
          ?.trackId;
      final transcode =
          forceTranscode ||
          burn != null ||
          !receiverCanCopyVideo(version.videoCodec);

      final PlaybackPlan plan = (isDlna || isProgressiveBridge)
          ? const DirectPlayPlan(reason: PlanReason.directPlayAccepted)
          : HlsPlan(
              strategy: transcode ? HlsStrategy.transcode : HlsStrategy.copy,
              rung: QualityRung.original,
              adaptive: false,
              reason: forceTranscode
                  ? PlanReason.fallbackFromFailure
                  : PlanReason.copyAccepted,
            );

      final resolver = _session.createReceiverResolver(
        detail,
        version,
        // Plex burns the part's selected stream; '0' clears a previous
        // choice when subtitles are off.
        burnSubtitleStreamId: subtitles.any((t) => t.burnedIn)
            ? (burn ?? '0')
            : null,
      );
      final stream = await resolver.resolve(
        plan,
        fileId: version.id,
        startAt: startPosition,
      );
      final sessionId = stream.sessionId;
      if (sessionId != null) _resolvers[sessionId] = resolver;

      if (stream.subtitleUrl != null && subtitles.isNotEmpty) {
        subtitles = [
          for (final track in subtitles)
            if (!track.burnedIn)
              () {
                final url = stream.subtitleUrl!(track.trackId);
                return url.isNotEmpty ? track.copyWith(url: url) : null;
              }()
            else
              track,
        ].whereType<CastSubtitleTrack>().toList();
      }

      return CastRoute(
        mediaUrl: stream.url,
        kind: isProgressiveBridge
            ? CastRouteKind.localBridge
            : CastRouteKind.directServer,
        mediaKind: (isDlna || isProgressiveBridge)
            ? CastMediaKind.progressive
            : CastMediaKind.hls,
        hlsSessionId: sessionId,
        subtitles: subtitles,
        transcoded: !isDlna && !isProgressiveBridge && transcode,
      );
    } on SourceException catch (e) {
      throw CastBackendException(e.logText, switch (e.kind) {
        SourceErrorKind.unreachable => CastFailureKind.unreachable,
        SourceErrorKind.unauthorized => CastFailureKind.notAuthorized,
        _ => CastFailureKind.mediaLoadFailed,
      });
    }
  }

  @override
  Future<void> endServerSession(String sessionId) async {
    final resolver = _resolvers.remove(sessionId);
    if (resolver == null) return;
    try {
      await resolver.end(sessionId);
    } catch (_) {
      // The server ends an abandoned transcode on its own.
    }
  }

  @override
  CastProgressSink openProgress() => ReporterCastProgressSink(
    _session.createProgress() as PeriodicProgressReporter,
  );
}

/// The [SourceCastBinder] the cast session manager is given.
Future<SourceCastBinding> bindSourceCast(
  Ref ref,
  SourceCastContent content,
) async {
  final id = content.item.sourceId;
  final media = ref.read(mediaSourceProvider(id));
  if (media == null) {
    throw CastBackendException(
      currentAppLocalizations().castBindingServerGone,
      CastFailureKind.unknown,
    );
  }
  if (media.source.account.needsReauth) {
    throw CastBackendException(
      currentAppLocalizations().castBindingSignInAgain,
      CastFailureKind.notAuthorized,
    );
  }
  if (ref.read(gatedSourceIdsProvider).contains(id)) {
    throw CastBackendException(
      currentAppLocalizations().castBindingUnlock,
      CastFailureKind.unknown,
    );
  }
  final session = playbackSessionFor(
    media,
    content.item,
    content.versionId,
    proxy: () => ref.read(localProxyServiceProvider),
    bridge: () => ref.read(filesCastBridgeProvider),
    profiles: ref.read(deviceProfileHolderProvider),
  );
  if (session is! SourcePlaybackSession) {
    throw CastBackendException(
      currentAppLocalizations().castBindingUnsupported,
      CastFailureKind.unknown,
    );
  }
  return SessionSourceCastBinding(session);
}
