# Player Offline Mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Offline stops blocking navigation, and every unreachable source reconnects and refreshes its open screens by itself.

**Architecture:** Each `MediaSource` gains `checkConnection()`. One app-lifetime `SourceReconnector` calls it on a backoff while a source is unreachable, and right away on resume or a network change. When a source comes back it invalidates `SourceRules.reconnected(id)`, so live watchers refetch in place. The shell's route gate and every nav surface's `isOffline` disabling are deleted.

**Tech Stack:** Flutter, Riverpod 3, `fake_async`, `flutter_test`.

**Spec:** `design/specs/2026-12-07-player-offline-mode-design.md`

## Global Constraints

- Backoff while unreachable: 2s, 5s, 15s, 30s, then every 60s.
- `checkConnection()` never throws.
- A files source's `checkConnection()` is a no-op.
- Every Mydia screen already uses `SourceKeys` (no `QueryKey('…')` literals exist in `lib/`), so `SourceRules.reconnected(id)` covers Mydia without extra families. This supersedes the spec's "Mydia's own query keys" sentence.
- No timer runs for a reachable or unused source: idle widget tests must not fail on pending timers.
- Run player tests from the repo root with `./dev flutter test --concurrency=1 <paths>` (paths relative to `player/`).
- Commit inside the worktree with `direnv exec . git commit -F <msgfile>`, stage every path first, check `git show --stat HEAD` after.
- No em dashes in code comments or copy. No real movie/TV titles in fixtures.

## Review Focus

1. A source removed (account signed out) while its backoff timer is pending: the timer is cancelled, no `checkConnection()` on a disposed source. Test in Task 3.
2. `mediaSourceProvider(id)` rebuilt (new `MediaSource` instance for the same id) while unreachable: the reconnector follows the new instance's status, not the disposed one's. Test in Task 3.
3. A resume ping arriving while a check is already in flight: no second concurrent check, and the backoff restarts from 2s once it returns. Test in Task 3.
4. Unreachable at app start, before anything was ever reachable (cold start with the server down): the reconnector still schedules checks, and the first success refreshes watchers. Test in Task 3.
5. A Mydia check failing with `unauthorized` (expired token while the server is up): status is reachable, not `unreachable`, and the reauth flag fires as for any request. Test in Task 2.

---

### Task 1: `SourceRules.reconnected`

**Files:**
- Modify: `player/lib/core/sources/cache/source_rules.dart`
- Test: `player/test/core/sources/cache/source_rules_test.dart`

**Interfaces:**
- Produces: `static Set<InvalidationTarget> SourceRules.reconnected(SourceId id)`: one `SourceKeys.family(id, op)` per `op` in `SourceOps.all`.

- [ ] **Step 1: Write the failing test** `reconnected covers every operation of that source only`:

```dart
final id = SourceId('src-a');
expect(SourceRules.reconnected(id), {
  for (final op in SourceOps.all) SourceKeys.family(id, op),
});
expect(
  SourceRules.reconnected(id).every(
    (t) => (t as FamilyTarget).operationName.startsWith('src-a/'),
  ),
  isTrue,
);
```

- [ ] **Step 2: Run it, expect FAIL** (`reconnected` undefined): `./dev flutter test --concurrency=1 test/core/sources/cache/source_rules_test.dart`
- [ ] **Step 3: Implement** `SourceRules.reconnected` with a doc comment ("The source came back; everything it serves may have moved.").
- [ ] **Step 4: Run it, expect PASS.**
- [ ] **Step 5: Commit** `feat(player): invalidation rule for a source that reconnected`

### Task 2: `MediaSource.checkConnection()`

**Files:**
- Modify: `player/lib/core/sources/media_source.dart` (abstract class `MediaSource`)
- Modify: `player/lib/core/sources/mydia/mydia_client.dart`, `player/lib/core/sources/mydia/mydia_source.dart`
- Modify: `player/lib/core/sources/plex/plex_media_source.dart`, `player/lib/core/sources/jellyfin/jellyfin_media_source.dart`, `player/lib/core/sources/stash/stash_media_source.dart`
- Modify: `player/lib/core/sources/source_factories.dart` (`buildMydiaSource`)
- Modify: any test fake that `implements MediaSource` and stops compiling (`fake_media_source.dart`, `test/domain/merged/fake_merged_source.dart`)
- Test: `player/test/core/sources/mydia/mydia_client_test.dart`, `player/test/core/sources/mydia/mydia_source_test.dart`

