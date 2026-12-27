import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/backup/backup_providers.dart';
import 'package:player/core/p2p/peer_group_roster.dart';
import 'package:player/core/p2p/peer_sync_service.dart';
import 'package:player/core/p2p/peer_sync_store.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/sources/store/source_records.dart';
import 'package:player/core/sources/store/source_secrets.dart';
import 'package:player/core/sources/store/source_store.dart';
import 'package:player/l10n/l10n.dart';
import 'package:player/presentation/screens/connections/account_detail_page.dart';
import 'package:player/presentation/screens/connections/connections_hub.dart';
import 'package:player/presentation/screens/connections/connections_overview.dart';
import 'package:player/presentation/screens/settings/settings_nav.dart';
import 'package:player/presentation/widgets/window_chrome/window_title_row.dart';

import '../../../test_utils/mock_auth_storage.dart';
import '../../../test_utils/no_downloads.dart';
import '../../../test_utils/toast_harness.dart';
import 'connections_hub_fixtures.dart';
import '../backup/fake_backup_controller.dart';
import '../backup/fake_backup_sync_service.dart';
import 'fake_peer_sync_service.dart';

/// Built per test, never cached: [hubDevice] stamps its sync time from the
/// wall clock, and CI runs the whole suite in one isolate, where a value
/// first read while tests are declared is minutes old once this one runs.
ConnectionsOverview _populated() => hubOverview(
  servers: [
    hubServer(
      'home',
      'Home Mydia',
      host: 'home.example.net',
      inAllServers: true,
    ),
    hubServer('plex-acc', 'Basement Plex', kind: SourceKind.plex),
  ],
  devices: [
    hubDevice('n1', 'Pixel phone', 'android'),
    hubDevice('n2', 'NAS', 'linux'),
  ],
);

/// Opens the real account detail page, as the router and the dialog do.
class _PushingNav extends RecordingNav {
  _PushingNav(this.navigatorKey);
  final GlobalKey<NavigatorState> navigatorKey;
  @override
  void openAccount(String accountId) {
    super.openAccount(accountId);
    navigatorKey.currentState?.push(
      MaterialPageRoute<void>(
        builder: (_) => AccountDetailPage(accountId: accountId),
      ),
    );
  }
}

class _Harness {
  _Harness(this.nav, this.service);
  final RecordingNav nav;
  final FakePeerSyncService service;
}

Future<_Harness> _pump(
  WidgetTester tester,
  ConnectionsOverview overview, {
  String? initialSection,
  SourceId? direct,
  bool settle = true,
  bool isWeb = false,
  FakeBackupSyncService? backup,
}) async {
  final nav = RecordingNav();
  final store = InMemoryPeerSyncStore();
  final service = FakePeerSyncService(
    store: store,
    isPaired: overview.isPaired,
  );
  final roster = PeerGroupRoster(
    store: store,
    localNodeId: () => service.localNodeId,
    isPeerConnected: (_) => true,
  );
  final relay = backup ?? FakeBackupSyncService();
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        connectionsOverviewProvider.overrideWithValue(overview),
        connectionsDirectSourceProvider.overrideWithValue(direct),
        peerSyncServiceProvider.overrideWithValue(service),
        peerSyncStoreProvider.overrideWithValue(store),
        peerGroupRosterProvider.overrideWithValue(roster),
        isWebProvider.overrideWithValue(isWeb),
        backupSyncServiceProvider.overrideWithValue(relay),
        backupControllerProvider.overrideWithValue(
          FakeBackupController(relay: relay),
        ),
      ],
      child: MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: toastLayerBuilder,
        home: SettingsNavScope(
          nav: nav,
          child: ConnectionsHubScreen(initialSection: initialSection),
        ),
      ),
    ),
  );
  if (settle) {
    await tester.pumpAndSettle();
  } else {
    await tester.pump();
  }
  return _Harness(nav, service);
}

void _phone(WidgetTester tester, {double height = 600}) {
  tester.view.physicalSize = Size(390, height);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
}

