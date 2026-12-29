/// Native implementation of download service.
///
/// This provides the full download functionality on iOS, Android, and desktop.
/// Uses Dio for all downloads. On Android, a foreground service keeps the
/// process alive during background downloads.
library;

import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:dio/dio.dart';
import 'package:flutter/foundation.dart' show debugPrint;
import 'package:hive_ce_flutter/hive_flutter.dart';
import 'package:http/http.dart' as http;
import 'package:path_provider/path_provider.dart';

import '../../domain/models/download.dart';
import '../../domain/models/download_failure.dart';
import '../../domain/models/download_plan.dart';
import '../../domain/models/download_request.dart';
import '../../domain/models/download_settings.dart';
import '../../domain/models/storage_settings.dart';
import '../../domain/sources/item.dart';
import '../../domain/sources/source_error.dart';
import '../../l10n/l10n.dart';
import '../sources/source.dart';
import '../storage/app_hive.dart';
import 'device_space.dart';
import 'download_notification_service.dart';
import 'download_notification_text.dart';
import 'download_recovery.dart';
import 'download_service.dart';
import 'download_job_service.dart';
import 'download_speed_tracker.dart';
import 'range_fetch.dart';
import 'storage_policy.dart';

/// Downloads are fully supported on native platforms.
const bool isDownloadSupported = true;

/// A running download persists and emits its progress at most this often, or
/// after this many new bytes, whichever comes first.
const _progressSaveInterval = Duration(milliseconds: 500);
const _progressSaveBytes = 4 * 1024 * 1024;

/// Get the native download service implementation.
DownloadService getDownloadService() => createNativeDownloadService();

/// Build the native service with optional collaborators.
///
/// Production passes nothing. Tests inject an adapter, a directory, and a clock
/// so the service can be driven without a device, a network, or the wall clock.
DownloadService createNativeDownloadService({
  HttpClientAdapter? httpAdapter,
  Future<String> Function()? downloadDirectory,
  DateTime Function()? clock,
  int? Function(String directory) freeSpace = deviceFreeBytes,
}) => _NativeDownloadService(
  httpAdapter: httpAdapter,
  downloadDirectory: downloadDirectory,
  clock: clock,
  freeSpace: freeSpace,
);

/// Get the native download database implementation.
DownloadDatabase getDownloadDatabase() => _NativeDownloadDatabase();

class _NativeDownloadDatabase implements DownloadDatabase {
  static const String _tasksBoxName = 'download_tasks';
  static const String _mediaBoxName = 'downloaded_media';

  late Box<DownloadTask> _tasksBox;
  late Box<DownloadedMedia> _mediaBox;

  @override
  Future<void> initialize() async {
    await initAppHive();

    // Register adapters if not already registered
    if (!Hive.isAdapterRegistered(0)) {
      Hive.registerAdapter(DownloadTaskAdapter());
    }
    if (!Hive.isAdapterRegistered(1)) {
      Hive.registerAdapter(DownloadedMediaAdapter());
    }
    if (!Hive.isAdapterRegistered(2)) {
      Hive.registerAdapter(StorageSettingsAdapter());
    }
    if (!Hive.isAdapterRegistered(3)) {
      Hive.registerAdapter(DownloadSettingsAdapter());
    }

    _tasksBox = await Hive.openBox<DownloadTask>(_tasksBoxName);
    _mediaBox = await Hive.openBox<DownloadedMedia>(_mediaBoxName);
  }

  @override
  Future<void> saveTask(DownloadTask task) async {
    await _tasksBox.put(task.id, task);
  }

  @override
  Future<void> deleteTask(String id) async {
    await _tasksBox.delete(id);
  }

  @override
  DownloadTask? getTask(String id) {
    return _tasksBox.get(id);
  }

  @override
  List<DownloadTask> getAllTasks() {
    return _tasksBox.values.toList();
  }

  @override
  List<DownloadTask> getActiveTasks() {
    return _tasksBox.values
        .where((task) => DownloadStatusSets.active.contains(task.status))
        .toList();
  }

  @override
  List<DownloadTask> getCompletedTasks() {
    return _tasksBox.values
        .where((task) => task.status == 'completed')
        .toList();
  }

  @override
  Stream<dynamic> watchTasks() {
    return _tasksBox.watch();
  }

  @override
  Future<void> clearCompletedTasks() async {
    final completedIds = _tasksBox.values
        .where((task) => task.status == 'completed')
        .map((task) => task.id)
        .toList();

    for (final id in completedIds) {
      await _tasksBox.delete(id);
    }
  }

  @override
  Future<void> saveMedia(DownloadedMedia media) async {
    await _mediaBox.put(media.id, media);
  }

  @override
  Future<void> deleteMedia(String id) async {
    await _mediaBox.delete(id);
  }

  @override
  DownloadedMedia? getMedia(String id) {
    return _mediaBox.get(id);
  }

  @override
  DownloadedMedia? getMediaFor(ItemRef ref) {
    for (final media in _mediaBox.values) {
      if (media.matches(ref)) return media;
    }
    return null;
  }

  @override
  bool isDownloaded(ItemRef ref) => getMediaFor(ref) != null;

  @override
  List<DownloadedMedia> getAllMedia() {
    return _mediaBox.values.toList()
      ..sort((a, b) => b.downloadedAt.compareTo(a.downloadedAt));
  }

  @override
  Stream<dynamic> watchMedia() {
    return _mediaBox.watch();
  }

  @override
  int getTotalStorageUsed() {
    return _mediaBox.values.fold<int>(
      0,
      (total, media) => total + media.fileSize,
    );
  }

  @override
  Future<void> clearAll() async {
    await _tasksBox.clear();
    await _mediaBox.clear();
  }

  @override
  Future<void> close() async {
    await _tasksBox.close();
    await _mediaBox.close();
  }
}

class _NativeDownloadService implements DownloadService {
  DownloadDatabase? _database;
  final Dio _dio = Dio(
    BaseOptions(
      receiveTimeout: const Duration(minutes: 30),
      sendTimeout: const Duration(minutes: 30),
    ),
  );
  final Future<String> Function()? _downloadDirectoryOverride;
  final DateTime Function() _clock;
  final int? Function(String directory) _readFreeSpace;

  _NativeDownloadService({
    HttpClientAdapter? httpAdapter,
    Future<String> Function()? downloadDirectory,
    DateTime Function()? clock,
    required int? Function(String directory) freeSpace,
  }) : _readFreeSpace = freeSpace,
       _downloadDirectoryOverride = downloadDirectory,
       _clock = clock ?? DateTime.now {
    if (httpAdapter != null) {
      _dio.httpClientAdapter = httpAdapter;
    }
  }

  final _speedTracker = DownloadSpeedTracker.instance;
  final Map<String, CancelToken> _cancelTokens = {};
  bool _disposed = false;
  ArtworkFetcher? _artworkFetcher;
  final StreamController<DownloadTask> _progressController =
      StreamController<DownloadTask>.broadcast();

  /// Publish a task update to listeners.
  ///
  /// Downloads are fire-and-forget, so a loop can still be mid-flight when the
  /// service is disposed and the controller closed. Adding to a closed
  /// controller throws "Cannot add new events after calling close", which
  /// surfaced as an intermittent test failure and would be a real crash on
  /// teardown. Every emit goes through here rather than touching the
  /// controller directly.
  void _emit(DownloadTask task) {
    if (_progressController.isClosed) return;
    _progressController.add(task);
  }

  // Foreground service for keeping the process alive on Android
  final _notificationService = DownloadNotificationService.instance;
  StreamSubscription<DownloadTask>? _notificationProgressSub;

  DownloadPlanResolver? _resolver;

  // Queue management
  int _maxConcurrentDownloads = 2;
  bool _autoStartQueued = true;

  @override
  void applySettings({
    required int maxConcurrentDownloads,
    required bool autoStartQueued,
  }) {
    _maxConcurrentDownloads = maxConcurrentDownloads;
    _autoStartQueued = autoStartQueued;
    if (_autoStartQueued) _processQueue();
  }

  // Storage management

  StorageSettings _storage = StorageSettings.defaultSettings;
  bool Function(String syncKey) _isSyncActive = (_) => true;
  bool Function(SourceId source) _isListed = (_) => true;

  /// Items open in the player, with how many players hold each: the next
  /// screen can open an item before the last one lets go of it.
  final Map<ItemRef, int> _inUse = {};

  /// Copies whose file is being deleted, by id. Their record is already gone,
  /// and comes back from here, with what changed meanwhile, if the file stays.
  /// One that is no longer in here does not come back.
  final Map<String, DownloadedMedia> _deleting = {};
  final StreamController<StorageCleanup> _cleanupController =
      StreamController<StorageCleanup>.broadcast();

  /// The downloads directory once known, for reading the free space.
  String? _spaceDirectory;

  /// Everything that claims a slot or space runs one at a time through here,
  /// so two downloads can never both be admitted on the same free bytes.
  Future<void> _admission = Future.value();

  Future<T> _exclusive<T>(Future<T> Function() body) {
    final run = _admission.then((_) => body());
    _admission = run.then<void>((_) {}, onError: (Object _) {});
    return run;
  }

