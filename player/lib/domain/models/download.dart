import 'package:hive_ce/hive.dart';

import '../../core/sources/source.dart';
import '../sources/item.dart';
import 'download_failure.dart';

part 'download.g.dart';

enum DownloadStatus {
  pending,
  downloading,
  completed,
  failed,
  paused,
  cancelled,

  /// Transcoding in progress on server
  transcoding,

  /// Queued waiting for download slot
  queued,

  /// Was active, but its driving loop is gone (app suspended or killed).
  /// The partial file is intact and the task can be resumed.
  interrupted,

  /// Has a driving loop, but no bytes have moved for the stall window.
  stalled,
}

enum MediaType { movie, episode }

/// The item kind a record stands for. Records written before third-party
/// downloads have no kind and are a Mydia movie or episode.
ItemKind downloadItemKind(String? itemKind, String mediaType) {
  final stored = itemKind == null
      ? null
      : ItemKind.values.asNameMap()[itemKind];
  return stored ?? (mediaType == 'episode' ? ItemKind.episode : ItemKind.movie);
}

@HiveType(typeId: 0)
class DownloadTask {
  @HiveField(0)
  final String id;

  @HiveField(1)
  final String mediaId;

  @HiveField(2)
  final String title;

  @HiveField(3)
  final String quality;

  @HiveField(4)
  final double progress;

  @HiveField(5)
  final String status;

  @HiveField(6)
  final String mediaType;

  @HiveField(7)
  final String? filePath;

  @HiveField(8)
  final int? fileSize;

  @HiveField(9)
  final String? downloadUrl;

  @HiveField(10)
  final String? posterUrl;

  /// Persisted as `DownloadFailure.encode()`, or as a plain sentence by older
  /// builds. Read it through [failure], never as text for the viewer.
  @HiveField(11)
  final String? error;

  @HiveField(12)
  final DateTime createdAt;

  @HiveField(13)
  final DateTime? completedAt;

  // Progressive download fields
  @HiveField(14)
  final String? transcodeJobId;

  @HiveField(15)
  final double transcodeProgress;

  @HiveField(16)
  final double downloadProgress;

  @HiveField(17)
  final bool isProgressive;

  @HiveField(18)
  final int? downloadedBytes;

  // NEW: Metadata fields
  @HiveField(19)
  final String? overview;

  @HiveField(20)
  final int? runtime;

  @HiveField(21)
  final List<String>? genres;

  @HiveField(22)
  final double? rating;

  @HiveField(23)
  final String? backdropUrl;

  @HiveField(24)
  final int? year;

  @HiveField(25)
  final String? contentRating;

  @HiveField(26)
  final int? seasonNumber;

  @HiveField(27)
  final int? episodeNumber;

  @HiveField(28)
  final String? showId;

  @HiveField(29)
  final String? showTitle;

  @HiveField(30)
  final String? showPosterUrl;

  @HiveField(31)
  final String? thumbnailUrl;

  @HiveField(32)
  final String? airDate;

  /// When `downloadedBytes` or `transcodeProgress` last changed. Persisted so
  /// stall detection survives an app restart.
  @HiveField(33)
  final DateTime? lastProgressAt;

  /// Consecutive automatic recovery attempts. Reset to zero whenever real
  /// progress is observed.
  @HiveField(34)
  final int recoveryAttempts;

  /// The source this came from. Null on records written before downloads
  /// came from more than one server, which are all pre-account Mydia.
  @HiveField(35)
  final String? sourceId;

  /// `ItemKind.name`. Null on old records; see [downloadItemKind].
  @HiveField(36)
  final String? itemKind;

  /// Artwork saved next to the file when the download completed.
  @HiveField(37)
  final String? posterPath;

  @HiveField(38)
  final String? backdropPath;

  @HiveField(39)
  final String? thumbnailPath;

  /// Every synced collection this download belongs to, as the keys of their
  /// sync entries. One that is no longer synced may still be listed.
  @HiveField(40)
  final List<String>? syncKeys;

