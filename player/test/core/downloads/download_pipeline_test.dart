import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:dio/dio.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:player/core/sources/source.dart';
import 'package:player/domain/models/download.dart';
import 'package:player/domain/models/download_failure.dart';
import 'package:player/domain/models/download_option.dart';
import 'package:player/domain/models/download_plan.dart';
import 'package:player/domain/models/download_request.dart';
import 'package:player/domain/sources/item.dart';
import 'package:player/domain/sources/source_error.dart';

import 'download_test_harness.dart';
import '../../test_utils/mydia_test_source.dart';

const _plex = ItemRef(
  sourceId: SourceId('acc1:owner:aa11'),
  kind: ItemKind.movie,
  externalId: '42',
);

DownloadRequest _request([ItemRef ref = _plex]) => DownloadRequest(
  ref: ref,
  optionId: 'original',
  metadata: const DownloadMetadata(
    title: 'Quill Harbor',
    mediaType: MediaType.movie,
  ),
);

void main() {
  final body = Uint8List.fromList(List.generate(64, (i) => i));

  test(
    'a direct plan downloads with its headers and the source on the record',
    () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      h.resolver.plan = (_) => const DirectFile(
        url: testFileUrl,
        headers: {'X-Plex-Token': 'secret'},
        extension: 'mkv',
      );

      final task = await h.service.start(_request());
      await h.waitForStatus(task.id, 'completed');

      final media = h.service.getDownloaded(_plex)!;
      expect(media.filePath, endsWith('.mkv'));
      expect(media.source, _plex.sourceId);
      expect(h.adapter.requests.last.headers['X-Plex-Token'], 'secret');
      expect(h.adapter.requests.last.uri.toString(), isNot(contains('secret')));
    },
  );

  test('a restart resolves the plan again', () async {
    final h = await makeHarness(body: body);
    addTearDown(h.dispose);
    h.adapter.failWith = DioException(
      requestOptions: RequestOptions(),
      type: DioExceptionType.connectionError,
    );
    final task = await h.service.start(_request());
    await h.waitForStatus(task.id, 'interrupted');
    expect(h.resolver.calls, 1);

    h.adapter.failWith = null;
    await h.service.restartDownload(task.id);
    await h.waitForStatus(task.id, 'completed');
    expect(h.resolver.calls, 2);
  });

  test('an unreachable source parks the task as interrupted', () async {
    final h = await makeHarness(body: body);
    addTearDown(h.dispose);
    h.resolver.error = const SourceException.unreachable();
    final task = await h.service.start(_request());
    await h.waitForStatus(task.id, 'interrupted');
  });

  test('a missing item fails for good', () async {
    final h = await makeHarness(body: body);
    addTearDown(h.dispose);
    h.resolver.error = const SourceException.notFound();
    final task = await h.service.start(_request());
    await h.waitForStatus(task.id, 'failed');
    final stored = h.database.getTask(task.id)!;
    expect(stored.failure?.code, DownloadFailureCode.source);
    expect(stored.failure?.sourceKind, SourceErrorKind.notFound);
    expect(stored.recoveryAttempts, greaterThanOrEqualTo(3));
  });

  test('a 401 re-resolves once, then fails as signed out', () async {
    final h = await makeHarness(body: body);
    addTearDown(h.dispose);
    h.adapter.failWith = DioException(
      requestOptions: RequestOptions(),
      type: DioExceptionType.badResponse,
      response: Response(requestOptions: RequestOptions(), statusCode: 401),
    );
    final task = await h.service.start(_request());
    await h.waitForStatus(task.id, 'failed');
    expect(h.resolver.calls, 2);
    expect(
      h.database.getTask(task.id)!.failure?.code,
      DownloadFailureCode.signInExpired,
    );
  });

  test('nothing recovers until a resolver is installed', () async {
    final h = await makeHarness(body: body, attachResolver: false);
    addTearDown(h.dispose);
    await h.database.saveTask(
      DownloadTask(
        id: 'orphan',
        mediaId: 'm1',
        title: 'Orphan',
        quality: '1080p',
        status: 'downloading',
        createdAt: DateTime(2026, 1, 1),
      ),
    );

    await h.service.recoverStuckDownloads();
    expect(h.database.getTask('orphan')!.status, 'downloading');
    expect(h.database.getTask('orphan')!.recoveryAttempts, 0);

    h.service.setPlanResolver(h.resolver.call);
    await h.waitForStatus('orphan', 'completed');
  });

  Future<void> settle() =>
      Future<void>.delayed(const Duration(milliseconds: 150));

  group('a claimer wins over a loop that is still resolving', () {
    test('pause during a slow resolve stays paused', () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      final gate = h.resolver.gate = Completer<void>();
      final task = await h.service.start(_request());
      await settle();
      expect(h.resolver.calls, 1);

      await h.service.pauseDownload(task.id);
      gate.complete();
      await settle();

      expect(h.database.getTask(task.id)!.status, 'paused');
      expect(h.adapter.requests, isEmpty);
    });

    test('cancel during a slow resolve stays cancelled', () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      final gate = h.resolver.gate = Completer<void>();
      final task = await h.service.start(_request());
      await settle();

      await h.service.cancelDownload(task.id);
      gate.complete();
      await settle();

      expect(h.database.getTask(task.id)!.status, 'cancelled');
      expect(h.adapter.requests, isEmpty);
    });

    test('pause during the transient-retry backoff stays paused', () async {
      final h = await makeHarness(
        body: body,
        jobStatus: const DownloadJobStatus(
          jobId: 'job-1',
          status: DownloadJobStatusType.transcoding,
          progress: 0.2,
          currentFileSize: 4,
        ),
      );
      addTearDown(h.dispose);
      h.adapter.failWith = DioException(
        requestOptions: RequestOptions(),
        type: DioExceptionType.connectionError,
      );
      final jobPlan = h.resolver.plan;
      h.resolver.plan = (task) => jobPlan(task.copyWith(isProgressive: true));
      final task = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, '7')),
      );
      while (h.adapter.requests.isEmpty) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }

      await h.service.pauseDownload(task.id);
      // Past the first backoff (2s) and the failure it would have recorded.
      await Future<void>.delayed(const Duration(seconds: 3));

      expect(h.database.getTask(task.id)!.status, 'paused');
    });
  });

  test(
    'a gated resolver holds a limit of one to one running download',
    () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      h.service.applySettings(
        maxConcurrentDownloads: 1,
        autoStartQueued: false,
      );
      for (var i = 0; i < 3; i++) {
        await h.database.saveTask(
          DownloadTask(
            id: 'q$i',
            mediaId: 'm$i',
            title: 'Queued $i',
            quality: '1080p',
            status: 'queued',
            createdAt: DateTime(2026, 1, 1).add(Duration(minutes: i)),
          ),
        );
      }
      final gate = h.resolver.gate = Completer<void>();
      h.service.applySettings(maxConcurrentDownloads: 1, autoStartQueued: true);
      await settle();

      final running = h.database.getAllTasks().where(
        (t) => t.status == 'downloading' || t.status == 'transcoding',
      );
      expect(running.length, 1);
      expect(h.resolver.calls, 1);

      gate.complete();
      for (var i = 0; i < 3; i++) {
        await h.waitForStatus('q$i', 'completed');
      }
    },
  );

  test('a queue-claimed task is not stalled while it resolves', () async {
    final h = await makeHarness(body: body);
    addTearDown(h.dispose);
    h.service.applySettings(maxConcurrentDownloads: 1, autoStartQueued: false);
    await h.database.saveTask(
      DownloadTask(
        id: 'old',
        mediaId: 'm1',
        title: 'Old',
        quality: '1080p',
        status: 'queued',
        lastProgressAt: h.clock.now.subtract(const Duration(minutes: 10)),
        createdAt: DateTime(2026, 1, 1),
      ),
    );
    final gate = h.resolver.gate = Completer<void>();
    h.service.applySettings(maxConcurrentDownloads: 1, autoStartQueued: true);
    await settle();
    expect(h.database.getTask('old')!.status, 'downloading');

    h.clock.advance(const Duration(seconds: 30));
    await h.service.checkForStalls();
    expect(h.database.getTask('old')!.status, 'downloading');

    gate.complete();
    await h.waitForStatus('old', 'completed');
  });

  test('pausing a finished task leaves it alone', () async {
    final h = await makeHarness(body: body);
    addTearDown(h.dispose);
    final task = await h.service.start(_request());
    await h.waitForStatus(task.id, 'completed');

    await h.service.pauseDownload(task.id);

    expect(h.database.getTask(task.id)!.status, 'completed');
  });

  test(
    'a connection dropped with bytes on disk is parked for a ranged resume',
    () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      final partial = '${h.downloadDir.path}/partial.mp4';
      await File(partial).writeAsBytes(Uint8List.fromList([0, 1, 2, 3]));
      await h.database.saveTask(
        DownloadTask(
          id: 'drop',
          mediaId: 'm1',
          title: 'Drop',
          quality: '1080p',
          status: 'paused',
          filePath: partial,
          createdAt: DateTime(2026, 1, 1),
        ),
      );
      h.adapter.failWith = DioException(
        requestOptions: RequestOptions(),
        type: DioExceptionType.connectionError,
      );

      await h.service.resumeDownload('drop');
      await h.waitForStatus('drop', 'interrupted');

      expect(await File(partial).length(), 4);
    },
  );

  test('a job plan prepares, polls and fetches the job file', () async {
    final h = await makeHarness(body: body);
    addTearDown(h.dispose);
    // The default plan only takes the job path for tasks marked as transcodes.
    final jobPlan = h.resolver.plan;
    h.resolver.plan = (task) => jobPlan(task.copyWith(isProgressive: true));
    final task = await h.service.start(
      _request(testMydiaRef(ItemKind.movie, '7')),
    );
    await h.waitForStatus(task.id, 'completed');
    expect(h.jobService.prepareCount, 1);
  });

  group('a server job', () {
    late DownloadHarness h;

    Future<void> setUpJob([DownloadJobStatus? status]) async {
      h = await makeHarness(body: body, jobStatus: status);
      addTearDown(h.dispose);
      final jobPlan = h.resolver.plan;
      h.resolver.plan = (task) => jobPlan(task.copyWith(isProgressive: true));
    }

    const ready = DownloadJobStatus(
      jobId: 'job-2',
      status: DownloadJobStatusType.ready,
      progress: 1.0,
      currentFileSize: 64,
    );

    test('that failed before is replaced, not polled again', () async {
      await setUpJob(
        const DownloadJobStatus(
          jobId: 'job-1',
          status: DownloadJobStatusType.failed,
          progress: 0.3,
          error: 'interrupted by restart',
        ),
      );
      h.jobService.statusAfterCancel = ready;

      final task = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, '7')),
      );
      await h.waitForStatus(task.id, 'completed');

      expect(h.jobService.cancelCount, 1);
      expect(h.database.getTask(task.id)!.transcodeJobId, 'job-2');
    });

    test('whose finished file is gone is dropped, so a retry works', () async {
      await setUpJob();
      h.jobService.statusAfterCancel = ready;
      h.adapter.failWith = DioException(
        requestOptions: RequestOptions(),
        type: DioExceptionType.badResponse,
        response: Response(requestOptions: RequestOptions(), statusCode: 404),
      );
      final task = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, '7')),
      );
      await h.waitForStatus(task.id, 'failed');
      expect(h.jobService.cancelCount, 1);
      expect(
        h.database.getTask(task.id)!.failure?.code,
        DownloadFailureCode.jobGone,
      );

      h.adapter.failWith = null;
      await h.service.retryDownload(task.id);
      await h.waitForStatus(task.id, 'completed');
      expect(h.database.getTask(task.id)!.transcodeJobId, 'job-2');
    });

    test('survives a pause and resume while it is prepared', () async {
      await setUpJob();
      final gate = h.jobService.prepareGate = Completer<void>();
      final task = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, '7')),
      );
      await settle();
      await h.service.pauseDownload(task.id);
      await h.service.resumeDownload(task.id);
      await settle();
      gate.complete();

      await h.waitForStatus(task.id, 'completed');
      expect(h.jobService.cancelCount, 0);
    });

    test('is dropped when the download is cancelled while paused', () async {
      await setUpJob(
        const DownloadJobStatus(
          jobId: 'job-1',
          status: DownloadJobStatusType.transcoding,
          progress: 0.2,
          currentFileSize: 4,
        ),
      );
      final gate = h.jobService.prepareGate = Completer<void>();
      final task = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, '7')),
      );
      await settle();
      await h.service.pauseDownload(task.id);
      gate.complete();
      await settle();
      expect(h.jobService.cancelCount, 0);
      expect(h.database.getTask(task.id)!.status, 'paused');
      expect(h.database.getTask(task.id)!.isProgressive, isTrue);

      await h.service.cancelDownload(task.id);
      await settle();
      expect(h.jobService.cancelCount, 1);
    });

    test('is dropped when the download is cancelled while queued', () async {
      await setUpJob();
      h.service.applySettings(maxConcurrentDownloads: 1, autoStartQueued: true);
      final gate = h.jobService.prepareGate = Completer<void>();
      final request = _request(testMydiaRef(ItemKind.movie, '7'));
      final task = await h.service.start(request);
      await settle();
      await h.service.pauseDownload(task.id);
      // Takes the only slot.
      h.resolver.gate = Completer<void>();
      await h.service.start(_request(testMydiaRef(ItemKind.movie, 'other')));
      expect((await h.service.start(request)).status, 'queued');
      gate.complete();
      await settle();
      expect(h.database.getTask(task.id)!.status, 'queued');

      h.resolver.gate = null;
      await h.service.cancelDownload(task.id);
      await settle();
      expect(h.jobService.cancelCount, 1);
    });

    test('is dropped when the download is cancelled meanwhile', () async {
      await setUpJob();
      final gate = h.jobService.prepareGate = Completer<void>();
      final task = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, '7')),
      );
      await settle();
      await h.service.cancelDownload(task.id);
      gate.complete();
      await settle();

      expect(h.jobService.cancelCount, 1);
    });
  });

  group('one download per item', () {
    test('a second start returns the running one', () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      final gate = h.resolver.gate = Completer<void>();
      final first = await h.service.start(_request());
      final second = await h.service.start(_request());

      expect(second.id, first.id);
      expect(h.database.getAllTasks(), hasLength(1));
      gate.complete();
      await h.waitForStatus(first.id, 'completed');
    });

    test('a start resumes the one that was paused', () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      h.resolver.gate = Completer<void>();
      final first = await h.service.start(_request());
      await h.service.pauseDownload(first.id);
      h.resolver.gate = null;

      await h.service.start(_request());
      await h.waitForStatus(first.id, 'completed');
      expect(h.database.getAllTasks(), hasLength(1));
    });

    test('a start of a paused one waits for a free slot', () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      h.service.applySettings(maxConcurrentDownloads: 1, autoStartQueued: true);
      final gate = h.resolver.gate = Completer<void>();
      final paused = await h.service.start(_request());
      await h.service.pauseDownload(paused.id);
      final other = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, 'other')),
      );

      final again = await h.service.start(_request());
      expect(again.id, paused.id);
      expect(again.status, 'queued');

      gate.complete();
      await h.waitForStatus(other.id, 'completed');
      await h.waitForStatus(paused.id, 'completed');
    });

    test('a start replaces the one that failed', () async {
      final h = await makeHarness(body: body);
      addTearDown(h.dispose);
      h.resolver.error = const SourceException.notFound();
      final first = await h.service.start(_request());
      await h.waitForStatus(first.id, 'failed');
      await settle();

      final second = await h.service.start(_request());
      await h.waitForStatus(second.id, 'failed');
      expect(h.database.getAllTasks().map((t) => t.id), [second.id]);
    });
  });

  group('job calls that lose the connection', () {
    const transcoding = DownloadJobStatus(
      jobId: 'job-1',
      status: DownloadJobStatusType.transcoding,
      progress: 0.2,
      currentFileSize: 4,
    );

    Future<DownloadHarness> seeded(Exception error) async {
      final h = await makeHarness(body: body, jobStatus: transcoding);
      h.jobService.statusError = error;
      await h.database.saveTask(
        DownloadTask(
          id: 'job',
          mediaId: 'm1',
          title: 'Quill Harbor',
          quality: '1080p',
          status: 'interrupted',
          isProgressive: true,
          transcodeJobId: 'job-1',
          createdAt: DateTime(2026, 1, 1),
        ),
      );
      return h;
    }

    for (final error in <Exception>[
      const SocketException('Connection reset by peer'),
      http.ClientException('Connection closed', Uri.parse('https://x.invalid')),
      TimeoutException('slow'),
    ]) {
      test('${error.runtimeType} while polling parks the task', () async {
        final h = await seeded(error);
        addTearDown(h.dispose);

        await h.service.resumeDownload('job');
        await h.waitForStatus('job', 'interrupted');

        final stored = h.database.getTask('job')!;
        expect(stored.transcodeJobId, 'job-1');
        expect(stored.error, isNot(contains('x.invalid')));
      });
    }

    test(
      'a refused sign-in while polling fails typed, not as English text',
      () async {
        final h = await seeded(const SourceException.unauthorized());
        addTearDown(h.dispose);

        await h.service.resumeDownload('job');
        await h.waitForStatus('job', 'failed');

        final failure = h.database.getTask('job')!.failure!;
        expect(failure.code, DownloadFailureCode.source);
        expect(failure.sourceKind, SourceErrorKind.unauthorized);
      },
    );

    test('an unreadable reply while polling keeps its fault', () async {
      final h = await seeded(
        const SourceException.fault(SourceFault.serverUnreadable),
      );
      addTearDown(h.dispose);

      await h.service.resumeDownload('job');
      await h.waitForStatus('job', 'failed');

      final failure = h.database.getTask('job')!.failure!;
      expect(failure.sourceException().fault, SourceFault.serverUnreadable);
    });

    test('an unreachable guest parks without using up an attempt', () async {
      final h = await seeded(const SourceException.unreachable());
      addTearDown(h.dispose);

      await h.service.resumeDownload('job');
      await h.waitForStatus('job', 'interrupted');
      expect(h.database.getTask('job')!.transcodeJobId, 'job-1');
    });

    test('a failure while preparing the job parks the task', () async {
      final h = await makeHarness(body: body, jobStatus: transcoding);
      addTearDown(h.dispose);
      h.jobService.statusError = const SocketException('no route');
      final jobPlan = h.resolver.plan;
      h.resolver.plan = (task) => jobPlan(task.copyWith(isProgressive: true));

      final task = await h.service.start(
        _request(testMydiaRef(ItemKind.movie, '7')),
      );
      await h.waitForStatus(task.id, 'interrupted');
    });
  });

  test(
    'a multi-chunk download saves far fewer times than it has chunks',
    () async {
      final big = Uint8List(2048);
      final h = await makeHarness(body: big);
      addTearDown(h.dispose);
      h.adapter.chunkSize = 16;
      final seen = <DownloadTask>[];
      final sub = h.service.progressStream.listen(seen.add);
      addTearDown(sub.cancel);

      final task = await h.service.start(_request());
      await h.waitForStatus(task.id, 'completed');

      // 128 chunks arrive with the clock standing still: the first save, the
      // final state and the completion are all that is written.
      expect(seen.length, lessThan(10));
      final stored = h.database.getTask(task.id)!;
      expect(stored.downloadProgress, 1.0);
      expect(stored.downloadedBytes, 2048);
      expect(await File(stored.filePath!).length(), 2048);
    },
  );
}
