import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:player/core/sources/connection/connection_refresh_bus.dart';
import 'package:player/core/sources/connection/source_reconnector.dart';
import 'package:player/core/sources/jellyfin/jellyfin_identity.dart';
import 'package:player/core/sources/jellyfin/jellyfin_media_source.dart';
import 'package:player/core/sources/media_source.dart';
import 'package:player/core/sources/plex/plex_identity.dart';
import 'package:player/core/sources/plex/plex_media_source.dart';
import 'package:player/core/sources/source.dart';
import 'package:player/core/sources/source_factories.dart';
import 'package:player/core/sources/source_http.dart';
import 'package:player/core/sources/sources_providers.dart';
import 'package:player/core/sources/stash/stash_media_source.dart';
import 'package:player/core/sources/store/source_records.dart';
import 'package:player/core/sources/store/source_secrets.dart';
import 'package:player/core/sources/store/source_store.dart';
import 'package:player/domain/sources/library.dart';
import 'package:player/domain/sources/source_error.dart';

import '../../test_utils/mock_auth_storage.dart';
import 'jellyfin/fake_jellyfin_server.dart';
import 'jellyfin/jellyfin_media_source_test.dart'
    show jellyfinRecord, jellyfinSid;
import '../../test_utils/no_downloads.dart';
import 'plex/fake_plex_server.dart';
import 'plex/plex_tv_client_test.dart' show resourcesJson;
import 'stash/fake_stash_server.dart';
import 'stash/stash_media_source_test.dart' show stashRecord;

final atticRecord = SourceAccountRecord(
  account: const ProviderAccount(
    id: 'acc1',
    kind: SourceKind.plex,
    displayName: 'quill',
    storageNamespace: 'source/acc1',
    activeProfileId: 'owner',
  ),
  profiles: const [
    SourceProfile(id: 'owner', accountId: 'acc1', name: 'Quill', isOwner: true),
  ],
  servers: [
    SourceServer(
      id: FakePlexServer.machineId,
      accountId: 'acc1',
      profileId: 'owner',
      name: 'Attic',
      machineIdentifier: FakePlexServer.machineId,
      connections: [ServerConnection(uri: FakePlexServer.base, local: true)],
    ),
  ],
  addedAtMs: 0,
);

const atticId = SourceId('acc1:owner:aa11');

Future<http.Response> _forward(http.Client inner, http.Request request) async {
  final copy = http.Request(request.method, request.url)
    ..headers.addAll(request.headers)
    ..bodyBytes = request.bodyBytes;
  return http.Response.fromStream(await inner.send(copy));
}

Future<void> settle() async {
  for (var i = 0; i < 20; i++) {
    await Future<void>.delayed(Duration.zero);
  }
}

Future<ProviderContainer> containerFor({
  required SourceAccountRecord record,
  required SourceHttp http,
  required Map<String, String> secrets,
}) async {
  final store = InMemorySourceStore();
  await store.putAccount(record);
  final storage = MockAuthStorage();
  for (final e in secrets.entries) {
    await storage.write(e.key, e.value);
  }
  final container = ProviderContainer(
    overrides: [
      ...noHiveOverrides,
      sourceStoreProvider.overrideWith((ref) async => store),
      sourceSecretsProvider.overrideWithValue(SourceSecrets(storage)),
      sourceHttpProvider.overrideWithValue(http),
      plexIdentityProvider.overrideWith(
        (ref) async => const PlexIdentity(
          clientIdentifier: 'cid',
          version: '1',
          platform: 'Linux',
        ),
      ),
      jellyfinIdentityProvider.overrideWith(
        (ref) async => const JellyfinIdentity(
          deviceId: 'dev1',
          version: '1',
          deviceName: 'Mydia Player on Linux',
        ),
      ),
    ],
  );
  addTearDown(container.dispose);
  await container.read(sourceRecordsProvider.future);
  container.read(sourceReconnectorProvider);
  return container;
}