  /// Whether the task is held back, or stopped, for want of space.
  bool get isWaitingForStorage =>
      (status == 'queued' || status == 'paused') &&
      (failure?.isStorage ?? false);

  /// [error] decoded: why the task failed or stopped, null when it did not.
  /// Rows from before failures were typed hold a plain sentence and decode as
  /// [DownloadFailureCode.unknown] with that sentence as the detail.
  DownloadFailure? get failure {
    final stored = error;
    return stored == null ? null : DownloadFailure.decode(stored);
  }

  const DownloadTask({
    required this.id,
    required this.mediaId,
    required this.title,
    required this.quality,
    this.progress = 0.0,
    this.status = 'pending',
    this.mediaType = 'movie',
    this.filePath,
    this.fileSize,
    this.downloadUrl,
    this.posterUrl,
    this.error,
    required this.createdAt,
    this.completedAt,
    // Progressive download fields
    this.transcodeJobId,
    this.transcodeProgress = 0.0,
    this.downloadProgress = 0.0,
    this.isProgressive = false,
    this.downloadedBytes,
    // Metadata fields
    this.overview,
    this.runtime,
    this.genres,
    this.rating,
    this.backdropUrl,
    this.year,
    this.contentRating,
    this.seasonNumber,
    this.episodeNumber,
    this.showId,
    this.showTitle,
    this.showPosterUrl,
    this.thumbnailUrl,
    this.airDate,
    this.lastProgressAt,
    this.recoveryAttempts = 0,
    this.sourceId,
    this.itemKind,
    this.posterPath,
    this.backdropPath,
    this.thumbnailPath,
    this.syncKeys,
  });

  /// Every writer sets [sourceId]. A record without one predates accounts, so
  /// it reads as [preAccountSourceId]: listed under no account, and moved by
  /// the startup migration when it runs.
  SourceId get source =>
      sourceId == null ? preAccountSourceId : SourceId(sourceId!);

  ItemRef get itemRef => ItemRef(
    sourceId: source,
    kind: downloadItemKind(itemKind, mediaType),
    externalId: mediaId,
  );

  /// Kind is left out: a caller holding only a Mydia id knows movie or
  /// episode, and the id is unique within its source either way.
  bool matches(ItemRef ref) =>
      ref.sourceId == source && ref.externalId == mediaId;

  DownloadStatus get downloadStatus {
    switch (status) {
      case 'pending':
        return DownloadStatus.pending;
      case 'downloading':
        return DownloadStatus.downloading;
      case 'completed':
        return DownloadStatus.completed;
      case 'failed':
        return DownloadStatus.failed;
      case 'paused':
        return DownloadStatus.paused;
      case 'cancelled':
        return DownloadStatus.cancelled;
      case 'transcoding':
        return DownloadStatus.transcoding;
      case 'queued':
        return DownloadStatus.queued;
      case 'interrupted':
        return DownloadStatus.interrupted;
      case 'stalled':
        return DownloadStatus.stalled;
      default:
        return DownloadStatus.pending;
    }
  }

  /// Combined progress for progressive downloads.
  /// For progressive downloads, this weights transcode and download progress.
  double get combinedProgress {
    if (!isProgressive) {
      return progress;
    }
    // Weight: 30% transcode, 70% download (download is the slower operation)
    return (transcodeProgress * 0.3) + (downloadProgress * 0.7);
  }

  MediaType get type {
    return mediaType == 'episode' ? MediaType.episode : MediaType.movie;
  }

