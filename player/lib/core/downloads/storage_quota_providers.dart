/// Providers for storage quota management.
library;

import 'package:hive_ce_flutter/hive_flutter.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../domain/models/storage_settings.dart';
import 'download_providers.dart';
import 'download_service.dart';

part 'storage_quota_providers.g.dart';

/// Box name for storage settings.
const String _storageSettingsBoxName = 'storage_settings';
const String _storageSettingsKey = 'settings';

/// Provider for storage settings box.
@Riverpod(keepAlive: true)
Future<Box<StorageSettings>> storageSettingsBox(Ref ref) async {
  // Register adapter if not already registered
  if (!Hive.isAdapterRegistered(2)) {
    Hive.registerAdapter(StorageSettingsAdapter());
  }
  return Hive.openBox<StorageSettings>(_storageSettingsBoxName);
}

/// Provider for current storage settings.
@riverpod
Future<StorageSettings> storageSettings(Ref ref) async {
  final box = await ref.watch(storageSettingsBoxProvider.future);
  return box.get(_storageSettingsKey) ?? StorageSettings.defaultSettings;
}

/// Provider to update storage settings.
///
/// `keepAlive` is load-bearing, not a memory choice: the closure invalidates
/// after its `await`, and call sites reach this provider with `ref.read` while
/// nothing watches it. See `player/docs/riverpod.md` for why an unwatched
/// autoDispose provider cannot hold a Ref across an await (#744).
@Riverpod(keepAlive: true)
Future<void> Function(StorageSettings) updateStorageSettings(Ref ref) {
  return (StorageSettings settings) async {
    final box = await ref.read(storageSettingsBoxProvider.future);
    await box.put(_storageSettingsKey, settings);
    // Invalidate the storage settings provider to trigger refresh
    ref.invalidate(storageSettingsProvider);
  };
}

/// Storage quota status information.
class StorageQuotaStatus {
  final int usedBytes;
  final int? maxBytes;
  final double usagePercentage;
  final bool isWarningExceeded;
  final bool isFull;
  final int remainingBytes;
  final StorageSettings settings;

  /// Free space on the device, or null where it cannot be read.
  final int? freeBytes;

  /// What removing the watched downloads would free.
  final int watchedBytes;

  /// Downloads held back because there is no room for them.
  final int waitingCount;

  /// What the running downloads still have to fetch.
  final int inProgressBytes;

  /// What the queued, paused and interrupted downloads still have to fetch.
  final int queuedBytes;

  const StorageQuotaStatus({
    required this.usedBytes,
    required this.maxBytes,
    required this.usagePercentage,
    required this.isWarningExceeded,
    required this.isFull,
    required this.remainingBytes,
    required this.settings,
    this.freeBytes,
    this.watchedBytes = 0,
    this.waitingCount = 0,
    this.inProgressBytes = 0,
    this.queuedBytes = 0,
  });

  /// Total projected bytes when all downloads complete.
  int get projectedBytes => usedBytes + inProgressBytes + queuedBytes;

  /// Format the device's free space for display, or null when unknown.
  String? get freeDisplay =>
      freeBytes != null ? StorageSettings.formatBytes(freeBytes!) : null;

  /// Format used bytes for display.
  String get usedDisplay => StorageSettings.formatBytes(usedBytes);

  /// Format max bytes for display, or null when there is no limit.
  String? get maxDisplay =>
      maxBytes != null ? StorageSettings.formatBytes(maxBytes!) : null;

  /// Format remaining bytes for display, or null when there is no limit.
  String? get remainingDisplay =>
      remainingBytes >= 0 ? StorageSettings.formatBytes(remainingBytes) : null;

  /// Format in-progress bytes for display.
  String get inProgressDisplay => StorageSettings.formatBytes(inProgressBytes);

  /// Format queued bytes for display.
  String get queuedDisplay => StorageSettings.formatBytes(queuedBytes);
}

/// Provider for storage quota status.
@riverpod
Future<StorageQuotaStatus> storageQuotaStatus(Ref ref) async {
  // Watched for their changes. The numbers come from the service, which holds
  // downloads to them: it counts partial files, and the ones of sources that
  // are hidden while the app is locked.
  // All watched before the first await: the screen may close during it, and a
  // disposed ref cannot watch.
  final settingsLoad = ref.watch(storageSettingsProvider.future);
  final managerLoad = ref.watch(downloadManagerProvider.future);
  await Future.wait<Object?>([
    settingsLoad,
    managerLoad,
    ref.watch(storageUsageProvider.future),
    ref.watch(downloadQueueProvider.future),
    ref.watch(failedDownloadsProvider.future),
  ]);
  final settings = await settingsLoad;
  final manager = await managerLoad;
  final usage = await manager.storageUsage();

  return StorageQuotaStatus(
    usedBytes: usage.usedBytes,
    maxBytes: settings.maxStorageBytes,
    usagePercentage: settings.usagePercentage(usage.usedBytes),
    isWarningExceeded:
        usage.waitingCount > 0 ||
        settings.isWarningThresholdExceeded(usage.usedBytes),
    isFull: settings.isStorageFull(usage.usedBytes),
    remainingBytes: settings.remainingBytes(usage.usedBytes),
    settings: settings,
    freeBytes: usage.freeBytes,
    watchedBytes: usage.watchedBytes,
    waitingCount: usage.waitingCount,
    inProgressBytes: usage.downloadingBytes,
    queuedBytes: usage.queuedBytes,
  );
}

/// Every cleanup the service made by itself. Watched by the app shell, which
/// says what was deleted.
@riverpod
Stream<({int serial, StorageCleanup removed})> storageCleanups(Ref ref) async* {
  final manager = await ref.watch(downloadManagerProvider.future);
  // Numbered, since two that deleted the same amount would otherwise be equal
  // and the second would not reach the listener.
  var serial = 0;
  yield* manager.cleanups.map(
    (removed) => (serial: serial++, removed: removed),
  );
}
