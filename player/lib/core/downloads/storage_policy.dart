/// Pure decision logic for download storage: how much is spoken for, whether
/// another download fits, and which downloads may be deleted to make it fit.
///
/// Nothing here touches Hive, files or the network, so every rule can be
/// tested directly. The service applies the decisions.
library;

import 'dart:math' as math;

import '../../domain/models/download.dart';
import '../../domain/models/download_failure.dart';
import '../../domain/models/storage_settings.dart';
import '../../domain/sources/item.dart';
import 'download_recovery.dart';

/// Free space downloads never use, so the device itself keeps working.
const int deviceReserveBytes = 500 * 1024 * 1024;

/// What the downloads take up now and will still need.
class StorageUsage {
  const StorageUsage({
    this.completedBytes = 0,
    this.partialBytes = 0,
    this.downloadingBytes = 0,
    this.queuedBytes = 0,
    this.watchedBytes = 0,
    this.waitingCount = 0,
    this.freeBytes,
  });

  /// Finished downloads.
  final int completedBytes;

  /// What unfinished downloads already have on disk.
  final int partialBytes;

  /// What running downloads still have to fetch.
  final int downloadingBytes;

  /// What queued, paused and interrupted downloads still have to fetch.
  final int queuedBytes;

  /// What removing the watched downloads would free.
  final int watchedBytes;

  /// Downloads held back because there is no room for them.
  final int waitingCount;

  /// Free space on the device, or null where it cannot be read reliably.
  final int? freeBytes;

  int get usedBytes => completedBytes + partialBytes;
}

/// Why a download does not fit, and how much has to go before it would. When
/// both the limit and the device are short, [bytes] covers the larger lack.
class StorageGap {
  const StorageGap(this.code, this.bytes);

  final DownloadFailureCode code;
  final int bytes;

  DownloadFailure get failure => DownloadFailure(code);
}

int _onDisk(DownloadTask task) => task.downloadedBytes ?? 0;

/// The whole size of [task], or what has arrived when the server never said.
int _wholeSize(DownloadTask task) =>
    math.max(task.fileSize ?? 0, _onDisk(task));

int _remaining(DownloadTask task) => _wholeSize(task) - _onDisk(task);

bool _isRunning(DownloadTask task) =>
    DownloadStatusSets.running.contains(task.status);

/// Whether [task] still has files of its own: a completed one is counted
/// through its [DownloadedMedia], and cancelling deletes the partial.
bool _holdsPartial(DownloadTask task) =>
    task.status != 'completed' && task.status != 'cancelled';

/// Everything on disk counts, but only what is still to come of the tasks that
/// [isListed]: a hidden source's downloads must not show as activity.
StorageUsage measureStorage({
  required Iterable<DownloadedMedia> media,
  required Iterable<DownloadTask> tasks,
  required bool Function(DownloadTask task) isListed,
  required int watchedBytes,
  required int? freeBytes,
}) {
  var partial = 0, downloading = 0, queued = 0, waiting = 0;
  for (final task in tasks) {
    if (!_holdsPartial(task)) continue;
    partial += _onDisk(task);
    if (!isListed(task)) continue;
    if (_isRunning(task)) {
      downloading += _remaining(task);
    } else if (DownloadStatusSets.active.contains(task.status)) {
      queued += _remaining(task);
      if (task.isWaitingForStorage) waiting++;
    }
  }
  return StorageUsage(
    completedBytes: media.fold(0, (sum, m) => sum + m.fileSize),
    partialBytes: partial,
    downloadingBytes: downloading,
    queuedBytes: queued,
    watchedBytes: watchedBytes,
    waitingCount: waiting,
    freeBytes: freeBytes,
  );
}

/// Why [task] cannot run now, or null when it fits.
///
/// Running downloads count at their full size, since they were admitted on
/// it; anything else counts only for what it has on disk. A task of unknown
/// size fits while there is any room, and is measured again as it grows.
StorageGap? storageGap({
  required DownloadTask task,
  required Iterable<DownloadedMedia> media,
  required Iterable<DownloadTask> tasks,
  required StorageSettings settings,
  required int? freeBytes,
}) {
  StorageGap? overLimit;
  final others = tasks.where((t) => t.id != task.id && _holdsPartial(t));

  if (settings.hasLimit) {
    final limit = settings.maxStorageBytes!;
    final need = math.max(_wholeSize(task), 1);
    if (need > limit) {
      return StorageGap(DownloadFailureCode.storageTooLarge, need - limit);
    }
    var committed = media.fold(0, (sum, m) => sum + m.fileSize);
    for (final other in others) {
      committed += _isRunning(other) ? _wholeSize(other) : _onDisk(other);
    }
    final over = committed + need - limit;
    if (over > 0) {
      overLimit = StorageGap(DownloadFailureCode.storageLimit, over);
    }
  }

  if (freeBytes != null) {
    var needed = deviceReserveBytes + _remaining(task);
    for (final other in others.where(_isRunning)) {
      needed += _remaining(other);
    }
    final over = needed - freeBytes;
    if (over > (overLimit?.bytes ?? 0)) {
      return StorageGap(
        overLimit?.code ?? DownloadFailureCode.deviceFull,
        over,
      );
    }
  }
  return overLimit;
}

/// One downloaded item with every copy of it.
class RemovableDownload {
  RemovableDownload(this.ref, this.copies);

  final ItemRef ref;
  final List<DownloadedMedia> copies;

  int get bytes => copies.fold(0, (sum, m) => sum + m.fileSize);
}

/// The downloads that may be deleted without asking, in [policy] order: only
/// ones watched to the end, and never one [isProtected] names (it is playing,
/// or a synced collection would fetch it straight back).
List<RemovableDownload> removableDownloads({
  required Iterable<DownloadedMedia> media,
  required CleanupPolicy policy,
  required bool Function(DownloadedMedia media) isProtected,
}) {
  final byItem = <ItemRef, List<DownloadedMedia>>{};
  for (final m in media) {
    byItem.putIfAbsent(m.itemRef, () => []).add(m);
  }

  DateTime age(RemovableDownload item) => item.copies
      .map(
        (m) => switch (policy) {
          CleanupPolicy.byDate => m.downloadedAt,
          CleanupPolicy.lru => m.lastPlayedAt ?? m.downloadedAt,
        },
      )
      .reduce((a, b) => a.isAfter(b) ? a : b);

  return [
    for (final MapEntry(key: ref, value: copies) in byItem.entries)
      if (copies.every((m) => m.watched && !isProtected(m)))
        RemovableDownload(ref, copies),
  ]..sort((a, b) => age(a).compareTo(age(b)));
}

/// The first of [candidates] that together free [bytes]. When all of them
/// would not be enough the answer is empty, so nothing is deleted for a
/// download that still would not fit, unless [partial] takes what there is.
List<RemovableDownload> chooseRemovals(
  List<RemovableDownload> candidates,
  int bytes, {
  bool partial = false,
}) {
  final chosen = <RemovableDownload>[];
  var freed = 0;
  for (final item in candidates) {
    if (freed >= bytes) break;
    chosen.add(item);
    freed += item.bytes;
  }
  return freed >= bytes || partial ? chosen : const [];
}