  DownloadTask copyWith({
    String? id,
    String? mediaId,
    String? title,
    String? quality,
    double? progress,
    String? status,
    String? mediaType,
    String? filePath,
    bool clearFilePath = false,
    int? fileSize,
    String? downloadUrl,
    String? posterUrl,
    String? error,
    DateTime? createdAt,
    DateTime? completedAt,
    String? transcodeJobId,
    double? transcodeProgress,
    double? downloadProgress,
    bool? isProgressive,
    int? downloadedBytes,
    String? overview,
    int? runtime,
    List<String>? genres,
    double? rating,
    String? backdropUrl,
    int? year,
    String? contentRating,
    int? seasonNumber,
    int? episodeNumber,
    String? showId,
    String? showTitle,
    String? showPosterUrl,
    String? thumbnailUrl,
    String? airDate,
    DateTime? lastProgressAt,
    int? recoveryAttempts,
    String? sourceId,
    String? itemKind,
    String? posterPath,
    String? backdropPath,
    String? thumbnailPath,
    List<String>? syncKeys,
    bool clearTranscodeJobId = false,
    bool clearError = false,
  }) {
    return DownloadTask(
      id: id ?? this.id,
      mediaId: mediaId ?? this.mediaId,
      title: title ?? this.title,
      quality: quality ?? this.quality,
      progress: progress ?? this.progress,
      status: status ?? this.status,
      mediaType: mediaType ?? this.mediaType,
      filePath: clearFilePath ? null : (filePath ?? this.filePath),
      fileSize: fileSize ?? this.fileSize,
      downloadUrl: downloadUrl ?? this.downloadUrl,
      posterUrl: posterUrl ?? this.posterUrl,
      error: clearError ? null : (error ?? this.error),
      createdAt: createdAt ?? this.createdAt,
      completedAt: completedAt ?? this.completedAt,
      transcodeJobId: clearTranscodeJobId
          ? null
          : (transcodeJobId ?? this.transcodeJobId),
      transcodeProgress: transcodeProgress ?? this.transcodeProgress,
      downloadProgress: downloadProgress ?? this.downloadProgress,
      isProgressive: isProgressive ?? this.isProgressive,
      downloadedBytes: downloadedBytes ?? this.downloadedBytes,
      overview: overview ?? this.overview,
      runtime: runtime ?? this.runtime,
      genres: genres ?? this.genres,
      rating: rating ?? this.rating,
      backdropUrl: backdropUrl ?? this.backdropUrl,
      year: year ?? this.year,
      contentRating: contentRating ?? this.contentRating,
      seasonNumber: seasonNumber ?? this.seasonNumber,
      episodeNumber: episodeNumber ?? this.episodeNumber,
      showId: showId ?? this.showId,
      showTitle: showTitle ?? this.showTitle,
      showPosterUrl: showPosterUrl ?? this.showPosterUrl,
      thumbnailUrl: thumbnailUrl ?? this.thumbnailUrl,
      airDate: airDate ?? this.airDate,
      lastProgressAt: lastProgressAt ?? this.lastProgressAt,
      recoveryAttempts: recoveryAttempts ?? this.recoveryAttempts,
      sourceId: sourceId ?? this.sourceId,
      itemKind: itemKind ?? this.itemKind,
      posterPath: posterPath ?? this.posterPath,
      backdropPath: backdropPath ?? this.backdropPath,
      thumbnailPath: thumbnailPath ?? this.thumbnailPath,
      syncKeys: syncKeys ?? this.syncKeys,
    );
  }

  static String formatBytes(int bytes) {
    if (bytes < 1024) return '$bytes B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
    if (bytes < 1024 * 1024 * 1024) {
      return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
    }
    return '${(bytes / (1024 * 1024 * 1024)).toStringAsFixed(2)} GB';
  }

  /// e.g. "S01E03". Renders "S??E??" when the numbers are absent, which is
  /// what a movie or an unmatched file looks like.
  String get episodeCode =>
      'S${seasonNumber?.toString().padLeft(2, '0') ?? '??'}'
      'E${episodeNumber?.toString().padLeft(2, '0') ?? '??'}';

  /// The size as text, or null when the server never said; the screen then
  /// says it is unknown.
  String? get fileSizeDisplay {
    final size = fileSize;
    return size == null ? null : formatBytes(size);
  }

  /// Returns e.g. "245.0 MB / 1.2 GB" or null if data is unavailable.
  /// Falls back to estimating bytes from progress * fileSize.
  String? get progressBytesDisplay {
    final bytes =
        downloadedBytes ??
        (fileSize != null && fileSize! > 0 && progress > 0
            ? (progress * fileSize!).round()
            : null);
    if (bytes == null || bytes <= 0) return null;
    final downloaded = formatBytes(bytes);
    if (fileSize != null && fileSize! > 0) {
      return '$downloaded / ${formatBytes(fileSize!)}';
    }
    return downloaded;
  }

