import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/core/sources/connection/source_reconnector.dart';
import 'package:player/core/sources/current_source_status.dart';
import 'package:player/core/sources/media_source.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/presentation/widgets/banner_button.dart';
import 'package:player/presentation/widgets/offline_banner.dart';

import '../screens/sources/fake_media_source.dart';

class _Selected extends SelectedSourceNotifier {
  @override
  SourceId? build() => _idA;

  @override
  void select(SourceId id) => state = id;
}

const _idA = SourceId('acc1:owner:aa11');
const _idB = SourceId('acc2:owner:bb22');

/// The shell's rule: the banner shows while the current source is
/// unreachable.
class _Host extends ConsumerWidget {
  const _Host({this.location = '/'});

  final String location;

  @override
  Widget build(BuildContext context, WidgetRef ref) => Scaffold(
    body: isOffline(ref.watch(routeSourceStatusProvider(location)))
        ? OfflineBanner(location: location)
        : const SizedBox.shrink(),
  );
}

class _FakeReconnector extends SourceReconnector {
  _FakeReconnector() : super(invalidate: (_) async {});

  final retried = <SourceId>[];
  final pending = Completer<void>();

  @override
  Future<void> retryNow(SourceId id, {bool refetch = true}) {
    retried.add(id);
    return pending.future;
  }
}

void main() {
  late FakeMediaSource a;
  late FakeMediaSource b;
  late int builtA;
  late ProviderContainer container;
  late _FakeReconnector reconnector;

  setUp(() {
    a = FakeMediaSource();
    b = FakeMediaSource();
    builtA = 0;
  });

  Future<void> pump(WidgetTester tester, {String location = '/'}) async {
    // Built inside the test's zone, so its completer resolves under pump().
    reconnector = _FakeReconnector();
    container = ProviderContainer(
      overrides: [
        selectedSourceIdProvider.overrideWith(_Selected.new),
        activeSourceIdProvider.overrideWith(
          (ref) => ref.watch(selectedSourceIdProvider),
        ),
        sourceReconnectorProvider.overrideWithValue(reconnector),
        mediaSourceProvider(_idA).overrideWith((ref) {
          builtA++;
          return a;
        }),
        mediaSourceProvider(_idB).overrideWith((ref) => b),
      ],
    );
    addTearDown(container.dispose);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: _Host(location: location),
        ),
      ),
    );
  }

  testWidgets('shows with Retry while unreachable, hides when remote', (
    tester,
  ) async {
    a.setStatus(SourceConnectionStatus.unreachable);
    await pump(tester);

    expect(find.byType(OfflineBanner), findsOneWidget);
    expect(find.widgetWithText(BannerButton, 'Retry'), findsOneWidget);
    // Every screen stays open offline, so the banner must not claim only
    // downloads are.
    expect(
      find.text("Can't reach the server. Showing saved content."),
      findsOneWidget,
    );

    a.setStatus(SourceConnectionStatus.remote);
    await tester.pump();
    expect(find.byType(OfflineBanner), findsNothing);
  });

  testWidgets('only the current source decides: A offline, B fine', (
    tester,
  ) async {
    a.setStatus(SourceConnectionStatus.unreachable);
    await pump(tester);
    expect(find.byType(OfflineBanner), findsOneWidget);

    container.read(selectedSourceIdProvider.notifier).select(_idB);
    await tester.pump();
    expect(find.byType(OfflineBanner), findsNothing);

    container.read(selectedSourceIdProvider.notifier).select(_idA);
    await tester.pump();
    expect(find.byType(OfflineBanner), findsOneWidget);
  });

  testWidgets('Retry asks the reconnector to check now and keeps the source', (
    tester,
  ) async {
    a.setStatus(SourceConnectionStatus.unreachable);
    await pump(tester);
    final before = container.read(mediaSourceProvider(_idA));

    await tester.tap(find.widgetWithText(BannerButton, 'Retry'));
    await tester.pump();

    expect(reconnector.retried, [_idA]);
    expect(
      tester.widget<BannerButton>(find.byType(BannerButton)).isLoading,
      isTrue,
    );
    reconnector.pending.complete();
    await tester.pump(); // the retry resumes and sets state
    await tester.pump(); // which draws the next frame
    expect(
      tester.widget<BannerButton>(find.byType(BannerButton)).isLoading,
      isFalse,
    );
    expect(builtA, 1);
    expect(
      identical(container.read(mediaSourceProvider(_idA)), before),
      isTrue,
    );
  });

  testWidgets('Retry checks the source on screen, not the active one', (
    tester,
  ) async {
    b.setStatus(SourceConnectionStatus.unreachable);
    await pump(tester, location: '/s/${_idB.value}');
    expect(find.byType(OfflineBanner), findsOneWidget);

    await tester.tap(find.widgetWithText(BannerButton, 'Retry'));
    await tester.pump();

    expect(reconnector.retried, [_idB]);
    reconnector.pending.complete();
    await tester.pump();
  });
}