void main() {
  testWidgets('Backup lives in Settings, not the hub', (tester) async {
    _phone(tester, height: 2400);
    await _pump(tester, _populated());
    expect(find.byKey(const Key('backup-switch')), findsNothing);
  });

  testWidgets('a join into the group backup toasts once, with a way there', (
    tester,
  ) async {
    _phone(tester);
    final backup = FakeBackupSyncService()
      ..isEnabled = true
      ..statusNotifier.value = const BackupIdle(null);
    final harness = await _pump(tester, _populated(), backup: backup);

    await tester.ensureVisible(find.byKey(const Key('connections-enter-code')));
    await tester.tap(find.byKey(const Key('connections-enter-code')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const Key('pair-code-input')), 'ABC123');
    // Pairing adopts the group's vault before it returns.
    backup.joinedNoticeNotifier.value = true;
    await tester.tap(find.byKey(const Key('pair-submit-code-button')));
    await tester.pumpAndSettle();

    expect(
      find.text('This device now backs up together with your linked players'),
      findsWidgets,
    );
    expect(
      backup.calls,
      contains('acknowledgeJoinedNotice'),
      reason: 'shown once: the toast marks it seen',
    );
    expect(find.byKey(const Key('backup-joined-notice')), findsNothing);

    await tester.tap(find.text('View'));
    await tester.pumpAndSettle();
    expect(harness.nav.calls, contains('backup'));
  });

  testWidgets('renders sections', (tester) async {
    _phone(tester, height: 1400);
    await _pump(tester, _populated());

    expect(find.byKey(const Key('connections-this-device')), findsOneWidget);
    expect(find.text('Living room TV'), findsOneWidget);
    expect(
      find.text('Reaching 2 of 2 servers · synced 5 minutes ago'),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('connections-servers-section')),
      findsOneWidget,
    );
    expect(find.byKey(const Key('connections-server-home')), findsOneWidget);
    expect(
      find.byKey(const Key('connections-server-plex-acc')),
      findsOneWidget,
    );
    expect(find.text('Mydia · home.example.net'), findsOneWidget);
    expect(find.text('Plex · 1 server'), findsOneWidget);
    expect(find.byKey(const Key('manage-add')), findsOneWidget);
    expect(
      find.byKey(const Key('connections-devices-section')),
      findsOneWidget,
    );
    expect(find.byKey(const Key('connections-device-n1')), findsOneWidget);
    expect(find.byKey(const Key('connections-device-n2')), findsOneWidget);
    expect(
      find.text(
        'Linked players share their folders and network shares, and the '
        'progress in them.',
      ),
      findsOneWidget,
    );
    expect(find.byKey(const Key('connections-pair-cta')), findsOneWidget);
  });

  testWidgets('every server tap, Mydia included, opens its account', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    final h = await _pump(tester, _populated());

    await tester.tap(find.byKey(const Key('connections-server-home')));
    await tester.pump();
    expect(h.nav.calls, ['account home']);

    await tester.tap(find.byKey(const Key('connections-server-plex-acc')));
    await tester.pump();
    expect(h.nav.calls.last, 'account plex-acc');

    await tester.tap(find.byKey(const Key('manage-add')));
    await tester.pump();
    expect(h.nav.calls.last, 'add');
  });

  testWidgets('a Mydia account\'s lock control is reachable from the hub', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    final server = hubServer('home', 'Home Mydia');
    final sources = InMemorySourceStore();
    await sources.putAccount(server.record);
    final navigatorKey = GlobalKey<NavigatorState>();
    final nav = _PushingNav(navigatorKey);
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          ...noHiveOverrides,
          sourceStoreProvider.overrideWith((ref) async => sources),
          sourceSecretsProvider.overrideWithValue(
            SourceSecrets(MockAuthStorage()),
          ),
          connectionsOverviewProvider.overrideWithValue(
            hubOverview(servers: [server]),
          ),
          connectionsDirectSourceProvider.overrideWithValue(null),
          backupControllerProvider.overrideWithValue(FakeBackupController()),
        ],
        child: MaterialApp(
          navigatorKey: navigatorKey,
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          builder: (context, child) => SettingsNavScope(
            nav: nav,
            child: toastLayerBuilder(context, child),
          ),
          home: const ConnectionsHubScreen(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('connections-server-home')));
    await tester.pumpAndSettle();

    expect(find.byType(AccountDetailPage), findsOneWidget);
    expect(find.byKey(const Key('manage-lock-srv')), findsOneWidget);
    expect(find.byKey(const Key('manage-settings-home')), findsOneWidget);
  });

  testWidgets('this device and device cards word their meta as one phrase', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    await _pump(
      tester,
      hubOverview(devices: [hubDevice('n1', 'Pixel phone', 'android')]),
    );
    // No servers: the synced half stands alone and starts the sentence.
    expect(find.text('Synced 5 minutes ago'), findsOneWidget);
    expect(
      find.descendant(
        of: find.byKey(const Key('connections-device-n1')),
        matching: find.textContaining(' · synced 5 minutes ago'),
      ),
      findsOneWidget,
    );
  });

  testWidgets('chips reflect status', (tester) async {
    _phone(tester, height: 1400);
    await _pump(
      tester,
      hubOverview(
        servers: [
          hubServer('a', 'Home Mydia', inAllServers: true),
          hubServer(
            'b',
            'Basement Plex',
            kind: SourceKind.plex,
            status: ConnectionStatus.offline,
          ),
          hubServer(
            'c',
            'NAS',
            kind: SourceKind.jellyfin,
            status: ConnectionStatus.needsSignIn,
          ),
          hubServer('d', 'Stash box', kind: SourceKind.stash, locked: true),
        ],
      ),
    );

    Finder chip(String server, String text) => find.descendant(
      of: find.byKey(Key('connections-server-$server')),
      matching: find.text(text),
    );

    expect(chip('a', 'Online'), findsOneWidget);
    expect(chip('a', 'In All servers'), findsOneWidget);
    expect(chip('b', 'Offline'), findsOneWidget);
    expect(chip('c', 'Sign in again'), findsOneWidget);
    expect(chip('d', 'Locked'), findsOneWidget);
    expect(chip('d', 'In All servers'), findsNothing);
  });

  testWidgets('direct p2p replaces online on the reached Mydia', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    final server = hubServer('a', 'Home Mydia');
    await _pump(
      tester,
      hubOverview(servers: [server]),
      direct: mydiaSourceIdOf(server.record),
    );
    expect(find.text('Direct connection'), findsOneWidget);
    expect(find.text('Online'), findsNothing);
  });

  testWidgets(
    'direct p2p shows on a Mydia reached through a non-owner profile',
    (tester) async {
      _phone(tester, height: 1400);
      final server = hubServer('a', 'Home Mydia', kidProfile: true);
      final kid = server.record.sources.singleWhere((s) => !s.profile.isOwner);
      await _pump(tester, hubOverview(servers: [server]), direct: kid.id);
      expect(find.text('Direct connection'), findsOneWidget);
      expect(find.text('Online'), findsNothing);
    },
  );

  testWidgets('the route has a window title bar with a back button', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    await _pump(tester, _populated());
    expect(find.byType(WindowTitleBar), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(WindowTitleBar),
        matching: find.text('Servers & devices'),
      ),
      findsOneWidget,
    );
    expect(find.byType(AppBar), findsNothing);
  });

  testWidgets('pair buttons open the sheet in the right mode', (tester) async {
    _phone(tester, height: 1400);
    await _pump(tester, _populated());

    await tester.tap(find.byKey(const Key('connections-enter-code')));
    await tester.pumpAndSettle();
    final input = find.descendant(
      of: find.byKey(const Key('pair-code-input')),
      matching: find.byType(EditableText),
    );
    expect(input, findsOneWidget);
    expect(tester.widget<EditableText>(input).focusNode.hasFocus, isTrue);
  });

  testWidgets('show code opens the sheet with an offer', (tester) async {
    _phone(tester, height: 1400);
    final h = await _pump(tester, _populated());

    await tester.tap(find.byKey(const Key('connections-show-code')));
    await tester.pumpAndSettle();
    expect(h.service.startOfferCount, 1);
    expect(find.byKey(const Key('pair-active-code')), findsOneWidget);
  });

  testWidgets('sync now and leave group only when paired', (tester) async {
    _phone(tester, height: 1800);
    final h = await _pump(tester, _populated());

    await tester.tap(find.byKey(const Key('paired-sync-now-button')));
    await tester.pump();
    expect(h.service.syncAllCount, 1);

    await tester.tap(find.byKey(const Key('paired-leave-group-button')));
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(const Key('paired-leave-group-confirm-button')),
    );
    await tester.pumpAndSettle();
    expect(h.service.leaveGroupCount, 1);
  });

  testWidgets('no sync footer when not paired', (tester) async {
    _phone(tester, height: 1400);
    await _pump(tester, hubOverview(servers: [hubServer('a', 'Home Mydia')]));
    expect(find.byKey(const Key('paired-sync-now-button')), findsNothing);
    expect(find.byKey(const Key('paired-leave-group-button')), findsNothing);
  });

  testWidgets('remove device revokes the peer', (tester) async {
    _phone(tester, height: 1400);
    final h = await _pump(tester, _populated());

    await tester.tap(find.byKey(const Key('connections-device-menu-n1')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('remove-peer-n1')));
    await tester.pumpAndSettle();
    expect(h.service.revokePeerCalls, ['n1']);
  });

  testWidgets('initialSection devices scrolls the devices section into view', (
    tester,
  ) async {
    _phone(tester);
    await _pump(
      tester,
      hubOverview(
        servers: [
          for (var i = 0; i < 6; i++) hubServer('s$i', 'Home Mydia $i'),
        ],
        devices: [hubDevice('n1', 'Pixel phone', 'android')],
      ),
      initialSection: 'devices',
    );

    final top = tester.getTopLeft(
      find.byKey(const Key('connections-devices-section')),
    );
    expect(top.dy, greaterThanOrEqualTo(0));
    expect(top.dy, lessThan(600));
  });

  testWidgets('empty hub shows the add-server ghost and a quiet link row', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    final h = await _pump(tester, hubOverview());

    expect(
      find.byKey(const Key('connections-add-mydia-ghost')),
      findsOneWidget,
    );
    expect(find.text('Add a Mydia server'), findsOneWidget);
    expect(find.text('Recommended'), findsOneWidget);
    expect(find.byKey(const Key('connections-folders-section')), findsNothing);
    expect(find.byKey(const Key('connections-pair-cta')), findsNothing);
    expect(find.byKey(const Key('connections-pair-row')), findsOneWidget);
    expect(find.text('Link another Mydia Player'), findsOneWidget);
    expect(find.byKey(const Key('connections-devices-section')), findsNothing);

    await tester.tap(find.byKey(const Key('connections-add-mydia-ghost')));
    await tester.pump();
    expect(h.nav.calls, ['add mydia']);

    // The kind picker stays one tap away, on the Media servers header.
    expect(
      find.descendant(
        of: find.byKey(const Key('connections-media-servers-section')),
        matching: find.byKey(const Key('manage-add')),
      ),
      findsOneWidget,
    );
    await tester.tap(find.byKey(const Key('manage-add')));
    await tester.pump();
    expect(h.nav.calls.last, 'add');
  });

  testWidgets('media servers and folders are told apart, Mydia first', (
    tester,
  ) async {
    _phone(tester, height: 1800);
    // Saved last: the hub still puts Mydia on top.
    await _pump(
      tester,
      hubOverview(
        servers: [
          hubServer('flocal', 'This device', kind: SourceKind.files),
          hubServer('plex-acc', 'Basement Plex', kind: SourceKind.plex),
          hubServer('home', 'Home Mydia', host: 'home.example.net'),
        ],
      ),
    );

    final media = find.byKey(const Key('connections-media-servers-section'));
    final folders = find.byKey(const Key('connections-folders-section'));
    Finder card(String id) => find.byKey(Key('connections-server-$id'));
    double top(Finder f) => tester.getTopLeft(f).dy;

    expect(find.text('Media servers'), findsOneWidget);
    expect(find.text('Folders & network shares'), findsOneWidget);
    expect(find.descendant(of: media, matching: card('home')), findsOneWidget);
    expect(
      find.descendant(of: media, matching: card('plex-acc')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: folders, matching: card('flocal')),
      findsOneWidget,
    );
    expect(find.text('Local folders'), findsOneWidget);
    expect(top(card('home')), lessThan(top(card('plex-acc'))));
    expect(top(media), lessThan(top(folders)));
    // A folder is not a server that can be reached.
    expect(find.text('Reaching 2 of 2 servers'), findsOneWidget);
    expect(find.byKey(const Key('manage-add')), findsOneWidget);
    expect(find.byKey(const Key('connections-add-mydia-ghost')), findsNothing);
  });

  testWidgets('no folders: no folders section', (tester) async {
    _phone(tester, height: 1400);
    await _pump(tester, _populated());
    expect(find.byKey(const Key('connections-folders-section')), findsNothing);
  });

  testWidgets('only other servers: Mydia is still offered', (tester) async {
    _phone(tester, height: 1400);
    final h = await _pump(
      tester,
      hubOverview(
        servers: [
          hubServer('plex-acc', 'Basement Plex', kind: SourceKind.plex),
        ],
      ),
    );
    await tester.tap(find.byKey(const Key('connections-add-mydia-ghost')));
    await tester.pump();
    expect(h.nav.calls, ['add mydia']);
  });

  testWidgets('the quiet link row opens into the card', (tester) async {
    _phone(tester, height: 1400);
    await _pump(tester, hubOverview(servers: [hubServer('a', 'Home Mydia')]));
    expect(find.byKey(const Key('connections-show-code')), findsNothing);

    await tester.tap(find.byKey(const Key('connections-pair-row')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('connections-pair-row')), findsNothing);
    expect(find.byKey(const Key('connections-show-code')), findsOneWidget);
    expect(find.byKey(const Key('connections-enter-code')), findsOneWidget);
    // The row that held a remote's focus is gone: the card takes it over.
    expect(
      FocusManager.instance.primaryFocus?.context
          ?.findAncestorWidgetOfExactType<FilledButton>()
          ?.key,
      const Key('connections-show-code'),
    );
  });

  testWidgets('a folder library brings the link card forward, which claims '
      'nothing for media servers', (tester) async {
    _phone(tester, height: 1400);
    await _pump(
      tester,
      hubOverview(
        servers: [hubServer('flocal', 'This device', kind: SourceKind.files)],
      ),
    );
    expect(
      find.descendant(
        of: find.byKey(const Key('connections-pair-cta')),
        matching: find.textContaining('Not needed for media servers'),
      ),
      findsOneWidget,
    );
    // Nobody is linked yet, so nothing is shared.
    expect(find.text('Shared with your players'), findsNothing);
  });

  testWidgets('once linked, each folder says whether it is shared', (
    tester,
  ) async {
    _phone(tester, height: 2000);
    await _pump(
      tester,
      hubOverview(
        servers: [
          hubServer('flocal', 'This device', kind: SourceKind.files),
          hubServer('x', 'Private', kind: SourceKind.files, hidden: true),
        ],
        devices: [
          hubDevice(
            'n1',
            'Desktop',
            'linux',
            shares: const [
              SharedLibrary(name: 'This device', local: true),
              SharedLibrary(name: 'nas/Films', local: false),
            ],
          ),
        ],
      ),
    );
    Finder chip(String id, String text) => find.descendant(
      of: find.byKey(Key('connections-server-$id')),
      matching: find.text(text),
    );
    expect(chip('flocal', 'Shared with your players'), findsOneWidget);
    expect(chip('x', 'Hidden, not shared'), findsOneWidget);
    expect(find.text('Shares Local folders, nas/Films'), findsOneWidget);
  });

  testWidgets('the link sheet names what this device will share, never a '
      'hidden library', (tester) async {
    _phone(tester, height: 2000);
    await _pump(
      tester,
      hubOverview(
        servers: [
          hubServer('flocal', 'This device', kind: SourceKind.files),
          hubServer('x', 'Private', kind: SourceKind.files, hidden: true),
          hubServer('home', 'Home Mydia'),
        ],
      ),
    );
    await tester.tap(find.byKey(const Key('connections-show-code')));
    await tester.pumpAndSettle();
    expect(find.text('This device will share: Local folders'), findsOneWidget);
  });

  testWidgets('loading servers shows a progress indicator, not the ghost', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    await _pump(tester, hubOverview(serversLoading: true), settle: false);
    expect(
      find.byKey(const Key('connections-servers-loading')),
      findsOneWidget,
    );
    expect(find.byKey(const Key('connections-add-mydia-ghost')), findsNothing);
  });

  testWidgets('a failed server read says so instead of inviting an add', (
    tester,
  ) async {
    _phone(tester, height: 1400);
    await _pump(tester, hubOverview(serversFailed: true));
    expect(find.byKey(const Key('connections-servers-failed')), findsOneWidget);
    expect(find.text('Could not read the saved servers.'), findsOneWidget);
    expect(find.byKey(const Key('connections-add-mydia-ghost')), findsNothing);
    expect(find.byKey(const Key('connections-folders-section')), findsNothing);
    expect(
      find.descendant(
        of: find.byKey(const Key('connections-servers-section')),
        matching: find.byKey(const Key('show-hidden-sources')),
      ),
      findsOneWidget,
    );
  });

  // Builders, not overviews: this list is evaluated while tests are declared.
  for (final (name, overview) in <(String, ConnectionsOverview Function())>[
    ('empty', hubOverview),
    ('loading', () => hubOverview(serversLoading: true)),
    ('failed', () => hubOverview(serversFailed: true)),
    ('populated', _populated),
  ]) {
    testWidgets('the servers section ends with show hidden servers ($name)', (
      tester,
    ) async {
      _phone(tester, height: 1400);
      await _pump(tester, overview(), settle: false);
      final row = find.descendant(
        of: find.byKey(const Key('connections-servers-section')),
        matching: find.byKey(const Key('show-hidden-sources')),
      );
      expect(row, findsOneWidget);
      expect(find.text('Show hidden servers'), findsOneWidget);
    });
  }
}