  String get progressDisplay {
    return '${(progress * 100).toStringAsFixed(0)}%';
  }
}

@HiveType(typeId: 1)
class DownloadedMedia {
  @HiveField(0)
  final String id;

  @HiveField(1)
  final String mediaId;

  @HiveField(2)
  final String title;

  @HiveField(3)
  final String quality;

  @HiveField(4)
  final String filePath;

  @HiveField(5)
  final int fileSize;

  @HiveField(6)
  final String mediaType;

  @HiveField(7)
  final String? posterUrl;

  @HiveField(8)
  final DateTime downloadedAt;

  // NEW: Common metadata
  @HiveField(9)
  final String? overview;

  @HiveField(10)
  final int? runtime;

  @HiveField(11)
  final List<String> genres;

  @HiveField(12)
  final double? rating;

  @HiveField(13)
  final String? backdropUrl;

  // NEW: Movie-specific
  @HiveField(14)
  final int? year;

  @HiveField(15)
  final String? contentRating;

  // NEW: Episode-specific
  @HiveField(16)
  final int? seasonNumber;

  @HiveField(17)
  final int? episodeNumber;

  @HiveField(18)
  final String? showId;

  @HiveField(19)
  final String? showTitle;

  @HiveField(20)
  final String? showPosterUrl;

  @HiveField(21)
  final String? thumbnailUrl;

  @HiveField(22)
  final String? airDate;

  /// The source this came from. Null on records written before downloads
  /// came from more than one server, which are all pre-account Mydia.
  @HiveField(23)
  final String? sourceId;

  /// `ItemKind.name`. Null on old records; see [downloadItemKind].
  @HiveField(24)
  final String? itemKind;

  /// Artwork saved next to the file when the download completed.
  @HiveField(25)
  final String? posterPath;

  @HiveField(26)
  final String? backdropPath;

  @HiveField(27)
  final String? thumbnailPath;

  /// When this copy was last opened in the player.
  @HiveField(28)
  final DateTime? lastPlayedAt;

  /// Whether this copy was watched to the end the last time it was opened.
  /// Only such a download may be deleted to make room for another.
  @HiveField(29)
  final bool watched;

  /// The synced collections it belongs to; see [DownloadTask.syncKeys].
  @HiveField(30)
  final List<String>? syncKeys;

  const DownloadedMedia({
    required this.id,
    required this.mediaId,
    required this.title,
    required this.quality,
    required this.filePath,
    required this.fileSize,
    this.mediaType = 'movie',
    this.posterUrl,
    required this.downloadedAt,
    this.overview,
    this.runtime,
    this.genres = const [],
    this.rating,
    this.backdropUrl,
    this.year,
    this.contentRating,
    this.seasonNumber,
    this.episodeNumber,
    this.showId,
    this.showTitle,
    this.showPosterUrl,
    this.thumbnailUrl,
    this.airDate,
    this.sourceId,
    this.itemKind,
    this.posterPath,
    this.backdropPath,
    this.thumbnailPath,
    this.lastPlayedAt,
    this.watched = false,
    this.syncKeys,
  });

  /// This record with the given fields replaced; nothing else changes.
  DownloadedMedia copyWith({
    String? sourceId,
    String? filePath,
    DateTime? lastPlayedAt,
    bool? watched,
    List<String>? syncKeys,
  }) => DownloadedMedia(
    id: id,
    mediaId: mediaId,
    title: title,
    quality: quality,
    filePath: filePath ?? this.filePath,
    fileSize: fileSize,
    mediaType: mediaType,
    posterUrl: posterUrl,
    downloadedAt: downloadedAt,
    overview: overview,
    runtime: runtime,
    genres: genres,
    rating: rating,
    backdropUrl: backdropUrl,
    year: year,
    contentRating: contentRating,
    seasonNumber: seasonNumber,
    episodeNumber: episodeNumber,
    showId: showId,
    showTitle: showTitle,
    showPosterUrl: showPosterUrl,
    thumbnailUrl: thumbnailUrl,
    airDate: airDate,
    sourceId: sourceId ?? this.sourceId,
    itemKind: itemKind,
    posterPath: posterPath,
    backdropPath: backdropPath,
    thumbnailPath: thumbnailPath,
    lastPlayedAt: lastPlayedAt ?? this.lastPlayedAt,
    watched: watched ?? this.watched,
    syncKeys: syncKeys ?? this.syncKeys,
  );

