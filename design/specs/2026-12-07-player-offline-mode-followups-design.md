# Player offline mode: follow-ups from #1596

Tracks [#1601](https://github.com/getmydia/mydia/issues/1601), stacked on PR #1596 (`design/specs/2026-12-07-player-offline-mode-design.md`).

## Problem

Review of #1596 turned up nine rough edges across reconnection behaviour, startup cost, and the offline banner:

1. **Stale Plex and Jellyfin addresses during backoff.** `checkConnection()` calls `refresh(refetch: false)`, so a server whose LAN address changed while it was down is only rediscovered by the 15-minute `RacingConnection` timer or the next resume/network event.
2. **Mydia sources with missing credentials retry forever.** `MydiaClient.request` awaits `credentials()` before `_send`. When the keychain entry is gone, status never changes and the reconnector reschedules every 60s indefinitely, performing one keychain read per minute.
3. **Hung checks stall further retries.** `SourceReconnector._check` has no timeout, `retryNow` joins `inFlight`, and the p2p transport ignores request timeouts. A half-open p2p check leaves the source without backoff and the Retry spinner stuck.
4. **Double checks on resume and network change.** Both the per-source `ConnectionRefreshBus` listeners in `source_factories.dart` and `SourceReconnector.checkAllNow()` fire on the same event for an unreachable source.
5. **Checks ending in `connecting` halt backoff.** `_check` only reschedules when status is `unreachable`.
6. **Flaky links can cause refetch storms.** Every `unreachable → reachable` transition invalidates `SourceRules.reconnected(id)` across all live watchers with no rate limiting.
7. **Every saved source is constructed at launch.** `sourceReconnectorProvider` eagerly listens to `mediaSourceProvider(id)` for every source in `sourcesProvider`. Unused files and peer libraries probe their backends (SMB share, lent host) and start due index scans at app start, and every Mydia source reads the keychain on the first resume.
8. **Retry spinner leaks across routes.** `OfflineBanner` stores `_isRetrying` in unkeyed state, so moving to another unreachable source's route keeps showing the spinner until the previous source's check returns.
9. **Inaccurate banner copy.** `"Can't reach the server. Showing saved content."` shows for a local files library (no server) and on screens with no cached data (which render an error view instead).

## Goal

Fix all nine follow-ups without regressing #1596's core guarantees: offline never gates navigation, recovery is automatic and invisible, and idle sources cost nothing at launch or on resume.

## Design

### 1. Lazy tracking & single `ConnectionRefreshBus` ownership

#### Push-registration from `mediaSourceProvider`
- `sourceReconnectorProvider` no longer loops over `sourcesProvider` to watch `mediaSourceProvider(id)`. Opening the app constructs zero unused `MediaSource` instances.
- `mediaSourceProvider(id)` (`player/lib/core/sources/sources_providers.dart`) attaches its built instance to `SourceReconnector` and detaches on dispose:
  ```dart
  final reconnector = ref.read(sourceReconnectorProvider);
  reconnector.attach(id, media);
  ref.onDispose(() {
    reconnector.detach(id, media);
    media.dispose();
  });
  ```
- `detach(SourceId id, [MediaSource? media])` is identity-guarded when `media` is given (`if (media != null && !identical(_tracked[id]?.media, media)) return;`). It cancels timers and removes listeners for that instance while **preserving** per-id `wasUnreachable` and reconnect-cooldown state across rebuilds (such as re-signing in).
- `sourceReconnectorProvider` listens to `sourcesProvider` solely to call `reconnector.forget(id)` for IDs that leave the list, removing any remembered `wasUnreachable` entry and cancelling/clearing cooldown state. Because `sourceReconnectorProvider` never reads `mediaSourceProvider(id)`, the existing microtask deferral for half-built providers is removed.
- When `attach(id, media)` observes an already-reachable source that was remembered as `wasUnreachable`, invalidation is deferred to a microtask so `attach` never mutates another provider synchronously during `mediaSourceProvider`'s build.

#### Single `ConnectionRefreshBus` owner
- Remove the per-source `connectionRefreshBusProvider` subscriptions in `player/lib/core/sources/source_factories.dart` (`_plex`, `_stash`, `_jellyfin`, `buildMydiaSource`).
- Keep `player/lib/core/sources/files/files_providers.dart`'s existing subscriptions (non-peer files sources listen to `connectionRefreshBusProvider` to pair `probe()` with `_scanIfDue()`, and peer files sources listen to `peerConnectedProvider`).
- `sourceReconnectorProvider` forwards `connectionRefreshBusProvider` events to `reconnector.onRefreshBus()`, which iterates tracked instances and skips `SourceKind.files`:
  - **`unreachable` (or `connecting` while remembered in `_wasUnreachable`)**: calls `retryNow(id, refetch: true)` — checks immediately with address rediscovery and restarts backoff.
  - **Reachable (`local`, `remote`, `relay`)**: runs a single deduped, timed check with `refetch: true` so Plex and Jellyfin can upgrade relay/remote to local on network switch and Mydia/Stash detect drops that occurred while backgrounded. Does not start backoff unless status transitions to `unreachable`.
  - **Idle `connecting` (not in `_wasUnreachable`)**: skipped — a built-but-never-used Mydia source never reads the keychain on resume, and an unused Plex/Jellyfin source never starts its 15-minute `RacingConnection` timer.

### 2. Reconnect state machine & `checkConnection` contract

#### `MediaSource.checkConnection`
- Add `enum ConnectionCheckResult { completed, stopRetrying }` in `player/lib/core/sources/media_source.dart` and update `MediaSource.checkConnection`:
  ```dart
  Future<ConnectionCheckResult> checkConnection({bool refetch = false}) async =>
      ConnectionCheckResult.completed;
  ```
- **Plex (`plex_media_source.dart`) and Jellyfin (`jellyfin_media_source.dart`)**: forward `refetch: refetch` to `client.connection.refresh(refetch: refetch)` and return `ConnectionCheckResult.completed`.
- **Stash (`stash_media_source.dart`) and Files (`files_media_source.dart`)**: ignore `refetch`, call `refresh()` / `probe()`, and return `ConnectionCheckResult.completed`.
- **Mydia (`mydia_client.dart`, `mydia_source.dart`, `source_factories.dart`)**:
  - `MydiaClient` accepts an optional `bool Function()? isCredentialsAbsent` predicate.
  - `MydiaClient.checkConnection()` returns `ConnectionCheckResult.stopRetrying` immediately when `_credentials == null && (_isCredentialsAbsent?.call() ?? false)`.
  - Otherwise it awaits `credentials()`. If `credentials()` throws `SourceException` with `kind == SourceErrorKind.unauthorized` before `_send`, `checkConnection()` returns `ConnectionCheckResult.stopRetrying` without changing `_status`. Any other error from `credentials()` returns `ConnectionCheckResult.completed`.
  - Otherwise it runs `request(documentNodeQueryServerCompatibility)` (catching errors, since `_send` updates `_status`) and returns `ConnectionCheckResult.completed`.
  - In `buildMydiaSource`, a local `var credentialsAbsent = false;` latch is set to `true` only when `await secrets.hasAccountToken(source.account) == false` (confirmed missing keychain entry, distinct from a temporarily locked keychain where `hasAccountToken` returns `null`). Once confirmed absent, subsequent checks return `stopRetrying` with zero keychain reads until sign-in rebuilds the source. If the keychain was merely locked, the current backoff run stops, and a later resume retries `load()` once unlocked.

#### Backoff refetching, timeout, and `connecting` guard
- **Refetch on the last backoff tier and explicit checks:**
  - Scheduled checks pass `refetch: tierIndex >= _backoff.length - 1` (fast 2s, 5s, 15s, 30s probes keep `refetch: false`; steady 60s checks pass `refetch: true`, bounding stale-address discovery to ~1–2 minutes without hammering `plex.tv`).
  - `retryNow(SourceId id, {bool refetch = true})` and `onRefreshBus()` pass `refetch: true` so manual Retry and network/resume changes discover new addresses immediately.
- **Bounded check timeout:**
  - `SourceReconnector` takes `Duration checkTimeout` defaulting to `kReconnectCheckTimeout = Duration(seconds: 20)` (slightly above `SourceHttp.defaultTimeout` of 15s so normal HTTP timeouts fire cleanly while hung p2p requests are firmly bounded).
  - `_check` awaits `t.media.checkConnection(refetch: refetch).timeout(_checkTimeout)`. On `TimeoutException`, it logs via `debugPrint` and treats the result as `ConnectionCheckResult.completed` (rescheduling backoff).
  - In `whenComplete`, `t.inFlight` is cleared only when `identical(t.inFlight, running)` so a late completion from an earlier timed-out check cannot clear a newer in-flight check.
- **Handling `stopRetrying` and `connecting`:**
  - If the check returned `ConnectionCheckResult.stopRetrying`, `_check` does not schedule another timer.
  - Otherwise, if `t.timer == null` and (`t.status == SourceConnectionStatus.unreachable || (t.status == SourceConnectionStatus.connecting && _wasUnreachable.contains(id))`), `_check` schedules the next backoff tier.

#### Flaky-link refetch protection (leading-edge cooldown + trailing refresh)
- `SourceReconnector` takes `Duration reconnectCooldown` (default `kReconnectCooldown = Duration(seconds: 10)`) and `DateTime Function() now` (default `DateTime.now`, injectable via `fake_async`).
- Per-id cooldown state (retained across rebuilds, cleared in `forget(id)` and `dispose()`) tracks `DateTime? lastInvalidatedAt` and `Timer? trailingTimer`.
- On an `unreachable → reachable` transition (when `_wasUnreachable.remove(id)` is `true`):
  - If `lastInvalidatedAt == null` or `_now().difference(lastInvalidatedAt) >= _reconnectCooldown`: record `lastInvalidatedAt = _now()`, invalidate `SourceRules.reconnected(id)` immediately, and schedule **no timer** (avoiding idle timers in production and pending-timer failures in widget tests).
  - Otherwise (another recovery within the cooldown window): compute `remaining = _reconnectCooldown - _now().difference(lastInvalidatedAt)` and, if `trailingTimer == null`, start a single `Timer(remaining, ...)` that clears `trailingTimer`, checks whether the source is still attached and reachable, and if so records `lastInvalidatedAt = _now()` and invalidates `SourceRules.reconnected(id)` once.
  - If the source drops back to `unreachable` before `trailingTimer` fires, `_wasUnreachable.add(id)` is set again and the firing timer becomes a no-op (the next recovery handles it).

### 3. `OfflineBanner` fixes & localization

#### Spinner isolation (`player/lib/presentation/widgets/offline_banner.dart`)
- Replace `bool _isRetrying` in `_OfflineBannerState` with `SourceId? _retryingFor` and `int _retryToken = 0`.
- In `build()`, resolve `currentId = statusSourceIdFor(widget.location, active: ref.watch(activeSourceIdProvider))` and pass `isLoading: _retryingFor != null && _retryingFor == currentId` to `BannerButton`.
- In `_retryConnection()`, capture `id` and `token = ++_retryToken`, set `_retryingFor = id`, await `retryNow(id)`, and clear `_retryingFor = null` in `finally` only when `mounted && _retryToken == token`.
- Moving to another unreachable source's route (or switching active source on `/`) immediately hides the spinner for the new source, while navigating between two routes of the same source keeps its spinner accurate and late completions from an earlier source never clear a newer retry.

#### Source-aware, softened copy (`offline_banner.dart` & ARB catalogs)
- In `OfflineBanner.build()`, read `isFiles = currentId != null && ref.watch(mediaSourceProvider(currentId))?.kind == SourceKind.files` (that source is already constructed because `routeSourceStatusProvider` watches it whenever the banner is shown).
- Show:
  - Server sources (`offlineBannerMessage`, updated): `"Can't reach the server. Showing cached content where available."`
  - Files sources (`offlineBannerFilesMessage`, new): `"Can't reach this library. Showing saved index."`
- Update all five ARB files (`app_en.arb`, `app_es.arb`, `app_pt_BR.arb`, `app_sr.arb`, `app_cnr.arb`) and regenerate localizations.

## Testing

- **`source_reconnector_test.dart`**:
  - Backoff `refetch` progression (`false` on fast tiers, `true` on the 60s tier, `true` on `retryNow` and `onRefreshBus`).
  - `ConnectionCheckResult.stopRetrying` stops scheduling timers until explicit retry or source rebuild.
  - Hung check times out at `checkTimeout`, unblocks `retryNow`, reschedules backoff, and late completion does not clobber a newer `inFlight` check.
  - Check ending in `connecting` for a previously-unreachable source continues backoff.
  - Leading-edge cooldown: immediate invalidation with zero pending timers on first recovery; coalesced single trailing invalidation after cooldown on rapid flaps; no trailing invalidation if dropped back to `unreachable`, forgotten, or disposed.
  - `onRefreshBus()`: retries unreachable with `refetch: true`, refreshes reachable once with `refetch: true`, skips idle `connecting`, and skips `SourceKind.files`.
  - Lazy provider integration: reading `sourceReconnectorProvider` builds zero `mediaSourceProvider` instances; reading `mediaSourceProvider(id)` attaches it; invalidation preserves `wasUnreachable`; removing from `sourcesProvider` forgets it and cancels timers.
- **`mydia_client_test.dart` & `mydia_lazy_transport_test.dart`**:
  - Missing credentials return `ConnectionCheckResult.stopRetrying` without changing status; confirmed-absent keychain latch skips further `load()` calls; temporarily locked keychain (`hasAccountToken == null`) returns `stopRetrying` without latching permanently.
- **`plex_media_source_test.dart` & Jellyfin check test**:
  - `checkConnection()` defaults to `refetch: false`; `checkConnection(refetch: true)` forwards `refetch: true` to `RacingConnection.refresh`.
- **Single bus listener integration test**:
  - One `ConnectionRefreshBus` event triggers exactly one check on an unreachable server source and zero keychain reads on an idle `connecting` Mydia source.
- **`offline_banner_test.dart`**:
  - Switching to another unreachable source's route (or changing active source on `/`) while Retry is in flight clears the spinner for the new source, and a late completion from the previous source does not clobber a new retry.
  - Copy branches between server sources (`"Can't reach the server. Showing cached content where available."`) and `SourceKind.files` (`"Can't reach this library. Showing saved index."`).
