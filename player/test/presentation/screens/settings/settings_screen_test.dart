// material.dart exports its own ConnectionState (the async-widget one), which
// clashes with the app's. Tasks 2 and 7 hit this too.
import 'dart:typed_data';

import 'package:liquid_glass_lens/liquid_glass_lens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_riverpod/misc.dart' show Override;
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:hive_ce/hive.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:player/presentation/widgets/controls/app_switch.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/core/player/input_capabilities.dart';
import 'package:player/core/backup/backup_providers.dart';
import 'package:player/core/build_channel.dart';
import 'package:player/core/cast/cast_capabilities.dart';
import 'package:player/core/cast/cast_providers.dart'
    show castCapabilitiesProvider;
import 'package:player/core/downloads/download_providers.dart';
import 'package:player/core/downloads/download_service.dart';
import 'package:player/core/sources/mydia/mydia_credentials.dart';
import 'package:player/core/sources/mydia/mydia_secrets.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/sources/source.dart' show SourceId;
import 'package:player/core/sources/store/source_secrets.dart';
import 'package:player/core/sources/store/source_store.dart';
import 'package:player/core/p2p/p2p_service.dart';
import 'package:player/core/remote/node_registration_providers.dart';
import 'package:player/core/remote/registration_status.dart';
import 'package:player/core/remote/remote_control_settings.dart';
import 'package:player/core/crash_reporting/crash_report.dart';
import 'package:player/core/crash_reporting/crash_reporter.dart';
import 'package:player/core/crash_reporting/crash_reporter_provider.dart';
import 'package:player/core/settings/settings_providers.dart';
import 'package:player/core/settings/settings_service.dart';
import 'package:player/core/update/update_backend.dart';
import 'package:player/core/update/update_provider.dart';
import 'package:player/domain/models/user_settings.dart';
import 'package:player/presentation/screens/settings/apple_settings_root.dart';
import 'package:player/presentation/screens/settings/settings_controller.dart';
import 'package:player/core/router/app_router.dart' show buildSettingsRoute;
import 'package:player/presentation/screens/settings/dialog/settings_dialog.dart'
    show SettingsCategory;
import 'package:player/presentation/screens/settings/settings_nav.dart'
    show
        SettingsNav,
        SettingsNavScope,
        backupRequestLocation,
        backupRequestOf,
        settingsBackupLocation;
import 'package:player/presentation/screens/settings/settings_screen.dart';
import 'package:player/presentation/screens/settings/widgets/settings_identity.dart';
import 'package:player/presentation/screens/settings/widgets/settings_idiom.dart';
import 'package:player/presentation/screens/settings/widgets/settings_row.dart';
import 'package:player/presentation/screens/settings/widgets/settings_sections.dart'
    show PlaybackVideoSection;

import '../../../helpers/cast_test_overrides.dart';
import '../../../test_utils/dock_harness.dart';
import '../../../core/sources/mydia/mydia_account_harness.dart'
    show mydiaRecord;
import '../../../test_utils/mock_auth_storage.dart';
import '../../../test_utils/no_downloads.dart';
import '../../../test_utils/toast_harness.dart';
import '../backup/fake_backup_controller.dart';
import '../backup/fake_backup_sync_service.dart';

/// A real, isolated Hive box per test: `RemoteControlSettings` takes a real
/// `Box`, and the settings screen's row is the thing under test here, not a
/// stand-in for it. A unique box name per test avoids Hive's open-box cache
/// leaking a prior test's opt-out into the next one.
///
/// Opened with `bytes:`, which selects Hive's in-memory backend, so every
/// read and write is a completed `Future.value()` with no file touched. That
/// is load-bearing rather than tidiness: `testWidgets` runs its body inside a
/// fake-async zone, and tapping the toggle below calls
/// `RemoteControlSettings.setControllable` -- a disk-backed box would leave a
/// real file write outstanding that the zone never drives, so the round trip
/// could never be asserted. `subtitle_track_selector_test.dart` hit the same
/// wall and solved it the same way.
late Box<dynamic> _remoteControlBox;
var _remoteControlBoxCounter = 0;

class _FakeP2pStatusNotifier extends P2pStatusNotifier {
  _FakeP2pStatusNotifier(this._status);

  final P2pStatus _status;

  @override
  P2pStatus build() => _status;
}

class _FakeUpdateNotifier extends UpdateNotifier {
  _FakeUpdateNotifier(this._state);

  final UpdateState _state;

  /// Records presses on the check-for-updates row that got past any dialog.
  static int checks = 0;

  @override
  UpdateState build() => _state;

  @override
  Future<void> checkForUpdate() async => checks++;
}

/// Serves a fixed settings value, or fails, without touching secure storage.
class _FakeSettingsController extends SettingsController {
  _FakeSettingsController({this.value, this.fail = false});