  @override
  void applyStorageSettings(StorageSettings settings) {
    _storage = settings;
    _runInBackground(() async {
      await _pathsReady;
      await _exclusive(_trimToLimit);
      await _processQueue();
    }(), 'apply storage settings');
  }

  @override
  void setSyncedCollections(bool Function(String syncKey) isActive) {
    _isSyncActive = isActive;
  }

  @override
  void setListedSources(bool Function(SourceId source) isListed) {
    _isListed = isListed;
  }

  @override
  Stream<StorageCleanup> get cleanups => _cleanupController.stream;

  int? _freeBytes() {
    final directory = _spaceDirectory;
    return directory == null ? null : _readFreeSpace(directory);
  }

  Future<void> _findSpaceDirectory() async {
    if (_spaceDirectory != null) return;
    try {
      _spaceDirectory = await _getDownloadDirectory();
    } catch (e) {
      debugPrint('[DownloadService] No downloads directory: $e');
    }
  }

  /// Watched downloads that may go without asking.
  List<RemovableDownload> _removable({ItemRef? except}) => removableDownloads(
    media: _database?.getAllMedia() ?? const [],
    policy: _storage.cleanupPolicy,
    isProtected: (m) {
      return !_isListed(m.source) ||
          _inUse.keys.any(m.matches) ||
          (except != null && m.matches(except)) ||
          (m.syncKeys ?? const []).any(_isSyncActive);
    },
  );

  StorageGap? _gapFor(DownloadTask task) => storageGap(
    task: task,
    media: _database!.getAllMedia(),
    tasks: _database!.getAllTasks(),
    settings: _storage,
    freeBytes: _freeBytes(),
  );

  /// Why [task] has to wait, or null when there is room for it, deleting
  /// watched downloads first when the viewer allows that, for as long as
  /// [task] is [wanted]. A download whose source is not listed deletes
  /// nothing, since it could not run anyway. Runs inside [_exclusive].
  Future<DownloadFailure?> _makeRoom(
    DownloadTask task, {
    required bool Function() wanted,
  }) async {
    await _findSpaceDirectory();
    // Asked again before each deletion: the limit may be raised, or space
    // freed elsewhere, during an earlier one.
    bool cleanupHelps(StorageGap? gap) =>
        gap != null &&
        gap.code != DownloadFailureCode.storageTooLarge &&
        _isListed(task.source);

    var gap = _gapFor(task);
    if (gap != null && _storage.autoCleanupEnabled && cleanupHelps(gap)) {
      final chosen = chooseRemovals(
        _removable(except: task.itemRef),
        gap.bytes,
      );
      if (chosen.isNotEmpty) {
        await _removeWatched(
          chosen,
          except: task.itemRef,
          wanted: () => wanted() && cleanupHelps(_gapFor(task)),
        );
        gap = _gapFor(task);
      }
    }
    return gap?.failure;
  }

  /// Brings finished downloads back under a limit that was just lowered.
  Future<void> _trimToLimit() async {
    if (_database == null || _disposed) return;
    if (!_storage.autoCleanupEnabled) return;
    int over() => _storage.hasLimit
        ? _measure().usedBytes - _storage.maxStorageBytes!
        : 0;
    if (over() <= 0) return;
    await _removeWatched(
      chooseRemovals(_removable(), over(), partial: true),
      wanted: () => over() > 0,
    );
  }

  /// Auto cleanup, which stops as soon as the viewer turns it off.
  Future<void> _removeWatched(
    List<RemovableDownload> items, {
    ItemRef? except,
    bool Function()? wanted,
  }) async {
    final removed = await _deleteWatched(
      items,
      except: except,
      wanted: () => _storage.autoCleanupEnabled && (wanted == null || wanted()),
    );
    if (removed.count > 0 && !_cleanupController.isClosed) {
      _cleanupController.add(removed);
    }
  }

  /// Deletes the [items] that may still go. Each is looked up again right
  /// before its file is deleted: while an earlier one was, it may have been
  /// opened, opened and closed unfinished, or claimed by a synced collection,
  /// or the download it makes room for may no longer be [wanted].
  Future<StorageCleanup> _deleteWatched(
    List<RemovableDownload> items, {
    ItemRef? except,
    bool Function()? wanted,
  }) => _deleteItems([for (final item in items) item.ref], (ref) {
    return (wanted == null || wanted()) &&
        _removable(except: except).any((r) => r.ref == ref);
  });

  /// Deletes the [refs] that [mayDelete] still allows, and reports only what
  /// is really gone: one whose file cannot be deleted stays listed and
  /// counted, since it still takes up its space. One that lost only some of
  /// its copies is reported too.
  Future<StorageCleanup> _deleteItems(
    Iterable<ItemRef> refs,
    bool Function(ItemRef ref) mayDelete,
  ) async {
    var count = 0, bytes = 0;
    for (final ref in refs) {
      if (_disposed) break;
      if (!mayDelete(ref)) continue;
      final item = await _deleteItem(
        ref,
        keepStuck: true,
        mayDelete: () => mayDelete(ref),
      );
      if (item.complete || item.bytes > 0) count++;
      bytes += item.bytes;
    }
    return (count: count, bytes: bytes);
  }

  @override
  Future<StorageUsage> storageUsage() async {
    await _findSpaceDirectory();
    return _measure();
  }

  StorageUsage _measure() => measureStorage(
    media: _database?.getAllMedia() ?? const [],
    tasks: _database?.getAllTasks() ?? const [],
    isListed: (task) => _isListed(task.source),
    watchedBytes: _removable().fold(0, (sum, item) => sum + item.bytes),
    freeBytes: _freeBytes(),
  );

  @override
  Future<StorageCleanup> removeWatchedDownloads() async {
    final removed = await _exclusive(() => _deleteWatched(_removable()));
    _runInBackground(_processQueue(), 'process queue');
    return removed;
  }

  @override
  Future<StorageCleanup> deleteAllDownloads() async {
    if (_database == null) return (count: 0, bytes: 0);
    final items = {for (final m in _database!.getAllMedia()) m.itemRef};
    final removed = await _deleteItems(
      items,
      (ref) => _database!.getAllMedia().any((m) => m.matches(ref)),
    );
    _runInBackground(_processQueue(), 'process queue');
    return removed;
  }

  Future<void> _updateMedia(
    ItemRef ref,
    DownloadedMedia Function(DownloadedMedia) change,
  ) async {
    final db = _database;
    if (db == null || _disposed) return;
    _deleting.updateAll((_, m) => m.matches(ref) ? change(m) : m);
    for (final match in db.getAllMedia().where((m) => m.matches(ref))) {
      // Read again: it may have been deleted during an earlier write.
      final media = db.getMedia(match.id);
      if (media == null) continue;
      final changed = change(media);
      if (!identical(changed, media)) await db.saveMedia(changed);
    }
  }

  @override
  void beginPlayback(ItemRef ref) =>
      _inUse.update(ref, (n) => n + 1, ifAbsent: () => 1);

  @override
  Future<void> markOpened(ItemRef ref) => _updateMedia(
    ref,
    // Unwatched again until it is played to the end this time too.
    (m) => m.copyWith(lastPlayedAt: _clock(), watched: false),
  );

  @override
  Future<void> markWatched(ItemRef ref) =>
      _updateMedia(ref, (m) => m.copyWith(watched: true));

  @override
  void endPlayback(ItemRef ref) {
    final holders = (_inUse[ref] ?? 0) - 1;
    if (holders > 0) {
      _inUse[ref] = holders;
      return;
    }
    _inUse.remove(ref);
    // A watched download is now free to go for one that is waiting.
    if (!_disposed) _runInBackground(_processQueue(), 'process queue');
  }

  @override
  Future<void> keepForCollection(ItemRef ref, String syncKey) async {
    final db = _database;
    if (db == null) return;
    // Each row is read again right before its write: a pause, a cancel or a
    // removal during an earlier one must stand.
    for (final match in db.getAllTasks().where((t) => t.matches(ref))) {
      final task = db.getTask(match.id);
      final keys = task?.syncKeys ?? const [];
      if (task == null || keys.contains(syncKey)) continue;
      await _saveTask(task.copyWith(syncKeys: [...keys, syncKey]));
    }
    await _updateMedia(ref, (media) {
      final keys = media.syncKeys ?? const [];
      if (keys.contains(syncKey)) return media;
      return media.copyWith(syncKeys: [...keys, syncKey]);
    });
  }

  /// Saves [task] with every synced collection its row already belongs to. A
  /// running download saves from its own copy of the task, which knows nothing
  /// of a collection that claimed it since. Every task write goes through
  /// here.
  Future<void> _saveTask(DownloadTask task) {
    final db = _database!;
    final own = task.syncKeys ?? const <String>[];
    final stored = db.getTask(task.id)?.syncKeys ?? const <String>[];
    if (stored.every(own.contains)) return db.saveTask(task);
    return db.saveTask(task.copyWith(syncKeys: {...stored, ...own}.toList()));
  }

