import 'dart:convert';

import 'package:http/http.dart' as http;

import 'claim_resolve_result.dart';
import 'pairing_key_handle.dart';

export 'claim_resolve_result.dart'
    show ServerNotOnlineException, TamperedClaimException;

/// The metadata relay this build talks to for pairing and client config.
///
/// Distinct from the *iroh* relay in `core/p2p/relay_list.dart`: this one is
/// mydia's HTTP service, that one is the QUIC relay for NAT traversal.
const String metadataRelayBaseUrl = String.fromEnvironment(
  'RELAY_URL',
  defaultValue: 'https://relay.mydia.dev',
);

/// The length of every code stored under v1.
const int _v1CodeLength = 6;

class RelayApiClient {
  final String baseUrl;
  final http.Client _client;
  final PairingKeyFactory _pairingKeys;

  RelayApiClient({
    this.baseUrl = metadataRelayBaseUrl,
    http.Client? client,
    PairingKeyFactory? pairingKeys,
  }) : _client = client ?? http.Client(),
       _pairingKeys = pairingKeys ?? defaultPairingKeyFactory;

  /// Publishes a sealed claim code to the relay.
  Future<({String lookupKey, String sealed})> publishClaimCode({
    required String code,
    required String nodeAddr,
    required String instanceId,
  }) async {
    final keys = _pairingKeys(code);
    final sealedClaim = await keys.seal(nodeAddr, instanceId);

    final response = await _post(
      '$baseUrl/pairing/v2/claim',
      jsonEncode({
        'lookup_key': sealedClaim.lookupKey,
        'sealed': sealedClaim.sealed,
      }),
    );

    _throwForStatus(response.statusCode);
    return sealedClaim;
  }

  /// Deletes a claim code from the relay using its blinded lookup key.
  Future<void> deleteClaimCode(String lookupKey) async {
    final response = await _delete('$baseUrl/pairing/v2/claim/$lookupKey');
    if (response.statusCode == 404) {
      return;
    }
    _throwForStatus(response.statusCode);
  }

  /// Resolves a claim code to the server's node address.
  ///
  /// Derives a blinded lookup key from the code and fetches a sealed blob, so
  /// the relay never sees the code or the address. Falls back to the v1
  /// endpoint when the relay has no v2 entry, which happens when the server has
  /// not been updated yet. That one sends the code itself, so a longer code than
  /// v1 ever had stays out of it. Remove the fallback after one minor release.
  Future<ClaimResolveResult> resolveClaimCode(String code) async {
    final keys = _pairingKeys(code);
    final lookupKey = await keys.lookupKey();

    final response = await _get('$baseUrl/pairing/v2/claim/$lookupKey');

    if (response.statusCode == 404) {
      if (code.replaceAll(RegExp(r'[\s\-]'), '').length > _v1CodeLength) {
        throw InvalidClaimCodeException();
      }
      return _resolveViaV1(code);
    }

    _throwForStatus(response.statusCode);

    final sealed =
        (jsonDecode(response.body) as Map<String, dynamic>)['sealed'];
    if (sealed is! String || sealed.isEmpty) {
      throw Exception('Invalid response from relay: missing sealed blob');
    }

    final ({String nodeAddr, String instanceId}) payload;
    try {
      payload = await keys.open(sealed);
    } catch (_) {
      throw TamperedClaimException();
    }

    return ClaimResolveResult(
      nodeAddr: payload.nodeAddr,
      instanceId: payload.instanceId,
    );
  }

  Future<ClaimResolveResult> _resolveViaV1(String code) async {
    final response = await _get('$baseUrl/pairing/claim/$code');

    if (response.statusCode == 404) {
      throw InvalidClaimCodeException();
    }

    _throwForStatus(response.statusCode);

    return ClaimResolveResult.fromV1Json(
      jsonDecode(response.body) as Map<String, dynamic>,
    );
  }

  Future<http.Response> _get(String url) async {
    try {
      return await _client.get(Uri.parse(url));
    } on FormatException catch (e) {
      throw Exception('Invalid response from relay server: $e');
    } catch (e) {
      throw Exception('Network error connecting to relay: $e');
    }
  }

  Future<http.Response> _post(String url, String body) async {
    try {
      return await _client.post(
        Uri.parse(url),
        headers: {'content-type': 'application/json'},
        body: body,
      );
    } on FormatException catch (e) {
      throw Exception('Invalid response from relay server: $e');
    } catch (e) {
      throw Exception('Network error connecting to relay: $e');
    }
  }

  Future<http.Response> _delete(String url) async {
    try {
      return await _client.delete(Uri.parse(url));
    } on FormatException catch (e) {
      throw Exception('Invalid response from relay server: $e');
    } catch (e) {
      throw Exception('Network error connecting to relay: $e');
    }
  }

  void _throwForStatus(int status) {
    if (status == 429) {
      throw RateLimitedException();
    }

    if (status != 200 && status != 204) {
      throw Exception('Relay API error: $status');
    }
  }
}

class InvalidClaimCodeException implements Exception {
  @override
  String toString() => 'Invalid or expired claim code';
}

class RateLimitedException implements Exception {
  @override
  String toString() => 'Too many attempts. Please try again later.';
}
