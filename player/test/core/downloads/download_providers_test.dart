import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hive_ce/hive.dart';
import 'package:player/core/downloads/download_providers.dart';
import 'package:player/core/downloads/download_queue_providers.dart';
import 'package:player/core/downloads/storage_quota_providers.dart';
import 'package:player/domain/models/download.dart';
import 'package:player/domain/models/download_request.dart';
import 'package:player/domain/models/download_settings.dart';
import 'package:player/domain/models/storage_settings.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/sources/store/source_records.dart';
import 'package:player/domain/sources/item.dart';

import '../../presentation/screens/sources/fake_media_source.dart';
import '../sources/store/source_json_test.dart' show plexRecord;
import 'download_test_harness.dart';
import '../../test_utils/mydia_test_source.dart';

void main() {
  // The download provider graph reaches secure storage and other bindings on
  // the way to building a service.
  TestWidgetsFlutterBinding.ensureInitialized();

  late Directory hiveDir;
  late Box<DownloadTask> tasksBox;
  late Box<DownloadedMedia> mediaBox;
  late HiveDownloadDatabase database;
  var boxCounter = 0;

  setUp(() async {
    hiveDir = await Directory.systemTemp.createTemp('mydia_providers_');
    Hive.init(hiveDir.path);
    if (!Hive.isAdapterRegistered(0)) {
      Hive.registerAdapter(DownloadTaskAdapter());
    }
    if (!Hive.isAdapterRegistered(1)) {
      Hive.registerAdapter(DownloadedMediaAdapter());
    }
    if (!Hive.isAdapterRegistered(3)) {
      Hive.registerAdapter(DownloadSettingsAdapter());
    }

    boxCounter++;
    tasksBox = await Hive.openBox<DownloadTask>('prov_tasks_$boxCounter');
    mediaBox = await Hive.openBox<DownloadedMedia>('prov_media_$boxCounter');
    database = HiveDownloadDatabase(tasksBox: tasksBox, mediaBox: mediaBox);
  });

  tearDown(() async {
    await database.close();
    // The container also opens download_settings. Left open with its directory
    // deleted, it breaks the next Hive.close() in the same isolate, which in
    // CI's bundled run is another file's.
    await Hive.close();
    if (await hiveDir.exists()) await hiveDir.delete(recursive: true);
  });

  ProviderContainer makeContainer() {
    final container = ProviderContainer(
      overrides: [
        downloadDatabaseProvider.overrideWith((ref) async => database),
      ],
    );
    addTearDown(container.dispose);
    return container;
  }

  /// Save settings the way the storage sheet does.
  ///
  /// `keepAlive` on `updateDownloadSettingsProvider` is what lets this read the
  /// closure and await it with nothing watching the provider, which is exactly
  /// what downloads_screen.dart does. An earlier revision of this helper held a
  /// live subscription instead, which is why the provider losing its Ref at the
  /// first await went unnoticed until riverpod 3.3.2 (#744).
  Future<void> saveSettings(
    ProviderContainer container,
    DownloadSettings settings,
  ) async {
    await container.read(updateDownloadSettingsProvider)(settings);
    await container.read(downloadSettingsProvider.future);
  }

  test(
    'saving download settings does not tear down the download service',
    () async {
      final container = makeContainer();

      final before = await container.read(downloadManagerProvider.future);

      // This is what the storage settings sheet does on save. It invalidates
      // downloadSettingsProvider, which used to rebuild downloadManagerProvider
      // and dispose the service, cancelling every download in flight.
      await saveSettings(
        container,
        const DownloadSettings(
          maxConcurrentDownloads: 4,
          autoStartQueued: false,
        ),
      );

      final after = await container.read(downloadManagerProvider.future);

      expect(
        identical(before, after),
        isTrue,
        reason: 'the service instance must survive a settings change',
      );
    },
  );

  // The app shell asks for the service at startup, so the app can be torn down
  // while it is still being set up. The error would surface in the zone, not
  // on the future, and fail whatever runs then.
  for (final late in ['database', 'download settings', 'storage settings']) {
    test('disposing while the $late load is quiet', () async {
      final gate = Completer<void>();
      Future<T> load<T>(String name, T value) async {
        if (name == late) await gate.future;
        return value;
      }

      final errors = <Object>[];
      await runZonedGuarded(() async {
        final container = ProviderContainer(
          overrides: [
            downloadDatabaseProvider.overrideWith(
              (ref) => load('database', database),
            ),
            downloadSettingsProvider.overrideWith(
              (ref) => load('download settings', const DownloadSettings()),
            ),
            storageSettingsProvider.overrideWith(
              (ref) => load('storage settings', const StorageSettings()),
            ),
          ],
        );
        // What the app shell listens to.
        container.listen(storageCleanupsProvider, (_, _) {});
        await pumpEventQueue();
        container.dispose();
        gate.complete();
        await pumpEventQueue();
      }, (error, _) => errors.add(error));
      expect(errors, isEmpty);
    });
  }

  test('disposing while the real database opens is quiet', () async {
    // Only asked the first time an isolate sets Hive up, so nothing here may
    // wait for it: CI runs every file in one isolate.
    const channel = MethodChannel('plugins.flutter.io/path_provider');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (_) async => hiveDir.path);
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

    final errors = <Object>[];
    await runZonedGuarded(() async {
      final container = ProviderContainer();
      // What the app shell listens to.
      container.listen(storageCleanupsProvider, (_, _) {});
      // Lets it ask for the database, whose boxes take real file work to open.
      await Future<void>.value();
      expect(Hive.isBoxOpen('downloaded_media'), isFalse);
      container.dispose();
      for (var i = 0; i < 100 && !Hive.isBoxOpen('downloaded_media'); i++) {
        await Future<void>.delayed(const Duration(milliseconds: 20));
      }
      await pumpEventQueue();
    }, (error, _) => errors.add(error));
    expect(errors, isEmpty);
    // It got as far as the guard, not stopped by an earlier failure.
    expect(Hive.isBoxOpen('downloaded_media'), isTrue);
  });

  test('the downloaded state of an item follows the database', () async {
    final container = makeContainer();
    final item = testMydiaRef(ItemKind.movie, 'm1');
    final downloaded = container.listen(
      isItemDownloadedProvider(item),
      (_, _) {},
    );
    final record = container.listen(downloadedItemProvider(item), (_, _) {});
    expect(
      await container.read(isItemDownloadedProvider(item).future),
      isFalse,
    );
    await pumpEventQueue();

    await database.saveMedia(
      DownloadedMedia(
        id: 'd1',
        mediaId: 'm1',
        sourceId: item.sourceId.value,
        title: 'Quill Harbor',
        quality: '720p',
        filePath: '/x.mp4',
        fileSize: 1,
        mediaType: 'movie',
        downloadedAt: DateTime(2026),
      ),
    );
    await pumpEventQueue();
    expect(downloaded.read().value, isTrue);
    expect(record.read().value?.id, 'd1');

    await database.deleteMedia('d1');
    await pumpEventQueue();
    expect(downloaded.read().value, isFalse);
    expect(record.read().value, isNull);
  });

  test('a settings change still reaches the service', () async {
    final container = makeContainer();

    final service = await container.read(downloadManagerProvider.future);

    // One slot, so a second task has to queue.
    await saveSettings(
      container,
      const DownloadSettings(maxConcurrentDownloads: 1, autoStartQueued: true),
    );
    // ref.listen fires on the next microtask.
    await Future<void>.delayed(const Duration(milliseconds: 50));

    await database.saveTask(
      DownloadTask(
        id: 'occupying',
        mediaId: 'm0',
        title: 'Occupying',
        quality: '1080p',
        status: 'downloading',
        downloadUrl: 'https://test.invalid/0.mp4',
        sourceId: testMydiaSourceId.value,
        createdAt: DateTime(2026, 1, 1),
      ),
    );

    final queued = await service.start(
      DownloadRequest(
        ref: testMydiaRef(ItemKind.movie, 'm1'),
        optionId: '1080p',
        metadata: const DownloadMetadata(
          title: 'Second',
          mediaType: MediaType.movie,
        ),
      ),
    );

    expect(
      database.getTask(queued.id)!.status,
      'queued',
      reason: 'the new limit of 1 must have reached the service',
    );
  });

  group('a task whose source has no MediaSource right now', () {
    final seededAt = DateTime(2020);

    /// Seeds an interrupted Plex task, builds the manager over [records] (its
    /// sweep resolves the task at once) and returns the task once it has run.
    Future<DownloadTask> sweep(
      Future<SourceSnapshot> Function() records, {
      SourceId source = fakeSourceId,
      bool loaded = true,
    }) async {
      await database.saveTask(
        DownloadTask(
          id: 'hidden-dl',
          mediaId: '42',
          title: 'Quill Harbor',
          quality: 'original',
          status: 'interrupted',
          sourceId: source.value,
          // Recent, or the startup cleanup deletes it once it has failed.
          createdAt: DateTime.now(),
          lastProgressAt: seededAt,
        ),
      );
      final container = ProviderContainer(
        overrides: [
          downloadDatabaseProvider.overrideWith((ref) async => database),
          sourceRecordsProvider.overrideWith(() => _Records(records)),
          // Hidden while the app is locked: no source is built.
          mediaSourceProvider(source).overrideWithValue(null),
        ],
      );
      addTearDown(container.dispose);
      // The app has the records loaded long before a sweep matters.
      if (loaded) await container.read(sourceRecordsProvider.future);
      await container.read(downloadManagerProvider.future);

      final deadline = DateTime.now().add(const Duration(seconds: 5));
      while (DateTime.now().isBefore(deadline)) {
        final task = database.getTask('hidden-dl')!;
        if (task.status == 'failed' || task.lastProgressAt != seededAt) {
          // Let a park finish writing.
          await Future<void>.delayed(const Duration(milliseconds: 100));
          break;
        }
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      return database.getTask('hidden-dl')!;
    }

    test('is parked while its account is still stored', () async {
      final task = await sweep(
        () async => SourceSnapshot(accounts: [plexRecord()]),
      );
      expect(task.status, 'interrupted');
      expect(task.recoveryAttempts, 0);
    });

    test('is parked while the stored sources have not loaded', () async {
      final never = Completer<SourceSnapshot>();
      final task = await sweep(() => never.future, loaded: false);
      expect(task.status, 'interrupted');
    });

    test('fails for good once its account is gone', () async {
      final task = await sweep(() async => SourceSnapshot.empty);
      expect(task.status, 'failed', reason: '${task.error}');
    });
  });
}

class _Records extends SourceRecordsNotifier {
  _Records(this._load);
  final Future<SourceSnapshot> Function() _load;

  @override
  Future<SourceSnapshot> build() => _load();
}
