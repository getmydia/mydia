import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/downloads/device_space.dart';
import 'package:player/core/downloads/download_service.dart';
import 'package:player/core/downloads/storage_policy.dart';
import 'package:player/core/sources/source.dart' show SourceId;
import 'package:player/domain/models/download.dart';
import 'package:player/domain/models/download_failure.dart';
import 'package:player/domain/models/download_plan.dart';
import 'package:player/domain/models/download_request.dart';
import 'package:player/domain/models/storage_settings.dart';
import 'package:player/domain/sources/item.dart';

import '../../test_utils/mydia_test_source.dart';
import 'download_test_harness.dart';

ItemRef _ref(String id) => testMydiaRef(ItemKind.movie, id);

DownloadRequest _request(String id, {int? size}) => DownloadRequest(
  ref: _ref(id),
  optionId: '720p',
  expectedBytes: size,
  metadata: DownloadMetadata(title: id, mediaType: MediaType.movie),
);

void main() {
  late DownloadHarness harness;
  int? free;

  Future<void> make({int body = 100}) async {
    harness = await makeHarness(body: Uint8List(body), freeSpace: () => free);
  }

  setUp(() async {
    free = null;
    await make();
  });
  tearDown(() async => harness.dispose());

  DownloadService service() => harness.service;

  void limit(int? bytes, {bool cleanup = false, String policy = 'byDate'}) =>
      service().applyStorageSettings(
        StorageSettings(
          maxStorageBytes: bytes,
          autoCleanupEnabled: cleanup,
          cleanupPolicyValue: policy,
        ),
      );

  Future<void> have(
    String id, {
    int size = 100,
    bool watched = false,
    int day = 1,
    int? playedDay,
    String? syncKey,
    String copy = '',
  }) async {
    final path = '${harness.downloadDir.path}/$id$copy.mp4';
    await File(path).writeAsBytes(Uint8List(size));
    await harness.database.saveMedia(
      DownloadedMedia(
        id: 'media-$id$copy',
        mediaId: id,
        title: id,
        quality: '720p',
        filePath: path,
        fileSize: size,
        downloadedAt: DateTime(2026, 1, day),
        sourceId: _ref(id).sourceId.value,
        watched: watched,
        lastPlayedAt: playedDay == null ? null : DateTime(2026, 2, playedDay),
        syncKeys: syncKey == null ? null : [syncKey],
      ),
    );
  }

  Set<String> kept() =>
      harness.database.getAllMedia().map((m) => m.mediaId).toSet();

  Future<void> settle() =>
      Future<void>.delayed(const Duration(milliseconds: 100));

  void expectWaiting(String id, DownloadFailureCode code) {
    final task = harness.database.getTask(id)!;
    expect(task.status, 'queued');
    expect(task.failure?.code, code);
    expect(task.isWaitingForStorage, isTrue);
  }

  group('the storage limit', () {
    test('holds back a download that would go over it', () async {
      await have('old');
      limit(150);
      final task = await service().start(_request('new', size: 100));
      await settle();

      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(harness.adapter.requests, isEmpty);
      expect((await service().storageUsage()).waitingCount, 1);
    });

    test('shows no activity of a source that is not listed', () async {
      await have('old');
      limit(150);
      await service().start(_request('new', size: 100));
      await settle();
      var usage = await service().storageUsage();
      expect((usage.waitingCount, usage.queuedBytes), (1, 100));

      service().setListedSources((_) => false);
      usage = await service().storageUsage();
      expect((usage.waitingCount, usage.queuedBytes), (0, 0));
      expect(usage.usedBytes, 100);
    });

    test('lets it go on once space is freed', () async {
      await have('old');
      limit(150);
      final task = await service().start(_request('new', size: 100));
      await service().deleteDownload(_ref('old'));

      await harness.waitForStatus(task.id, 'completed');
      expect(harness.database.getTask(task.id)!.error, isNull);
    });

    test('lets it go on once the limit is raised', () async {
      await have('old');
      limit(150);
      final task = await service().start(_request('new', size: 100));
      limit(200);
      await harness.waitForStatus(task.id, 'completed');
    });

    test('counts downloads that are still running', () async {
      harness.resolver.gate = Completer<void>();
      limit(150);
      final first = await service().start(_request('a', size: 100));
      final second = await service().start(_request('b', size: 100));

      expect(first.status, 'downloading');
      expectWaiting(second.id, DownloadFailureCode.storageLimit);
      harness.resolver.gate!.complete();
    });

    test('does not admit two at once started together', () async {
      harness.resolver.gate = Completer<void>();
      limit(150);
      final tasks = await Future.wait([
        service().start(_request('a', size: 100)),
        service().start(_request('b', size: 100)),
      ]);
      expect(tasks.map((t) => t.status), ['downloading', 'queued']);
      harness.resolver.gate!.complete();
    });

    test('lets a smaller download pass one that does not fit', () async {
      await have('old');
      limit(200);
      final big = await service().start(_request('big', size: 150));
      final small = await service().start(_request('small', size: 100));
      await harness.waitForStatus(small.id, 'completed');
      expectWaiting(big.id, DownloadFailureCode.storageLimit);
    });

    test('says when a file can never fit, and cleans nothing for it', () async {
      await have('seen', watched: true);
      limit(150, cleanup: true);
      final task = await service().start(_request('huge', size: 500));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageTooLarge);
      expect(kept(), {'seen'});
    });

    test('stops one whose size was unknown when it started', () async {
      await have('old');
      limit(150);
      final task = await service().start(_request('new'));
      expect(task.status, 'downloading');
      await harness.waitForStatus(task.id, 'queued');
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(harness.adapter.requests, hasLength(1));

      limit(null);
      await harness.waitForStatus(task.id, 'completed');
      expect(harness.database.getMediaFor(_ref('new'))!.fileSize, 100);
    });

    test('applies to a paused download that is resumed', () async {
      harness.resolver.gate = Completer<void>();
      final task = await service().start(_request('new', size: 100));
      await service().pauseDownload(task.id);
      await have('old');
      limit(150);
      await settle();
      await service().resumeDownload(task.id);
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      harness.resolver.gate!.complete();
    });

    test('counts what an unfinished download has on disk', () async {
      await harness.database.saveTask(
        DownloadTask(
          id: 'half',
          mediaId: 'half',
          title: 'half',
          quality: '720p',
          status: 'paused',
          fileSize: 100,
          downloadedBytes: 40,
          createdAt: DateTime(2026),
        ),
      );
      final usage = await service().storageUsage();
      expect(usage.usedBytes, 40);
      expect(usage.queuedBytes, 60);
    });
  });

  group('auto cleanup', () {
    test('off, deletes nothing', () async {
      await have('seen', watched: true);
      limit(150);
      final task = await service().start(_request('new', size: 100));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(kept(), {'seen'});
    });

    test('deletes watched downloads, oldest first, only as needed', () async {
      await have('seen2', watched: true, day: 2, playedDay: 1);
      await have('seen1', watched: true, day: 1, playedDay: 2);
      await have('unseen', day: 1);
      limit(300, cleanup: true);
      final events = <StorageCleanup>[];
      final sub = service().cleanups.listen(events.add);
      final task = await service().start(_request('new', size: 100));
      await harness.waitForStatus(task.id, 'completed');

      expect(kept(), {'seen2', 'unseen', 'new'});
      expect(
        File('${harness.downloadDir.path}/seen1.mp4').existsSync(),
        isFalse,
      );
      expect(events, [(count: 1, bytes: 100)]);
      await sub.cancel();
    });

    test('goes by last played under the other policy', () async {
      await have('seen2', watched: true, day: 2, playedDay: 1);
      await have('seen1', watched: true, day: 1, playedDay: 2);
      limit(200, cleanup: true, policy: 'lru');
      final task = await service().start(_request('new', size: 100));
      await harness.waitForStatus(task.id, 'completed');
      expect(kept(), {'seen1', 'new'});
    });

    test('never deletes an unwatched download', () async {
      await have('unseen');
      limit(150, cleanup: true);
      final task = await service().start(_request('new', size: 100));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(kept(), {'unseen'});
    });

    test('deletes nothing when that would still not be enough', () async {
      await have('seen', size: 10, watched: true);
      await have('unseen');
      limit(150, cleanup: true);
      final task = await service().start(_request('new', size: 100));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(kept(), {'seen', 'unseen'});
    });

    test('keeps a synced collection while it is synced', () async {
      await have('synced', watched: true, syncKey: 'k');
      var active = true;
      service().setSyncedCollections((key) => key == 'k' && active);
      limit(150, cleanup: true);
      final task = await service().start(_request('new', size: 100));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);

      active = false;
      await service().resumeDownload(task.id);
      await harness.waitForStatus(task.id, 'completed');
      expect(kept(), {'new'});
    });

    test('waits for a download that is playing', () async {
      await have('playing');
      limit(150, cleanup: true);
      service().beginPlayback(_ref('playing'));
      await service().markWatched(_ref('playing'));
      final task = await service().start(_request('new', size: 100));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(kept(), {'playing'});

      service().endPlayback(_ref('playing'));
      await harness.waitForStatus(task.id, 'completed');
      expect(kept(), {'new'});
    });

    test('opening a watched download again keeps it', () async {
      await have('seen', watched: true);
      service().beginPlayback(_ref('seen'));
      expect(harness.database.getMediaFor(_ref('seen'))!.watched, isTrue);
      await service().markOpened(_ref('seen'));
      service().endPlayback(_ref('seen'));
      final media = harness.database.getMediaFor(_ref('seen'))!;
      expect(media.watched, isFalse);
      expect(media.lastPlayedAt, harness.clock.now);
    });

    test('trims to a limit that was lowered', () async {
      await have('seen1', watched: true, day: 1);
      await have('seen2', watched: true, day: 2);
      await have('unseen');
      limit(200, cleanup: true);
      await settle();
      expect(kept(), {'seen2', 'unseen'});
    });

    test(
      'keeps an item two collections share while either is synced',
      () async {
        await have('shared', watched: true);
        await service().keepForCollection(_ref('shared'), 'a');
        await service().keepForCollection(_ref('shared'), 'b');
        final active = {'a', 'b'};
        service().setSyncedCollections(active.contains);
        active.remove('b');
        expect(await service().removeWatchedDownloads(), (count: 0, bytes: 0));
        active.remove('a');
        expect(await service().removeWatchedDownloads(), (
          count: 1,
          bytes: 100,
        ));
      },
    );

    test('a collection that claims a running download keeps it', () async {
      harness.resolver.gate = Completer<void>();
      final task = await service().start(_request('new', size: 100));
      await service().keepForCollection(_ref('new'), 'k');
      harness.resolver.gate!.complete();
      await harness.waitForStatus(task.id, 'completed');
      expect(harness.database.getMediaFor(_ref('new'))!.syncKeys, ['k']);
      expect(harness.database.getTask(task.id)!.syncKeys, ['k']);
    });

    test('looks again before each deletion', () async {
      for (final id in ['a', 'synced', 'reopened', 'held']) {
        await have(id, watched: true);
      }
      // All four were chosen; the other three change once the first is gone.
      final changes = harness.database.watchMedia().first.then((_) {
        final synced = service().keepForCollection(_ref('synced'), 'k');
        service().beginPlayback(_ref('reopened'));
        final opened = service().markOpened(_ref('reopened'));
        service().endPlayback(_ref('reopened'));
        service().beginPlayback(_ref('held'));
        return Future.wait([synced, opened]);
      });
      expect(await service().removeWatchedDownloads(), (count: 1, bytes: 100));
      await changes;
      expect(kept(), {'synced', 'reopened', 'held'});
    });

    test('looks again before each copy of a download', () async {
      await have('twice', watched: true);
      await have('twice', watched: true, copy: '-2');
      final changes = harness.database.watchMedia().first.then(
        (_) => service().keepForCollection(_ref('twice'), 'k'),
      );
      expect(await service().removeWatchedDownloads(), (count: 1, bytes: 100));
      await changes;
      final left = harness.database.getAllMedia().single;
      expect(File(left.filePath).existsSync(), isTrue);
    });

    test('claiming a download leaves a pause made meanwhile alone', () async {
      for (final id in ['one', 'two']) {
        await harness.database.saveTask(
          DownloadTask(
            id: id,
            mediaId: 'twice',
            title: 'twice',
            quality: '720p',
            status: 'queued',
            sourceId: _ref('twice').sourceId.value,
            createdAt: DateTime(2026),
          ),
        );
      }
      final paused = harness.database.watchTasks().first.then((_) async {
        for (final id in ['one', 'two']) {
          final task = harness.database.getTask(id)!;
          if (task.syncKeys != null) continue;
          await harness.database.saveTask(task.copyWith(status: 'paused'));
        }
      });
      await service().keepForCollection(_ref('twice'), 'k');
      await paused;
      final tasks = harness.database.getAllTasks();
      expect(tasks.map((t) => t.status), unorderedEquals(['queued', 'paused']));
      expect(tasks.every((t) => t.syncKeys!.contains('k')), isTrue);
    });

    test('nothing finds a download whose file is being deleted', () async {
      await have('seen', watched: true);
      final found = harness.database.watchMedia().first.then(
        (_) => (
          service().getDownloaded(_ref('seen')),
          File('${harness.downloadDir.path}/seen.mp4').existsSync(),
        ),
      );
      await service().removeWatchedDownloads();
      expect(await found, (null, true));
    });

    test('stops once the download it makes room for is cancelled', () async {
      for (final id in ['a', 'b', 'c']) {
        await have(id, watched: true);
      }
      await have('old');
      limit(400);
      final task = await service().start(_request('new', size: 300));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      final cancelled = harness.database.watchMedia().first.then(
        (_) => service().cancelDownload(task.id),
      );
      limit(400, cleanup: true);
      await cancelled;
      await settle();
      expect(kept(), hasLength(3));
    });

    test('stops once it is turned off', () async {
      for (final id in ['a', 'b', 'c']) {
        await have(id, watched: true);
      }
      final turnedOff = harness.database.watchMedia().first.then(
        (_) => limit(100),
      );
      limit(100, cleanup: true);
      await turnedOff;
      await settle();
      // The one already being deleted goes, no other.
      expect(kept(), hasLength(2));
    });

    test('stops once the limit is raised', () async {
      for (final id in ['a', 'b', 'c']) {
        await have(id, watched: true);
      }
      final raised = harness.database.watchMedia().first.then(
        (_) => limit(1000, cleanup: true),
      );
      limit(50, cleanup: true);
      await raised;
      await settle();
      expect(kept(), hasLength(2));
    });

    test('stops once the waiting download fits', () async {
      for (final id in ['a', 'b', 'c']) {
        await have(id, watched: true);
      }
      limit(400, cleanup: true);
      final raised = harness.database.watchMedia().first.then(
        (_) => limit(1000, cleanup: true),
      );
      final task = await service().start(_request('new', size: 400));
      await raised;
      await harness.waitForStatus(task.id, 'completed');
      expect(kept(), hasLength(3));
    });

    test('deletes nothing for a download that is not listed', () async {
      await have('seen', watched: true);
      const hidden = SourceId('hidden');
      service().setListedSources((source) => source != hidden);
      limit(150, cleanup: true);
      final task = await service().start(
        const DownloadRequest(
          ref: ItemRef(
            sourceId: hidden,
            kind: ItemKind.movie,
            externalId: 'new',
          ),
          optionId: '720p',
          expectedBytes: 100,
          metadata: DownloadMetadata(title: 'new', mediaType: MediaType.movie),
        ),
      );
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(kept(), {'seen'});
    });

    test('a file that cannot be deleted keeps a new collection', () async {
      await have('stuck', watched: true);
      final path = '${harness.downloadDir.path}/stuck.mp4';
      await harness.database.saveMedia(
        harness.database
            .getMediaFor(_ref('stuck'))!
            .copyWith(filePath: '/proc/version'),
      );
      addTearDown(() => File(path).delete());
      final claimed = harness.database.watchMedia().first.then(
        (_) => service().keepForCollection(_ref('stuck'), 'c1'),
      );
      await service().removeWatchedDownloads();
      await claimed;
      expect(harness.database.getMediaFor(_ref('stuck'))!.syncKeys, ['c1']);
    }, skip: Platform.isLinux ? false : 'needs /proc');

    test(
      'a file that cannot be deleted does not outlive its account',
      () async {
        await have('stuck', watched: true);
        final path = '${harness.downloadDir.path}/stuck.mp4';
        await harness.database.saveMedia(
          harness.database
              .getMediaFor(_ref('stuck'))!
              .copyWith(filePath: '/proc/version'),
        );
        addTearDown(() => File(path).delete());
        final account = _ref('stuck').sourceId.value.split(':').first;
        final gone = harness.database.watchMedia().first.then(
          (_) => service().deleteAccountDownloads(account),
        );
        await service().removeWatchedDownloads();
        await gone;
        expect(kept(), isEmpty);
      },
      skip: Platform.isLinux ? false : 'needs /proc',
    );

    test('leaves downloads of a source that is not listed', () async {
      await have('hidden', watched: true);
      service().setListedSources((_) => false);
      expect((await service().storageUsage()).watchedBytes, 0);
      expect(await service().removeWatchedDownloads(), (count: 0, bytes: 0));
      expect(kept(), {'hidden'});
    });

    test('a file that cannot be deleted stays listed and counted', () async {
      await have('stuck', watched: true);
      await have('seen', watched: true);
      final path = '${harness.downloadDir.path}/stuck.mp4';
      // A file nobody can delete, whoever runs the test.
      await harness.database.saveMedia(
        harness.database
            .getMediaFor(_ref('stuck'))!
            .copyWith(filePath: '/proc/version'),
      );
      addTearDown(() => File(path).delete());
      expect(await service().removeWatchedDownloads(), (count: 1, bytes: 100));
      expect(kept(), {'stuck'});
      expect((await service().storageUsage()).usedBytes, 100);
    }, skip: Platform.isLinux ? false : 'needs /proc');

    test('needs enough for the limit and the device before deleting', () async {
      await have('seen', watched: true);
      limit(200, cleanup: true);
      free = deviceReserveBytes - 1000;
      final task = await service().start(_request('new', size: 150));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.storageLimit);
      expect(kept(), {'seen'});
    });

    test('removing watched downloads by hand leaves the rest', () async {
      await have('seen', watched: true);
      await have('unseen');
      expect((await service().storageUsage()).watchedBytes, 100);
      expect(await service().removeWatchedDownloads(), (count: 1, bytes: 100));
      expect(kept(), {'unseen'});
    });
  });

  test('an item downloaded again while it is deleted keeps its task', () async {
    await have('a');
    harness.resolver.gate = Completer<void>();
    final again = harness.database.watchMedia().first.then(
      (_) => service().start(_request('a', size: 100)),
    );
    await service().deleteDownload(_ref('a'));
    final task = await again;
    await settle();
    expect(harness.database.getTask(task.id)?.status, 'downloading');
    harness.resolver.gate!.complete();
    await harness.waitForStatus(task.id, 'completed');
  });

  test('a finishing download is never counted twice', () async {
    final seen = <int>[];
    void note(_) {
      var used = 0;
      for (final m in harness.database.getAllMedia()) {
        used += m.fileSize;
      }
      for (final t in harness.database.getAllTasks()) {
        if (t.status != 'completed') used += t.downloadedBytes ?? 0;
      }
      seen.add(used);
    }

    final subs = [
      harness.database.watchMedia().listen(note),
      harness.database.watchTasks().listen(note),
    ];
    final task = await service().start(_request('new', size: 100));
    await harness.waitForStatus(task.id, 'completed');
    await settle();
    expect(seen, isNotEmpty);
    expect(seen.every((used) => used <= 100), isTrue, reason: '$seen');
    for (final sub in subs) {
      await sub.cancel();
    }
  });

  test('recovery leaves a download paused while it waited its turn', () async {
    await harness.database.saveTask(
      DownloadTask(
        id: 'orphan',
        mediaId: 'orphan',
        title: 'orphan',
        quality: '720p',
        status: 'interrupted',
        fileSize: 100,
        createdAt: DateTime(2026),
      ),
    );
    for (var i = 0; i < 40; i++) {
      await have('seen$i', watched: true);
    }
    // Holds the lock for long enough that the sweep has picked the task and
    // waits.
    final removal = service().removeWatchedDownloads();
    final sweep = service().recoverStuckDownloads();
    await harness.database.watchMedia().skip(5).first;
    await service().pauseDownload('orphan');
    await Future.wait([removal, sweep]);
    await settle();
    expect(harness.database.getTask('orphan')!.status, 'paused');
  });

  group('the device', () {
    test('holds a download it has no room for, until it has', () async {
      free = deviceReserveBytes + 50;
      final task = await service().start(_request('new', size: 100));
      await settle();
      expectWaiting(task.id, DownloadFailureCode.deviceFull);

      free = deviceReserveBytes + 100;
      // The sweep that runs when the app resumes.
      await service().recoverStuckDownloads();
      await harness.waitForStatus(task.id, 'completed');
    });

    test('a write to a full disk pauses the download and says why', () async {
      final path = '${harness.downloadDir.path}/full.mp4';
      await Link(path).create('/dev/full');
      await harness.database.saveTask(
        DownloadTask(
          id: 'full',
          mediaId: 'full',
          title: 'full',
          quality: '720p',
          status: 'paused',
          filePath: path,
          createdAt: DateTime(2026),
        ),
      );
      harness.resolver.plan = (_) =>
          const DirectFile(url: testFileUrl, extension: 'mp4');
      await service().resumeDownload('full');
      await settle();
      final task = harness.database.getTask('full')!;
      expect(task.status, 'paused');
      expect(task.failure?.code, DownloadFailureCode.deviceFull);
      expect(harness.adapter.requests, hasLength(1));
    }, skip: Platform.isLinux ? false : 'needs /dev/full');

    test('free space matches what df reports', () async {
      final dir = harness.downloadDir.path;
      final df = await Process.run('df', ['-B1', '--output=avail', dir]);
      final expected = int.parse('${df.stdout}'.trim().split('\n').last);
      final actual = deviceFreeBytes(dir)!;
      expect((actual - expected).abs(), lessThan(1 << 30));
      expect(deviceFreeBytes('$dir/missing'), isNull);
    }, skip: Platform.isLinux ? false : 'needs GNU df');
  });

  test('the switch that never worked does not turn cleanup on', () {
    expect(StorageSettings.defaultSettings.autoCleanupEnabled, isFalse);
  });
}