  /// Saves [next] as running when there is a slot and room for it, else as
  /// queued with the reason. The only way a task becomes running. Null when
  /// its row changed meanwhile (a pause, a cancel), whose word stands. Runs
  /// inside [_exclusive].
  Future<DownloadTask?> _claim(
    DownloadTask next, {
    required bool waitForSlot,
  }) async {
    final db = _database!;
    final before = db.getTask(next.id)?.status;
    final lackedSpace = next.failure?.isStorage ?? false;

    DownloadTask claimed;
    if (waitForSlot && !hasAvailableSlots()) {
      claimed = next.copyWith(status: 'queued', clearError: lackedSpace);
    } else {
      bool unchanged() => db.getTask(next.id)?.status == before;
      final block = await _makeRoom(next, wanted: unchanged);
      if (_disposed || !unchanged()) return null;
      if (block != null) {
        final error = block.encode();
        // Already waiting for this: a save would only stir the listeners.
        if (next.status == 'queued' &&
            next.error == error &&
            identical(db.getTask(next.id), next)) {
          return next;
        }
        claimed = next.copyWith(status: 'queued', error: error);
      } else {
        // Claimed as downloading so the loop holds its slot from the start.
        claimed = next.copyWith(
          status: 'downloading',
          lastProgressAt: _clock(),
          clearError: lackedSpace,
        );
      }
    }
    await _saveTask(claimed);
    _emit(claimed);
    return claimed;
  }

  /// Get the number of currently active downloads.
  int getActiveDownloadCount() {
    if (_database == null) return 0;
    return _database!
        .getAllTasks()
        .where((t) => t.status == 'downloading' || t.status == 'transcoding')
        .length;
  }

  /// Check if there are available download slots.
  bool hasAvailableSlots() {
    return getActiveDownloadCount() < _maxConcurrentDownloads;
  }

  /// Reap any tasks whose cancel tokens were already cancelled but DB not updated.
  Future<void> _reapCancelledTokens() async {
    if (_database == null) return;

    final cancelledIds = _cancelTokens.entries
        .where((entry) => entry.value.isCancelled)
        .map((entry) => entry.key)
        .toList();

    for (final id in cancelledIds) {
      _cancelTokens.remove(id);

      final task = _database!.getTask(id);
      if (task != null) {
        final cancelledTask = task.copyWith(
          status: 'cancelled',
          error: _cancelledByUser,
        );
        await _saveTask(cancelledTask);
        _emit(cancelledTask);

        if (cancelledTask.filePath != null) {
          final file = File(cancelledTask.filePath!);
          if (await file.exists()) {
            await file.delete();
          }
        }
      }
    }
  }

  /// Process the download queue and start next queued downloads if slots available.

  Future<void> _processQueue() async {
    await _pathsReady;
    if (_resolver == null || _disposed) return;
    if (_database == null || !_autoStartQueued) return;

    // Clean up any cancelled tokens before checking slots
    await _reapCancelledTokens();

    await _exclusive(() async {
      // Waiting for space; a smaller one behind them may still fit.
      final held = <String>{};
      while (!_disposed && hasAvailableSlots()) {
        // Get queued tasks sorted by creation date (FIFO)
        // Only pick up 'queued' tasks - 'transcoding' tasks are already
        // actively managed by _runTask and should not be restarted.
        final queuedTasks =
            _database!
                .getAllTasks()
                .where((t) => t.status == 'queued' && !held.contains(t.id))
                .toList()
              ..sort((a, b) => a.createdAt.compareTo(b.createdAt));

        if (queuedTasks.isEmpty) break;

        // Start the first queued task
        final task = queuedTasks.first;
        final claimed = await _claim(task, waitForSlot: true);
        if (claimed == null || claimed.status != 'downloading') {
          held.add(task.id);
          continue;
        }
        _runInBackground(_runTask(claimed), 'download ${claimed.id}');
      }
    });
  }

  /// Runs a long-lived task without blocking the caller. Each of these methods
  /// lasts as long as its transfer, so awaiting one would stop the queue loop
  /// and the start methods from returning. They handle their own failures, so
  /// this only keeps a failure in their error path from becoming an unhandled
  /// async error.
  void _runInBackground(Future<void> task, String what) {
    // Hand failures to the zone that started the work, exactly where an
    // unawaited future's error used to land. In the app that is the
    // `runZonedGuarded` handler in main.dart, which logs it and files a crash
    // report with the stack trace.
    final zone = Zone.current;
    unawaited(
      task.catchError((Object e, StackTrace s) {
        debugPrint('[DownloadService] $what failed: $e');
        zone.handleUncaughtError(e, s);
      }),
    );
  }

  @override
  Stream<DownloadTask> get progressStream => _progressController.stream;

  @override
  void setDatabase(DownloadDatabase database) {
    _database = database;
    _pathsReady = _relocateMovedFiles();

    Future.microtask(() async {
      // The sweep runs first so files belonging to tasks it has just claimed
      // are protected by the time cleanup enumerates the directory.
      await recoverStuckDownloads();
      await cleanupOrphanedFiles();
      await cleanupOldTaskRecords();
    });

    // Initialize foreground notification service and listen for progress
    _notificationService.initialize();
    _notificationProgressSub?.cancel();
    _notificationProgressSub = _progressController.stream.listen((_) {
      _updateForegroundService();
    });
  }

  /// Completes once stored paths point into the current downloads directory.
  /// Whatever reads a stored path without a viewer asking waits for it.
  Future<void> _pathsReady = Future.value();

  /// Points stored paths at the current downloads directory when the file is
  /// there and not where the record says. iOS gives the app a new container
  /// path on every update, and the files move with it; a record left behind
  /// reads as missing, and [cleanupOrphanedFiles] would delete its file.
  Future<void> _relocateMovedFiles() async {
    final db = _database;
    if (db == null) return;
    try {
      final dir = await _getDownloadDirectory();
      Future<String?> moved(String? stored) async {
        if (stored == null) return null;
        final here = '$dir/${stored.split(RegExp(r'[/\\]')).last}';
        if (stored == here) return null;
        if (await File(stored).exists() || !await File(here).exists()) {
          return null;
        }
        return here;
      }

      for (final task in db.getAllTasks()) {
        final file = await moved(task.filePath);
        final poster = await moved(task.posterPath);
        final backdrop = await moved(task.backdropPath);
        final thumbnail = await moved(task.thumbnailPath);
        if ((file ?? poster ?? backdrop ?? thumbnail) == null) continue;
        // Read again: it may have changed, or been deleted, meanwhile.
        final current = db.getTask(task.id);
        if (current == null) continue;
        await _saveTask(
          current.copyWith(
            filePath: file,
            posterPath: poster,
            backdropPath: backdrop,
            thumbnailPath: thumbnail,
          ),
        );
      }
      for (final media in db.getAllMedia()) {
        final file = await moved(media.filePath);
        final poster = await moved(media.posterPath);
        final backdrop = await moved(media.backdropPath);
        final thumbnail = await moved(media.thumbnailPath);
        if ((file ?? poster ?? backdrop ?? thumbnail) == null) continue;
        if (db.getMedia(media.id) == null) continue;
        await db.saveMedia(
          media
              .copyWith(filePath: file)
              .withArtwork(
                posterPath: poster ?? media.posterPath,
                backdropPath: backdrop ?? media.backdropPath,
                thumbnailPath: thumbnail ?? media.thumbnailPath,
              ),
        );
      }
    } catch (e) {
      debugPrint('[DownloadService] Could not relocate downloads: $e');
    }
  }

  @override
  void setArtworkFetcher(ArtworkFetcher fetcher) {
    _artworkFetcher = fetcher;
  }

  bool Function(SourceId source) _isDiscreet = (_) => false;

  @override
  void setDiscreetSources(bool Function(SourceId source) isDiscreet) {
    _isDiscreet = isDiscreet;
  }

  /// Saves the poster, backdrop and thumbnail next to the file, so the
  /// Downloads screen has them offline and without credentials. Best-effort:
  /// a picture that fails to arrive never fails the download.
  Future<void> _saveArtwork(DownloadTask task) async {
    final fetch = _artworkFetcher;
    final path = task.filePath;
    if (fetch == null || path == null) return;

    Future<String?> one(String? art, String suffix) async {
      if (art == null || art.isEmpty || _disposed) return null;
      try {
        final request = await fetch(task, art);
        if (request == null) return null;
        final target = '$path.$suffix.jpg';
        await _dio.download(
          request.url,
          target,
          options: Options(headers: request.headers),
        );
        return target;
      } catch (e) {
        debugPrint('[Downloads] Artwork skipped: $e');
        return null;
      }
    }

    // An episode's posterUrl is its still, which belongs in the thumbnail;
    // the saved poster is the show's.
    final poster = await one(
      task.type == MediaType.episode
          ? (task.showPosterUrl ?? task.posterUrl)
          : task.posterUrl,
      'poster',
    );
    final backdrop = await one(task.backdropUrl, 'backdrop');
    final thumbnail = await one(task.thumbnailUrl, 'thumb');
    final saved = [poster, backdrop, thumbnail].whereType<String>().toList();
    if (saved.isEmpty) return;

    // Deleted (or the service disposed) while the pictures were on their way.
    final db = _database;
    Future<void> discard() async {
      for (final p in saved) {
        try {
          await File(p).delete();
        } catch (_) {}
      }
    }

    if (_disposed || db == null || db.getMedia(task.id) == null) {
      await discard();
      return;
    }
    // Write only the paths onto the rows as they are now, not the snapshot
    // taken before the fetches.
    final currentTask = db.getTask(task.id);
    if (currentTask != null) {
      await _saveTask(
        currentTask.copyWith(
          posterPath: poster,
          backdropPath: backdrop,
          thumbnailPath: thumbnail,
        ),
      );
    }
    // Read after the task write: a delete may have landed during that await.
    final media = db.getMedia(task.id);
    if (_disposed || media == null) {
      await discard();
      return;
    }
    await db.saveMedia(
      media.withArtwork(
        posterPath: poster,
        backdropPath: backdrop,
        thumbnailPath: thumbnail,
      ),
    );
  }

