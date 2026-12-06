import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:player/core/router/page_cover_observer.dart';
import 'package:player/core/sources/credential_audit.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/sources/store/source_records.dart';
import 'package:player/core/sources/store/source_secrets.dart';
import 'package:player/core/sources/store/source_store.dart';
import 'package:player/l10n/gen/app_localizations.dart';
import 'package:player/presentation/screens/settings/settings_nav.dart';
import 'package:player/presentation/widgets/sign_in_again_prompt.dart';

import '../../test_utils/mock_auth_storage.dart';
import '../../test_utils/no_downloads.dart';

class _ReauthNav implements SettingsNav {
  final reauths = <(SourceKind, String)>[];

  @override
  void reauth(SourceKind kind, String accountId) =>
      reauths.add((kind, accountId));

  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

SourceAccountRecord _record(
  String id,
  SourceKind kind, {
  bool needsReauth = false,
}) => SourceAccountRecord(
  account: ProviderAccount(
    id: id,
    kind: kind,
    displayName: 'Account $id',
    storageNamespace: 'source/$id',
    activeProfileId: 'owner',
    needsReauth: needsReauth,
  ),
  profiles: [
    SourceProfile(id: 'owner', accountId: id, name: 'Owner', isOwner: true),
  ],
  servers: [
    SourceServer(
      id: 'main',
      accountId: id,
      profileId: 'owner',
      name: 'Server $id',
    ),
  ],
  addedAtMs: 0,
);

void main() {
  late _ReauthNav nav;
  late ProviderContainer container;

  Future<void> pump(
    WidgetTester tester,
    List<SourceAccountRecord> records, {
    ShellPopupObserver? popups,
  }) async {
    final store = InMemorySourceStore();
    for (final r in records) {
      await store.putAccount(r);
    }
    nav = _ReauthNav();
    container = ProviderContainer(
      overrides: [
        ...noHiveOverrides,
        sourceStoreProvider.overrideWith((ref) async => store),
        sourceSecretsProvider.overrideWithValue(
          SourceSecrets(MockAuthStorage()),
        ),
        credentialAuditProvider.overrideWith((ref) async {}),
        if (popups != null)
          shellPopupObserverProvider.overrideWithValue(popups),
      ],
    );
    addTearDown(container.dispose);
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: SettingsNavScope(
            nav: nav,
            child: const SignInAgainPrompt(child: Scaffold(body: Text('home'))),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
  }

  final sheet = find.byKey(const Key('sign-in-again-sheet'));

  testWidgets('stays closed when every server is signed in', (tester) async {
    await pump(tester, [_record('stok', SourceKind.stash)]);
    expect(sheet, findsNothing);
  });

  testWidgets('lists each account that needs signing in once', (tester) async {
    await pump(tester, [
      _record('mgone', SourceKind.mydia, needsReauth: true),
      _record('stok', SourceKind.stash),
      _record('stgone', SourceKind.stash, needsReauth: true),
    ]);
    expect(sheet, findsOneWidget);
    expect(find.byKey(const ValueKey('sign-in-again-mgone')), findsOneWidget);
    expect(find.byKey(const ValueKey('sign-in-again-stgone')), findsOneWidget);
    expect(find.byKey(const ValueKey('sign-in-again-stok')), findsNothing);
  });

  testWidgets('Sign in opens that account\'s sign-in', (tester) async {
    await pump(tester, [
      _record('stgone', SourceKind.stash, needsReauth: true),
    ]);
    await tester.tap(find.byKey(const ValueKey('sign-in-again-go-stgone')));
    await tester.pumpAndSettle();
    expect(sheet, findsNothing);
    expect(nav.reauths, [(SourceKind.stash, 'stgone')]);
  });

  testWidgets('Later holds until another account needs signing in', (
    tester,
  ) async {
    await pump(tester, [
      _record('mgone', SourceKind.mydia, needsReauth: true),
      _record('stok', SourceKind.stash),
    ]);
    await tester.tap(find.byKey(const Key('sign-in-again-later')));
    await tester.pumpAndSettle();
    expect(sheet, findsNothing);
    expect(nav.reauths, isEmpty);

    // A records write rebuilds the prompt; nothing new, so nothing asks.
    await container.read(sourceRecordsProvider.notifier).setActive(null);
    await tester.pumpAndSettle();
    expect(sheet, findsNothing);

    await container
        .read(sourceRecordsProvider.notifier)
        .markNeedsReauth('stok', true);
    await tester.pumpAndSettle();
    expect(sheet, findsOneWidget);
    expect(find.byKey(const ValueKey('sign-in-again-stok')), findsOneWidget);
  });

  testWidgets('closes itself once nothing needs signing in', (tester) async {
    await pump(tester, [_record('mgone', SourceKind.mydia, needsReauth: true)]);
    await container
        .read(sourceRecordsProvider.notifier)
        .markNeedsReauth('mgone', false);
    await tester.pumpAndSettle();
    expect(sheet, findsNothing);
  });

  testWidgets('waits while a sheet is open on the shell navigator', (
    tester,
  ) async {
    final popups = ShellPopupObserver();
    final popup = RawDialogRoute<void>(
      pageBuilder: (_, _, _) => const SizedBox(),
    );
    popups.didPush(popup, null);
    await pump(tester, [
      _record('mgone', SourceKind.mydia, needsReauth: true),
    ], popups: popups);
    expect(sheet, findsNothing);

    popups.didPop(popup, null);
    await tester.pumpAndSettle();
    expect(sheet, findsOneWidget);
  });

  testWidgets('Later also covers accounts flagged while it was open', (
    tester,
  ) async {
    await pump(tester, [
      _record('mgone', SourceKind.mydia, needsReauth: true),
      _record('stok', SourceKind.stash),
    ]);
    await container
        .read(sourceRecordsProvider.notifier)
        .markNeedsReauth('stok', true);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('sign-in-again-stok')), findsOneWidget);

    await tester.tap(find.byKey(const Key('sign-in-again-later')));
    await tester.pumpAndSettle();
    await container.read(sourceRecordsProvider.notifier).setActive(null);
    await tester.pumpAndSettle();
    expect(sheet, findsNothing);
  });
}
