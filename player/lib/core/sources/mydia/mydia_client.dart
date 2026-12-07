/// A Mydia server's requests, with its own token refresh.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:gql/ast.dart' show DocumentNode, OperationDefinitionNode;
import 'package:gql/language.dart' show printNode;

import '../../../domain/sources/source_error.dart';
import '../../../graphql/mutations/refresh_access_token.graphql.dart';
import '../../../graphql/mutations/refresh_media_token.graphql.dart';
import '../../../graphql/queries/server_compatibility.graphql.dart';
import '../../compatibility/compatibility_verdict.dart';
import '../../player/device_profile.dart';
import '../media_source.dart';
import 'mydia_credentials.dart';
import 'mydia_gql_transport.dart';
import 'root_typename.dart';
import 'schema_downgrade.dart';

typedef GetDeviceProfile = FutureOr<DeviceProfile?> Function();

bool _isGatewayError(SourceException e) =>
    e.fault == SourceFault.serverHttp &&
    const {'502', '503', '504'}.contains(e.detail);

class MydiaClient {
  MydiaClient({
    required this._transport,
    required this._load,
    required this._save,
    required this._onUnauthorized,
    this._getDeviceProfile,
    this._isCredentialsAbsent,
  });

  final MydiaGqlTransport _transport;
  final Future<MydiaCredentials> Function() _load;
  final Future<void> Function(MydiaCredentials) _save;
  final void Function() _onUnauthorized;
  final GetDeviceProfile? _getDeviceProfile;
  final bool Function()? _isCredentialsAbsent;
  MydiaCredentials? _credentials;
  Future<MydiaCredentials>? _loading;
  Future<String?>? _refreshing;
  Future<String?>? _mediaTokenRefreshing;

  static const mediaTokenRefreshThresholdSeconds = 3600;

  final ValueNotifier<SourceConnectionStatus> _status = ValueNotifier(
    SourceConnectionStatus.connecting,
  );

  ValueListenable<SourceConnectionStatus> get status => _status;

  /// The current credentials, read from storage once. A failed read is not
  /// cached.
  Future<MydiaCredentials> credentials() async {
    final known = _credentials;
    if (known != null) return known;
    final loading = _loading ??= _load().whenComplete(() => _loading = null);
    return _credentials = await loading;
  }

  Future<Map<String, dynamic>> request(
    DocumentNode document, [
    Map<String, dynamic> variables = const {},
    Duration? timeout,
  ]) async {
    final query = printNode(document);
    final sentWith = (await credentials()).accessToken;
    final profile = await _getDeviceProfile?.call();
    final headerValue = profile?.toHeaderValue();
    try {
      return await _send(
        query,
        variables,
        sentWith,
        deviceProfile: headerValue,
        timeout: timeout,
      );
    } on SourceException catch (e) {
      if (e.kind != SourceErrorKind.unauthorized) rethrow;
      // A refresh may have finished while this request was in flight.
      final latest = _credentials?.accessToken;
      final String? fresh;
      if (latest != null && latest != sentWith) {
        fresh = latest;
      } else {
        fresh = await (_refreshing ??= _refresh().whenComplete(
          () => _refreshing = null,
        ));
      }
      if (fresh == null) {
        rethrow;
      }
      try {
        return await _send(
          query,
          variables,
          fresh,
          deviceProfile: headerValue,
          timeout: timeout,
        );
      } on SourceException catch (retry) {
        if (retry.kind == SourceErrorKind.unauthorized) _onUnauthorized();
        rethrow;
      }
    }
  }

  final Set<String> _downgradedOps = {};

  Future<Map<String, dynamic>> query(
    DocumentNode document, {
    DocumentNode? fallback,
    Map<String, dynamic> variables = const {},
    Map<String, dynamic>? fallbackVariables,
  }) async {
    final opName = _operationName(document);
    final downgradedVariables = fallbackVariables ?? variables;
    if (fallback != null && opName != null && _downgradedOps.contains(opName)) {
      return request(fallback, downgradedVariables);
    }

    try {
      return await request(document, variables);
    } catch (e) {
      if (fallback != null && isUnknownFieldError(e)) {
        if (opName != null) _downgradedOps.add(opName);
        return request(fallback, downgradedVariables);
      }
      rethrow;
    }
  }

  static String? _operationName(DocumentNode document) {
    return document.definitions
        .whereType<OperationDefinitionNode>()
        .firstOrNull
        ?.name
        ?.value;
  }

  /// Ensures that a valid media token exists, proactively refreshing it if it
  /// is within 1 hour of expiry.
  Future<String?> ensureValidMediaToken() async {
    final current = await credentials();
    final mediaToken = current.mediaToken;
    if (mediaToken == null) return null;

    final expiry = current.mediaTokenExpiry;
    final needsRefresh =
        expiry == null ||
        expiry.difference(DateTime.now()).inSeconds <=
            mediaTokenRefreshThresholdSeconds;

    if (!needsRefresh) {
      return mediaToken;
    }

    final inFlight = _mediaTokenRefreshing;
    if (inFlight != null) return inFlight;

    return _mediaTokenRefreshing = _refreshMediaToken(
      current,
      mediaToken,
      expiry,
    ).whenComplete(() => _mediaTokenRefreshing = null);
  }

  /// Build a media URL with authentication query parameter if a media token
  /// exists.
  Future<String> buildMediaUrl(String baseUrl, String path) async {
    final token = await ensureValidMediaToken();
    if (token == null) {
      return '$baseUrl$path';
    }
    final separator = path.contains('?') ? '&' : '?';
    return '$baseUrl$path${separator}token=$token';
  }

