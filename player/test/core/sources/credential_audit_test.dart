import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/auth/auth_storage.dart';
import 'package:player/core/sources/credential_audit.dart';
import 'package:player/core/sources/files/files_account.dart';
import 'package:player/core/sources/mydia/mydia_source.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/sources/store/source_records.dart';
import 'package:player/core/sources/store/source_secrets.dart';
import 'package:player/core/sources/store/source_store.dart';

import '../../test_utils/mock_auth_storage.dart';
import '../../test_utils/no_downloads.dart';

/// A keychain that can tell "absent" from "could not read", as the native one
/// does.
class _StrictStorage extends MockAuthStorage implements StrictAuthRead {
  @override
  Future<String?> readStrict(String key) => read(key);
}

SourceAccountRecord _record(
  String id,
  SourceKind kind, {
  bool needsReauth = false,
  bool withConnection = true,
}) => SourceAccountRecord(
  account: ProviderAccount(
    id: id,
    kind: kind,
    displayName: 'Server $id',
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
      connections: [
        if (withConnection)
          ServerConnection(uri: Uri.parse('https://$id.example.test')),
      ],
    ),
  ],
  addedAtMs: 0,
);

String _tokenKey(String id) => 'source/$id/account_token';

Future<bool> _neverAsked(SourceAccountRecord r) =>
    throw StateError('asked about ${r.account.id}');

void main() {
  late _StrictStorage storage;
  late SourceSecrets secrets;

  setUp(() {
    storage = _StrictStorage();
    secrets = SourceSecrets(storage);
  });

  Future<List<String>> audit(
    List<SourceAccountRecord> records, {
    Future<bool> Function(SourceAccountRecord) stashRefuses = _neverAsked,
  }) => accountsMissingCredentials(
    SourceSnapshot(accounts: records),
    secrets,
    stashRefusesWithoutKey: stashRefuses,
  );

  test('lists accounts whose required token is absent', () async {
    storage.seedData({_tokenKey('pfull'): 'tok'});
    final missing = await audit([
      _record('mgone', SourceKind.mydia),
      _record('pgone', SourceKind.plex),
      _record('jgone', SourceKind.jellyfin),
      _record('pfull', SourceKind.plex),
    ]);
    expect(missing, ['mgone', 'pgone', 'jgone']);
  });

  test('a read the keychain refuses is not taken as absent', () async {
    storage.failReadKeys.add(_tokenKey('mlocked'));
    expect(await audit([_record('mlocked', SourceKind.mydia)]), isEmpty);
  });

  test('storage that cannot tell absent from failed audits nothing', () async {
    final missing = await accountsMissingCredentials(
      SourceSnapshot(accounts: [_record('mgone', SourceKind.mydia)]),
      SourceSecrets(MockAuthStorage()),
      stashRefusesWithoutKey: _neverAsked,
    );
    expect(missing, isEmpty);
  });

  test('skips accounts already flagged', () async {
    expect(
      await audit([_record('mgone', SourceKind.mydia, needsReauth: true)]),
      isEmpty,
    );
  });

  test('a Stash server without a key is listed only if it wants one', () async {
    storage.seedData({_tokenKey('stkey'): 'key'});
    final asked = <String>[];
    final missing = await audit(
      [
        _record('stopen', SourceKind.stash),
        _record('stauth', SourceKind.stash),
        _record('stkey', SourceKind.stash),
      ],
      stashRefuses: (r) async {
        asked.add(r.account.id);
        return r.account.id == 'stauth';
      },
    );
    expect(missing, ['stauth']);
    expect(asked, ['stopen', 'stauth']);
  });

  test('a Stash check that fails leaves the account alone', () async {
    final missing = await audit([
      _record('stdown', SourceKind.stash),
    ], stashRefuses: (_) async => throw StateError('unreachable'));
    expect(missing, isEmpty);
  });

  test('files: shares need credentials, local folders do not', () async {
    const smb = 's0123456789abcdef';
    final missing = await audit([
      _record(kFilesLocalAccountId, SourceKind.files, withConnection: false),
      _record(smb, SourceKind.files),
    ]);
    expect(missing, [smb]);
  });

  Future<ProviderContainer> containerWith(
    List<SourceAccountRecord> records,
  ) async {
    final store = InMemorySourceStore();
    for (final r in records) {
      await store.putAccount(r);
    }
    final container = ProviderContainer(
      overrides: [
        ...noHiveOverrides,
        sourceStoreProvider.overrideWith((ref) async => store),
        sourceSecretsProvider.overrideWithValue(secrets),
      ],
    );
    addTearDown(container.dispose);
    await container.read(sourceRecordsProvider.future);
    return container;
  }

  Map<String, bool> flags(ProviderContainer container) => {
    for (final r in container.read(sourceRecordsProvider).requireValue.accounts)
      r.account.id: r.account.needsReauth,
  };

  test('credentialAuditProvider flags what is missing', () async {
    storage.seedData({_tokenKey('pfull'): 'tok'});
    final container = await containerWith([
      _record('mgone', SourceKind.mydia),
      _record('pfull', SourceKind.plex),
    ]);

    await container.read(credentialAuditProvider.future);

    expect(flags(container), {'mgone': true, 'pfull': false});
  });

  group('a Mydia source with no stored credentials', () {
    Future<Map<String, bool>> request() async {
      final record = _record('mgone', SourceKind.mydia);
      final container = await containerWith([record]);
      final source =
          container.read(mediaSourceProvider(record.sources.single.id))!
              as MydiaSource;
      // The mock's refused read throws where the native one answers null;
      // either way the request fails.
      await expectLater(source.client.credentials(), throwsA(anything));
      for (var i = 0; i < 20; i++) {
        await Future<void>.delayed(Duration.zero);
      }
      return flags(container);
    }

    test('flags the account when the keychain says they are gone', () async {
      expect(await request(), {'mgone': true});
    });

    test('leaves it alone when the keychain cannot be read', () async {
      storage.failReadKeys.add(_tokenKey('mgone'));
      expect(await request(), {'mgone': false});
    });
  });
}
