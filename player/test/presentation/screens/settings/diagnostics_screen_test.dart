import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/p2p/p2p_service.dart';
import 'package:player/core/sources/mydia/mydia_credentials.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/player/fullscreen/fullscreen_failure.dart';
import 'package:player/core/player/fullscreen/fullscreen_mode.dart';
import 'package:player/core/player/fullscreen/fullscreen_report.dart';
import 'package:player/core/player/fullscreen/fullscreen_report_signal.dart';
import 'package:player/core/player/mpv_surface_channel.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/settings/diagnostics_screen.dart';
import 'package:player/presentation/screens/settings/widgets/diagnostics_sharing_section.dart';
import 'package:player/presentation/screens/settings/widgets/settings_row.dart';

import '../../../core/sources/mydia/fake_mydia_transport.dart';
import '../../../test_utils/mock_auth_storage.dart';
import '../../../test_utils/mydia_test_source.dart';
import '../../../test_utils/toast_harness.dart';

/// Holds each video output read until the test releases it.
class _HeldOutputReads extends SettingsService {
  _HeldOutputReads() : super(storage: MockAuthStorage());

  final releaseHatch = Completer<void>();
  final releaseMarker = Completer<void>();

  @override
  Future<bool> getLegacyVideoOutput() async {
    await releaseHatch.future;
    return false;
  }

  @override
  Future<String?> getSurfaceFailedVersion() async {
    await releaseMarker.future;
    return null;
  }
}

class _FakeP2pStatusNotifier extends P2pStatusNotifier {
  _FakeP2pStatusNotifier(this._status);

  final P2pStatus _status;

  @override
  P2pStatus build() => _status;
}

Future<void> _pump(
  WidgetTester tester, {
  required P2pStatus status,
  SettingsService? settings,
  int? iosMajorVersion,
  SurfaceEligibility? linux,
}) async {
  // The active source is a Mydia instance paired over p2p.
  final source = testMydiaSourceOver(
    FakeMydiaTransport(),
    creds: const MydiaCredentials(
      instanceId: 'i',
      accessToken: 'a',
      nodeAddr: 'node-1',
    ),
  );
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        activeSourceIdProvider.overrideWithValue(testMydiaSourceId),
        mediaSourceProvider(testMydiaSourceId).overrideWithValue(source),
        p2pStatusNotifierProvider.overrideWith(
          () => _FakeP2pStatusNotifier(status),
        ),
        if (settings != null)
          coreSettingsServiceProvider.overrideWithValue(settings),
        if (linux != null)
          surfaceEligibilityProvider.overrideWith((ref) async => linux),
      ],
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: toastLayerBuilder,
        home: DiagnosticsScreen(iosMajorVersion: iosMajorVersion),
      ),
    ),
  );
  await tester.pump();
}

