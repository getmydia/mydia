/// Abstract interface for download service.
///
/// This allows different implementations for web and native platforms.
/// Downloads are only supported on native platforms (iOS, Android, desktop).
/// On web, this provides a stub that reports downloads as unsupported.
library;

import 'dart:async';

import '../../domain/models/download.dart';
import '../../domain/models/download_plan.dart';
import '../../domain/models/download_request.dart';
import '../../domain/models/storage_settings.dart';
import '../../domain/sources/item.dart';
import '../sources/source.dart';
import 'storage_policy.dart';
import 'download_service_stub.dart'
    if (dart.library.html) 'download_service_web.dart'
    if (dart.library.io) 'download_service_native.dart'
    as impl;

/// Get the platform-appropriate download service implementation.
DownloadService getDownloadService() => impl.getDownloadService();

/// Get the platform-appropriate download database implementation.
DownloadDatabase getDownloadDatabase() => impl.getDownloadDatabase();

/// Check if downloads are supported on the current platform.
bool get isDownloadSupported => impl.isDownloadSupported;

/// Abstract interface for the download database.
abstract class DownloadDatabase {
  Future<void> initialize();
  Future<void> saveTask(DownloadTask task);
  Future<void> deleteTask(String id);
  DownloadTask? getTask(String id);
  List<DownloadTask> getAllTasks();
  List<DownloadTask> getActiveTasks();
  List<DownloadTask> getCompletedTasks();
  Stream<dynamic> watchTasks();
  Future<void> clearCompletedTasks();
  Future<void> saveMedia(DownloadedMedia media);
  Future<void> deleteMedia(String id);
  DownloadedMedia? getMedia(String id);
  DownloadedMedia? getMediaFor(ItemRef ref);
  bool isDownloaded(ItemRef ref);
  List<DownloadedMedia> getAllMedia();
  Stream<dynamic> watchMedia();
  int getTotalStorageUsed();
  Future<void> clearAll();
  Future<void> close();
}

/// Turns a task into what to fetch, through the task's source. Installed by
/// `downloadManagerProvider`; called on every start, resume and restart.
typedef DownloadPlanResolver = Future<DownloadPlan> Function(DownloadTask task);

/// Where one piece of a task's artwork is. [art] is a URL for art that is one
/// (`UrlArt`) and an `ArtworkRef.path` otherwise. Null when there is none.
typedef ArtworkFetcher =
    Future<({String url, Map<String, String> headers})?> Function(
      DownloadTask task,
      String art,
    );

/// What one cleanup deleted: items, and the bytes they took.
typedef StorageCleanup = ({int count, int bytes});

/// Abstract interface for the download service/manager.
abstract class DownloadService {
  /// Initialize the service with a database.
  /// Must be called before any other methods.
  void setDatabase(DownloadDatabase database);

  /// Install how tasks find their bytes. Runs the recovery sweep, which waits
  /// for this.
  void setPlanResolver(DownloadPlanResolver resolver);

  /// Install how artwork is fetched for a completed download.
  void setArtworkFetcher(ArtworkFetcher fetcher);

  /// Install which sources are discreet: locked or hidden ones. Their tasks
  /// count in the Android foreground notification but never name a title,
  /// since it shows on the lock screen. Asked at notification time.
  void setDiscreetSources(bool Function(SourceId source) isDiscreet);

  /// Apply the user's download settings. Called whenever settings change.
  void applySettings({
    required int maxConcurrentDownloads,
    required bool autoStartQueued,
  });

  /// Apply the viewer's storage limit and cleanup choice. Every start, resume
  /// and queued download is held to them from then on.
  void applyStorageSettings(StorageSettings settings);

  /// Install which synced collections are still synced, by sync key. Their
  /// downloads are never cleaned up, since the next sync would fetch them
  /// again.
  void setSyncedCollections(bool Function(String syncKey) isActive);

