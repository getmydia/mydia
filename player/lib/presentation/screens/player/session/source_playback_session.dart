/// The data half of a third-party playback session, built on the
/// source's neutral item detail. Transport and progress are the subclass's.
library;

import 'dart:ui' show Locale;

import '../../../../core/playback/loading_step.dart';
import '../../../../core/playback/playback_plan.dart';
import '../../../../core/playback/simple_playback_transport.dart';
import '../../../../core/player/progress_reporter.dart';
import '../../../../core/sources/capabilities.dart';
import '../../../../core/sources/media_source.dart';
import '../../../../domain/models/cast_device.dart';
import '../../../../domain/models/media_segment.dart';
import '../../../../domain/models/media_stream.dart';
import '../../../../domain/models/subtitle_candidate.dart';
import '../../../../domain/models/subtitle_search_outcome.dart';
import '../../../../domain/models/subtitle_track.dart';
import '../../../../domain/sources/item.dart';
import '../../../../domain/sources/library.dart' show Cursor;
import '../../../../domain/sources/playback_sequence.dart';
import '../../../../domain/sources/source_error.dart';
import '../../../../l10n/l10n.dart';
import '../../detail/detail_links.dart';
import 'playback_problem.dart';
import 'playback_session.dart';
import 'playback_session_types.dart';

/// The MIME type the player expects for a file in [container].
String containerMime(String? container) => switch (container) {
  'mkv' => 'video/x-matroska',
  'mp4' || 'm4v' || 'mov' => 'video/mp4',
  'avi' => 'video/x-msvideo',
  'ts' || 'mpegts' => 'video/mp2t',
  'webm' => 'video/webm',
  null => 'video/mp4',
  final other => 'video/$other',
};

const _maxChildPages = 10;

abstract class SourcePlaybackSession implements PlaybackSession {
  SourcePlaybackSession({
    required this.source,
    required this.item,
    required this.fileId,
    this.sequence,
  });

  final MediaSource source;
  @override
  final ItemRef item;

  /// The version the viewer picked; the first one when it is gone.
  final String fileId;

  /// The listing the item was opened from, when the route carried one. Only
  /// a source implementing [SceneSequence] does anything with it.
  final PlaybackSequence? sequence;

  Future<ItemDetail>? _detail;

  Future<ItemDetail> loadDetail() {
    final cached = _detail;
    if (cached != null) return cached;
    final fresh = source.item(item);
    _detail = fresh;
    // A failure is not cached: a later call retries.
    fresh.then<void>(
      (_) {},
      onError: (Object _) {
        if (identical(_detail, fresh)) _detail = null;
      },
    );
    return fresh;
  }

  Future<(ItemDetail, MediaVersion?)> pickedVersion() async {
    final detail = await loadDetail();
    final version =
        detail.versions.where((v) => v.id == fileId).firstOrNull ??
        detail.versions.firstOrNull;
    return (detail, version);
  }

  List<CandidateStrategy> candidatesFor(MediaVersion version);
  Future<String> fetchText(String path);
  ProgressReporter createProgress();
  StreamResolver createResolver(ItemDetail detail, MediaVersion version);

  /// [createResolver] for a cast receiver: receiver codecs and the credential
  /// in the URL. [burnSubtitleStreamId] is read only by sources that burn
  /// subtitles in.
  StreamResolver createReceiverResolver(
    ItemDetail detail,
    MediaVersion version, {
    String? burnSubtitleStreamId,
  });

  /// Subtitle tracks a receiver can show for [version]. Empty when the
  /// source has none it can serve as WebVTT or burn in.
  Future<List<CastSubtitleTrack>> receiverSubtitles(
    MediaVersion version,
  ) async => const [];

