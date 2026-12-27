import 'dart:convert';
import 'dart:math';
import 'dart:typed_data';

import 'package:cryptography/cryptography.dart';
import 'package:cryptography/dart.dart';
import 'package:flutter/foundation.dart' show compute;

const _alphabet = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

/// A backup code: 10 random bytes (80 bits) as 16 characters.
const _codeLength = 10;
const _codeTextLength = 16;

/// The recovery key of installs from before backup codes: 32 random bytes
/// as 52 characters. No longer generated, still accepted.
const _longKeyLength = 32;
const _longKeyTextLength = 52;

/// Argon2id settings of a backup code. Changing any of them, the salt
/// included, changes what every existing code opens.
const _codeSalt = 'mydia/backup/code/v1';
const _codeMemoryKiB = 19456;
const _codeIterations = 2;

/// The 32 byte root of a backup code. Top level, for [compute].
Future<Uint8List> _stretchCode(Uint8List code) async {
  final key = await const DartArgon2id(
    memory: _codeMemoryKiB,
    iterations: _codeIterations,
    parallelism: 1,
    hashLength: 32,
  ).deriveKey(secretKey: SecretKey(code), nonce: utf8.encode(_codeSalt));
  return Uint8List.fromList(await key.extractBytes());
}

/// The secret that restores a backup, called the backup code in the UI. It
/// has a single canonical Crockford base32 text form (no checksum, shown in
/// groups of four): 16 characters for a backup code, 52 for the recovery key
/// older versions made.
///
/// The secret is also what finds the vault, so the relay holds values derived
/// from it that can be guessed against offline. That is why it is random and
/// not a PIN: 80 bits behind Argon2id stay out of reach, a million PINs do
/// not, and two viewers with one PIN would share a lookup handle. The salt is
/// fixed because a fresh install knows nothing but the code.
class RecoveryKey {
  RecoveryKey._(this.bytes);

  /// Wraps raw bytes: 10 for a backup code, 32 for an older recovery key.
  /// Throws [ArgumentError] on any other length.
  factory RecoveryKey.fromBytes(List<int> bytes) {
    if (bytes.length != _codeLength && bytes.length != _longKeyLength) {
      throw ArgumentError(
        'recovery key must be $_codeLength or $_longKeyLength bytes',
      );
    }
    return RecoveryKey._(Uint8List.fromList(bytes));
  }

  /// A new backup code.
  factory RecoveryKey.generate() {
    final random = Random.secure();
    return RecoveryKey._(
      Uint8List.fromList(
        List.generate(_codeLength, (_) => random.nextInt(256)),
      ),
    );
  }

  /// Parses the text form. Ignores spaces, dashes and case, maps O to 0 and
  /// I/L to 1. Throws [FormatException] on a bad length, character or
  /// non-zero padding bits.
  factory RecoveryKey.parse(String text) {
    final chars = text
        .toUpperCase()
        .replaceAll(RegExp(r'[\s-]'), '')
        .replaceAll('O', '0')
        .replaceAll('I', '1')
        .replaceAll('L', '1');
    final out = Uint8List(switch (chars.length) {
      _codeTextLength => _codeLength,
      _longKeyTextLength => _longKeyLength,
      _ => throw const FormatException(
        'recovery key must be $_codeTextLength or $_longKeyTextLength '
        'characters',
      ),
    });
    var acc = 0;
    var bits = 0;
    var index = 0;
    for (final c in chars.split('')) {
      final v = _alphabet.indexOf(c);
      if (v < 0) {
        throw const FormatException('invalid recovery key character');
      }
      acc = (acc << 5) | v;
      bits += 5;
      if (bits >= 8) {
        bits -= 8;
        if (index < out.length) out[index++] = (acc >> bits) & 0xff;
        acc &= (1 << bits) - 1;
      }
    }
    if (acc != 0) {
      throw const FormatException('invalid recovery key padding');
    }
    return RecoveryKey._(out);
  }

  final Uint8List bytes;

  String get display {
    final sb = StringBuffer();
    var acc = 0;
    var bits = 0;
    for (final b in bytes) {
      acc = (acc << 8) | b;
      bits += 8;
      while (bits >= 5) {
        bits -= 5;
        sb.write(_alphabet[(acc >> bits) & 31]);
      }
      acc &= (1 << bits) - 1;
    }
    if (bits > 0) sb.write(_alphabet[(acc << (5 - bits)) & 31]);
    final text = sb.toString();
    return [for (var i = 0; i < text.length; i += 4) text.substring(i, i + 4)]
        .join(' ');
  }

  /// What every derivation starts from. An older key has 256 bits of its own
  /// and is used as it is. A code is stretched, once per instance and off the
  /// UI thread, since it fills 19 MiB twice and a TV is slow at that.
  late final Future<Uint8List> _root = bytes.length == _longKeyLength
      ? Future.value(bytes)
      : compute(_stretchCode, bytes);

  Future<Uint8List> _derive(String info) async {
    final key = await Hkdf(hmac: Hmac.sha256(), outputLength: 32).deriveKey(
      secretKey: SecretKey(await _root),
      nonce: const <int>[],
      info: utf8.encode(info),
    );
    return Uint8List.fromList(await key.extractBytes());
  }

  Future<SimpleKeyPair> signer() async => Ed25519().newKeyPairFromSeed(
    await _derive('mydia/backup/recovery-signer/v1'),
  );

  Future<SimpleKeyPair> boxKey() async => X25519().newKeyPairFromSeed(
    await _derive('mydia/backup/recovery-box/v1'),
  );

  Future<Uint8List> lookupHandle() => _derive('mydia/backup/lookup/v1');
}