  /// Install which sources the Downloads screen lists. Watched downloads of
  /// any other, such as a hidden one while the app is locked, are never
  /// cleaned up: the viewer could not tell what went.
  void setListedSources(bool Function(SourceId source) isListed);

  /// Every cleanup the service made by itself, so the viewer can be told.
  Stream<StorageCleanup> get cleanups;

  /// What the downloads take up now and will still need.
  Future<StorageUsage> storageUsage();

  /// Deletes the downloads watched to the end, except synced and playing
  /// ones.
  Future<StorageCleanup> removeWatchedDownloads();

  /// Deletes every finished download.
  Future<StorageCleanup> deleteAllDownloads();

  /// The player means to use the local copy of [ref]: it cannot be cleaned up
  /// until the matching [endPlayback].
  void beginPlayback(ItemRef ref);

  /// The local copy of [ref] is being played, so it counts as unwatched until
  /// [markWatched].
  Future<void> markOpened(ItemRef ref);

  /// The local copy of [ref] was watched to the end, so it may be cleaned up.
  Future<void> markWatched(ItemRef ref);
  void endPlayback(ItemRef ref);

  /// Marks the download of [ref] as part of the synced collection [syncKey],
  /// besides any it already belongs to.
  Future<void> keepForCollection(ItemRef ref, String syncKey);

  /// Find tasks that claim to be active but have no loop driving them, and
  /// recover them. Safe to call repeatedly; overlapping calls collapse.
  Future<void> recoverStuckDownloads();

  /// Mark tasks that have stopped making progress and re-drive them. Called on
  /// a timer while downloads are active; exposed so tests can drive it with a
  /// controlled clock.
  Future<void> checkForStalls();

  Stream<DownloadTask> get progressStream;

  /// Queue or start a download. Failures after this returns land on the task.
  Future<DownloadTask> start(DownloadRequest request);

  Future<void> pauseDownload(String taskId);
  Future<void> resumeDownload(String taskId);
  Future<void> cancelDownload(String taskId);

  /// Discard all progress and start the download again.
  ///
  /// Accepts a task in any status except `completed`: it cancels a live loop,
  /// deletes the partial file, resolves a fresh plan (which prepares a new
  /// transcode job when the source needs one), and starts fresh.
  Future<void> restartDownload(String taskId);

  /// Retry a `failed` or `cancelled` task. Delegates to [restartDownload].
  Future<void> retryDownload(String taskId);
  Future<void> deleteDownload(ItemRef ref);

  /// Cancel all queued/pending downloads. Returns count cancelled.
  Future<int> cancelAllQueued();

  /// Dismiss all failed download records. Returns count dismissed.
  Future<int> dismissAllFailed();

  /// Retry all failed downloads. Returns count retried.
  Future<int> retryAllFailed();

  /// Delete all downloads (completed + active) for a series. Returns count deleted.
  Future<int> deleteSeriesDownloads(SourceId source, String showId);

  /// Delete all downloads for a specific season of a series. Returns count deleted.
  Future<int> deleteSeasonDownloads(
    SourceId source,
    String showId,
    int seasonNumber,
  );

  /// What removing [accountId] would delete: every download from any of its
  /// profiles and servers.
  ({int count, int bytes}) accountDownloads(String accountId);

  /// Cancels and deletes them. Returns how many records went.
  Future<int> deleteAccountDownloads(String accountId);

  /// Deletes the downloads of every third-party account not in
  /// [knownAccountIds], for removals whose cleanup never ran. Pre-account
  /// records (no `sourceId`, not yet migrated) are never touched. Returns how many records went.
  Future<int> deleteDownloadsOfUnknownAccounts(Set<String> knownAccountIds);

  List<DownloadTask> getActiveDownloads();
  List<DownloadedMedia> getDownloadedMedia();
  bool isDownloaded(ItemRef ref);
  DownloadedMedia? getDownloaded(ItemRef ref);
  int getTotalStorageUsed();
  void dispose();
}
