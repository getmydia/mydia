# Player offline mode: no gating, automatic reconnect

## Problem

When the selected source cannot be reached, the player:

1. Greys out every navigation item except Downloads, Settings included.
   `offlineRouteAllowed` (`app_shell.dart`) admits only `/downloads`, `/s/…`
   and `/sources`, and each nav surface (`bottom_nav.dart`,
   `sidebar_content.dart`, `native_sidebar.dart`, `native_tab_bar.dart`,
   `menu_page.dart`) disables its items from an `isOffline` flag. Settings is
   disabled at the widget, so its tap never reaches `openSettingsForRoute`.
2. Lets the macOS menubar go anywhere anyway: `AppMenuCommands` routes
   `navigate` straight to the router in `app.dart`, past the shell's gate.
3. Keeps showing the screen it already had (Home) with old data and nothing
   that ever refreshes it, while the banner says only Downloads is allowed.
4. Never reconnects a Mydia source by itself. Plex, Jellyfin and Stash refresh
   their connection on the `ConnectionRefreshBus` (resume, network change), and
   `RacingConnection` adds a 15-minute timer. A Mydia source has neither: its
   status flips to `unreachable` when a request fails and only flips back when
   a later request succeeds, which the gate prevents.
5. Flaps on Retry. The banner's Retry invalidates `mediaSourceProvider`, so a
   new source starts at `connecting`, the gate lifts, the first request fails,
   and the gate returns.

The cache layer already serves the last copy of a screen when its refresh
fails (`SourceWatcher` publishes `refreshFailed` freshness), so the gate is
not protecting anything a screen cannot already handle.

## Goal

Offline is a state screens render, not a place navigation refuses to go.
Reconnecting is automatic and invisible: when the server comes back, the
banner disappears and open screens update in place without the viewer doing
anything.

Out of scope: why a server is unreachable (the reported case was a server that
really was down), and the downloads and offline-progress flows, which already
work offline.

## Design

### 1. Remove navigation gating

Delete:

- `offlineRouteAllowed` and the offline check in `AppShell._navigateTo`.
- `routeNavigationOfflineProvider` (`current_source_status.dart`).
- `_showOfflineToast` and the `shellOfflineNavBlocked` string in every ARB.
- The `isOffline` parameter on every nav surface and in `MenuPageState`, and
  the disabled styling it drives. `isDisabled` on `NavItem`, `SidebarRow` and
  `SettingsNavItem` goes too if nothing else sets it.

Keep `routeSourceStatusProvider`, `isOffline()` and the `OfflineBanner`: the
banner still reports the route's source.

Each screen opened offline shows its cached copy, or its existing error state
when nothing is cached. The macOS menubar needs no change, since there is no
gate left to bypass.

### 2. `MediaSource.checkConnection()`

A new method on `MediaSource`: look once for the server and update
`statusListenable`. It never throws.

| Source | Implementation |
| --- | --- |
| Plex, Jellyfin | `RacingConnection.refresh()` |
| Stash | `SingleConnection.refresh()` |
| Files | No-op: a files source browses its local index whatever its status. |
| Mydia | `MydiaClient.checkConnection()`: the server-compatibility query through `_send`, which sets `_status` to `transport.reachedVia` on success and `unreachable` on a connect failure. Works for HTTP and p2p transports alike. Any other error (a GraphQL error, an old server without the query) still proves the server answered, so it counts as reachable. |

### 3. `SourceReconnector`

One app-lifetime provider, read once from `app.dart` next to
`networkChangeRefreshProvider`. For each source in `sourcesProvider` it
listens to `sourceStatusProvider(id)`:

- On entering `unreachable`, it schedules `checkConnection()` on the backoff
  2s, 5s, 15s, 30s, then every 60s.
- A `ConnectionRefreshBus` event (resume, network change) runs a check for
  every unreachable source immediately and restarts its backoff.
- On leaving `unreachable`, it cancels that source's timer.
- A source removed from `sourcesProvider` has its timer cancelled.
- At most one check per source is in flight.

The schedule and clock are constructor parameters so tests run with
`fake_async`. No timer runs for a source that is reachable or never used,
which keeps idle widget tests free of pending timers.

The Mydia source also subscribes to the `ConnectionRefreshBus`, as the other
kinds do, so a resume refreshes it even before it has failed.

### 4. Quiet refresh on reconnect

When the reconnector sees a source go from `unreachable` to `local` or
`remote`, it invalidates `SourceRules.reconnected(id)`: a new rule returning a
`FamilyTarget` for every operation in `SourceOps.all` under that source's
prefix. The `Invalidator` refetches each live watcher in place (the freshness
header shows its refreshing state) and clears the fetch log for the rest, so
the next mount is cold. Mydia screens use `SourceKeys` like every other
source (no `QueryKey('…')` literals remain in `lib/`), so the rule covers
them too.

### 5. Retry

The banner's Retry calls a `retryNow(id)` on the reconnector instead of
invalidating `mediaSourceProvider`. That runs one check immediately and
restarts the backoff, without rebuilding the source and so without the
`connecting` flicker. The button shows its spinner until the check returns.

## Testing

- `SourceReconnector`, with fake sources and `fake_async`: the backoff
  schedule; a bus event checks immediately and restarts the backoff; the timer
  stops on success and on source removal; no timer for a reachable source;
  never two checks in flight; the transition back to reachable invalidates
  `SourceRules.reconnected(id)`.
- `MydiaClient.checkConnection()`: a success sets the transport's status, a
  connect failure sets `unreachable`, a GraphQL error sets the reachable
  status.
- `SourceRules.reconnected` covers every `SourceOps` operation (extend
  `source_rules_test.dart`).
- Widget tests for each nav surface: with the route's source unreachable,
  every item, Settings included, is enabled and navigates.
- `OfflineBanner`: Retry calls `retryNow` and does not rebuild the source.
- Remove the tests that asserted gating.