  /// Deletes a completed download's file and its saved artwork. False when the
  /// file is still there; with [keepStuck] its artwork then stays too.
  Future<bool> _deleteMediaFiles(
    DownloadedMedia media, {
    bool keepStuck = false,
  }) async {
    var gone = true;
    final video = File(media.filePath);
    try {
      await video.delete();
    } catch (_) {
      gone = !await video.exists();
    }
    if (!gone && keepStuck) return false;

    for (final path in [
      media.posterPath,
      media.backdropPath,
      media.thumbnailPath,
    ]) {
      if (path == null) continue;
      final file = File(path);
      try {
        if (await file.exists()) await file.delete();
      } catch (_) {
        // Best-effort; the orphan sweep catches leftovers.
      }
    }
    return gone;
  }

  @override
  void setPlanResolver(DownloadPlanResolver resolver) {
    _resolver = resolver;
    // Tasks could not be recovered before anything could resolve them.
    unawaited(recoverStuckDownloads());
    _runInBackground(_processQueue(), 'process queue');
  }

  bool _sweepInFlight = false;
  Timer? _stallTimer;

  /// Tick interval for the stall watchdog. Short relative to the shortest
  /// stall window so a stall is noticed within a tick or two of crossing it.
  static const _stallTick = Duration(seconds: 30);

  @override
  Future<void> recoverStuckDownloads() async {
    await _pathsReady;
    if (_resolver == null || _disposed) return;
    if (_database == null || _sweepInFlight) return;
    _sweepInFlight = true;
    try {
      final tasks = _database!.getAllTasks();
      final planned = {for (final t in tasks) t.id: t.status};
      final plan = planRecovery(
        tasks: tasks,
        liveTaskIds: _cancelTokens.keys.toSet(),
        maxConcurrent: _maxConcurrentDownloads,
        autoStart: _autoStartQueued,
      );

      for (final decision in plan) {
        final task = _database!.getTask(decision.taskId);
        // Paused or cancelled while an earlier one was handled.
        if (task == null || task.status != planned[task.id]) continue;
        await _applyRecovery(task, decision.action);
      }
    } finally {
      _sweepInFlight = false;
    }
    // Space may have been freed outside the app since the last look.
    if (_database!.getAllTasks().any((t) => t.isWaitingForStorage)) {
      _runInBackground(_processQueue(), 'process queue');
    }
  }

  Future<void> _applyRecovery(DownloadTask task, RecoveryAction action) async {
    switch (action) {
      case RecoveryAction.fail:
        final failed = task.copyWith(
          status: 'failed',
          error: const DownloadFailure(
            DownloadFailureCode.stalled,
            count: maxRecoveryAttempts,
          ).encode(),
        );
        await _saveTask(failed);
        _emit(failed);

      case RecoveryAction.requeue:
        final queued = task.copyWith(status: 'queued');
        await _saveTask(queued);
        _emit(queued);

      case RecoveryAction.reprepare:
        // No usable transcode job, so the partial file is meaningless.
        await restartDownload(task.id);

      case RecoveryAction.resume:
        final claimed = await _exclusive(() async {
          // Read again: it may have been paused, cancelled or started while
          // this waited for its turn.
          final now = _database!.getTask(task.id);
          if (now == null ||
              now.status != task.status ||
              _cancelTokens.containsKey(task.id)) {
            return null;
          }
          return _claim(
            now.copyWith(recoveryAttempts: task.recoveryAttempts + 1),
            waitForSlot: false,
          );
        });
        if (claimed == null) return;
        if (claimed.status != 'downloading') {
          // Waiting for space is not a failed attempt. Only the count goes
          // back, and only while it still waits.
          final now = _database!.getTask(task.id);
          if (now == null || now.status != 'queued') return;
          await _saveTask(
            now.copyWith(recoveryAttempts: task.recoveryAttempts),
          );
          return;
        }

        // Not awaited, so the sweep is not held for a whole transfer.
        _runInBackground(
          _runTask(claimed, attemptsBeforeClaim: task.recoveryAttempts),
          'resume ${claimed.id}',
        );
    }
  }

  void _ensureStallTimer() {
    final anyActive =
        _database?.getAllTasks().any(
          (t) => DownloadStatusSets.running.contains(t.status),
        ) ??
        false;

    if (anyActive) {
      _stallTimer ??= Timer.periodic(_stallTick, (_) => checkForStalls());
    } else {
      _stallTimer?.cancel();
      _stallTimer = null;
    }
  }

  @override
  Future<void> checkForStalls() async {
    if (_database == null) return;

    final now = _clock();
    var found = false;

    for (final task in _database!.getAllTasks()) {
      if (assessStall(task, now) != StallVerdict.stalled) continue;
      found = true;

      // Tear the loop down so the sweep sees it as an orphan and applies the
      // usual rules, including the attempts ceiling.
      final token = _cancelTokens.remove(task.id);
      if (token != null && !token.isCancelled) {
        token.cancel('Stalled');
      }
      _speedTracker.clearTask(task.id);

      final stalled = task.copyWith(status: 'stalled');
      await _saveTask(stalled);
      _emit(stalled);
    }

    if (found) await recoverStuckDownloads();
  }

  /// Update the Android foreground service based on current download state.
  ///
  /// Starts the service when the first download becomes active, updates
  /// the notification with progress info, and stops it when no downloads remain.
  Future<void> _updateForegroundService() async {
    if (_database == null) return;

    // Stall watchdog lifecycle follows activity on every platform; the
    // notification below stays Android-only.
    _ensureStallTimer();

    if (!Platform.isAndroid) return;

    final activeTasks = _database!
        .getAllTasks()
        .where((t) => DownloadStatusSets.active.contains(t.status))
        .toList();

    if (activeTasks.isEmpty) {
      await _notificationService.stopService();
      return;
    }

    final summary = buildDownloadNotificationText(activeTasks, _isDiscreet);
    final hasPermission = await _notificationService.requestPermissions();
    if (!hasPermission) return;
    // No BuildContext here: worded in the language the app is showing now.
    final l10n = currentAppLocalizations();
    await _notificationService.startService(
      title: l10n.downloadNotificationTitle(summary.count),
      text: l10n.downloadNotificationLine(summary.line),
      progress: summary.progress,
      indeterminate: summary.indeterminate,
    );
  }

  Future<String> _getDownloadDirectory() async {
    final override = _downloadDirectoryOverride;
    if (override != null) return override();

    final directory = await getApplicationDocumentsDirectory();
    final downloadDir = Directory('${directory.path}/downloads');
    if (!await downloadDir.exists()) {
      await downloadDir.create(recursive: true);
    }
    return downloadDir.path;
  }

  /// Clean up orphaned partial files from failed or cancelled downloads.
  ///
  /// This method scans the downloads directory and removes any files that:
  /// - Are not associated with a completed download (DownloadedMedia)
  /// - Are not associated with an active download task
  ///
  /// Should be called on service initialization.
  Future<void> cleanupOrphanedFiles() async {
    if (_database == null) return;

    try {
      final downloadDir = Directory(await _getDownloadDirectory());
      if (!await downloadDir.exists()) return;

      // Get all valid file paths from completed downloads
      final downloadedMedia = _database!.getAllMedia();
      final validCompletedPaths = {
        for (final m in downloadedMedia) ...[
          m.filePath,
          if (m.posterPath != null) m.posterPath!,
          if (m.backdropPath != null) m.backdropPath!,
          if (m.thumbnailPath != null) m.thumbnailPath!,
        ],
      };

      // Get all file paths from active/pending downloads
      final activeTasks = _database!.getAllTasks().where(
        (t) => DownloadStatusSets.active.contains(t.status),
      );
      final activeTaskPaths = {
        for (final t in activeTasks) ...[
          if (t.filePath != null) t.filePath!,
          if (t.posterPath != null) t.posterPath!,
          if (t.backdropPath != null) t.backdropPath!,
          if (t.thumbnailPath != null) t.thumbnailPath!,
        ],
      };

      // Combine all valid paths
      final validPaths = {...validCompletedPaths, ...activeTaskPaths};

      // A failed task's partial goes below, so it no longer takes up space.
      for (final task in _database!.getAllTasks()) {
        if (task.status != 'failed' || (task.downloadedBytes ?? 0) == 0) {
          continue;
        }
        await _saveTask(task.copyWith(downloadedBytes: 0));
      }

      // List all files in download directory and delete orphans
      await for (final entity in downloadDir.list()) {
        if (entity is File) {
          if (!validPaths.contains(entity.path)) {
            try {
              await entity.delete();
            } catch (_) {
              // Ignore deletion errors
            }
          }
        }
      }
    } catch (_) {
      // Ignore errors during cleanup - this is a best-effort operation
    }
  }