  /// The source subtitle stream that matches the track the viewer has on
  /// locally, for a cast. Sidecars carry the source's stream id; an embedded
  /// track is an mpv track, matched by language, then title. Null when off or
  /// nothing matches.
  Future<String?> receiverSubtitleIdFor(SubtitleTrack? local) async {
    if (local == null) return null;
    final (_, version) = await pickedVersion();
    final subtitles = [
      for (final s in version?.streams ?? const <MediaStreamInfo>[])
        if (s.kind == MediaStreamKind.subtitle) s,
    ];

    for (final s in subtitles) {
      if (s.id == local.id) return s.id;
    }

    final language = local.language.toLowerCase();
    if (language == 'und') return null;
    final sameLanguage = [
      for (final s in subtitles)
        if (s.language?.toLowerCase() == language) s,
    ];
    if (sameLanguage.isEmpty) return null;

    // Server titles that merely name the language are English, so the track
    // is compared by the English name whatever the viewer's language.
    final names = {
      local.title,
      lookupAppLocalizations(const Locale('en')).languageName(local.language),
    }.whereType<String>();
    return (sameLanguage.where((s) => names.contains(s.title)).firstOrNull ??
            sameLanguage.first)
        .id;
  }

  @override
  Set<PlaybackFeature> get features => const {};

  /// Whether Chromecast casts from this session use a progressive `DirectPlayPlan`
  /// served through a local LAN bridge rather than a server HLS transcode.
  bool get castsAsProgressive => false;

  @override
  bool get reachable => source.connection != SourceConnectionStatus.unreachable;

  @override
  Future<CandidatesFetch> candidates(CandidateScope scope) async {
    try {
      final (_, version) = await pickedVersion();
      if (version == null) return (offer: null, serverRejected: true);
      final kbps = version.bitrateKbps;
      return (
        offer: PlaybackOffer(
          fileId: version.id,
          candidates: candidatesFor(version),
          durationSeconds: version.durationSeconds?.toDouble(),
          height: version.height,
          bitrateBps: kbps == null ? null : kbps * 1000,
          hdrFormat: version.hdrFormat,
        ),
        serverRejected: false,
      );
    } on SourceException catch (e) {
      return (offer: null, serverRejected: e.kind == SourceErrorKind.notFound);
    } catch (_) {
      return (offer: null, serverRejected: false);
    }
  }

  @override
  Future<PlaybackDetail?> detail() async {
    try {
      final (detail, version) = await pickedVersion();
      final duration =
          version?.durationSeconds ?? detail.summary.durationSeconds;
      final external = [
        for (final s in version?.streams ?? const <MediaStreamInfo>[])
          if (s.kind == MediaStreamKind.subtitle && s.externalPath != null)
            SubtitleTrack(
              id: s.id,
              language: s.language ?? 'und',
              title: s.title,
              format: s.codec ?? 'srt',
            ),
      ];
      final isEpisode = item.kind == ItemKind.episode;
      return PlaybackDetail(
        savedPositionSeconds: detail.summary.userState.progressSeconds,
        savedDurationSeconds: duration,
        runtimeMinutes: duration == null ? null : (duration / 60).round(),
        // Embedded tracks come from the container through mpv; only
        // sidecars need the server.
        serverSubtitleTracks: external.isEmpty ? null : external,
        showId: isEpisode ? detail.show?.externalId : null,
        seasonNumber: isEpisode ? detail.summary.parentIndex : null,
        showTitle: isEpisode ? detail.summary.showTitle : null,
        episodeNumber: isEpisode ? detail.summary.index : null,
        episodeTitle: isEpisode ? detail.summary.title : null,
        year: detail.summary.year,
      );
    } catch (_) {
      return null;
    }
  }

  /// Third-party sources play natively, where mpv lists the tracks itself.
  @override
  Future<List<MediaStream>?> fileStreams(String fileId) async => null;

  @override
  Future<String?> subtitleContent(String trackId) async {
    try {
      final (_, version) = await pickedVersion();
      final stream = version?.streams
          .where((s) => s.id == trackId && s.externalPath != null)
          .firstOrNull;
      if (stream == null) return null;
      return await fetchText(stream.externalPath!);
    } catch (_) {
      return null;
    }
  }

