import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../domain/models/download.dart';
import '../../domain/models/download_settings.dart';
import '../../domain/models/storage_settings.dart';
import '../../domain/sources/item.dart';
import '../../domain/sources/source_error.dart';
import '../sources/capabilities.dart';
import '../sources/source.dart';
import '../sources/sources_providers.dart';
import 'collection_sync_providers.dart';
import 'download_service.dart';
import 'download_speed_tracker.dart';

import 'download_queue_providers.dart';
import 'storage_quota_providers.dart';

part 'download_providers.g.dart';

/// Speed and ETA info for a single download task.
class DownloadSpeedInfo {
  final double bytesPerSecond;
  final Duration? eta;

  const DownloadSpeedInfo({required this.bytesPerSecond, this.eta});

  String get speedDisplay {
    if (bytesPerSecond <= 0) return '';
    return '${DownloadTask.formatBytes(bytesPerSecond.round())}/s';
  }
}

/// Whether downloads are supported on the current platform.
/// Returns false on web, true on native platforms.
@riverpod
bool downloadsSupported(Ref ref) {
  return isDownloadSupported;
}

/// The database before its boxes are open. Only [downloadDatabase] opens it.
final unopenedDownloadDatabaseProvider = Provider<DownloadDatabase>(
  (ref) => getDownloadDatabase(),
);

@Riverpod(keepAlive: true)
Future<DownloadDatabase> downloadDatabase(Ref ref) async {
  final database = ref.read(unopenedDownloadDatabaseProvider);
  await database.initialize();
  // The app can be gone by now, and a disposed ref cannot take a callback. The
  // boxes stay open then: Hive shares them with whoever opened them since.
  if (!ref.mounted) return database;
  ref.onDispose(() {
    database.close();
  });
  return database;
}

@Riverpod(keepAlive: true)
Future<DownloadService> downloadManager(Ref ref) async {
  final database = await ref.watch(downloadDatabaseProvider.future);
  final service = getDownloadService();

  // Everything is loaded before the service is set up. The app shell asks for
  // it at startup, so the app may be gone by the time a load finishes, and a
  // disposed ref can neither read nor listen.
  if (!ref.mounted) return service;
  final downloadSettings = await ref.read(downloadSettingsProvider.future);
  if (!ref.mounted) return service;
  final storageSettings = await ref.read(storageSettingsProvider.future);
  if (!ref.mounted) return service;

  service.setDatabase(database);

  // Read the settings once, then listen for later changes. Watching would make
  // this provider a dependent of downloadSettingsProvider, so saving the
  // storage sheet would rebuild it, and the ref.onDispose below would dispose
  // the service and cancel every download in flight. Applying settings must
  // never cost the user their active downloads.
  void pushSettings(DownloadSettings settings) {
    service.applySettings(
      maxConcurrentDownloads: settings.maxConcurrentDownloads,
      autoStartQueued: settings.autoStartQueued,
    );
  }

  pushSettings(downloadSettings);
  ref.listen(downloadSettingsProvider, (_, next) {
    final settings = next.value;
    if (settings != null) pushSettings(settings);
  });

  // Before the resolver, which starts queued downloads: none may start
  // without the limit. Read and listened to for the same reason as above.
  void pushStorage(StorageSettings settings) =>
      service.applyStorageSettings(settings);

  pushStorage(storageSettings);
  ref.listen(storageSettingsProvider, (_, next) {
    final settings = next.value;
    if (settings != null) pushStorage(settings);
  });

  // Until the box has loaded, every collection counts as synced: keeping a
  // download too long is harmless, deleting one is not.
  service.setSyncedCollections(
    (key) =>
        ref.read(collectionSyncBoxProvider).value?.containsKey(key) ?? true,
  );
  service.setListedSources(
    (source) => ref.read(visibleDownloadSourcesProvider).contains(source),
  );

  // ref.read inside the closure is deliberate. Watching sources would rebuild
  // this keep-alive provider and dispose the service, cancelling every download.
  service.setPlanResolver((task) async {
    final source = ref.read(mediaSourceProvider(task.source));
    final downloadable = source?.as<Downloadable>();
    if (downloadable == null) {
      throw source == null && _sourceMayReturn(ref, task.source)
          ? const SourceException.unreachable()
          : const SourceException.unsupportedFault(SourceFault.serverGone);
    }
    return downloadable.resolve(task.itemRef, task.quality);
  });

  // The lock screen shows the foreground notification, so a locked or hidden
  // source never names its downloads there.
  service.setDiscreetSources(
    (source) => ref.read(sourceLocksProvider).containsKey(source),
  );

  service.setArtworkFetcher((task, art) async {
    final request = await ref
        .read(mediaSourceProvider(task.source))
        ?.artwork(ArtworkRef(art), width: 600);
    return request == null
        ? null
        : (url: request.url, headers: request.headers);
  });

  ref.onDispose(() {
    service.dispose();
  });
  return service;
}

/// Whether a source with no [MediaSource] right now may have one later: it is
/// hidden while the app is locked or its records have not loaded yet. Only an
/// account that is gone from the records is gone for good.
bool _sourceMayReturn(Ref ref, SourceId source) {
  final records = ref.read(sourceRecordsProvider);
  final snapshot = records.value;
  if (snapshot == null) return true;
  return snapshot.accounts.any(
    (record) => source.value.startsWith('${record.account.id}:'),
  );
}

/// Sources whose downloads may be listed: every source the switcher shows.
/// A hidden source drops out while the app is locked, and its downloads with
/// it.
@riverpod
Set<SourceId> visibleDownloadSources(Ref ref) => {
  for (final source in ref.watch(sourcesProvider)) source.id,
};