  /// Looks once for the server and updates [status]. Never throws.
  /// Returns [ConnectionCheckResult.stopRetrying] when stored credentials are
  /// unavailable so the reconnector does not poll the keychain indefinitely.
  Future<ConnectionCheckResult> checkConnection() async {
    if (_credentials == null && (_isCredentialsAbsent?.call() ?? false)) {
      return ConnectionCheckResult.stopRetrying;
    }
    try {
      await credentials();
    } on SourceException catch (e) {
      if (e.kind == SourceErrorKind.unauthorized) {
        return ConnectionCheckResult.stopRetrying;
      }
      return ConnectionCheckResult.completed;
    } catch (_) {
      return ConnectionCheckResult.completed;
    }
    try {
      await request(documentNodeQueryServerCompatibility);
    } catch (_) {
      // [_send] has already recorded what the attempt proved.
    }
    return ConnectionCheckResult.completed;
  }

  /// Fetches the server's compatibility declaration, or null if we cannot tell.
  ///
  /// Returns [ServerCompatibilityInfo.predatesQuery] when the server rejects
  /// the query as an unknown field. Returns null on an absent declaration or
  /// any transport/parsing failure.
  Future<ServerCompatibilityInfo?> fetchCompatibility() async {
    try {
      final data = await request(documentNodeQueryServerCompatibility);
      final rawCompat = data['serverCompatibility'];
      if (rawCompat is! Map) return null;

      final compatMap = Map<String, dynamic>.from(rawCompat);
      final payload = rootQuery({
        ...data,
        'serverCompatibility': {
          '__typename': 'ServerCompatibility',
          ...compatMap,
        },
      });

      final compat = Query$ServerCompatibility.fromJson(payload)
          .serverCompatibility;
      if (compat == null) return null;

      return ServerCompatibilityInfo(
        version: compat.version,
        minPlayerVersion: compat.minPlayerVersion,
        recommendedPlayerVersion: compat.recommendedPlayerVersion,
      );
    } catch (e) {
      // A schema rejection means the server predates the query (0.14.0), which
      // is below the supported floor. Any other failure says nothing about its
      // age.
      if (isUnknownFieldError(e)) {
        return const ServerCompatibilityInfo.predatesQuery();
      }
      return null;
    }
  }

  Future<Map<String, dynamic>> _send(
    String query,
    Map<String, dynamic> variables,
    String? token, {
    String? deviceProfile,
    Duration? timeout,
  }) async {
    try {
      final data = await _transport.send(
        query,
        variables,
        token: token,
        deviceProfile: deviceProfile,
        timeout: timeout,
      );
      _status.value = _transport.reachedVia;
      return data;
    } on SourceException catch (e) {
      // A GraphQL error or a refused token is Mydia answering, so the server
      // is reachable. A gateway's 502, 503 or 504 says the server behind it
      // did not answer. Other failures (a captive portal's HTML, a 500)
      // prove nothing and leave the status alone.
      if (e.kind == SourceErrorKind.unreachable || _isGatewayError(e)) {
        _status.value = SourceConnectionStatus.unreachable;
      } else if (e is MydiaGraphqlError ||
          e.kind == SourceErrorKind.unauthorized) {
        _status.value = _transport.reachedVia;
      }
      rethrow;
    }
  }

  /// A fresh access token, or null when this device cannot re-authenticate
  /// (no device token, the server refused it, or it answered with no token).
  /// An unreachable server propagates, so a flaky network never flags the
  /// account.
  Future<String?> _refresh() async {
    final current = await credentials();
    final deviceToken = current.deviceToken;
    if (deviceToken == null) {
      _onUnauthorized();
      return null;
    }
    final Map<String, dynamic> data;
    try {
      data = await _send(
        printNode(documentNodeMutationRefreshAccessToken),
        Variables$Mutation$RefreshAccessToken(deviceToken: deviceToken)
            .toJson(),
        null,
      );
    } on SourceException catch (e) {
      // The server answers a revoked or unknown device token with a plain
      // GraphQL error, so any answer other than "could not reach it" means
      // this device cannot re-authenticate.
      if (e.kind == SourceErrorKind.unreachable) rethrow;
      _onUnauthorized();
      return null;
    }
    final token = (data['refreshAccessToken'] as Map?)?['token'];
    if (token is! String || token.isEmpty) {
      _onUnauthorized();
      return null;
    }
    final next = (_credentials ?? current).copyWith(accessToken: token);
    _credentials = next;
    await _save(next);
    return token;
  }

  Future<String?> _refreshMediaToken(
    MydiaCredentials current,
    String mediaToken,
    DateTime? expiry,
  ) async {
    try {
      final data = await request(
        documentNodeMutationRefreshMediaToken,
        Variables$Mutation$RefreshMediaToken(token: mediaToken).toJson(),
      );
      final payload = rootMutation(data);
      final refreshed = Mutation$RefreshMediaToken.fromJson(payload)
          .refreshMediaToken;
      if (refreshed != null) {
        final expiresAt = DateTime.tryParse(refreshed.expiresAt);
        final latest = _credentials ?? await credentials();
        final next = MydiaCredentials(
          instanceId: latest.instanceId,
          accessToken: latest.accessToken,
          instanceName: latest.instanceName,
          mediaToken: refreshed.token,
          mediaTokenExpiry: expiresAt,
          deviceToken: latest.deviceToken,
          serverUrl: latest.serverUrl,
          nodeAddr: latest.nodeAddr,
          username: latest.username,
        );
        _credentials = next;
        await _save(next);
        return refreshed.token;
      }
    } catch (_) {
      // If mutation fails or throws, returns existing token if not expired, or null.
    }

    if (expiry == null || expiry.isAfter(DateTime.now())) {
      return mediaToken;
    }
    return null;
  }

  void dispose() => _status.dispose();
}