  @override
  Future<StreamingPreparation> prepareStreaming({
    required Object owner,
    required void Function(LoadingStep step) onProgress,
    required bool Function() isCurrent,
  }) async {
    try {
      final (detail, version) = await pickedVersion();
      if (!isCurrent()) return const StreamingSuperseded();
      if (version == null) {
        return const StreamingUnavailable(
          PlaybackProblem(PlaybackIssue.noPlayableFile),
        );
      }
      return StreamingReady(
        StreamingSetup(
          memoryKey: 'source:${source.id}',
          progress: createProgress(),
          createTransport: ({required bool relayed}) => SimplePlaybackTransport(
            resolver: createResolver(detail, version),
          ),
        ),
      );
    } on SourceException catch (e) {
      return StreamingUnavailable(PlaybackProblem.fromError(e));
    }
  }

  @override
  Future<ProgressReporter> openProgress() => Future.value(createProgress());

  /// Null when the source cannot say. Detection is additive, so a failure
  /// costs the skip button and nothing else.
  @override
  Future<List<MediaSegment>?> segments() async {
    final skip = source.as<SkipSegments>();
    if (skip == null) return null;
    try {
      return await skip.skipSegments(item, versionId: fileId);
    } catch (_) {
      return null;
    }
  }

  @override
  Future<FetchedSubtitlePreference?> subtitlePreference() async => null;

  @override
  Future<Map<String, int>?> subtitleOffsets() async => null;

  @override
  Future<List<PlaybackEpisode>?> seasonEpisodes(int seasonNumber) async {
    try {
      final show = (await loadDetail()).show;
      if (show == null) return null;
      final seasons = await _allChildren(show);
      final season = seasons.where((s) => s.index == seasonNumber).firstOrNull;
      if (season == null) return null;
      final episodes = await _allChildren(season.ref);
      return [
        for (final e in episodes)
          PlaybackEpisode(
            id: e.ref.externalId,
            seasonNumber: e.parentIndex ?? seasonNumber,
            episodeNumber: e.index ?? 0,
            title: e.title,
            fileIds: [e.defaultVersionId],
          ),
      ];
    } catch (_) {
      return null;
    }
  }

  /// Every page of [parent]'s children, capped so a broken cursor cannot
  /// loop.
  Future<List<ItemSummary>> _allChildren(ItemRef parent) async {
    final all = <ItemSummary>[];
    Cursor? cursor;
    for (var page = 0; page < _maxChildPages; page++) {
      final result = await source.children(parent, cursor: cursor);
      all.addAll(result.items);
      cursor = result.nextCursor;
      if (cursor == null) break;
    }
    return all;
  }

  @override
  Future<SubtitleSearchOutcome> searchSubtitles(List<String> languages) async =>
      const SubtitleSearchOutcome(
        results: [],
        providers: [],
        issue: SubtitleIssue.searchMydiaOnly,
      );

  @override
  Future<SubtitleTrack> downloadSubtitle(SubtitleCandidate candidate) =>
      throw const SubtitleActionException.issue(
        SubtitleIssue.downloadMydiaOnly,
      );

  @override
  bool get canWrite => false;

  @override
  Future<WriteOutcome> saveSubtitleOffset({
    required String trackRef,
    required int offsetMs,
  }) async => WriteOutcome.unavailable;

  @override
  Future<List<String>?> rememberAudioLanguage(
    String? language, {
    required String fileId,
  }) async => null;

  @override
  String episodeLocation({
    required String episodeId,
    required String fileId,
    required String title,
    required int seasonNumber,
    required String? showId,
  }) => sourcePlayerLocation(
    ItemRef(sourceId: source.id, kind: ItemKind.episode, externalId: episodeId),
    fileId: fileId,
    title: title,
    extra: {'showId': ?showId, 'seasonNumber': '$seasonNumber'},
  );

  @override
  Future<void> writeSubtitlePreference({
    required String fileId,
    required SubtitleTrack? resolved,
  }) async {}

  @override
  Future<SequenceNeighbours?> sequenceNeighbours() async {
    final sequence = this.sequence;
    final sequencer = source.as<SceneSequence>();
    if (sequence == null || sequencer == null) return null;
    try {
      return await sequencer.neighbours(item, sequence);
    } catch (_) {
      return null;
    }
  }

  @override
  String sequenceLocation(SequenceNeighbour neighbour) => sourcePlayerLocation(
    neighbour.item.ref,
    fileId: neighbour.item.defaultVersionId,
    title: neighbour.item.title,
    sequence: sequence!.at(neighbour.position),
  );
}