  final UserSettings? value;
  final bool fail;

  /// Records what the screen asked us to change.
  static final skipCalls = <bool>[];

  /// Records what the screen asked us to store as the default quality.
  static final qualityCalls = <String>[];

  @override
  Future<UserSettings> build() async {
    if (fail) throw Exception('storage unavailable');
    return value!;
  }

  @override
  Future<void> setAutoSkipSegments(bool enabled) async {
    skipCalls.add(enabled);
  }

  /// Records what the screen asked us to store for commercial auto-skip.
  static final commercialCalls = <bool>[];

  @override
  Future<void> setAutoSkipCommercials(bool enabled) async {
    commercialCalls.add(enabled);
  }

  @override
  Future<void> setDefaultQuality(String quality) async {
    qualityCalls.add(quality);
  }
}

const _settings = UserSettings(
  serverUrl: 'mydia.local:4000',
  username: 'admin',
  defaultQuality: '1080p',
);

const _status = P2pStatus(
  isInitialized: true,
  isRelayConnected: false,
  connectedPeersCount: 0,
);

/// Publishes a fixed registration status so a widget test can drive the row
/// without a p2p host or a server.
class _StubRegistration extends NodeRegistrations {
  _StubRegistration(this._status);

  final RegistrationStatus _status;

  @override
  Map<SourceId, RegistrationStatus> build() => {
    const SourceId('acct:owner:inst'): _status,
  };

  @override
  void retryAll() {}
}

/// Resolves and reads normally, but fails the write itself — for proving
/// `_setControllable` catches a failure from `setControllable` specifically,
/// not just from `remoteControlSettingsProvider` failing to resolve at all
/// (which would leave the switch disabled — `onChanged` is null while
/// `remoteControlEnabledProvider` has no value — and never reach
/// `_setControllable` in the first place).
class _ThrowingRemoteControlSettings extends RemoteControlSettings {
  _ThrowingRemoteControlSettings({required super.box});

  @override
  Future<void> setControllable(bool value) async =>
      throw Exception('disk full');
}

/// Two stored Mydia servers, `ma` added first and so bound.
Future<({InMemorySourceStore store, SourceSecrets secrets})>
_twoMydiaServers() async {
  final store = InMemorySourceStore();
  final secrets = SourceSecrets(MockAuthStorage());
  for (final (i, id) in ['a', 'b'].indexed) {
    final record = mydiaRecord(id, addedAtMs: i);
    await store.putAccount(record);
    await writeMydiaCredentials(
      secrets,
      record.account,
      MydiaCredentials(instanceId: id, accessToken: 'access-$id'),
    );
  }
  return (store: store, secrets: secrets);
}

Future<void> _pump(
  WidgetTester tester, {
  UserSettings? settings = _settings,
  bool fail = false,
  bool failRemoteControlWrite = false,
  String version = '',
  Size size = const Size(1000, 1400),
  RegistrationStatus registration = const RegistrationIdle(),
  UpdateState? updateState,
  CrashReporter? crashReporter,
  SettingsService? coreSettingsService,
  bool inShell = false,
  ({InMemorySourceStore store, SourceSecrets secrets})? mydia,
  DownloadService? downloads,
  Locale? locale,
  bool isWeb = false,
  String initialLocation = '/settings',
  FakeBackupController? backupController,
  SettingsIdiom? idiom,
  SettingsNav? nav,
  List<Override> extraOverrides = const [],
}) async {
  final stored = mydia ?? await _twoMydiaServers();
  final sources = stored.store;
  final secrets = stored.secrets;
  await tester.binding.setSurfaceSize(size);
  addTearDown(() => tester.binding.setSurfaceSize(null));

  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        settingsControllerProvider.overrideWith(
          () => _FakeSettingsController(value: settings, fail: fail),
        ),
        p2pStatusNotifierProvider.overrideWith(
          () => _FakeP2pStatusNotifier(_status),
        ),
        updateProvider.overrideWith(
          () => _FakeUpdateNotifier(
            updateState ??
                UpdateState(
                  currentVersion: version,
                  // A generic supported desktop platform, matching what this
                  // suite's Linux test host reported before the row's gate
                  // moved from PlatformUpdater.supportedOnCurrentPlatform
                  // onto this.
                  manualCheck: ManualCheckBehaviour.checksOnly,
                ),
          ),
        ),
        if (downloads == null)
          noDownloadsOverride
        else
          downloadManagerProvider.overrideWith((ref) async => downloads),
        noCollectionSyncOverride,
        isWebProvider.overrideWithValue(isWeb),
        backupSyncServiceProvider.overrideWithValue(
          backupController?.relay ?? FakeBackupSyncService(),
        ),
        if (backupController != null)
          backupControllerProvider.overrideWithValue(backupController),
        sourceStoreProvider.overrideWith((ref) async => sources),
        sourceSecretsProvider.overrideWithValue(secrets),
        remoteControlSettingsProvider.overrideWith(
          (ref) async => failRemoteControlWrite
              ? _ThrowingRemoteControlSettings(box: _remoteControlBox)
              : RemoteControlSettings(box: _remoteControlBox),
        ),
        nodeRegistrationsProvider.overrideWith(
          () => _StubRegistration(registration),
        ),
        if (crashReporter != null)
          crashReporterProvider.overrideWithValue(crashReporter),
        // Left unoverridden by default: `coreSettingsServiceProvider`'s real
        // implementation degrades to an in-memory fallback rather than
        // throwing (see `NativeAuthStorage`), so every test but the ones
        // that need a deterministic, isolated value can leave it alone —
        // mirroring `buildPlayerScreenContainer`'s `coreSettingsService`.
        if (coreSettingsService != null)
          coreSettingsServiceProvider.overrideWithValue(coreSettingsService),
        ...extraOverrides,
      ],
      child: _wrap(
        idiom: idiom,
        nav: nav,
        child: MaterialApp.router(
          locale: locale,
          localizationsDelegates: appLocalizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          builder: toastLayerBuilder,
          routerConfig: GoRouter(
            initialLocation: initialLocation,
            routes: [
              // The app's own route, so the iOS root's category pages exist.
              buildSettingsRoute(
                idiom: idiom,
                rootBuilder: (context, state) => inShell
                    ? shellScaffold(child: const SettingsScreen())
                    : SettingsScreen(backupRequest: backupRequestOf(state.uri)),
              ),
              GoRoute(
                path: '/settings/diagnostics',
                builder: (context, state) =>
                    const Scaffold(body: Text('diagnostics stub')),
              ),
            ],
          ),
        ),
      ),
    ),
  );
  await tester.pump();
  await tester.pump();
}

