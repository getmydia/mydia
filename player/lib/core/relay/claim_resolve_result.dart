/// Exception thrown when the server for a claim code is not online.
class ServerNotOnlineException implements Exception {
  final String message;
  ServerNotOnlineException(this.message);

  @override
  String toString() => message;
}

/// The server turned a pairing request down. [reason] is its own word for it,
/// such as `:expired`.
class PairingRefused implements Exception {
  const PairingRefused(this.reason);
  final String reason;

  @override
  String toString() => reason;
}

/// Where a claim code leads.
///
/// It is stored sealed, both on the public lookup and on the relay (v2 API),
/// and the player opens it locally with keys derived from the claim code.
class ClaimResolveResult {
  /// The server's EndpointAddr as a JSON string.
  /// Can be passed directly to P2pService.dial().
  final String nodeAddr;

  /// The server's instance ID, unless a v1 relay answered.
  /// Null on that path, which carried no instance ID.
  final String? instanceId;

  ClaimResolveResult({required this.nodeAddr, this.instanceId});

  factory ClaimResolveResult.fromV1Json(Map<String, dynamic> json) {
    final nodeAddr = json['node_addr'] as String?;
    if (nodeAddr == null) {
      throw FormatException(
        'Invalid response from relay: missing node_addr. Response: $json',
      );
    }
    return ClaimResolveResult(nodeAddr: nodeAddr);
  }
}

/// Thrown when a sealed claim is found but fails to decrypt.
///
/// A wrong code cannot produce a lookup hit short of a 256-bit collision, so
/// this means the stored blob was altered. It is the one condition that points
/// at the relay rather than at the user.
class TamperedClaimException implements Exception {
  @override
  String toString() =>
      'The pairing data could not be verified. Generate a new code and try again.';
}
