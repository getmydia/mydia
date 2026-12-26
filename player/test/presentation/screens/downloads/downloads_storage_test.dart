// The storage card and its settings sheet: what the viewer is told about
// space, and what each button deletes.

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/cast/cast_capabilities.dart';
import 'package:player/core/cast/cast_providers.dart';
import 'package:player/core/downloads/download_providers.dart';
import 'package:player/core/downloads/download_queue_providers.dart';
import 'package:player/core/downloads/download_service.dart';
import 'package:player/core/downloads/storage_quota_providers.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/domain/models/download.dart';
import 'package:player/domain/models/download_failure.dart';
import 'package:player/domain/models/download_settings.dart';
import 'package:player/domain/models/storage_settings.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/downloads/downloads_screen.dart';

import '../../../test_utils/toast_harness.dart';

const _gb = StorageSettings.gb1;

class _Downloads extends Fake implements DownloadService {
  final calls = <String>[];

  @override
  int getTotalStorageUsed() => 4 * _gb;

  @override
  Future<StorageCleanup> removeWatchedDownloads() async {
    calls.add('watched');
    return (count: 1, bytes: 2 * _gb);
  }

  @override
  Future<StorageCleanup> deleteAllDownloads() async {
    calls.add('all');
    return (count: 2, bytes: 4 * _gb);
  }
}

void main() {
  late _Downloads downloads;
  StorageSettings? saved;

  Future<void> pump(
    WidgetTester tester, {
    int waiting = 0,
    int watched = 0,
    int? free,
    List<DownloadTask> queue = const [],
  }) async {
    downloads = _Downloads();
    saved = null;
    await tester.binding.setSurfaceSize(const Size(500, 1000));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          downloadedMediaProvider.overrideWith((ref) => Stream.value([])),
          downloadQueueProvider.overrideWith((ref) => Stream.value(queue)),
          failedDownloadsProvider.overrideWith((ref) => Stream.value([])),
          downloadSpeedInfoProvider.overrideWith((ref) => Stream.value({})),
          downloadManagerProvider.overrideWith((ref) async => downloads),
          downloadSettingsProvider.overrideWith(
            (ref) async => const DownloadSettings(),
          ),
          updateDownloadSettingsProvider.overrideWithValue((_) async {}),
          updateStorageSettingsProvider.overrideWithValue(
            (settings) async => saved = settings,
          ),
          sourcesProvider.overrideWithValue(const <Source>[]),
          castCapabilitiesProvider.overrideWithValue(
            const CastCapabilities.full(),
          ),
          storageQuotaStatusProvider.overrideWith(
            (ref) async => StorageQuotaStatus(
              usedBytes: 4 * _gb,
              maxBytes: 5 * _gb,
              usagePercentage: 0.8,
              isWarningExceeded: waiting > 0,
              isFull: false,
              remainingBytes: _gb,
              settings: const StorageSettings(maxStorageBytes: 5 * _gb),
              freeBytes: free,
              watchedBytes: watched,
              waitingCount: waiting,
            ),
          ),
        ],
        child: const MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          builder: toastLayerBuilder,
          home: DownloadsScreen(),
        ),
      ),
    );
    await tester.pump();
    await tester.pump();
  }

  Future<void> openSheet(WidgetTester tester) async {
    await tester.tap(find.byKey(const ValueKey('downloads-storage-settings')));
    await tester.pumpAndSettle();
  }

  testWidgets('says how much is free and how many downloads wait', (
    tester,
  ) async {
    await pump(tester, waiting: 2, free: 12 * _gb);
    expect(find.text('12.0 GB free on this device'), findsOneWidget);
    expect(find.text('2 downloads are waiting for space'), findsOneWidget);
  });

  testWidgets('says neither when there is nothing to say', (tester) async {
    await pump(tester);
    expect(find.byKey(const Key('downloads-storage-free')), findsNothing);
    expect(find.byKey(const Key('downloads-storage-waiting')), findsNothing);
  });

  testWidgets('a waiting download says why on its card', (tester) async {
    await pump(
      tester,
      waiting: 1,
      queue: [
        DownloadTask(
          id: 't',
          mediaId: 't',
          title: 'Quill Harbor',
          quality: '720p',
          status: 'queued',
          error: const DownloadFailure(DownloadFailureCode.storageLimit)
              .encode(),
          createdAt: DateTime(2026),
        ),
      ],
    );
    expect(
      find.text('Waiting for space: storage limit reached'),
      findsOneWidget,
    );
  });

  testWidgets('removes watched downloads only after a yes', (tester) async {
    await pump(tester, watched: 2 * _gb);
    await openSheet(tester);
    final button = find.byKey(const Key('downloads-remove-watched'));
    await tester.ensureVisible(button);
    await tester.tap(button);
    await tester.pumpAndSettle();
    expect(downloads.calls, isEmpty);

    await tester.tap(find.text('Remove'));
    await tester.pumpAndSettle();
    expect(downloads.calls, ['watched']);
  });

  testWidgets('offers no removal when nothing was watched', (tester) async {
    await pump(tester);
    await openSheet(tester);
    expect(find.byKey(const Key('downloads-remove-watched')), findsNothing);
    expect(find.byKey(const Key('downloads-delete-all')), findsOneWidget);
  });

  testWidgets('saves the auto cleanup choice', (tester) async {
    await pump(tester);
    await openSheet(tester);
    expect(find.textContaining('Unwatched downloads'), findsOneWidget);
    final label = find.text('Auto Cleanup');
    await tester.ensureVisible(label);
    await tester.tap(
      find.descendant(
        of: find.ancestor(of: label, matching: find.byType(Row)).first,
        matching: find.byWidgetPredicate(
          (w) => w.runtimeType.toString() == 'AppSwitch',
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Save'));
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(saved?.autoCleanupEnabled, isTrue);
  });
}