  /// This record with its saved artwork paths replaced; nothing else changes.
  DownloadedMedia withArtwork({
    String? posterPath,
    String? backdropPath,
    String? thumbnailPath,
  }) => DownloadedMedia(
    id: id,
    mediaId: mediaId,
    title: title,
    quality: quality,
    filePath: filePath,
    fileSize: fileSize,
    mediaType: mediaType,
    posterUrl: posterUrl,
    downloadedAt: downloadedAt,
    overview: overview,
    runtime: runtime,
    genres: genres,
    rating: rating,
    backdropUrl: backdropUrl,
    year: year,
    contentRating: contentRating,
    seasonNumber: seasonNumber,
    episodeNumber: episodeNumber,
    showId: showId,
    showTitle: showTitle,
    showPosterUrl: showPosterUrl,
    thumbnailUrl: thumbnailUrl,
    airDate: airDate,
    sourceId: sourceId,
    itemKind: itemKind,
    posterPath: posterPath,
    backdropPath: backdropPath,
    thumbnailPath: thumbnailPath,
    lastPlayedAt: lastPlayedAt,
    watched: watched,
    syncKeys: syncKeys,
  );

  /// Every writer sets [sourceId]. A record without one predates accounts, so
  /// it reads as [preAccountSourceId]: listed under no account, and moved by
  /// the startup migration when it runs.
  SourceId get source =>
      sourceId == null ? preAccountSourceId : SourceId(sourceId!);

  ItemRef get itemRef => ItemRef(
    sourceId: source,
    kind: downloadItemKind(itemKind, mediaType),
    externalId: mediaId,
  );

  /// Kind is left out: a caller holding only a Mydia id knows movie or
  /// episode, and the id is unique within its source either way.
  bool matches(ItemRef ref) =>
      ref.sourceId == source && ref.externalId == mediaId;

  MediaType get type {
    return mediaType == 'episode' ? MediaType.episode : MediaType.movie;
  }

  /// e.g. "S01E03". Renders "S??E??" when the numbers are absent, which is
  /// what a movie or an unmatched file looks like.
  String get episodeCode =>
      'S${seasonNumber?.toString().padLeft(2, '0') ?? '??'}'
      'E${episodeNumber?.toString().padLeft(2, '0') ?? '??'}';

  String get fileSizeDisplay => DownloadTask.formatBytes(fileSize);

  factory DownloadedMedia.fromTask(DownloadTask task) {
    return DownloadedMedia(
      id: task.id,
      mediaId: task.mediaId,
      title: task.title,
      quality: task.quality,
      filePath: task.filePath!,
      fileSize: task.fileSize!,
      mediaType: task.mediaType,
      posterUrl: task.posterUrl,
      downloadedAt: task.completedAt ?? DateTime.now(),
      overview: task.overview,
      runtime: task.runtime,
      genres: task.genres ?? [],
      rating: task.rating,
      backdropUrl: task.backdropUrl,
      year: task.year,
      contentRating: task.contentRating,
      seasonNumber: task.seasonNumber,
      episodeNumber: task.episodeNumber,
      showId: task.showId,
      showTitle: task.showTitle,
      showPosterUrl: task.showPosterUrl,
      thumbnailUrl: task.thumbnailUrl,
      airDate: task.airDate,
      sourceId: task.sourceId,
      itemKind: task.itemKind,
      posterPath: task.posterPath,
      backdropPath: task.backdropPath,
      thumbnailPath: task.thumbnailPath,
      syncKeys: task.syncKeys,
    );
  }
}
