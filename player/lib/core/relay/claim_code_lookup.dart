import 'dart:async';

import 'package:flutter/foundation.dart' show debugPrint;

import 'claim_resolve_result.dart';
import 'relay_api_client.dart'
    show InvalidClaimCodeException, RateLimitedException;

/// The shortest code a server publishes on the public lookup. Shorter ones
/// come from servers released before it, which only the relay knows. The same
/// number as `MIN_CODE_LEN` in `mydia_p2p_core::pairing_lookup`.
const int publicClaimCodeLength = 8;

/// How long the public lookup is on its own before the relay is asked too.
const Duration relayHeadStart = Duration(seconds: 5);

/// Finds the server a claim code belongs to.
///
/// [findPublic] needs nothing Mydia runs and goes first; it answers null for a
/// code nobody published. [askRelay] is the way to a server released before the
/// public lookup, or one that could not publish. It is asked when the public
/// lookup misses, fails, or takes longer than [headStart], and the first of the
/// two to find the server wins.
Future<ClaimResolveResult> findServerByClaimCode(
  String code, {
  required Future<ClaimResolveResult?> Function(String code) findPublic,
  required Future<ClaimResolveResult> Function(String code) askRelay,
  Duration headStart = relayHeadStart,
}) {
  final length = code.replaceAll(RegExp(r'[\s\-]'), '').length;
  if (length < publicClaimCodeLength) return askRelay(code);

  final found = Completer<ClaimResolveResult>();
  var publicMissed = false;
  (Object, StackTrace)? relayError;
  var publicDone = false;
  var relayAsked = false;

  void giveUpWhenBothFailed() {
    final error = relayError;
    if (!publicDone || error == null || found.isCompleted) return;
    // The public lookup worked and does not know the code. Not reaching the
    // relay on top of that says nothing new, unlike the relay refusing to look.
    if (publicMissed && error.$1 is! RateLimitedException) {
      found.completeError(InvalidClaimCodeException(), error.$2);
    } else {
      found.completeError(error.$1, error.$2);
    }
  }

  Future<void> relay() async {
    if (relayAsked || found.isCompleted) return;
    relayAsked = true;
    try {
      final result = await askRelay(code);
      if (!found.isCompleted) found.complete(result);
    } catch (e, stack) {
      relayError = (e, stack);
      giveUpWhenBothFailed();
    }
  }

  final timer = Timer(headStart, () => unawaited(relay()));

  Future<void> public() async {
    try {
      final result = await findPublic(code);
      if (result != null) {
        if (!found.isCompleted) found.complete(result);
        return;
      }
      publicMissed = true;
    } catch (e) {
      debugPrint('[Pairing] Public code lookup failed: $e');
    } finally {
      publicDone = true;
      timer.cancel();
    }
    giveUpWhenBothFailed();
    await relay();
  }

  unawaited(public());
  return found.future;
}