/// Puts [child] under an idiom and a nav when a test asks for them.
Widget _wrap({SettingsIdiom? idiom, SettingsNav? nav, required Widget child}) {
  var wrapped = child;
  if (nav != null) wrapped = SettingsNavScope(nav: nav, child: wrapped);
  if (idiom != null) {
    wrapped = SettingsIdiomScope(idiom: idiom, child: wrapped);
  }
  return wrapped;
}

/// Records [openInstance]; nothing else on the iOS root reaches the nav.
class _RecordingNav implements SettingsNav {
  final instances = <SourceId>[];

  @override
  void openInstance(SourceId id) => instances.add(id);

  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw UnimplementedError('${invocation.memberName}');
}

/// One stored Mydia server, so Settings names its account.
Future<({InMemorySourceStore store, SourceSecrets secrets})>
_oneMydiaServer() async {
  final store = InMemorySourceStore();
  final secrets = SourceSecrets(MockAuthStorage());
  final record = mydiaRecord('a', addedAtMs: 0);
  await store.putAccount(record);
  await writeMydiaCredentials(
    secrets,
    record.account,
    const MydiaCredentials(instanceId: 'a', accessToken: 'access-a'),
  );
  return (store: store, secrets: secrets);
}

void main() {
  setUp(_FakeSettingsController.skipCalls.clear);
  setUp(_FakeSettingsController.qualityCalls.clear);
  setUp(_FakeSettingsController.commercialCalls.clear);

  setUp(() async {
    _remoteControlBoxCounter += 1;
    _remoteControlBox = await Hive.openBox<dynamic>(
      'remote_control_$_remoteControlBoxCounter',
      bytes: Uint8List(0),
    );
  });

  // `deleteFromDisk` is unsupported on a memory box and there is nothing on
  // disk to clean up; closing is what unregisters the name.
  tearDown(() async {
    await _remoteControlBox.close();
  });

  testWidgets('renders the identity band with the account and server', (
    tester,
  ) async {
    final store = InMemorySourceStore();
    final secrets = SourceSecrets(MockAuthStorage());
    final record = mydiaRecord('a', addedAtMs: 0);
    await store.putAccount(record);
    await writeMydiaCredentials(
      secrets,
      record.account,
      const MydiaCredentials(instanceId: 'a', accessToken: 'access-a'),
    );
    await _pump(tester, mydia: (store: store, secrets: secrets));

    expect(find.byType(SettingsIdentity), findsOneWidget);
    expect(find.text('admin'), findsOneWidget);
    expect(find.text('mydia.local:4000'), findsOneWidget);
  });

  testWidgets('with several Mydia accounts the identity band is left to the '
      'instance screens', (tester) async {
    await _pump(tester);

    expect(find.byType(SettingsIdentity), findsNothing);
  });

  testWidgets('connection state reads as the subtitle of the details row', (
    tester,
  ) async {
    await _pump(tester);

    expect(find.text('Connected to server'), findsOneWidget);
    expect(find.text('Relay, peers, and node identity'), findsNothing);
    expect(find.byKey(const Key('settings-row-status-dot')), findsOneWidget);
  });

  testWidgets('connections card sits above playback', (tester) async {
    await _pump(tester);

    final card = find.byKey(const Key('connections-card'));
    expect(card, findsOneWidget);
    expect(
      tester.getTopLeft(card).dy,
      lessThan(
        tester.getTopLeft(find.byKey(const Key('default-quality-row'))).dy,
      ),
    );
    expect(find.byKey(const Key('paired-devices-row')), findsNothing);
    expect(find.byKey(const Key('manage-sources-row')), findsNothing);
  });

  testWidgets('remote control stays under Manage on the mobile screen', (
    tester,
  ) async {
    await _pump(tester);
    expect(find.text('Remote control'), findsNothing);
    expect(
      find.byKey(
        const Key('remote-control-enabled-switch'),
        skipOffstage: false,
      ),
      findsOneWidget,
    );
    expect(find.text('Video', skipOffstage: false), findsOneWidget);
    expect(find.text('Skipping', skipOffstage: false), findsOneWidget);
  });

  testWidgets('Backup sits between the connections card and playback', (
    tester,
  ) async {
    await _pump(tester);

    final backup = find.byKey(const Key('settings-backup-section'));
    expect(backup, findsOneWidget);
    expect(find.byKey(const Key('backup-switch')), findsOneWidget);
    final top = tester.getTopLeft(backup).dy;
    expect(
      top,
      greaterThan(
        tester.getTopLeft(find.byKey(const Key('connections-card'))).dy,
      ),
    );
    expect(
      top,
      lessThan(
        tester.getTopLeft(find.byKey(const Key('default-quality-row'))).dy,
      ),
    );
  });

  testWidgets('Backup in Settings offers every store and turns the relay '
      'on through the backup controller', (tester) async {
    final relay = FakeBackupSyncService();
    final controller = FakeBackupController(
      relay: relay,
      offered: const {
        BackupStoreKind.relay,
        BackupStoreKind.icloud,
        BackupStoreKind.gdrive,
      },
    );
    await _pump(tester, backupController: controller);

    final section = find.byKey(const Key('settings-backup-section'));
    for (final store in ['relay', 'icloud', 'gdrive']) {
      expect(
        find.descendant(
          of: section,
          matching: find.byKey(Key('backup-store-$store')),
        ),
        findsOneWidget,
      );
    }

    await tester.ensureVisible(find.byKey(const Key('backup-store-relay')));
    await tester.tap(find.byKey(const Key('backup-store-relay')));
    await tester.pumpAndSettle();
    final confirm = find.byKey(const Key('recovery-key-confirm-button'));
    expect(
      tester.widget<FilledButton>(confirm).onPressed,
      isNull,
      reason: 'disabled until the key is ticked as saved',
    );
    await tester.tap(find.byKey(const Key('recovery-key-saved-checkbox')));
    await tester.pump();
    await tester.tap(confirm);
    await tester.pumpAndSettle();

    expect(controller.calls, ['switchTo relay deleteOld=false key']);
    expect(relay.calls.last, startsWith('confirmEnable'));
  });

  testWidgets('Backup is absent on web', (tester) async {
    await _pump(tester, isWeb: true);
    expect(find.byKey(const Key('settings-backup-section')), findsNothing);
  });

  testWidgets('section=backup scrolls Backup into view', (tester) async {
    // Short enough that the section starts below the fold.
    const size = Size(400, 400);
    await _pump(tester, size: size);
    final backup = find.byKey(const Key('settings-backup-section'));
    expect(
      tester.getTopLeft(backup).dy,
      greaterThan(size.height),
      reason: 'below the fold without the request',
    );

    await _pump(tester, size: size, initialLocation: settingsBackupLocation);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(backup).dy, lessThan(size.height));
  });

  testWidgets('asking for Backup again scrolls back to it', (tester) async {
    const size = Size(400, 400);
    await _pump(tester, size: size, initialLocation: backupRequestLocation());
    await tester.pumpAndSettle();
    final backup = find.byKey(const Key('settings-backup-section'));
    expect(tester.getTopLeft(backup).dy, lessThan(size.height));

    // The viewer scrolls back to the top, leaving the route as it was.
    Scrollable.of(tester.element(backup)).position.jumpTo(0);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(backup).dy, greaterThan(size.height));

    GoRouter.of(tester.element(find.byType(SettingsScreen)))
        .go(backupRequestLocation());
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(backup).dy, lessThan(size.height));
  });

  testWidgets('sign out lives on each server, not here', (tester) async {
    await _pump(tester);

    expect(find.byKey(const Key('settings-sign-out')), findsNothing);
    expect(find.text('Sign out'), findsNothing);
  });

  testWidgets('the footer names the running version', (tester) async {
    await _pump(tester, version: '0.14.2');

    expect(find.text('${BuildChannel.current.appName} 0.14.2'), findsOneWidget);
  });

  testWidgets(
    'an unknown version renders no footer rather than a placeholder',
    (tester) async {
      // The hero showed an en dash here. A footer stating an unknown version is
      // worth less than no footer.
      await _pump(tester);

      expect(find.textContaining(BuildChannel.current.appName), findsNothing);
    },
  );

  testWidgets('shows the current quality rung label', (tester) async {
    await _pump(tester);

    expect(find.text('Default quality'), findsOneWidget);
    expect(find.text('1080p'), findsOneWidget);
  });

  testWidgets(
    'the default quality picker offers Auto with a neutral subtitle',
    (tester) async {
      await _pump(tester);

      await tester.tap(find.byKey(const Key('default-quality-row')));
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('quality-rung-Auto')), findsOneWidget);
      expect(find.text('Adapts to your connection'), findsOneWidget);
    },
  );

  testWidgets('picking Auto stores auto and picking Original stores original', (
    tester,
  ) async {
    await _pump(tester);

    await tester.tap(find.byKey(const Key('default-quality-row')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Auto'));
    await tester.pumpAndSettle();

    expect(_FakeSettingsController.qualityCalls, ['auto']);

    await tester.tap(find.byKey(const Key('default-quality-row')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Original'));
    await tester.pumpAndSettle();

    expect(_FakeSettingsController.qualityCalls, ['auto', 'original']);
  });

  testWidgets('the commercials toggle starts on and reports its change', (
    tester,
  ) async {
    await _pump(tester);

    final toggle = find.descendant(
      of: find.byKey(const Key('auto-skip-commercials-switch')),
      matching: find.byType(AppSwitch),
    );
    expect(tester.widget<AppSwitch>(toggle).value, isTrue);

    await tester.tap(toggle);
    await tester.pump();

    expect(_FakeSettingsController.commercialCalls, [false]);
  });

  testWidgets('the skip toggle reports its change to the controller', (
    tester,
  ) async {
    await _pump(tester);

    await tester.tap(
      find.descendant(
        of: find.byKey(const Key('auto-skip-segments-switch')),
        matching: find.byType(AppSwitch),
      ),
    );
    await tester.pump();

    expect(_FakeSettingsController.skipCalls, [true]);
  });

  // `settings_stats_row_test.dart` pins `SettingsRow.toggle` plus
  // `statsOverlayEnabledProvider` in isolation, hand-reconstructed. Neither
  // it nor any other test mounted the real edit in `_PlaybackSection`
  // (`settings_screen.dart`), so a wrong key, a swapped provider, or the row
  // simply missing from the section's children would have shipped
  // undetected. Settings is the canonical entry point and the only one
  // reachable on the remote tier, where the panel has no focusable controls
  // of its own — a silently-missing row here would strand a television
  // viewer with no way to turn the panel off.
  testWidgets('the stats overlay row is present in the mounted screen', (
    tester,
  ) async {
    await _pump(tester);

    expect(find.byKey(const Key('stats-overlay-switch')), findsOneWidget);
  });

  testWidgets('the stats overlay row reflects the stored value', (
    tester,
  ) async {
    final storage = MockAuthStorage()
      ..seedData({'stats_overlay_enabled': 'true'});
    await _pump(tester, coreSettingsService: SettingsService(storage: storage));
    await tester.pumpAndSettle();

    final toggle = find.descendant(
      of: find.byKey(const Key('stats-overlay-switch')),
      matching: find.byType(AppSwitch),
    );
    expect(tester.widget<AppSwitch>(toggle).value, isTrue);
  });

  testWidgets('the swipe gestures row shows on touch and writes its value', (
    tester,
  ) async {
    InputCapabilities.debugTouchPrimaryOverride = true;
    addTearDown(() => InputCapabilities.debugTouchPrimaryOverride = null);
    final storage = MockAuthStorage();
    await _pump(tester, coreSettingsService: SettingsService(storage: storage));
    await tester.pumpAndSettle();

    final toggle = find.descendant(
      of: find.byKey(const Key('swipe-gestures-switch')),
      matching: find.byType(AppSwitch),
    );
    expect(tester.widget<AppSwitch>(toggle).value, isTrue);

    await tester.ensureVisible(toggle);
    await tester.pumpAndSettle();
    await tester.tap(toggle);
    await tester.pumpAndSettle();

    expect(storage.contents['swipe_gestures_enabled'], 'false');
    expect(tester.widget<AppSwitch>(toggle).value, isFalse);
  });

  testWidgets('the swipe gestures row is absent without touch', (tester) async {
    InputCapabilities.debugTouchPrimaryOverride = false;
    addTearDown(() => InputCapabilities.debugTouchPrimaryOverride = null);
    await _pump(tester);

    expect(find.byKey(const Key('swipe-gestures-switch')), findsNothing);
  });

  testWidgets('the remote control toggle is interactive and writes through '
      'RemoteControlSettings', (tester) async {
    await _pump(tester);
    await tester.pumpAndSettle();

    final toggle = find.descendant(
      of: find.byKey(const Key('remote-control-enabled-switch')),
      matching: find.byType(AppSwitch),
    );
    expect(find.text('Allow this device to be controlled'), findsOneWidget);
    expect(tester.widget<AppSwitch>(toggle).value, isTrue);
    expect(tester.widget<AppSwitch>(toggle).onChanged, isNotNull);

    await tester.ensureVisible(
      find.byKey(const Key('remote-control-enabled-switch')),
    );
    await tester.pumpAndSettle();
    await tester.tap(toggle);
    await tester.pumpAndSettle();

    // Read back through a *separate* RemoteControlSettings over the same box,
    // which proves the opt-out reached storage rather than only the widget's
    // own state. Going through the class rather than the raw Hive key keeps
    // the test off a private constant.
    expect(
      await RemoteControlSettings(box: _remoteControlBox).controllableEnabled(),
      isFalse,
    );
    // And the switch itself reflects the stored value, which is the part that
    // depends on `_setControllable` invalidating remoteControlEnabledProvider.
    expect(tester.widget<AppSwitch>(toggle).value, isFalse);
  });

  testWidgets('the remote control toggle turns back on', (tester) async {
    // The off direction is the one that stops the endpoint, so it is the one
    // that must not be one-way. Seeded opted-out so the screen starts there.
    await RemoteControlSettings(box: _remoteControlBox).setControllable(false);
    await _pump(tester);
    await tester.pumpAndSettle();

    final toggle = find.descendant(
      of: find.byKey(const Key('remote-control-enabled-switch')),
      matching: find.byType(AppSwitch),
    );
    expect(tester.widget<AppSwitch>(toggle).value, isFalse);

    await tester.ensureVisible(
      find.byKey(const Key('remote-control-enabled-switch')),
    );
    await tester.pumpAndSettle();
    await tester.tap(toggle);
    await tester.pumpAndSettle();

    expect(
      await RemoteControlSettings(box: _remoteControlBox).controllableEnabled(),
      isTrue,
    );
    expect(tester.widget<AppSwitch>(toggle).value, isTrue);
  });

  testWidgets('a failed write does not escape as an unhandled error and the '
      'switch is not left stuck', (tester) async {
    await _pump(tester, failRemoteControlWrite: true);
    await tester.pumpAndSettle();

    final toggle = find.descendant(
      of: find.byKey(const Key('remote-control-enabled-switch')),
      matching: find.byType(AppSwitch),
    );
    expect(tester.widget<AppSwitch>(toggle).value, isTrue);

    await tester.ensureVisible(
      find.byKey(const Key('remote-control-enabled-switch')),
    );
    await tester.tap(toggle);
    await tester.pumpAndSettle();

    // The tap's failure must not have escaped as an unhandled async error —
    // `tester.takeException()` (called implicitly by `tester.pumpAndSettle`
    // completing without throwing, and confirmed explicitly here) would
    // otherwise fail this test.
    expect(tester.takeException(), isNull);

    // The switch remains interactive rather than getting stuck disabled:
    // `remoteControlEnabledProvider` is still invalidated after the
    // failure, so it re-resolves off the (unchanged) stored value.
    expect(tester.widget<AppSwitch>(toggle).onChanged, isNotNull);
    expect(
      tester.widget<AppSwitch>(toggle).value,
      isTrue,
      reason:
          'the write never reached storage, so the true, persisted '
          'value is still the original one',
    );
  });

  testWidgets('connection details navigates to diagnostics', (tester) async {
    await _pump(tester);

    await tester.ensureVisible(find.text('Diagnostics'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Diagnostics'));
    await tester.pumpAndSettle();

    expect(find.text('diagnostics stub'), findsOneWidget);
  });

  testWidgets('the check-for-updates row is present on a supported platform', (
    tester,
  ) async {
    // A `flutter test` host on Linux always reports a supported platform, so
    // only this branch is reachable here. The absent branch is covered at the
    // gate itself by test/core/update/update_host_test.dart, which exercises
    // createUpdateBackend returning null for web, Android, and iOS.
    await _pump(tester);

    expect(find.byKey(const Key('check-for-updates-row')), findsOneWidget);
  });

  testWidgets('the check-for-updates row shows a spinner and disables while a '
      'Flatpak check-and-install is in flight', (tester) async {
    // The row's spinner used to key off isChecking alone, which only the
    // checksOnly path (_refresh) ever sets. A Flatpak press goes straight to
    // requestUpdate, which sets isApplying instead, so a multi-second
    // check-and-install transaction showed no feedback at all.
    await _pump(
      tester,
      updateState: const UpdateState(
        manualCheck: ManualCheckBehaviour.checksAndInstalls,
        isApplying: true,
      ),
    );

    final row = find.byKey(const Key('check-for-updates-row'));
    expect(
      find.descendant(
        of: row,
        matching: find.byType(CircularProgressIndicator),
      ),
      findsOneWidget,
    );
    expect(tester.widget<SettingsRow>(row).onTap, isNull);
  });

  testWidgets(
    'an install-without-asking row (Android) installs on the first press, '
    'with no dialog',
    (tester) async {
      _FakeUpdateNotifier.checks = 0;
      await _pump(
        tester,
        updateState: const UpdateState(
          manualCheck: ManualCheckBehaviour.installsWithoutAsking,
        ),
      );

      final row = find.byKey(const Key('check-for-updates-row'));
      expect(
        find.descendant(
          of: row,
          matching: find.text('Check and install updates'),
        ),
        findsOneWidget,
      );

      await tester.ensureVisible(row);
      await tester.pump();
      await tester.tap(row);
      await tester.pumpAndSettle();

      expect(find.byType(GlassDialog), findsNothing);
      expect(_FakeUpdateNotifier.checks, 1);
    },
  );

  testWidgets('a Flatpak check-and-install row still asks first', (
    tester,
  ) async {
    _FakeUpdateNotifier.checks = 0;
    await _pump(
      tester,
      updateState: const UpdateState(
        manualCheck: ManualCheckBehaviour.checksAndInstalls,
      ),
    );

    final row = find.byKey(const Key('check-for-updates-row'));
    await tester.ensureVisible(row);
    await tester.pump();
    await tester.tap(row);
    await tester.pumpAndSettle();

    expect(find.byType(GlassDialog), findsOneWidget);
    expect(_FakeUpdateNotifier.checks, 0);
  });

  testWidgets('renders in Spanish under an es locale', (tester) async {
    await _pump(tester, locale: const Locale('es'));

    expect(find.text('Apariencia'), findsOneWidget);
    expect(find.text('Ajustes'), findsOneWidget);
    expect(find.text('Appearance'), findsNothing);
  });

  testWidgets('no row shows a raw relay url or peer count', (tester) async {
    await _pump(tester);

    // The Manage row subtitle mentions "peers" as a topic; assert against the
    // diagnostics strings that used to leak onto this screen instead.
    expect(find.textContaining('relay.'), findsNothing);
    expect(find.text('Connected peers'), findsNothing);
    expect(find.textContaining('None connected'), findsNothing);
  });

  group('when preferences fail to load', () {
    testWidgets('the screen is not replaced by a full-page error', (
      tester,
    ) async {
      await _pump(tester, settings: null, fail: true);

      expect(find.byKey(const Key('settings-retry-row')), findsOneWidget);
      expect(find.text('Diagnostics'), findsOneWidget);
    });

    testWidgets('playback controls are disabled and offer a retry', (
      tester,
    ) async {
      await _pump(tester, settings: null, fail: true);

      expect(
        tester
            .widget<AppSwitch>(
              find.descendant(
                of: find.byKey(const Key('auto-skip-segments-switch')),
                matching: find.byType(AppSwitch),
              ),
            )
            .onChanged,
        isNull,
      );
      expect(find.text('Retry'), findsOneWidget);
    });
  });

  // updateCheckSubtitle's own coverage lives in update_card_test.dart now,
  // alongside the card that shares its Flatpak wording.

  group('remote control registration status', () {
    testWidgets('shows the retry row only when registration has failed', (
      tester,
    ) async {
      await _pump(
        tester,
        registration: const RegistrationFailed(
          'could not reach the server',
          3,
          null,
        ),
      );

      expect(find.byKey(const Key('remote-control-retry-row')), findsOneWidget);
      expect(
        find.text('Not discoverable: could not reach the server'),
        findsOneWidget,
      );
    });

    testWidgets('hides the retry row once registration succeeds', (
      tester,
    ) async {
      await _pump(
        tester,
        registration: RegistrationSucceeded('abc', DateTime(2026, 9, 1)),
      );

      expect(find.byKey(const Key('remote-control-retry-row')), findsNothing);
      expect(find.text('Discoverable by your other devices'), findsOneWidget);
    });
  });

  testWidgets('has no crash-reporting switch of its own, even when the '
      'reporter can send', (tester) async {
    // The choice lives on the Diagnostics screen now.
    await _pump(
      tester,
      crashReporter: CrashReporter(
        client: MockClient((_) async => http.Response('{}', 201)),
        endpoint: Uri.parse('https://relay.test/crashes/report'),
        loadConsent: () async => false,
        loadAppContext: () async => const CrashAppContext(
          version: '',
          buildNumber: '',
          platform: '',
          osVersion: '',
          environment: '',
        ),
      ),
    );

    expect(find.byKey(const Key('crash-reporting-switch')), findsNothing);
  });

  testWidgets('scrolls its version footer clear of the dock', (tester) async {
    tester.view.physicalSize = const Size(599, 800);
    tester.view.devicePixelRatio = 1.0;
    tester.view.padding = const FakeViewPadding(bottom: 34);
    addTearDown(tester.view.reset);

    await _pump(
      tester,
      size: const Size(599, 800),
      version: '1.2.3',
      inShell: true,
    );

    await tester.drag(find.byType(ListView), const Offset(0, -5000));
    await tester.pumpAndSettle();

    expectClearsDock(
      tester,
      find.text('${BuildChannel.current.appName} 1.2.3'),
    );
  });

  group('iOS idiom', () {
    testWidgets('iOS root lists every category', (tester) async {
      await _pump(tester, idiom: SettingsIdiom.ios);

      for (final c in SettingsCategory.values) {
        expect(find.byKey(Key('settings-root-${c.name}')), findsOneWidget);
      }
      expect(find.byType(PlaybackVideoSection), findsNothing);
    });

    testWidgets('tapping a category pushes its page', (tester) async {
      await _pump(tester, idiom: SettingsIdiom.ios);

      final row = find.byKey(const Key('settings-root-playback'));
      final router = GoRouter.of(tester.element(row));
      await tester.tap(row);
      await tester.pumpAndSettle();

      expect(router.state.uri.path, '/settings/page/playback');
    });

    testWidgets('account row opens the bound instance', (tester) async {
      final nav = _RecordingNav();
      await _pump(
        tester,
        idiom: SettingsIdiom.ios,
        nav: nav,
        mydia: await _oneMydiaServer(),
      );

      final row = find.byKey(const Key('settings-account-row'));
      expect(row, findsOneWidget);
      expect(
        find.descendant(of: row, matching: find.text('admin')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: row, matching: find.text('mydia.local:4000')),
        findsOneWidget,
      );

      final activeId = ProviderScope.containerOf(tester.element(row))
          .read(activeSourceIdProvider);
      expect(activeId, isNotNull);
      await tester.tap(row);
      await tester.pump();

      expect(nav.instances, [activeId]);
    });

    testWidgets('several Mydia accounts leave the account row out', (
      tester,
    ) async {
      await _pump(tester, idiom: SettingsIdiom.ios);

      expect(find.byKey(const Key('settings-account-row')), findsNothing);
    });

    testWidgets('a nameless single account reads as signed in', (tester) async {
      await _pump(
        tester,
        idiom: SettingsIdiom.ios,
        settings: const UserSettings(
          serverUrl: 'mydia.local:4000',
          username: '',
        ),
        mydia: await _oneMydiaServer(),
      );

      final row = find.byKey(const Key('settings-account-row'));
      expect(row, findsOneWidget);
      expect(
        find.descendant(
          of: row,
          matching: find.text(
            tester.element(row).l10n.settingsIdentitySignedIn,
          ),
        ),
        findsOneWidget,
      );
    });

    testWidgets('no Mydia account leaves the account row out', (tester) async {
      await _pump(
        tester,
        idiom: SettingsIdiom.ios,
        mydia: (
          store: InMemorySourceStore(),
          secrets: SourceSecrets(MockAuthStorage()),
        ),
      );

      expect(find.byKey(const Key('settings-root-playback')), findsOneWidget);
      expect(find.byKey(const Key('settings-account-row')), findsNothing);
    });

    testWidgets('the navigation bar ends with the cast button', (tester) async {
      await _pump(
        tester,
        idiom: SettingsIdiom.ios,
        extraOverrides: castCapableOverrides(),
      );

      expect(
        find.descendant(
          of: find.byKey(AppleSettingsRoot.castKey),
          matching: find.byKey(const Key('cast-button')),
        ),
        findsOneWidget,
      );
    });

    testWidgets('a build that cannot cast shows no cast button', (
      tester,
    ) async {
      await _pump(
        tester,
        idiom: SettingsIdiom.ios,
        extraOverrides: [
          castCapabilitiesProvider.overrideWithValue(
            const CastCapabilities.none(),
          ),
        ],
      );

      expect(find.byKey(AppleSettingsRoot.castKey), findsOneWidget);
      expect(find.byKey(const Key('cast-button')), findsNothing);
    });

    testWidgets('material idiom still builds the long page', (tester) async {
      await _pump(tester);

      expect(find.byType(PlaybackVideoSection), findsOneWidget);
      expect(find.byKey(const Key('settings-root-playback')), findsNothing);
    });
  });
}
