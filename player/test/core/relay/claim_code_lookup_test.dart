import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:player/core/relay/claim_code_lookup.dart';
import 'package:player/core/relay/claim_resolve_result.dart';
import 'package:player/core/relay/relay_api_client.dart';

final _public = ClaimResolveResult(nodeAddr: 'public', instanceId: 'inst');
final _relay = ClaimResolveResult(nodeAddr: 'relay', instanceId: 'inst');

const _code = 'K7RPM2XW';

void main() {
  test('the public lookup alone finds the server', () async {
    var relayAsked = false;
    final found = await findServerByClaimCode(
      _code,
      findPublic: (_) async => _public,
      askRelay: (_) async {
        relayAsked = true;
        return _relay;
      },
    );

    expect(found.nodeAddr, 'public');
    expect(relayAsked, isFalse);
  });

  test('a code from an older server goes to the relay only', () async {
    final found = await findServerByClaimCode(
      'k7r-pm2',
      findPublic: (_) => fail('never published'),
      askRelay: (_) async => _relay,
    );

    expect(found.nodeAddr, 'relay');
  });

  test('the relay is asked when nobody published the code', () async {
    final found = await findServerByClaimCode(
      _code,
      findPublic: (_) async => null,
      askRelay: (_) async => _relay,
    );

    expect(found.nodeAddr, 'relay');
  });

  test('the relay is asked when the public lookup is slow', () async {
    final found = await findServerByClaimCode(
      _code,
      findPublic: (_) => Completer<ClaimResolveResult?>().future,
      askRelay: (_) async => _relay,
      headStart: Duration.zero,
    );

    expect(found.nodeAddr, 'relay');
  });

  test('a slow public lookup still wins over a failed relay', () async {
    final slow = Completer<ClaimResolveResult?>();
    final found = findServerByClaimCode(
      _code,
      findPublic: (_) => slow.future,
      askRelay: (_) async {
        Timer.run(() => slow.complete(_public));
        throw Exception('Network error connecting to relay');
      },
      headStart: Duration.zero,
    );

    expect((await found).nodeAddr, 'public');
  });

  test('an unknown code is invalid, also with the relay down', () {
    for (final relayError in [
      InvalidClaimCodeException(),
      Exception('Network error connecting to relay'),
    ]) {
      expect(
        findServerByClaimCode(
          _code,
          findPublic: (_) async => null,
          askRelay: (_) async => throw relayError,
        ),
        throwsA(isA<InvalidClaimCodeException>()),
      );
    }
  });

  test('a relay that refuses to look says so', () {
    expect(
      findServerByClaimCode(
        _code,
        findPublic: (_) async => null,
        askRelay: (_) async => throw RateLimitedException(),
      ),
      throwsA(isA<RateLimitedException>()),
    );
  });

  test('without a network the code is not called invalid', () {
    expect(
      findServerByClaimCode(
        _code,
        findPublic: (_) async => throw Exception('offline'),
        askRelay: (_) async => throw Exception('no relay'),
      ),
      throwsA(
        isA<Exception>().having((e) => '$e', 'text', contains('no relay')),
      ),
    );
  });
}