  /// Clean up cancelled and failed task records older than 24 hours.
  Future<void> cleanupOldTaskRecords() async {
    if (_database == null) return;

    try {
      final cutoff = DateTime.now().subtract(const Duration(hours: 24));
      final allTasks = _database!.getAllTasks();

      for (final task in allTasks) {
        if ((task.status == 'cancelled' || task.status == 'failed') &&
            task.createdAt.isBefore(cutoff)) {
          await _database!.deleteTask(task.id);
        }
      }
    } catch (_) {
      // Ignore errors during cleanup
    }
  }

  String _generateFileName(DownloadTask task, String extension) {
    final sanitizedTitle = task.title.replaceAll(RegExp(r'[^\w\s-]'), '');
    final sanitizedQuality = task.quality.replaceAll(RegExp(r'[^\w\s-]'), '');
    final timestamp = DateTime.now().millisecondsSinceEpoch;
    return '${sanitizedTitle}_${sanitizedQuality}_$timestamp.$extension';
  }

  Future<DownloadPlan> _resolve(DownloadTask task) async {
    final resolver = _resolver;
    if (resolver == null) {
      throw const _ParkTask(DownloadFailure(DownloadFailureCode.startingUp));
    }
    try {
      return await resolver(task);
    } on SourceException catch (e) {
      if (e.kind == SourceErrorKind.unreachable) {
        // Being offline is not the download's fault, so it must not use up
        // the sweep's attempts.
        throw _ParkTask(DownloadFailure.fromSource(e), countsAsAttempt: false);
      }
      throw _TaskFailure(DownloadFailure.fromSource(e), permanent: true);
    } on DownloadServiceException catch (e) {
      if (e.statusCode == 404) {
        throw const _TaskFailure(
          DownloadFailure(DownloadFailureCode.itemGone),
          permanent: true,
        );
      }
      rethrow;
    }
  }

  @override
  Future<DownloadTask> start(DownloadRequest request) async {
    if (_database == null) throw StateError('Database not initialized');
    await _reapCancelledTokens();
    return _exclusive(() => _startExclusive(request));
  }

  Future<DownloadTask> _startExclusive(DownloadRequest request) async {
    // One task per item: a second would fetch the same file twice and, for a
    // transcode, share its server job, so cancelling one kills the other.
    for (final existing in _database!.getAllTasks()) {
      if (!existing.matches(request.ref)) continue;
      if (DownloadStatusSets.active.contains(existing.status)) {
        final needsSlot = _resumableStatuses.contains(existing.status);
        if (needsSlot && !hasAvailableSlots()) {
          final queued = existing.copyWith(status: 'queued');
          await _saveTask(queued);
          _emit(queued);
          return queued;
        }
        await _resumeExclusive(existing.id);
        return _database!.getTask(existing.id) ?? existing;
      }
      // This start is the retry of one that failed.
      if (existing.status == 'failed') await _dismissFailed(existing);
    }

    final m = request.metadata;
    final now = DateTime.now();
    final task = DownloadTask(
      id:
          '${request.ref.sourceId.value}_${request.ref.externalId}_'
          '${now.millisecondsSinceEpoch}',
      mediaId: request.ref.externalId,
      sourceId: request.ref.sourceId.value,
      itemKind: request.ref.kind.name,
      title: m.title,
      quality: request.optionId,
      mediaType: m.mediaType == MediaType.episode ? 'episode' : 'movie',
      posterUrl: m.posterUrl,
      backdropUrl: m.backdropUrl,
      thumbnailUrl: m.thumbnailUrl,
      overview: m.overview,
      runtime: m.runtime,
      genres: m.genres,
      rating: m.rating,
      year: m.year,
      contentRating: m.contentRating,
      seasonNumber: m.seasonNumber,
      episodeNumber: m.episodeNumber,
      showId: m.showId,
      showTitle: m.showTitle,
      showPosterUrl: m.showPosterUrl,
      airDate: m.airDate,
      fileSize: request.expectedBytes,
      createdAt: now,
      lastProgressAt: _clock(),
    );
    final claimed = await _claim(task, waitForSlot: true) ?? task;
    if (claimed.status == 'downloading') {
      _runInBackground(_runTask(claimed), 'download ${claimed.id}');
    }
    return claimed;
  }

