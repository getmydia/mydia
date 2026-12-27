import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/p2p/p2p_service.dart';
import 'package:player/native/lib.dart';

const _server = 'server-node';
const _player = 'player-node';

/// Records the peers requests go to, and answers or fails each.
class _FakeHost extends Fake implements P2PHost {
  final graphqlPeers = <String>[];
  Exception? error;

  @override
  Stream<FlutterInboundPeerFilesRequest> peerFilesStream() =>
      const Stream.empty();

  @override
  Stream<FlutterPeerFileGrantRequest> peerFileGrantStream() =>
      const Stream.empty();

  @override
  Future<FlutterGraphQLResponse> sendGraphqlRequest({
    required String peer,
    required FlutterGraphQLRequest req,
  }) async {
    graphqlPeers.add(peer);
    final error = this.error;
    if (error != null) throw error;
    return const FlutterGraphQLResponse(data: '{"ok": true}');
  }

  @override
  Future<HlsStreamHandle> openHlsStream({
    required String peer,
    required FlutterHlsRequest req,
  }) async => _FakeStream();
}

class _FakeStream extends Fake implements HlsStreamHandle {
  @override
  FlutterHlsResponseHeader header() => FlutterHlsResponseHeader(
    status: 206,
    contentType: 'video/mp4',
    contentLength: BigInt.zero,
  );
}

void main() {
  late P2pService service;
  late _FakeHost host;

  setUp(() {
    host = _FakeHost();
    service = P2pService()..debugSetHost(host);
    addTearDown(service.dispose);
  });

  Future<Map<String, dynamic>> ask(String peer) =>
      service.sendGraphQLRequest(peer: peer, query: '{ __typename }');

  group('the connection type', () {
    test('is the server in use, not the last peer that changed', () async {
      await ask(_server);
      service
        ..debugHostEvent('connected:$_server:relay')
        ..debugHostEvent('connected:$_player:direct');
      expect(service.status.peerConnectionType, P2pConnectionType.relay);
      expect(service.status.connectedPeersCount, 2);

      service.debugHostEvent('connection_type_changed:$_server:direct');
      service.debugHostEvent('connection_type_changed:$_player:relay');
      expect(service.status.peerConnectionType, P2pConnectionType.direct);
    });

    test('stays the server\'s while a player serves a shared file', () async {
      await ask(_server);
      service
        ..debugHostEvent('connected:$_server:relay')
        ..debugHostEvent('connected:$_player:direct');
      await service.openRangeStream(
        peer: _player,
        sessionId: 'peerfile:local',
        path: 'file',
      );
      expect(service.status.peerConnectionType, P2pConnectionType.relay);
    });

    test('is none once the server is gone, whoever else is there', () async {
      await ask(_server);
      service
        ..debugHostEvent('connected:$_server:direct')
        ..debugHostEvent('connected:$_player:direct')
        ..debugHostEvent('disconnected:$_server');
      expect(service.status.peerConnectionType, P2pConnectionType.none);
      expect(service.isConnectedToPeer(_player), isTrue);

      // One that was already on its way does not bring the server back.
      service.debugHostEvent('connection_type_changed:$_server:relay');
      expect(service.isConnectedToPeer(_server), isFalse);
    });
  });

  test('the relay state and the address follow the host', () {
    service
      ..debugHostEvent('relay_connected')
      ..debugHostEvent('ready:{"id":"me","addrs":[{"Relay":"https://one/"}]}');
    expect(service.isRelayConnected, isTrue);
    expect(service.activeRelayUrl, 'https://one/');

    const moved = '{"id":"me","addrs":[{"Relay":"https://two/"}]}';
    service
      ..debugHostEvent('relay_disconnected')
      ..debugHostEvent('address_changed:$moved');
    expect(service.isRelayConnected, isFalse);
    expect(service.activeRelayUrl, 'https://two/');
    expect(service.nodeAddr, moved);
  });

  group('a request', () {
    test('goes straight to the host, which connects when it has to', () async {
      const address = '{"id":"$_server","addrs":[]}';
      expect(await ask(address), {'ok': true});
      expect(host.graphqlPeers, [address]);
    });

    test('whose dial failed is told apart from one that was sent', () async {
      host.error = Exception(
        'send_graphql_request failed: dial_failed: timed out',
      );
      await expectLater(ask(_server), throwsA(isA<P2pConnectError>()));

      host.error = Exception('send_graphql_request failed: connection_stalled');
      await expectLater(ask(_server), throwsA(isNot(isA<P2pConnectError>())));
    });

    test('to an address without a node id is never sent', () async {
      await expectLater(ask('{"addrs":[]}'), throwsA(isA<P2pConnectError>()));
      expect(host.graphqlPeers, isEmpty);
    });
  });
}
