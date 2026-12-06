/// Finds stored accounts whose credential is gone and flags them for signing
/// in again.
///
/// Account records live in Hive, credentials in the keychain, and the two do
/// not always travel together: an iPhone set up from another one brings the
/// app's files but not its keychain items. Without this, such an account
/// looks signed in and every request fails, with nothing offering a sign-in.
library;

import 'package:flutter/foundation.dart' show debugPrint;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'files/files_account.dart';
import 'files/peer_files_sources.dart';
import 'source.dart';
import 'source_factories.dart' show sourceHttpProvider;
import 'sources_providers.dart';
import 'stash/stash_client.dart';
import 'store/source_records.dart';
import 'store/source_secrets.dart';

/// The ids of the accounts in [snapshot] whose credential the keychain says
/// is absent, in stored order. An account already flagged, or whose
/// keychain read fails, is left out: only a definite "absent" counts.
///
/// A Stash server may have no API key at all, so an absent key counts only
/// when [stashRefusesWithoutKey] says the server wants one. A check that
/// throws leaves the account out.
Future<List<String>> accountsMissingCredentials(
  SourceSnapshot snapshot,
  SourceSecrets secrets, {
  required Future<bool> Function(SourceAccountRecord) stashRefusesWithoutKey,
}) async {
  final missing = <String>[];
  for (final record in snapshot.accounts) {
    final account = record.account;
    if (account.needsReauth || !_hasCredential(record)) continue;
    if (await secrets.hasAccountToken(account) != false) continue;
    if (account.kind == SourceKind.stash) {
      try {
        if (!await stashRefusesWithoutKey(record)) continue;
      } catch (e) {
        debugPrint('[CredentialAudit] Could not ask ${account.id}: $e');
        continue;
      }
    }
    missing.add(account.id);
  }
  return missing;
}

/// Whether [record] keeps a credential in its account token. This device's
/// folders and a library lent by a paired player have none.
bool _hasCredential(SourceAccountRecord record) =>
    switch (record.account.kind) {
      SourceKind.mydia ||
      SourceKind.plex ||
      SourceKind.jellyfin ||
      SourceKind.stash => true,
      SourceKind.files =>
        record.account.id != kFilesLocalAccountId &&
            !isPeerFilesAccountId(record.account.id) &&
            record.servers.any((s) => s.connections.isNotEmpty),
    };

/// Runs the audit once per launch, after the stored accounts load, and flags
/// what it finds. Never fails: an account it cannot judge stays as it was.
final credentialAuditProvider = FutureProvider<void>((ref) async {
  try {
    final snapshot = await ref.read(sourceRecordsProvider.future);
    final http = ref.read(sourceHttpProvider);
    final missing = await accountsMissingCredentials(
      snapshot,
      ref.read(sourceSecretsProvider),
      stashRefusesWithoutKey: (record) => stashRefusesWithoutKey(
        http,
        record.servers.first.connections.first.uri,
      ),
    );
    final records = ref.read(sourceRecordsProvider.notifier);
    final secrets = ref.read(sourceSecretsProvider);
    for (final id in missing) {
      final account = snapshot.accounts
          .where((r) => r.account.id == id)
          .firstOrNull
          ?.account;
      // The viewer may have signed in again while a slower check (a Stash
      // probe) ran, so ask once more right before flagging.
      if (account == null || await secrets.hasAccountToken(account) != false) {
        continue;
      }
      await records.markNeedsReauth(id, true);
    }
  } catch (e) {
    debugPrint('[CredentialAudit] Skipped: $e');
  }
});