  /// Runs [task] from wherever it stands to done: resolve the plan, see a
  /// transcode job through, then fetch. Every start, resume, recovery and
  /// restart comes through here. A cancelled token means someone else (pause,
  /// cancel, restart, the stall watchdog) has claimed the task, so this
  /// returns without writing a status.
  ///
  /// [attemptsBeforeClaim] is set by the recovery sweep: the attempt count the
  /// task had before the sweep counted this run.
  Future<void> _runTask(DownloadTask task, {int? attemptsBeforeClaim}) async {
    if (_database == null) return;
    final cancelToken = CancelToken();
    _cancelTokens[task.id] = cancelToken;
    var current = task;

    // Once the token is cancelled someone else owns the task's status, so a
    // late write from this loop (an in-flight progress tick, a catch handler)
    // must not overwrite theirs.
    bool superseded() => cancelToken.isCancelled || _disposed;

    Future<void> save(DownloadTask next) async {
      if (superseded()) return;
      // Whatever produced an error text, a URL in it may carry a token.
      final error = next.error;
      if (error != null && stripUrlQueries(error) != error) {
        next = next.copyWith(error: stripUrlQueries(error));
      }
      current = next;
      await _saveTask(next);
      _emit(next);
    }

    // The size is often only learnt here, and a transcode's keeps growing, so
    // what was admitted is measured again as it becomes known.
    Future<void> ensureRoom() async {
      if (superseded() || _gapFor(current) == null) return;
      // Asked again once it is this one's turn: a paused or cancelled
      // download deletes nothing.
      final block = await _exclusive(
        () async => superseded()
            ? null
            : await _makeRoom(current, wanted: () => !superseded()),
      );
      if (block != null && !superseded()) throw _OutOfRoom(block);
    }

    // Progress saves are throttled, so a task that leaves the fetch loop by a
    // park or a failure can be saved a window behind the bytes on disk. Its
    // final save carries the real length, so the resume (and the list) start
    // from what is actually there.
    File? diskFile;
    Future<DownloadTask> withDiskProgress(DownloadTask next) async {
      final file = diskFile;
      if (file == null || superseded()) return next;
      try {
        if (!await file.exists()) return next;
        final onDisk = await file.length();
        if (onDisk == next.downloadedBytes) return next;
        final total = next.fileSize;
        final fraction = total != null && total > 0
            ? (onDisk / total).clamp(0.0, 1.0)
            : next.downloadProgress;
        return next.copyWith(
          downloadedBytes: onDisk,
          downloadProgress: fraction,
          progress: next.isProgressive
              ? next.transcodeProgress * 0.3 + fraction * 0.7
              : fraction,
        );
      } catch (_) {
        return next;
      }
    }

    void release() {
      if (identical(_cancelTokens[task.id], cancelToken)) {
        _cancelTokens.remove(task.id);
        _speedTracker.clearTask(task.id);
      }
    }

    try {
      var plan = await _resolve(current);
      if (superseded()) return;
      var transcodeDone = true;
      var expected = current.fileSize;
      String? jobId;
      late DirectFile file;

      Future<void> pollJob(TranscodeJob job, String id) async {
        final snap = await _guardJobCall(() => job.status(id));
        if (snap.error != null) {
          throw _TaskFailure(
            DownloadFailure(
              DownloadFailureCode.transcodeFailed,
              detail: snap.error,
            ),
          );
        }
        transcodeDone = snap.ready;
        expected = snap.fileSize ?? expected;
        await save(
          current.copyWith(
            transcodeProgress: snap.progress,
            fileSize: expected,
            status: snap.ready ? 'downloading' : 'transcoding',
            lastProgressAt: _clock(),
            recoveryAttempts: 0,
          ),
        );
      }

      if (plan is TranscodeJob) {
        jobId = current.transcodeJobId;
        if (jobId == null) {
          final job = plan;
          Future<void> dropJob(String id) async {
            try {
              await job.cancel(id);
            } catch (_) {
              // Best effort, the server may be out of reach.
            }
          }

          var snap = await _guardJobCall(job.prepare);
          if (snap.error != null && !superseded()) {
            // The server keeps a failed job and answers every later prepare
            // with it, so it has to go before a new one can run.
            await dropJob(snap.jobId);
            snap = await _guardJobCall(job.prepare);
          }
          if (superseded()) {
            // Cancelled while preparing: the job it created would leak. Any
            // other claimer (a pause and resume, a restart) prepares the same
            // item again and gets this very job.
            final now = _database!.getTask(task.id);
            if (now == null || now.status == 'cancelled') {
              await dropJob(snap.jobId);
            } else if (const {'paused', 'queued'}.contains(now.status) &&
                snap.error == null) {
              // So that cancelling it before it runs can cancel the job too.
              await _saveTask(
                now.copyWith(
                  transcodeJobId: snap.jobId,
                  transcodeProgress: snap.progress,
                  isProgressive: !snap.ready,
                ),
              );
            }
            return;
          }
          jobId = snap.jobId;
          await save(
            current.copyWith(
              transcodeJobId: snap.jobId,
              transcodeProgress: snap.progress,
              fileSize: snap.fileSize,
              isProgressive: !snap.ready,
              status: snap.ready ? 'downloading' : 'transcoding',
              lastProgressAt: _clock(),
            ),
          );
          expected = snap.fileSize;
        }
        transcodeDone = current.transcodeProgress >= 1.0;
        // Wait until the job is done, or has produced bytes to start on.
        while (!transcodeDone && !cancelToken.isCancelled) {
          await pollJob(plan, jobId);
          if (transcodeDone || (expected ?? 0) > 0) break;
          await Future<void>.delayed(const Duration(seconds: 2));
        }
        if (cancelToken.isCancelled) return;
        file = await plan.file(jobId);
      } else {
        file = plan as DirectFile;
        expected = file.expectedBytes ?? expected;
      }

      final path =
          current.filePath ??
          '${await _getDownloadDirectory()}/'
              '${_generateFileName(current, file.extension)}';
      // A slow resolve or prepare must not eat the stall window.
      await save(
        current.copyWith(
          filePath: path,
          status: 'downloading',
          fileSize: expected,
          lastProgressAt: _clock(),
        ),
      );
      final disk = File(path);
      diskFile = disk;
      await ensureRoom();

      var reResolved = false;
      const maxTransientRetries = 3;
      var transientRetries = 0;

      while (true) {
        if (cancelToken.isCancelled) return;
        if (!transcodeDone && plan is TranscodeJob) {
          await pollJob(plan, jobId!);
        }
        final from = await disk.exists() ? await disk.length() : 0;
        // Persisting and emitting per chunk costs a Hive write and a
        // notification update each, tens of thousands for a large file.
        DateTime? lastSavedAt;
        var lastSavedBytes = -1;
        try {
          Future<void> persistProgress(int onDisk, int? total) async {
            final estimate = expected ?? total;
            final fraction = estimate != null && estimate > 0
                ? (onDisk / estimate).clamp(0.0, 1.0)
                : 0.0;
            lastSavedAt = _clock();
            lastSavedBytes = onDisk;
            await save(
              current.copyWith(
                downloadProgress: fraction,
                progress: current.isProgressive
                    ? current.transcodeProgress * 0.3 + fraction * 0.7
                    : fraction,
                downloadedBytes: onDisk,
                fileSize: estimate,
                lastProgressAt: lastSavedAt,
                recoveryAttempts: 0,
              ),
            );
            await ensureRoom();
          }

          final result = await fetchRange(
            _dio,
            url: file.url,
            headers: file.headers,
            file: disk,
            from: from,
            cancelToken: cancelToken,
            onProgress: (onDisk, total) async {
              // A direct file's real size beats the estimate it was planned
              // with; a transcode's size is still growing, so its own count
              // stands.
              if (plan is! TranscodeJob) {
                if (total != null) expected = total;
              } else if (transcodeDone) {
                expected ??= total;
              }
              _speedTracker.recordProgress(task.id, onDisk);
              final at = lastSavedAt;
              if (at == null ||
                  _clock().difference(at) >= _progressSaveInterval ||
                  onDisk - lastSavedBytes >= _progressSaveBytes) {
                await persistProgress(onDisk, total);
              }
            },
          );
          // The last chunks may have been throttled away.
          if (result.bytesOnDisk != lastSavedBytes) {
            await persistProgress(result.bytesOnDisk, result.total);
          }
          if (plan is! TranscodeJob) {
            if (result.total != null) expected = result.total;
          } else if (transcodeDone) {
            expected ??= result.total;
          }
          final known = expected;
          final whole = known == null || result.bytesOnDisk >= known;
          if (transcodeDone && (whole || result.statusCode == 200)) break;
          await Future<void>.delayed(
            transcodeDone
                ? const Duration(milliseconds: 500)
                : const Duration(seconds: 2),
          );
        } on DioException catch (e) {
          if (e.type == DioExceptionType.cancel) return;
          final code = e.response?.statusCode;
          if (code == 416 && transcodeDone) break;
          if (code == 404 && transcodeDone && plan is TranscodeJob) {
            // The job says ready but its output is gone. Dropped, so that a
            // retry prepares a new one instead of getting this one back.
            try {
              await plan.cancel(jobId!);
            } catch (_) {
              // Best effort, the server may be out of reach.
            }
            throw const DeadJobException();
          }
          if (code == 401 || code == 403) {
            if (reResolved) {
              throw const _TaskFailure(
                DownloadFailure(DownloadFailureCode.signInExpired),
                permanent: true,
              );
            }
            reResolved = true;
            plan = await _resolve(current);
            file = plan is TranscodeJob
                ? await plan.file(jobId!)
                : plan as DirectFile;
            continue;
          }
          if (!transcodeDone) {
            transientRetries++;
            await Future<void>.delayed(
              Duration(seconds: 1 << transientRetries),
            );
            if (superseded()) return;
            if (transientRetries >= maxTransientRetries) {
              throw _ParkTask(
                DownloadFailure(
                  DownloadFailureCode.networkRetries,
                  count: maxTransientRetries,
                  detail: e.message ?? e.type.name,
                ),
              );
            }
            continue;
          }
          // A dropped connection, with or without bytes on disk, is common on
          // remote servers: park it so the sweep resumes it with a Range
          // request instead of failing it back to byte zero.
          if (_isTransportError(e)) {
            throw _ParkTask(_networkFailure(e));
          }
          rethrow;
        }
      }

      if (superseded()) return;
      final size = await disk.length();
      if (superseded()) return;
      final done = current.copyWith(
        status: 'completed',
        progress: 1.0,
        transcodeProgress: 1.0,
        downloadProgress: 1.0,
        fileSize: size,
        completedAt: DateTime.now(),
      );
      // Both rows change before anything else runs: Hive updates its memory
      // as put is called. Awaiting between them would let a storage check
      // count the file twice, or not at all.
      final keys = _database!.getTask(task.id)?.syncKeys;
      await Future.wait([
        _database!.saveMedia(
          DownloadedMedia.fromTask(done.copyWith(syncKeys: keys)),
        ),
        _saveTask(done),
      ]);

      _emit(done);

      // Best-effort, and deliberately not awaited: the download is already on
      // disk and must not be delayed or failed by an image fetch.
      unawaited(_saveArtwork(done));
    } on _OutOfRoom catch (e) {
      // Queued with its bytes kept: it goes on from them once there is room.
      await save(
        await withDiskProgress(
          current.copyWith(status: 'queued', error: e.failure.encode()),
        ),
      );
    } on FileSystemException catch (e) {
      // Paused, not queued, when the device is full: free space cannot be
      // read everywhere, and the queue would run into the same wall at once.
      final full = isDiskFull(e);
      await save(
        await withDiskProgress(
          current.copyWith(
            status: full ? 'paused' : 'failed',
            error:
                (full
                        ? const DownloadFailure(DownloadFailureCode.deviceFull)
                        : DownloadFailure.text(e.osError?.message ?? e.message))
                    .encode(),
          ),
        ),
      );
    } on _ParkTask catch (e) {
      final before = attemptsBeforeClaim;
      await save(
        await withDiskProgress(
          current.copyWith(
            status: 'interrupted',
            error: e.failure.encode(),
            recoveryAttempts: !e.countsAsAttempt && before != null
                ? math.min(before, current.recoveryAttempts)
                : current.recoveryAttempts,
          ),
        ),
      );
    } on _TaskFailure catch (e) {
      await save(
        await withDiskProgress(
          current.copyWith(
            status: 'failed',
            error: e.failure.encode(),
            recoveryAttempts: e.permanent
                ? maxRecoveryAttempts
                : current.recoveryAttempts,
          ),
        ),
      );
    } on DeadJobException {
      await save(
        current.copyWith(
          status: 'failed',
          error: const DownloadFailure(DownloadFailureCode.jobGone).encode(),
          recoveryAttempts: maxRecoveryAttempts,
        ),
      );
    } on DioException catch (e) {
      if (e.type == DioExceptionType.cancel) return;
      // The same rule as in the loop, for a failure before the first byte.
      final message = e.message;
      await save(
        await withDiskProgress(
          current.copyWith(
            status: _isTransportError(e) ? 'interrupted' : 'failed',
            // No text of its own leaves the generic "download failed".
            error:
                (message == null
                        ? const DownloadFailure(DownloadFailureCode.unknown)
                        : DownloadFailure.text(message))
                    .encode(),
          ),
        ),
      );
    } on SourceException catch (e) {
      // A source failure that got past the resolve step (a job call failing
      // with an unreadable reply, a refused sign-in): keep it typed so the
      // card words it in the viewer's language.
      await save(
        await withDiskProgress(
          current.copyWith(
            status: 'failed',
            error: DownloadFailure.fromSource(e).encode(),
          ),
        ),
      );
    } catch (e) {
      await save(
        await withDiskProgress(
          current.copyWith(
            status: 'failed',
            error: DownloadFailure.text('$e').encode(),
          ),
        ),
      );
    } finally {
      release();
      _runInBackground(_processQueue(), 'process queue');
    }
  }