**Interfaces:**
- Produces: `Future<void> MediaSource.checkConnection()`, a concrete no-op default on the abstract class (files and fakes inherit it). Overrides:
  - Plex, Jellyfin, Stash: `await` their client's `SourceConnection.refresh()`, errors swallowed.
  - Mydia: `MydiaSource.checkConnection()` delegates to new `Future<void> MydiaClient.checkConnection()`.
- `MydiaClient.checkConnection()`: `await request(documentNodeQueryServerCompatibility)` inside `try { } catch (_) {}`. `_send` already sets `_status` to `transport.reachedVia` on success and `unreachable` on a connect failure. After catching a non-`unreachable` `SourceException` (GraphQL error, `unauthorized`), set `_status.value = _transport.reachedVia`, since the server answered.
- Mydia joins the refresh bus: in `buildMydiaSource`, subscribe `connectionRefreshBusProvider.events` to `checkConnection()` and pass the subscription's `cancel` as `MydiaSource`'s existing `onDispose`.

- [ ] **Step 1: Write failing client tests** in `mydia_client_test.dart`, using `FakeMydiaTransport`:
  - `checkConnection marks the server reachable when the query answers`: handler for `ServerCompatibility` returns data; after a prior unreachable failure, `client.status.value == transport.reachedVia`.
  - `checkConnection marks it unreachable when the transport cannot connect`: handler throws `SourceException.unreachable()`; `status.value == SourceConnectionStatus.unreachable`; the call completes without throwing.
  - `checkConnection counts a GraphQL error as reachable`: handler throws a non-unreachable `SourceException`; status is `reachedVia`.
  - `checkConnection with a refused token is reachable and flags reauth` (Review Focus 5): handler throws `SourceException.unauthorized()` for every call; status is `reachedVia`, `onUnauthorized` was called.
- [ ] **Step 2: Run, expect FAIL**: `./dev flutter test --concurrency=1 test/core/sources/mydia/mydia_client_test.dart`
- [ ] **Step 3: Implement** `MediaSource.checkConnection`, `MydiaClient.checkConnection`, `MydiaSource.checkConnection`, the Plex/Jellyfin/Stash overrides, and the Mydia bus subscription.
- [ ] **Step 4: Add the source test** `a resume ping makes a Mydia source check its connection` in `mydia_source_test.dart`: build via the existing account harness, `ping(ConnectionRefreshReason.resume)` on `connectionRefreshBusProvider`, assert the transport saw a `ServerCompatibility` call.
- [ ] **Step 5: Run both files plus `test/core/sources/`, expect PASS**; run `./dev flutter analyze` and fix fakes that no longer compile.
- [ ] **Step 6: Commit** `feat(player): every source can check its connection on demand`

### Task 3: `SourceReconnector`

**Files:**
- Create: `player/lib/core/sources/connection/source_reconnector.dart`
- Modify: `player/lib/app.dart` (read the provider once, next to `ref.read(networkChangeRefreshProvider)` at line ~226)
- Test: `player/test/core/sources/connection/source_reconnector_test.dart`

**Interfaces:**
- Consumes: `MediaSource.checkConnection()` (Task 2), `SourceRules.reconnected(id)` (Task 1), `sourcesProvider`, `mediaSourceProvider(id)`, `connectionRefreshBusProvider`, `invalidatorProvider`.
- Produces:
  - `const kReconnectBackoff = [Duration(seconds: 2), Duration(seconds: 5), Duration(seconds: 15), Duration(seconds: 30), Duration(seconds: 60)]`; the last entry repeats.
  - `class SourceReconnector` with `Future<void> retryNow(SourceId id)` (one check now, backoff restarts; completes when the check returns) and `void dispose()`.
  - `final sourceReconnectorProvider = Provider<SourceReconnector>` that builds it from the providers above and disposes it with the provider. A `Duration` list parameter (default `kReconnectBackoff`) lets tests shorten nothing and use `fake_async` instead.