@riverpod
Stream<List<DownloadTask>> downloadQueue(Ref ref) async* {
  if (!isDownloadSupported) {
    yield [];
    return;
  }

  final database = await ref.watch(downloadDatabaseProvider.future);
  await ref.watch(downloadManagerProvider.future);
  final visible = ref.watch(visibleDownloadSourcesProvider);

  // Emit initial active/queued tasks (exclude failed and completed)
  yield _visibleOnly(_getActiveTasks(database), visible, (t) => t.source);

  // Listen to database changes and emit latest tasks
  await for (final _ in database.watchTasks()) {
    yield _visibleOnly(_getActiveTasks(database), visible, (t) => t.source);
  }
}

/// Keeps the rows whose source may be listed.
List<T> _visibleOnly<T>(
  Iterable<T> rows,
  Set<SourceId> visible,
  SourceId Function(T) sourceOf,
) => rows.where((row) => visible.contains(sourceOf(row))).toList();

/// Returns only active tasks (not failed, completed, or cancelled).
List<DownloadTask> _getActiveTasks(DownloadDatabase database) {
  return database
      .getAllTasks()
      .where(
        (t) =>
            t.status != 'failed' &&
            t.status != 'completed' &&
            t.status != 'cancelled',
      )
      .toList();
}

@riverpod
Stream<List<DownloadedMedia>> downloadedMedia(Ref ref) async* {
  if (!isDownloadSupported) {
    yield [];
    return;
  }

  final database = await ref.watch(downloadDatabaseProvider.future);
  final manager = await ref.watch(downloadManagerProvider.future);
  final visible = ref.watch(visibleDownloadSourcesProvider);

  // Emit current downloaded media
  yield _visibleOnly(manager.getDownloadedMedia(), visible, (m) => m.source);

  // Listen to database changes and emit downloaded media
  await for (final _ in database.watchMedia()) {
    yield _visibleOnly(manager.getDownloadedMedia(), visible, (m) => m.source);
  }
}

@riverpod
Stream<int> storageUsage(Ref ref) async* {
  if (!isDownloadSupported) {
    yield 0;
    return;
  }

  final database = await ref.watch(downloadDatabaseProvider.future);
  final manager = await ref.watch(downloadManagerProvider.future);

  // Emit initial state
  yield manager.getTotalStorageUsed();

  // Listen to database changes
  await for (final _ in database.watchMedia()) {
    yield manager.getTotalStorageUsed();
  }
}

@riverpod
Stream<DownloadTask> downloadProgress(Ref ref) async* {
  final manager = await ref.watch(downloadManagerProvider.future);
  yield* manager.progressStream;
}

/// Provider for failed download tasks.
/// Returns tasks with 'failed' status, sorted by most recent first.
@riverpod
Stream<List<DownloadTask>> failedDownloads(Ref ref) async* {
  if (!isDownloadSupported) {
    yield [];
    return;
  }

  final database = await ref.watch(downloadDatabaseProvider.future);
  final visible = ref.watch(visibleDownloadSourcesProvider);

  // Emit initial failed tasks
  yield _visibleOnly(_getFailedTasks(database), visible, (t) => t.source);

  // Listen to database changes and emit failed tasks
  await for (final _ in database.watchTasks()) {
    yield _visibleOnly(_getFailedTasks(database), visible, (t) => t.source);
  }
}

List<DownloadTask> _getFailedTasks(DownloadDatabase database) {
  return database.getAllTasks().where((t) => t.status == 'failed').toList()
    ..sort((a, b) => b.createdAt.compareTo(a.createdAt));
}

/// Counts changes to the finished downloads. Emits nothing until the first.
final _downloadedMediaChangesProvider = StreamProvider.autoDispose<int>((
  ref,
) async* {
  final database = await ref.watch(downloadDatabaseProvider.future);
  var changes = 0;
  await for (final _ in database.watchMedia()) {
    yield ++changes;
  }
});

/// Reads the answer again once a download finishes or is deleted.
void _rereadOnMediaChange(Ref ref) =>
    ref.listen(_downloadedMediaChangesProvider, (_, next) {
      if (next is AsyncData) ref.invalidateSelf();
    });

@riverpod
Future<bool> isItemDownloaded(Ref ref, ItemRef item) async {
  if (!isDownloadSupported) {
    return false;
  }
  _rereadOnMediaChange(ref);

  final manager = await ref.watch(downloadManagerProvider.future);
  return manager.isDownloaded(item);
}

@riverpod
Future<DownloadedMedia?> downloadedItem(Ref ref, ItemRef item) async {
  if (!isDownloadSupported) {
    return null;
  }
  _rereadOnMediaChange(ref);

  final manager = await ref.watch(downloadManagerProvider.future);
  return manager.getDownloaded(item);
}

/// Provides speed info for all active downloads, updated on each progress event.
/// Accumulates speed data across tasks so each emission contains all known speeds.
@riverpod
Stream<Map<String, DownloadSpeedInfo>> downloadSpeedInfo(Ref ref) async* {
  final manager = await ref.watch(downloadManagerProvider.future);
  final tracker = DownloadSpeedTracker.instance;
  final speedMap = <String, DownloadSpeedInfo>{};

  yield speedMap;

  await for (final task in manager.progressStream) {
    if (task.status != 'downloading' && task.status != 'transcoding') {
      // Remove finished tasks from the map
      speedMap.remove(task.id);
      continue;
    }

    final speed = tracker.getSpeedBytesPerSecond(task.id);
    final eta = task.fileSize != null && task.fileSize! > 0
        ? tracker.getEta(task.id, task.fileSize!)
        : null;

    speedMap[task.id] = DownloadSpeedInfo(bytesPerSecond: speed, eta: eta);
    yield Map.of(speedMap);
  }
}