/// Throws on the first read of [key], then behaves.
class _FlakyStorage extends MockAuthStorage {
  _FlakyStorage(this.key);
  final String key;
  int failures = 1;

  @override
  Future<String?> read(String key) async {
    if (key == this.key && failures > 0) {
      failures--;
      throw Exception('keychain locked');
    }
    return super.read(key);
  }
}

void main() {
  late FakePlexServer plex;
  late ProviderContainer container;

  setUp(() async {
    plex = FakePlexServer();
    container = await containerFor(
      record: atticRecord,
      http: SourceHttp(client: plex.client),
      secrets: {'source/acc1/owner/aa11/token': FakePlexServer.token},
    );
  });

  test('builds a live Plex source that browses', () async {
    final media = container.read(mediaSourceProvider(atticId));
    expect(media, isA<PlexMediaSource>());
    expect(await media!.libraries(), hasLength(2));
    expect(media.connection, SourceConnectionStatus.local);
  });

  test('a 401 flags the account without rebuilding the source', () async {
    final media = container.read(mediaSourceProvider(atticId))!;
    await media.libraries();
    plex.status = 401;
    await expectLater(media.libraries(), throwsA(isA<SourceException>()));
    await settle();
    expect(
      container.read(thirdPartySourcesProvider).single.account.needsReauth,
      isTrue,
    );
    expect(
      identical(container.read(mediaSourceProvider(atticId)), media),
      isTrue,
    );
  });

  test('a resume ping makes the source look again', () async {
    final media = container.read(mediaSourceProvider(atticId))!;
    await media.libraries();
    int probes() =>
        plex.requests.where((r) => r.url.path == '/identity').length;
    final before = probes();
    container
        .read(connectionRefreshBusProvider)
        .ping(ConnectionRefreshReason.resume);
    await settle();
    expect(probes(), greaterThan(before));
  });

  test('removing the account removes the source', () async {
    container.listen(mediaSourceProvider(atticId), (_, _) {});
    await container.read(sourceRecordsProvider.notifier).removeAccount('acc1');
    expect(container.read(mediaSourceProvider(atticId)), isNull);
  });

  test('builds a Stash source from the stored API key', () async {
    final stash = FakeStashServer();
    final c = await containerFor(
      record: stashRecord,
      http: SourceHttp(client: stash.client),
      secrets: {'source/st1/account_token': FakeStashServer.apiKey},
    );
    final media = c.read(mediaSourceProvider(const SourceId('st1:owner:main')));
    expect(media, isA<StashMediaSource>());
    expect(
      (await media!.browse(
        (await media.libraries()).single.ref,
        const BrowseQuery(),
      )).items,
      hasLength(5),
    );
  });

  test('a failed credential read is retried, not cached forever', () async {
    final stash = FakeStashServer();
    final store = InMemorySourceStore();
    await store.putAccount(stashRecord);
    final storage = _FlakyStorage('source/st1/account_token');
    await storage.write('source/st1/account_token', FakeStashServer.apiKey);
    final c = ProviderContainer(
      overrides: [
        ...noHiveOverrides,
        sourceStoreProvider.overrideWith((ref) async => store),
        sourceSecretsProvider.overrideWithValue(SourceSecrets(storage)),
        sourceHttpProvider.overrideWithValue(SourceHttp(client: stash.client)),
      ],
    );
    addTearDown(c.dispose);
    await c.read(sourceRecordsProvider.future);
    final media = c.read(
      mediaSourceProvider(const SourceId('st1:owner:main')),
    )!;

    final library = (await media.libraries()).single.ref;
    // The first read may fail wherever it lands (the probe or the request).
    await media
        .browse(library, const BrowseQuery())
        .then<void>((_) {}, onError: (Object _) {});
    final page = await media.browse(library, const BrowseQuery());
    expect(page.items, isNotEmpty);
    expect(storage.failures, 0);
  });

  test('the servers of one account share a single plex.tv re-read', () async {
    var resourceCalls = 0;
    final inner = plex.client;
    final client = MockClient((request) async {
      if (request.url.path == '/api/v2/resources') {
        resourceCalls++;
        return http.Response(resourcesJson, 200);
      }
      return _forward(inner, request);
    });
    final twoServers = SourceAccountRecord(
      account: atticRecord.account,
      profiles: atticRecord.profiles,
      servers: [
        atticRecord.servers.single,
        SourceServer(
          id: 'bb22',
          accountId: 'acc1',
          profileId: 'owner',
          name: "Cousin's Box",
          machineIdentifier: 'bb22',
          connections: [
            ServerConnection(uri: FakePlexServer.base, local: true),
          ],
        ),
      ],
      addedAtMs: 0,
    );
    final c = await containerFor(
      record: twoServers,
      http: SourceHttp(client: client),
      secrets: {
        'source/acc1/account_token': 'acct',
        'source/acc1/owner/aa11/token': FakePlexServer.token,
        'source/acc1/owner/bb22/token': FakePlexServer.token,
      },
    );
    final first = c.read(mediaSourceProvider(atticId))!;
    final second = c.read(
      mediaSourceProvider(const SourceId('acc1:owner:bb22')),
    )!;
    await first.libraries();
    await second.checkConnection();
    c.read(connectionRefreshBusProvider).ping(ConnectionRefreshReason.resume);
    await settle();
    expect(resourceCalls, 1);
  });

  test(
    'a resume ping checks an unreachable Plex source once, not twice',
    () async {
      var identityProbes = 0;
      final client = MockClient((request) async {
        if (request.url.path == '/identity') {
          identityProbes++;
          return http.Response('', 500);
        }
        return _forward(plex.client, request);
      });
      final c = await containerFor(
        record: atticRecord,
        http: SourceHttp(client: client),
        secrets: {'source/acc1/owner/aa11/token': FakePlexServer.token},
      );
      final media = c.read(mediaSourceProvider(atticId))!;
      await media.checkConnection();
      expect(media.connection, SourceConnectionStatus.unreachable);
      final before = identityProbes;
      c.read(connectionRefreshBusProvider).ping(ConnectionRefreshReason.resume);
      await settle();
      expect(identityProbes - before, 1);
    },
  );

  test('a Home user re-reads plex.tv with their own token', () async {
    final resourceTokens = <String?>[];
    final inner = plex.client;
    final client = MockClient((request) async {
      if (request.url.path == '/api/v2/resources') {
        resourceTokens.add(request.headers['X-Plex-Token']);
        return http.Response(resourcesJson, 200);
      }
      return _forward(inner, request);
    });
    final kidRecord = SourceAccountRecord(
      account: atticRecord.account.copyWith(activeProfileId: 'kid0001'),
      profiles: const [
        SourceProfile(
          id: 'kid0001',
          accountId: 'acc1',
          name: 'Pip',
          isOwner: false,
        ),
      ],
      servers: [
        SourceServer(
          id: FakePlexServer.machineId,
          accountId: 'acc1',
          profileId: 'kid0001',
          name: 'Attic',
          machineIdentifier: FakePlexServer.machineId,
          connections: [
            ServerConnection(uri: FakePlexServer.base, local: true),
          ],
        ),
      ],
      addedAtMs: 0,
    );
    final c = await containerFor(
      record: kidRecord,
      http: SourceHttp(client: client),
      secrets: {
        'source/acc1/account_token': 'acct',
        'source/acc1/kid0001/user_token': 'kid-token',
        'source/acc1/kid0001/aa11/token': FakePlexServer.token,
      },
    );
    final media = c.read(
      mediaSourceProvider(const SourceId('acc1:kid0001:aa11')),
    )!;
    await media.libraries();
    c.read(connectionRefreshBusProvider).ping(ConnectionRefreshReason.resume);
    await settle();
    expect(resourceTokens, isNotEmpty);
    expect(resourceTokens, everyElement('kid-token'));
  });

  test(
    'a re-read begun before a switch does not touch the new profile',
    () async {
      final release = Completer<void>();
      var resourceCalls = 0;
      final inner = plex.client;
      final client = MockClient((request) async {
        if (request.url.path == '/api/v2/resources') {
          resourceCalls++;
          await release.future;
          return http.Response(resourcesJson, 200);
        }
        return _forward(inner, request);
      });
      SourceServer server(String id, String profileId) => SourceServer(
        id: id,
        accountId: 'acc1',
        profileId: profileId,
        name: id,
        machineIdentifier: id,
        connections: [ServerConnection(uri: FakePlexServer.base, local: true)],
      );
      final kidRecord = SourceAccountRecord(
        account: atticRecord.account.copyWith(activeProfileId: 'kid0001'),
        profiles: const [
          SourceProfile(
            id: 'kid0001',
            accountId: 'acc1',
            name: 'Pip',
            isOwner: false,
          ),
        ],
        servers: [server(FakePlexServer.machineId, 'kid0001')],
        addedAtMs: 0,
      );
      final c = await containerFor(
        record: kidRecord,
        http: SourceHttp(client: client),
        secrets: {
          'source/acc1/account_token': 'acct',
          'source/acc1/kid0001/user_token': 'kid-token',
          'source/acc1/kid0001/aa11/token': FakePlexServer.token,
        },
      );
      final media = c.read(
        mediaSourceProvider(const SourceId('acc1:kid0001:aa11')),
      )!;
      await media.libraries();
      c.read(connectionRefreshBusProvider).ping(ConnectionRefreshReason.resume);
      await settle();
      expect(resourceCalls, 1, reason: 'the kid re-read is in flight');

      // The viewer switches back to the owner meanwhile; cc33 is a server the
      // reply below does not list.
      await c
          .read(sourceRecordsProvider.notifier)
          .updateRecord(
            'acc1',
            (current) async => current.copyWith(
              account: current.account.copyWith(activeProfileId: 'owner'),
              servers: [
                server(FakePlexServer.machineId, 'owner'),
                server('cc33', 'owner'),
              ],
            ),
          );
      release.complete();
      await settle();

      final record = c.read(sourceRecordsProvider).requireValue.accounts.single;
      expect(record.account.activeProfileId, 'owner');
      expect(record.servers.where((s) => s.gone), isEmpty);
    },
  );

  group('Jellyfin', () {
    late FakeJellyfinServer jellyfin;
    late ProviderContainer jf;

    setUp(() async {
      jellyfin = FakeJellyfinServer();
      jf = await containerFor(
        record: jellyfinRecord,
        http: SourceHttp(client: jellyfin.client),
        secrets: {'source/jf1/account_token': FakeJellyfinServer.token},
      );
    });

    test('builds a live Jellyfin source that browses', () async {
      final media = jf.read(mediaSourceProvider(jellyfinSid));
      expect(media, isA<JellyfinMediaSource>());
      expect(await media!.libraries(), hasLength(2));
    });

    test('a refresh stores the LAN address the server advertises', () async {
      final media = jf.read(mediaSourceProvider(jellyfinSid))!;
      await media.libraries();
      await (media as JellyfinMediaSource).client.connection.refresh();
      await settle();
      final server = jf.read(thirdPartySourcesProvider).single.server;
      expect(server.connections.map((c) => c.uri.toString()), [
        'https://media.example.test',
        'http://192.168.1.30:8096',
      ]);
    });

    test('a 401 flags the account', () async {
      final media = jf.read(mediaSourceProvider(jellyfinSid))!;
      await media.libraries();
      jellyfin.status = 401;
      await expectLater(media.libraries(), throwsA(isA<SourceException>()));
      await settle();
      expect(
        jf.read(thirdPartySourcesProvider).single.account.needsReauth,
        isTrue,
      );
    });
  });
}