Behaviour per source id in `sourcesProvider` (use `ref.listen` on `sourcesProvider` and on `mediaSourceProvider(id)`, and listen to the current instance's `statusListenable`; re-attach when the instance changes, detach when the id leaves the list):

- Enters `unreachable`: schedule a check after `backoff[0]`. Each failed check schedules the next delay; past the end, repeat the last.
- Bus event: for each unreachable source, check now (unless one is in flight) and restart its backoff.
- Leaves `unreachable` for `local`/`remote`: cancel its timer and `invalidate(SourceRules.reconnected(id))`. `connecting` neither cancels nor invalidates.
- At most one check in flight per source; a trigger during one is dropped, and the backoff restarts from `backoff[0]` when it returns.

- [ ] **Step 1: Write failing tests** with a `ProviderContainer`, `FakeMediaSource` subclasses whose `checkConnection()` is scripted (records calls, sets a `ValueNotifier` status), a recording fake `Invalidator`, all under `fakeAsync`:
  - `checks on the 2s, 5s, 15s, 30s, 60s schedule then every 60s`: status `unreachable`, checks always fail; elapse and assert call counts at t=2s(1), 7s(2), 22s(3), 52s(4), 112s(5), 172s(6).
  - `stops checking once the source is reachable and refreshes its screens`: the 2nd check sets `remote`; no further calls after another 10 minutes; invalidator received exactly `SourceRules.reconnected(id)` once.
  - `a resume ping checks every unreachable source now and restarts the backoff`: at t=20s ping; a call happens at t=20s, the next at t=22s.
  - `a ping during an in-flight check does not start another` (Review Focus 3): `checkConnection` returns a pending `Completer`; ping twice; one call; complete it; next call 2s later.
  - `no timer for a reachable source`: status `local`; `fake.pendingTimers` is empty.
  - `removing the source cancels its timer` (Review Focus 1): unreachable, then drop it from the overridden `sourcesProvider`; no call after 10 minutes, `pendingTimers` empty.
  - `follows a rebuilt source instance` (Review Focus 2): invalidate `mediaSourceProvider(id)` to yield a new fake; the next scheduled check calls the new instance only.
  - `unreachable from the start still reconnects and refreshes` (Review Focus 4): the source is born `unreachable`; first check at 2s succeeds; invalidator called.
  - `retryNow checks immediately and restarts the backoff`.
  - `connecting does not count as reconnected`: `unreachable → connecting` leaves the timer running and invalidates nothing.
- [ ] **Step 2: Run, expect FAIL**: `./dev flutter test --concurrency=1 test/core/sources/connection/source_reconnector_test.dart`
- [ ] **Step 3: Implement** `source_reconnector.dart`.
- [ ] **Step 4: Run, expect PASS.**
- [ ] **Step 5: Wire** `ref.read(sourceReconnectorProvider);` in `app.dart` beside `networkChangeRefreshProvider`, with a one-line comment. Run `test/app_test.dart` (or whatever `app.dart` tests exist; `grep -rl "MydiaApp\|app.dart" test`) to check no pending-timer failures.
- [ ] **Step 6: Commit** `feat(player): reconnect unreachable sources automatically`

### Task 4: Retry goes through the reconnector

**Files:**
- Modify: `player/lib/presentation/widgets/offline_banner.dart`
- Test: `player/test/presentation/widgets/offline_banner_test.dart`, `player/test/presentation/widgets/offline_banner_instances_test.dart`

**Interfaces:**
- Consumes: `sourceReconnectorProvider`, `SourceReconnector.retryNow(SourceId)` (Task 3), `statusSourceIdFor`.

- [ ] **Step 1: Write the failing test** `Retry asks the reconnector to check now and keeps the source`: override `sourceReconnectorProvider` with a fake recording `retryNow` ids (returning a pending `Completer` future); tap Retry; assert `retryNow` got the route's source id, the banner shows its loading state until the completer completes, and `mediaSourceProvider(id)` still returns the same instance (`identical`).
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement**: `_retryConnection` awaits `ref.read(sourceReconnectorProvider).retryNow(id)` instead of `ref.invalidate(mediaSourceProvider(id))`. Update the class doc comment.
- [ ] **Step 4: Update** existing banner tests that asserted the invalidate; run both files, expect PASS.
- [ ] **Step 5: Commit** `fix(player): retry checks the connection instead of rebuilding the source`

### Task 5: Remove navigation gating

**Files:**
- Modify: `player/lib/presentation/widgets/app_shell.dart` (delete `offlineRouteAllowed`, `_showOfflineToast`, the gate in `_navigateTo`, `navOffline` and every `isOffline:` passed to nav surfaces; keep `_isOfflineMode()` for the banners)
- Modify: `player/lib/core/sources/current_source_status.dart` (delete `routeNavigationOfflineProvider`)
- Modify: `player/lib/presentation/widgets/nav/{bottom_nav,floating_rail,mobile_drawer,menu_page,native_sidebar,native_sidebar_host,native_tab_bar,sidebar_content,sidebar_edit_sheet}.dart` (drop the `isOffline` parameter, `MenuPageState` becomes `({String location})` or just the location, and every `enabled:`/`isDisabled:` it drove)
- Modify: `NavItem`, `SidebarRow`, `SettingsNavItem`: delete `isDisabled` only if no other caller sets it (`grep -rn "isDisabled:" lib`)
- Modify: `player/lib/l10n/app_*.arb` (delete `shellOfflineNavBlocked`), then regenerate localizations as `player/docs/l10n.md` describes
- Modify: `player/lib/presentation/widgets/update_banner.dart` only if its `isOffline` came from the deleted provider (it reads `currentSourceStatusProvider`; leave it otherwise)
- Delete: `player/test/presentation/widgets/app_shell_offline_routes_test.dart`; the `routeNavigationOfflineProvider` group in `test/core/sources/current_source_status_test.dart`
- Test: `player/test/presentation/widgets/app_shell_offline_nav_test.dart` (new), plus the nav tests listed below

- [ ] **Step 1: Write the failing test** `app_shell_offline_nav_test.dart`, reusing the shell harness from `app_shell_rail_test.dart` with the route's source overridden to `unreachable`:
  - `every nav item stays enabled while offline`: on the rail layout and on the bottom-bar layout, tapping Home navigates to `/` and no toast appears.
  - `Settings opens while offline`: tapping the Settings item opens the settings dialog (or `/settings` with the dialog off).
  - `the offline banner still shows`: `find.byType(OfflineBanner)` finds one.
- [ ] **Step 2: Run, expect FAIL**: `./dev flutter test --concurrency=1 test/presentation/widgets/app_shell_offline_nav_test.dart`
- [ ] **Step 3: Remove** the gate, provider, parameters, string and disabled styling listed above.
- [ ] **Step 4: Run, expect PASS.**
- [ ] **Step 5: Fix the nav tests** that passed `isOffline` or asserted disabled items: `test/presentation/widgets/{app_shell_rail_test,app_shell_native_tab_bar_test,update_banner_test,freshness_header_test}.dart` and `test/presentation/widgets/nav/*_test.dart` (`grep -rln "isOffline\|shellOfflineNavBlocked\|routeNavigationOffline" test`). Delete assertions about disabled-offline items; do not rewrite them into enabled checks beyond Step 1's.
- [ ] **Step 6: Run** `./dev flutter analyze` (clean) and `./dev flutter test --concurrency=1 test/presentation/widgets test/core/sources` (PASS).
- [ ] **Step 7: Commit** `fix(player): offline no longer blocks navigation`

### Task 6: Full verification

- [ ] **Step 1:** `./dev player test`, expect every bundle green.
- [ ] **Step 2:** `./dev flutter analyze` and `./dev flutter pub run dart format --set-exit-if-changed lib test` (or the pre-commit hook's `dart format` check), expect clean.
- [ ] **Step 3:** Manual check on Linux desktop (`./dev player` run target, or `flutter run -d linux`): stop the dev Phoenix server (`./dev down`), confirm the banner appears, Home and Settings open, Home shows its cached copy; start it again (`./dev up -d`) and, without touching anything, confirm the banner disappears within ~60s and Home refreshes.
- [ ] **Step 4:** `git diff --stat origin/master...HEAD`: only the files named in this plan plus the regenerated l10n output.