  @override
  Future<void> pauseDownload(String taskId) async {
    if (_database == null) return;

    final task = _database!.getTask(taskId);
    // A finished, failed or cancelled task has nothing to pause.
    if (task == null || !DownloadStatusSets.active.contains(task.status)) {
      return;
    }

    // Cancel the token if one is live. An orphan has none, because the map is
    // rebuilt empty on every launch, and it still has to become paused rather
    // than silently staying "downloading". The cancel comes first: it turns
    // every later write from the loop into a no-op, so nothing can overwrite
    // the 'paused' saved below, and the loop writes no status of its own.
    final cancelToken = _cancelTokens.remove(taskId);
    if (cancelToken != null && !cancelToken.isCancelled) {
      cancelToken.cancel();
    }
    _speedTracker.clearTask(taskId);

    // Re-read: a progress tick may have landed since the read above.
    final latest = _database!.getTask(taskId) ?? task;
    final pausedTask = latest.copyWith(
      status: 'paused',
      clearError: latest.failure?.isStorage ?? false,
    );
    await _saveTask(pausedTask);
    _emit(pausedTask);
    _runInBackground(_processQueue(), 'process queue');
  }

  static const _resumableStatuses = {'paused', 'interrupted', 'stalled'};

  @override
  Future<void> resumeDownload(String taskId) async {
    if (_database == null) return;
    await _exclusive(() => _resumeExclusive(taskId));
  }

  Future<void> _resumeExclusive(String taskId) async {
    final task = _database!.getTask(taskId);
    if (task == null) return;
    // A task waiting for space can be tried again by hand, which is the only
    // way on when queued downloads do not start by themselves.
    if (!_resumableStatuses.contains(task.status) &&
        !task.isWaitingForStorage) {
      return;
    }

    final resumed = await _claim(task, waitForSlot: false);
    if (resumed == null || resumed.status != 'downloading') return;
    _runInBackground(_runTask(resumed), 'resume $taskId');
  }

  /// Centralized method to cancel a task and clean up all associated resources.
  ///
  /// This ensures:
  /// - Cancel token is triggered immediately (stops network request)
  /// - Server-side transcode job is cancelled (for progressive downloads)
  /// - Partial files are deleted
  /// - Database is updated
  /// - Queue is processed
  Future<void> _cancelAndCleanupTask(
    String taskId, {
    bool processQueue = true,
    bool cancelJob = true,
  }) async {
    if (_database == null) return;

    final task = _database!.getTask(taskId);

    // 1. Cancel the Dio cancel token immediately (stops active download)
    final cancelToken = _cancelTokens[taskId];
    if (cancelToken != null && !cancelToken.isCancelled) {
      cancelToken.cancel('Cancelled by user');
    }
    _cancelTokens.remove(taskId);

    // 2. Clear the speed tracker
    _speedTracker.clearTask(taskId);

    // 3. Update database and notify listeners
    if (task != null) {
      final cancelledTask = task.copyWith(
        status: 'cancelled',
        error: _cancelledByUser,
      );
      await _saveTask(cancelledTask);
      _emit(cancelledTask);

      // 4. Delete partial file if exists
      if (task.filePath != null) {
        final file = File(task.filePath!);
        if (await file.exists()) {
          try {
            await file.delete();
          } catch (_) {
            // Ignore file deletion errors
          }
        }
      }
    }

    // 5. Cancel the server-side transcode job, if the task has one. Last and
    // unawaited: an unreachable server must not hold up a cancel the viewer
    // already sees as done.
    final resolver = _resolver;
    if (cancelJob &&
        task != null &&
        task.transcodeJobId != null &&
        resolver != null) {
      unawaited(() async {
        try {
          final plan = await resolver(task);
          if (plan is TranscodeJob) await plan.cancel(task.transcodeJobId!);
        } catch (_) {
          // The job may be gone already, or the server out of reach.
        }
      }());
    }

    // 6. Process queue to start next download
    if (processQueue) {
      _runInBackground(_processQueue(), 'process queue');
    }
  }

  @override
  Future<void> cancelDownload(String taskId) async {
    if (_database == null) return;

    await _cancelAndCleanupTask(taskId);
  }

  @override
  Future<void> retryDownload(String taskId) async {
    final task = _database?.getTask(taskId);
    if (task == null) return;
    if (task.status != 'failed' && task.status != 'cancelled') return;
    await _restart(taskId, queueWhenFull: true);
  }

  @override
  Future<void> restartDownload(String taskId) =>
      _restart(taskId, queueWhenFull: false);

  /// [queueWhenFull] makes the task wait its turn when every slot is taken,
  /// so retrying a whole failed season does not start all of it at once.
  Future<void> _restart(String taskId, {required bool queueWhenFull}) async {
    if (_database == null) return;

    final task = _database!.getTask(taskId);
    if (task == null || task.status == 'completed') return;

    // Stop whatever is running and throw away the bytes on disk. A restart is
    // explicitly not a resume.
    final cancelToken = _cancelTokens.remove(taskId);
    if (cancelToken != null && !cancelToken.isCancelled) {
      cancelToken.cancel('Restarted by user');
    }
    _speedTracker.clearTask(taskId);

    if (task.filePath != null) {
      final file = File(task.filePath!);
      if (await file.exists()) {
        try {
          await file.delete();
        } catch (_) {
          // Ignore file deletion errors; the download will overwrite anyway.
        }
      }
    }

    final cleared = task.copyWith(
      progress: 0.0,
      transcodeProgress: 0.0,
      downloadProgress: 0.0,
      downloadedBytes: 0,
      recoveryAttempts: 0,
      lastProgressAt: _clock(),
      clearError: true,
      clearFilePath: true,
      clearTranscodeJobId: true,
      isProgressive: false,
    );

    final claimed = await _exclusive(() async {
      // Paused, cancelled or removed while this waited for its turn.
      if (_database!.getTask(taskId)?.status != task.status) return null;
      return _claim(cleared, waitForSlot: queueWhenFull);
    });
    if (claimed == null || claimed.status != 'downloading') return;
    _runInBackground(_runTask(claimed), 'restart $taskId');
  }

  @override
  Future<void> deleteDownload(ItemRef ref) async {
    if (_database == null) return;
    await _deleteItem(ref);
    // A download waiting for space may fit now.
    _runInBackground(_processQueue(), 'process queue');
  }

  /// Deletes every copy of [ref] and its records. With [keepStuck] a copy
  /// whose file cannot be deleted keeps its record; otherwise the orphan sweep
  /// is left to try that file again. [mayDelete] is asked before each copy,
  /// since the item can be opened or claimed while an earlier one is deleted.
  Future<({bool complete, int bytes})> _deleteItem(
    ItemRef ref, {
    bool keepStuck = false,
    bool Function()? mayDelete,
  }) async {
    // Every copy: an item can have more than one from before start() refused
    // a second download of it.
    final copies = _database!
        .getAllMedia()
        .where((m) => m.matches(ref))
        .toList();
    if (copies.isEmpty) {
      throw StateError('Media not found');
    }
    // Only the tasks there are now: with the record gone, the item can be
    // downloaded again while the old file is still being deleted.
    final tasks = [
      for (final task in _database!.getAllTasks())
        if (task.matches(ref)) task.id,
    ];

    var bytes = 0;
    var complete = true;
    for (final media in copies) {
      if (mayDelete != null && !mayDelete()) {
        return (complete: false, bytes: bytes);
      }
      // The record goes first, so that nothing can find the download and
      // count on it while its file is being deleted.
      _deleting[media.id] = media;
      final bool gone;
      final DownloadedMedia? latest;
      try {
        await _database!.deleteMedia(media.id);
        gone = await _deleteMediaFiles(media, keepStuck: keepStuck);
      } finally {
        latest = _deleting.remove(media.id);
      }
      if (gone) {
        bytes += media.fileSize;
      } else {
        complete = false;
        if (keepStuck && latest != null) await _database!.saveMedia(latest);
      }
    }
    if (!complete && keepStuck) return (complete: false, bytes: bytes);

    // Also remove any associated tasks
    for (final id in tasks) {
      await _database!.deleteTask(id);
    }
    return (complete: complete, bytes: bytes);
  }

  @override
  Future<int> cancelAllQueued() async {
    if (_database == null) return 0;

    final queuedTasks = _database!
        .getAllTasks()
        .where((t) => t.status == 'queued' || t.status == 'pending')
        .toList();

    for (final task in queuedTasks) {
      await _cancelAndCleanupTask(task.id, processQueue: false);
    }

    // Process queue once at the end
    await _processQueue();
    return queuedTasks.length;
  }