void main() {
  testWidgets('shows the relay url when there is one', (tester) async {
    await _pump(
      tester,
      status: const P2pStatus(
        isInitialized: true,
        isRelayConnected: true,
        connectedPeersCount: 2,
        relayUrl: 'https://relay.mydia.dev',
        peerConnectionType: P2pConnectionType.relay,
      ),
    );

    expect(find.text('https://relay.mydia.dev'), findsOneWidget);
    expect(find.text('Connected through a relay'), findsOneWidget);
  });

  testWidgets('omits the relay row entirely when there is no url', (
    tester,
  ) async {
    await _pump(
      tester,
      status: const P2pStatus(
        isInitialized: true,
        isRelayConnected: false,
        connectedPeersCount: 0,
        peerConnectionType: P2pConnectionType.direct,
      ),
    );

    expect(find.text('Relay server'), findsNothing);
  });

  testWidgets('reads zero peers as words rather than a bare zero', (
    tester,
  ) async {
    await _pump(
      tester,
      status: const P2pStatus(
        isInitialized: true,
        isRelayConnected: false,
        connectedPeersCount: 0,
        peerConnectionType: P2pConnectionType.direct,
      ),
    );

    expect(find.text('None connected'), findsOneWidget);
    expect(find.text('0'), findsNothing);
  });

  testWidgets('shows the node address when the peer link is up', (
    tester,
  ) async {
    await _pump(
      tester,
      status: const P2pStatus(
        isInitialized: true,
        isRelayConnected: true,
        connectedPeersCount: 1,
        nodeAddr: 'k51qzi5uqu5dabc',
        peerConnectionType: P2pConnectionType.direct,
      ),
    );

    expect(find.text('k51qzi5uqu5dabc'), findsOneWidget);
  });

  testWidgets('copy diagnostics puts the details on the clipboard', (
    tester,
  ) async {
    final written = <String>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          written.add((call.arguments as Map)['text'] as String);
        }
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );

    await _pump(
      tester,
      status: const P2pStatus(
        isInitialized: true,
        isRelayConnected: true,
        connectedPeersCount: 2,
        relayUrl: 'https://relay.mydia.dev',
        peerConnectionType: P2pConnectionType.relay,
      ),
    );

    await tester.tap(find.byKey(const Key('copy-diagnostics')));
    await tester.pump();

    expect(written, hasLength(1));
    expect(written.single, contains('https://relay.mydia.dev'));
    expect(written.single, contains('Connected through a relay'));
  });

  // The Playback section is the only way to ask an iPhone what its fullscreen
  // module decided. Everything it reports used to be a `debugPrint`, which on
  // that device needs a Mac with Safari Web Inspector attached.
  group('playback section', () {
    tearDown(() => fullscreenReportSignal.value = null);

    testWidgets('says so when nothing has played this session', (tester) async {
      fullscreenReportSignal.value = null;

      await _pump(tester, status: const P2pStatus.initial());

      expect(find.text('Playback'), findsOneWidget);
      expect(find.text('Nothing played yet this session'), findsOneWidget);
    });

    testWidgets('shows the route, readiness and what refused', (tester) async {
      fullscreenReportSignal.value = const FullscreenReport(
        mode: FullscreenMode.unsupported,
        ready: false,
        demoted: true,
        documentFullscreenEnabled: true,
        videoElementFullscreenSupported: false,
        lastFailure: FullscreenFailure(
          FullscreenFailureCause.documentRequestRejected,
          detail: 'NotAllowedError',
        ),
      );

      await _pump(tester, status: const P2pStatus.initial());

      expect(find.text('Route'), findsOneWidget);
      expect(find.text('unsupported'), findsOneWidget);
      expect(find.text('Fell back'), findsOneWidget);
      expect(find.text('Last failure'), findsOneWidget);
    });

    testWidgets('the copy button carries every row the screen shows', (
      tester,
    ) async {
      final written = <String>[];
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            written.add((call.arguments as Map)['text'] as String);
          }
          return null;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          null,
        ),
      );

      const report = FullscreenReport(
        mode: FullscreenMode.nativeVideoElement,
        ready: true,
        mediaElementBound: true,
        demoted: true,
        documentFullscreenEnabled: true,
        videoElementFullscreenSupported: true,
      );
      fullscreenReportSignal.value = report;

      // The Playback section pushes the button past the fold on the default
      // 800x600 surface, and the `ListView` never builds what it cannot show.
      tester.view.physicalSize = const Size(1200, 3000);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.reset);

      await _pump(tester, status: const P2pStatus.initial());
      await tester.tap(find.byKey(const Key('copy-diagnostics')));
      await tester.pump();

      expect(written, hasLength(1));
      for (final (label, value) in report.rows) {
        expect(written.single, contains('$label: $value'));
      }
    });
  });

  // The override must be cleared inside the test body: the binding checks
  // foundation variables before any tearDown runs.
  group('legacy video output switch', () {
    testWidgets('is present on macOS', (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
      try {
        await _pump(
          tester,
          status: const P2pStatus.initial(),
          settings: SettingsService(storage: MockAuthStorage()),
        );
        await tester.pump();

        expect(find.byKey(const Key('legacy-video-output')), findsOneWidget);
        expect(find.byKey(const Key('video-output-status')), findsOneWidget);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    testWidgets('is present on Windows', (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.windows;
      try {
        await _pump(
          tester,
          status: const P2pStatus.initial(),
          settings: SettingsService(storage: MockAuthStorage()),
        );
        await tester.pump();

        expect(find.byKey(const Key('legacy-video-output')), findsOneWidget);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    testWidgets('waits for both reads before reporting an output', (
      tester,
    ) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.macOS;
      try {
        final settings = _HeldOutputReads();
        await _pump(
          tester,
          status: const P2pStatus.initial(),
          settings: settings,
        );

        final toggle = find.byKey(const Key('legacy-video-output'));
        expect(toggle, findsOneWidget);
        expect(
          tester.widget<SettingsRow>(toggle).onChanged,
          isNull,
          reason: 'the switch cannot be trusted before its value loads',
        );
        expect(find.byKey(const Key('video-output-status')), findsNothing);

        settings.releaseHatch.complete();
        await tester.pump();
        await tester.pump();

        expect(tester.widget<SettingsRow>(toggle).onChanged, isNotNull);
        expect(
          find.byKey(const Key('video-output-status')),
          findsNothing,
          reason: 'the failure marker has not been read yet',
        );

        settings.releaseMarker.complete();
        await tester.pump();
        await tester.pump();

        expect(find.byKey(const Key('video-output-status')), findsOneWidget);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    testWidgets('is present on iOS 16+ and reports gpu-next by default', (
      tester,
    ) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      try {
        await _pump(
          tester,
          status: const P2pStatus.initial(),
          settings: SettingsService(storage: MockAuthStorage()),
          iosMajorVersion: 16,
        );
        await tester.pump();

        expect(find.byKey(const Key('legacy-video-output')), findsOneWidget);
        final statusRow = find.byKey(const Key('video-output-status'));
        expect(statusRow, findsOneWidget);
        expect(
          find.descendant(
            of: statusRow,
            matching: find.textContaining('gpu-next'),
          ),
          findsOneWidget,
        );
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    testWidgets('is absent on iOS 15', (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.iOS;
      try {
        await _pump(
          tester,
          status: const P2pStatus.initial(),
          settings: SettingsService(storage: MockAuthStorage()),
          iosMajorVersion: 15,
        );
        await tester.pump();

        expect(find.byKey(const Key('legacy-video-output')), findsNothing);
        expect(find.byKey(const Key('video-output-status')), findsNothing);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    testWidgets('is present on Linux when the surface is eligible', (
      tester,
    ) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.linux;
      try {
        await _pump(
          tester,
          status: const P2pStatus.initial(),
          settings: SettingsService(storage: MockAuthStorage()),
          linux: const SurfaceEligibility(surface: true, gpuNextRenderer: true),
        );
        await tester.pump();

        expect(find.byKey(const Key('legacy-video-output')), findsOneWidget);
        final statusRow = find.byKey(const Key('video-output-status'));
        expect(statusRow, findsOneWidget);
        expect(
          find.descendant(
            of: statusRow,
            matching: find.textContaining('gpu-next'),
          ),
          findsOneWidget,
        );
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    testWidgets('is absent on Linux when the surface is not eligible', (
      tester,
    ) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.linux;
      try {
        await _pump(
          tester,
          status: const P2pStatus.initial(),
          settings: SettingsService(storage: MockAuthStorage()),
          linux: const SurfaceEligibility(
            surface: false,
            gpuNextRenderer: true,
            reason: SurfaceIneligibleReason.noColorManagement,
          ),
        );
        await tester.pump();

        expect(find.byKey(const Key('legacy-video-output')), findsNothing);
        expect(find.byKey(const Key('video-output-status')), findsNothing);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });

    testWidgets('is absent on other platforms', (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.android;
      try {
        await _pump(tester, status: const P2pStatus.initial());

        expect(find.byKey(const Key('legacy-video-output')), findsNothing);
        expect(find.byKey(const Key('video-output-status')), findsNothing);
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });
  });

  testWidgets('hides the sharing section with the inert crash reporter', (
    tester,
  ) async {
    await _pump(
      tester,
      status: const P2pStatus(
        isInitialized: true,
        isRelayConnected: false,
        connectedPeersCount: 0,
      ),
    );

    expect(find.byType(DiagnosticsSharingSection), findsNothing);
  });
}