  @override
  Future<int> dismissAllFailed() async {
    if (_database == null) return 0;

    final failedTasks = _database!
        .getAllTasks()
        .where((t) => t.status == 'failed')
        .toList();

    for (final task in failedTasks) {
      await _dismissFailed(task);
    }
    _runInBackground(_processQueue(), 'process queue');

    return failedTasks.length;
  }

  /// Removes a failed task and what it left on disk.
  Future<void> _dismissFailed(DownloadTask task) async {
    if (task.filePath != null) {
      final file = File(task.filePath!);
      if (await file.exists()) {
        try {
          await file.delete();
        } catch (_) {}
      }
    }
    await _database!.deleteTask(task.id);
    // Emit a cancelled event so UI updates
    _emit(task.copyWith(status: 'cancelled'));
  }

  @override
  Future<int> retryAllFailed() async {
    if (_database == null) return 0;

    final failedTasks = _database!
        .getAllTasks()
        .where((t) => t.status == 'failed')
        .toList();

    for (final task in failedTasks) {
      await retryDownload(task.id);
    }

    return failedTasks.length;
  }

  bool _ofAccount(SourceId source, String accountId) =>
      source != preAccountSourceId &&
      source.value.split(':').first == accountId;

  @override
  ({int count, int bytes}) accountDownloads(String accountId) {
    final media = (_database?.getAllMedia() ?? const <DownloadedMedia>[]).where(
      (m) => _ofAccount(m.source, accountId),
    );
    return (
      count: media.length,
      bytes: media.fold(0, (sum, m) => sum + m.fileSize),
    );
  }

  @override
  Future<int> deleteAccountDownloads(String accountId) =>
      _deleteDownloadsWhere((source) => _ofAccount(source, accountId));

  @override
  Future<int> deleteDownloadsOfUnknownAccounts(Set<String> knownAccountIds) =>
      _deleteDownloadsWhere(
        (source) =>
            source != preAccountSourceId &&
            !knownAccountIds.contains(source.value.split(':').first),
      );

  Future<int> _deleteDownloadsWhere(bool Function(SourceId) matches) async {
    if (_database == null) return 0;
    // Tasks first, so an in-flight download cannot finish and save a media
    // row for the removed account while the files are being deleted.
    final tasks = _database!
        .getAllTasks()
        .where((t) => matches(t.source))
        .toList();
    for (final task in tasks) {
      // The account's credentials are going, so a server-side job cannot be
      // cancelled; skipping it also keeps removal off the network.
      await _cancelAndCleanupTask(
        task.id,
        processQueue: false,
        cancelJob: false,
      );
      await _database!.deleteTask(task.id);
    }
    var count = 0;
    // One being deleted right now must not come back if its file stays.
    _deleting.removeWhere((_, m) => matches(m.source));
    final media = _database!
        .getAllMedia()
        .where((m) => matches(m.source))
        .toList();
    for (final m in media) {
      await _deleteMediaFiles(m);
      await _database!.deleteMedia(m.id);
      count++;
    }
    await _processQueue();
    return count;
  }

  @override
  Future<int> deleteSeriesDownloads(SourceId source, String showId) async {
    if (_database == null) return 0;

    int count = 0;

    // Delete completed downloads for this series
    final allMedia = _database!.getAllMedia();
    final seriesMedia = allMedia
        .where((m) => m.source == source && m.showId == showId)
        .toList();
    for (final media in seriesMedia) {
      await _deleteMediaFiles(media);
      await _database!.deleteMedia(media.id);
      // Clean up associated tasks
      final tasks = _database!.getAllTasks().where(
        (t) => t.matches(media.itemRef),
      );
      for (final task in tasks) {
        await _database!.deleteTask(task.id);
      }
      count++;
    }

    // Cancel active tasks for this series
    final allTasks = _database!.getAllTasks();
    final seriesTasks = allTasks
        .where((t) => t.source == source && t.showId == showId)
        .toList();
    for (final task in seriesTasks) {
      await _cancelAndCleanupTask(task.id, processQueue: false);
      count++;
    }

    await _processQueue();
    return count;
  }

  @override
  Future<int> deleteSeasonDownloads(
    SourceId source,
    String showId,
    int seasonNumber,
  ) async {
    if (_database == null) return 0;

    int count = 0;

    // Delete completed downloads for this season
    final allMedia = _database!.getAllMedia();
    final seasonMedia = allMedia
        .where(
          (m) =>
              m.source == source &&
              m.showId == showId &&
              (m.seasonNumber ?? 0) == seasonNumber,
        )
        .toList();
    for (final media in seasonMedia) {
      await _deleteMediaFiles(media);
      await _database!.deleteMedia(media.id);
      // Clean up associated tasks
      final tasks = _database!.getAllTasks().where(
        (t) => t.matches(media.itemRef),
      );
      for (final task in tasks) {
        await _database!.deleteTask(task.id);
      }
      count++;
    }

    // Cancel active tasks for this season
    final allTasks = _database!.getAllTasks();
    final seasonTasks = allTasks
        .where(
          (t) =>
              t.source == source &&
              t.showId == showId &&
              (t.seasonNumber ?? 0) == seasonNumber,
        )
        .toList();
    for (final task in seasonTasks) {
      await _cancelAndCleanupTask(task.id, processQueue: false);
      count++;
    }

    await _processQueue();
    return count;
  }

  @override
  List<DownloadTask> getActiveDownloads() {
    return _database?.getActiveTasks() ?? [];
  }

  @override
  List<DownloadedMedia> getDownloadedMedia() {
    return _database?.getAllMedia() ?? [];
  }

  @override
  bool isDownloaded(ItemRef ref) => _database?.isDownloaded(ref) ?? false;

  @override
  DownloadedMedia? getDownloaded(ItemRef ref) => _database?.getMediaFor(ref);

  @override
  int getTotalStorageUsed() {
    return _database?.getTotalStorageUsed() ?? 0;
  }

  @override
  void dispose() {
    _disposed = true;
    for (final token in _cancelTokens.values) {
      token.cancel();
    }
    _cancelTokens.clear();
    _stallTimer?.cancel();
    _stallTimer = null;
    _notificationProgressSub?.cancel();
    _notificationService.stopService();
    _progressController.close();
    _cleanupController.close();
  }
}

/// A failure of the connection itself: no HTTP answer, so nothing says the
/// download is bad and a retry may well work.
bool _isTransportError(DioException e) =>
    e.response == null &&
    switch (e.type) {
      DioExceptionType.connectionError ||
      DioExceptionType.connectionTimeout ||
      DioExceptionType.receiveTimeout ||
      DioExceptionType.sendTimeout ||
      DioExceptionType.unknown => true,
      _ => false,
    };

/// Runs a transcode job call (prepare, status), turning a dropped connection
/// into a park so the sweep resumes the task instead of failing it. Mydia's
/// job service throws [SourceException]; a stray `http` or socket error is
/// parked the same way. [DeadJobException] and everything
/// else pass through. Only the error's type is kept: its text may name a URL.
Future<T> _guardJobCall<T>(Future<T> Function() call) async {
  try {
    return await call();
  } on SourceException catch (e) {
    if (e.kind == SourceErrorKind.unreachable) {
      throw _ParkTask(DownloadFailure.fromSource(e), countsAsAttempt: false);
    }
    rethrow;
  } on DioException catch (e) {
    if (_isTransportError(e)) {
      throw _ParkTask(_networkFailure(e));
    }
    rethrow;
  } on http.ClientException catch (e) {
    throw _ParkTask(_networkKind(e));
  } on SocketException catch (e) {
    throw _ParkTask(_networkKind(e));
  } on HttpException catch (e) {
    throw _ParkTask(_networkKind(e));
  } on TimeoutException catch (e) {
    throw _ParkTask(_networkKind(e));
  }
}

/// The task cannot go on now, but may later: parked as interrupted for the
/// recovery sweep.
class _ParkTask implements Exception {
  const _ParkTask(this.failure, {this.countsAsAttempt = true});
  final DownloadFailure failure;

  /// False when the park says nothing about the download itself (its source
  /// is unreachable), so the sweep's claim is handed back.
  final bool countsAsAttempt;
}

/// The task outgrew the space there is. Stops the fetch from inside its
/// progress callback.
class _OutOfRoom implements FetchStopped {
  const _OutOfRoom(this.failure);
  final DownloadFailure failure;
}

/// The task cannot finish. [permanent] stops the sweep retrying it.
class _TaskFailure implements Exception {
  const _TaskFailure(this.failure, {this.permanent = false});
  final DownloadFailure failure;
  final bool permanent;
}

/// What a cancelled task records as its error.
final String _cancelledByUser = const DownloadFailure(
  DownloadFailureCode.cancelled,
).encode();

/// A dropped connection, as the transport worded it.
DownloadFailure _networkFailure(DioException e) => DownloadFailure(
  DownloadFailureCode.network,
  detail: e.message ?? e.type.name,
);

/// A dropped connection that only has a type to show.
DownloadFailure _networkKind(Object e) => DownloadFailure(
  DownloadFailureCode.networkKind,
  detail: '${e.runtimeType}',
);
