# Sources: Mydia, Plex, Stash and Jellyfin

The player browses and plays from more than one kind of server. This
package is the layer that makes them look alike to the screens.

## Model

A `ProviderAccount` is a credential (a plex.tv sign-in, a Stash API key,
a Jellyfin user's token, the Mydia login). A `SourceProfile` is who acts
with it: the owner, or for Plex each Plex
Home user. The admin is always profile `owner`; other Home users use their
plex.tv uuid. A Jellyfin account is one
user on one server; its profile id is the Jellyfin user id, which every
per-user call sends as `userId`. A `SourceServer` is what the viewer browses. A
`Source` is one of each, and `SourceId` (`account:profile:server`) is what
routes, caches and memories key on. Ids are `[A-Za-z0-9_-]+`; the store
refuses anything else.

The Mydia login that predates this layer is migrated at startup into an
ordinary account (`core/migration/`), and its stored data moves to that
account's `SourceId`. There is no fixed source id: every Mydia server is a
stored account with a `MydiaSource`, and its screens are the same `/s/<id>/...`
screens every other source uses. No Mydia instance is special. The migrated
account is only remembered (`legacyInstanceIdProvider`, resolved to a source by
`legacyMydiaSourceIdProvider`) so old unprefixed links and pre-instance
download-sync entries find their owner.

The source switcher groups servers by account, with a caption per account.

## Storage

- Accounts, profiles and servers: Hive box `source_accounts`, one JSON
  record per account (`HiveSourceStore`).
- Tokens: `AuthStorage` (secure storage) under the account's namespace,
  `source/<accountId>/account_token` (plex.tv admin token, Stash API key,
  Jellyfin access token),
  `source/<accountId>/<profileId>/user_token` (the active Plex Home user's
  plex.tv token; the owner falls back to the account token) and
  `source/<accountId>/<profileId>/<serverId>/token` (`SourceSecrets`).
  A record is written only after its tokens.

Records and tokens do not always travel together: an iPhone set up from
another one brings the Hive boxes but not the keychain. At launch,
`credentialAuditProvider` (`credential_audit.dart`) reads each account's
token strictly (`SourceSecrets.hasAccountToken`) and flags `needsReauth`
only where the keychain says it is absent, never on a failed read, since a
locked keychain would flag everything. This device's folders and lent peer
libraries have no token and are skipped. A Stash server can have no API key,
so an absent one counts only if the server answers 401 to a keyless request
(`stashRefusesWithoutKey`). A Mydia source whose credentials are absent at
request time flags itself the same way. The shell then opens
`SignInAgainSheet` (`presentation/widgets/sign_in_again_prompt.dart`), once
per account per launch and only while nothing covers the shell, with a Sign
in row per account that goes to the usual `/sources/add/<kind>?account=`
flow.

## Connections

Every request reads `SourceConnection.base()` at call time.
`RacingConnection` probes every known connection (Plex's from plex.tv,
Jellyfin's entered URL and LAN address) with an identity request (3s,
relay 6s) and uses the first that answers with
the expected server id, moving to a better-ranked one when it answers
(local, then remote, then relay; HTTPS before HTTP; plain HTTP only on the
LAN). It looks again on resume, on a network change, after a failed
request and every 15 minutes, re-reading `connections[]` from plex.tv.
A stream already playing keeps the URL it opened with.

## Plex Home

A Plex account has one active Home user (`activeProfileId`). Its record
lists every Home user as a profile, refreshed at sign-in and when the
switch-user sheet opens, but stores only the active user's servers and
tokens. `chosenServerIds` remembers which servers the viewer picked; each
user is shown the ones plex.tv lists for them.

`PlexHomeSwitcher.switchTo` asks plex.tv every time
(`POST /api/v2/home/users/{uuid}/switch`, `pin=` for a protected user), so
a PIN is checked on every switch and none is stored. It writes the new
user's tokens, then the record (inside the records write queue), then
deletes the previous user's tokens; a failed write deletes the new tokens
and keeps the old record. Switching to the already-active user deletes the
tokens of servers they no longer see. Rediscovery reads the active user's
token, so it sees that user's servers. Signing in again resets the account
to the owner.

`SourceSecrets.deleteAll` deletes server tokens for every profile crossed
with the chosen and stored server ids, so an inactive user's leftovers go
when the account is removed.

## Mydia servers

Every Mydia server is an ordinary account of `SourceKind.mydia` in
`HiveSourceStore`: account `m<instanceId>`, profile `owner`, server
`<instanceId>`, so its `SourceId` is `m<instanceId>:owner:<instanceId>`. An
`instanceId` that fails `isValidSourceIdComponent` is refused at add time.
There is no fixed source id and no distinguished first server.

All of an instance's credentials are one JSON secret (`MydiaCredentials`) at
`source/m<instanceId>/account_token`: access, device and media tokens, plus
the server URL or the iroh node address. It is written before the account
record.

The instance id comes from the first of: the pairing QR, the claim result,
`serverCompatibility { instanceId }`, the iroh node id (`n<nodeId>`, for a
paired server that sent none), and for a URL login the first 16 hex
characters of the SHA-256 of the normalized URL (`u<hash>`). Two
consequences: a URL account on a server that never enabled remote access can
appear twice if the same server is later paired, and a hashed id gets no
wrong-instance check. A reinstalled server has new keys and rejects the
stored token, which flags the account `needsReauth` through the 401 path.

Add one from Add server, Mydia (`/sources/add/mydia`), by claim code, QR or
URL and password (`saveMydiaServer`). Adding an existing instance again signs
it in again: its credentials are replaced and `needsReauth` clears. Remove one
with `removeMydiaInstance`: it unwatches the peer, deletes the secrets and the
record, and changes nothing on the server (`revokeDevice` is not called,
because pairing never learns the server-side device id). Every Mydia server
must run a build with the GraphQL fields the player asks for
(`serverCompatibility.instanceId`, sortable lists and `playlistMode`); an
older server answers with GraphQL errors.

### Requests

`MydiaClient` (`mydia/mydia_client.dart`) is one instance's requests. It
sends GraphQL over a `MydiaGqlTransport`, an HTTP POST to `/api/graphql` or
`P2pService.sendGraphQLRequest` for a paired instance. It owns that account's
token refresh (the device token for a new access token, and the media token,
which it renews within an hour of expiry), and builds media URLs. A refused
refresh calls its `onUnauthorized` callback, which flags the account
`needsReauth`; its `status` carries reachability only. The documents are the
generated `documentNode...` constants, so the schema guard checks them. Status
is per source: there is no global auth state.

HLS uses `playlistMode: FULL` and `SimplePlaybackTransport`, with the bearer
token on the stream. Over p2p the local proxy serves an instance at
`/t/<accountId>/...`. The
player screen lets go of its targets with `MediaProxy.release(owner)`, which
releases every target that owner took.

### Startup migration

The single-server sign-in that predates this layer is migrated at startup
(`core/migration/`, `migrateLegacyMydia`). It reads `auth_token`,
`server_url`, `instance_id`, `server_node_addr` and the `pairing_*` keys and
stores them as an ordinary account. It reuses an account already stored when
its instance id, p2p node id or normalized URL matches, refreshing that
account's tokens instead of adding a second server. A sign-in that names no
usable server is skipped.

Data recorded under the pre-account source id (`preAccountSourceId`, the old
`'mydia'`) then moves to the account's `SourceId`: downloads (a record with no
`sourceId` counts as pre-account), offline progress (re-keyed to
`<sourceId>|<id>`), the All servers choices, the active source and the
persisted cast session. The old `mydia/*` cache entries are purged.
`HiveLegacyDataRewriter` does this and every step is idempotent. Records with
a missing `sourceId` are kept and treated as pre-account until migrated, and
the orphan download sweep never deletes them.

The `legacy_instance_id` marker is written last, so a run that died earlier
starts over, and a run after the marker repeats only the data steps. The
migration stays for installs that skip releases: it only reads the legacy
keys. Once the marker is recorded (or there is no legacy sign-in to migrate),
`purgeLegacyMydiaStorage` (`core/migration/legacy_storage_purge.dart`) runs at
startup and deletes those keys and the `graphqlClientStore` box left by the
old GraphQL cache. `relay_url` stays, because the login screen still uses it.
A purge that cannot decide keeps the data. `legacyInstanceIdProvider` (in
`core/router/legacy_routes.dart`) is read only by that file, to resolve old
links; `legacyMydiaSourceIdProvider` turns it into the source an unprefixed
link or pre-instance entry belongs to: the legacy account while it exists,
else the only Mydia instance, else null.

Login is `AuthService`, which sends its mutations over an unauthenticated
`MydiaGqlTransport` (`transportFactory` is injectable) and maps failures by
error kind, not by message text.

### Per-instance reads

Browsing, search, details, playback, the Mydia settings, the device list and
node registration read the instance that owns the item or the route (see
Screens and Cast). The shell's offline state follows the route's source, else
the active one. A test (`no_bound_instance_test.dart`) keeps any one instance
from becoming special again.

Removing an account also drops its collection auto-sync entries, including
legacy bare-id entries that recorded no owner when the removed account is the
one `legacyMydiaSourceIdProvider` names, so they cannot rebind to the next
Mydia server.

Per-instance link facts (`sourceViaP2pProvider`, `sourceServerUrlProvider` in
`mydia/source_link.dart`) are read from that source's own credentials.

### Web

Mydia accounts are kept on web, where other third-party sources are filtered
out. The instance-hosted build upserts its own account from the injected
`window.mydiaConfig` on every load (`upsertWebConfigAccount`): a fresh token
for the hosting server, matched to a stored account by normalized URL (the
config carries no instance id or node), else stored under the URL-hash id.
It runs even when the migration fails.

## Locks

A server can be `locked` (listed with a badge, opens after authenticating)
or `hidden` (in no list until the app is unlocked). The mode is stored per
server id on the account record (`serverLocks`), so every Plex Home user
shares it and removing the account removes it. `putAccount` carries the
stored locks over a fresh sign-in. The Mydia login cannot be locked.

`SourceLockController` is true while unlocked, memory only, so a cold start
is locked. It relocks one minute after the app goes to the background,
unless a locked or hidden source is playing (`hold()` from the player
route), in which case it relocks when that playback ends. A Dart timer does
not count time the device slept, so the grace is also checked against the
wall clock when the app resumes.

Unlocking uses `local_auth` (Face ID, Touch ID, fingerprint, Windows Hello,
device passcode) where `isDeviceSupported()`, and a PIN everywhere else
(Linux, a TV or phone with no screen lock). The PIN is set with the first
lock on every device, as the backup: PBKDF2 in `AuthStorage` under
`app_lock/`, five free tries, then a doubling delay from 30 seconds (wall
clock time, capped, and an unreadable stored block counts as blocked). The
device passcode also unlocks, because device auth allows it. Forgot
PIN removes every account with a lock.

`thirdPartySourcesProvider` drops hidden sources while locked, and the
router sends any `/s/<id>/...` of a locked or hidden source to `/unlock`.
That screen never names a source, and "Show hidden servers" is always
offered, so nothing on screen says whether anything is hidden. Whenever
the app is unlocked and any server has a lock, Android sets `FLAG_SECURE` and
iOS blurs the window when it resigns active. While a locked source plays,
MPRIS and the macOS Dock now-playing menu show "Mydia" with no title or
artwork.

## Cast

Plex, Jellyfin and Stash items cast to Chromecast and DLNA, not to Mydia
player targets. `SessionSourceCastBinding` builds the receiver's route from
the item's playback session in receiver mode: H.264/AAC
(`receiverDeviceProfile`), and the credential in the query (`X-Plex-Token`,
`api_key`, `apikey`), because a receiver cannot send headers. Local playback
never does this. The TV fetches from the source's current connection, so a
server this device reaches only over a VPN cannot be cast from.

Chromecast gets HLS (copy for H.264, otherwise a transcode, and a transcode
after one rejected load; DLNA is not retried) and DLNA the direct file.
Subtitles:

- Jellyfin converts any text track, embedded or sidecar, to WebVTT. Image
  tracks are excluded.
- Stash serves its captions as WebVTT.
- Plex burns the chosen track in, image tracks included. That forces a
  transcode, and selecting it on the part also changes the track Plex picks
  for that file on its other clients. Changing the track restarts the stream.
- DLNA gets no subtitles.

Progress goes to the source's own reporter from the receiver's position. The
persisted cast record keeps no stream URL, because it carries the credential.

A Mydia cast carries its instance: `MydiaCastContent.sourceId`.
`CastSessionManager(mydiaDeps:)` resolves that instance's deps per cast
(`mydiaCastDepsFor` in `cast_providers.dart`), and the bridge URL is the
target's LAN base, `'$lan/t/$target'`.

### Mydia players

Every Mydia instance lists the player devices paired to it, and a device
paired to several instances is one entry.

- `MergedRoster` (`core/remote/merged_roster.dart`) joins the instances'
  rosters and `peerGroupRosterProvider` (`core/p2p/peer_group_roster.dart`),
  deduping by p2p node id, the identity a device shares across instances and
  peer groups. An instance whose roster throws contributes nothing. A sender
  is allowed when any instance or the paired peer group allows it. This allows
  paired players to remote-control each other even in pure local or files-only
  setups without a Mydia server.
- Commands answer against the instance that listed the sender.
  `MergedRoster.instancesOf(nodeId)` names those instances. A remote load
  content command resolves the item on the server it names
  (`serverInstanceId`) when a local instance with that id lists the sender,
  else on the first instance that lists the sender. The sender fills the name
  from the cast's own instance (`MydiaContentRef.serverInstanceId`, read off
  `MydiaCastContent.sourceId`). The fallback exists because the instance id
  can take a different form on each device (see above).
- Registration is `NodeRegistrations` (`core/remote/node_registration_providers.dart`):
  one `NodeRegistrationService` per Mydia account, each registering this
  device's node id with its own server. An account's registration restarts
  when the account changes or a re-sign-in clears `needsReauth`
  (`clientScope` is `<accountId>:<needsReauth>`). A token refresh never
  re-registers. `nodeRegistrationSummaryProvider` reports the worst status
  for the one global settings row.
- Each instance's device list and registration retry live on its own
  settings screen, `/sources/manage/:sourceId` (`MydiaInstanceScreen`).
  `/settings/devices` redirects there.


## HTTP and errors

`SourceHttp` turns non-2xx answers into typed source errors. It has an
opt-in `passThrough` status set for callers whose server puts a useful body
on an error status. `StashClient.query` passes `{400, 422}`, because Stash
(gqlgen) answers GraphQL validation errors with those statuses and the
client needs the error body.

## Caching

Every source, Mydia included, reads through a `SourceWatcher` (`cache/`):
each leaf provider in `source_browse_providers.dart` and
`sourceSimilarProvider`. It shows the last answer while the fetch log still
has a time for its key, always fetches, and stores what comes back as JSON
in the `source_cache` Hive box. Keys are `QueryKey`s named
`<sourceId>/<op>` (`SourceKeys`), where `op` is one of `SourceOps.all`
(libraries, browse, item, children, continueWatching, similar,
collections, collectionItems, calendar, unwatched, favorites,
recentlyAdded). The fetch log, `FreshnessHeader`, `WatcherRegistry` and
`Invalidator` all work on these keys. `Invalidator.invalidateAll`, the
resume sweep, groups watchers by source (`cacheGroupOf`, the part of the
operation name before the slash): sources refetch concurrently, so one slow
server does not hold up another, and the watchers of one source refetch in
turn, so a p2p relay never sees a burst.

Writes invalidate only through `SourceRules`, one family per operation on
the written item's source (`watchedChanged`, `favoriteChanged`,
`continueWatchingRemoved` and the rest). Call sites name a rule, never a
key. `source_rules_replay_test.dart` replays the screens' write scenarios
against the Mydia ops, and `source_rules_test.dart` checks that
`watchedChanged` covers every op that selects watch state. Live watchers
refetch, the rest lose their fetch-log entry and mount cold.

Media info (`sourceMediaInfoProvider`) is not cached: the panel reads it on
demand. With no fetch-log time but a stored entry,
a failed fetch still shows the entry with the failed-refresh banner. A
refetch that arrives while a fetch is in flight queues exactly one
follow-up fetch rather than joining it, so a write mid-fetch cannot leave
pre-write data stamped as fresh.

Only a library's first page is stored. Once the viewer pages, that
library's watcher declines automatic refetches and ignores page-1 answers.
A failed page-2 load clears the paging flag, so page 1 can refresh again.

A fetched answer equal to what the watcher already emitted (compared as
JSON) is not emitted again, though it still refreshes the stored entry and
the fetch-log time. Pull-to-refresh and retry rebuild the watcher, which
paints the stored answer first, so the indicator finishes while the
freshness line keeps running until the network answers. A paged library goes
through `SourcePagesNotifier.refresh` instead, which starts over from page 1.

Lists load their next page through `LoadMoreListener`, which also looks when
the list is laid out: a first page that fits a large window has nothing to
scroll. It looks again when `revision` changes, so a failed load must leave
that equal, or it is retried without end.

The source detail notifiers ignore an error from a provider that was
disposed or rebuilt mid-load, but only when the build itself is stale: an
error reaching a build that has already been replaced belongs to nobody
and is dropped (`source_detail_controllers.dart`).

Changing any model's `toJson` shape means bumping
`SourceCache.schemaVersion`; old entries then read as absent. The box is
swept in the background after it opens: entries older than 30 days go,
then the oldest beyond 2000. Removing an account (or Forgot PIN) deletes
its entries. That delete is best-effort: a failed one is logged and does
not stop the removal. The account's fetch-log entries stay, since the
fetch log has no sweep; they are a timestamp each and nothing reads them
once the source is gone. Entries of a server dropped without removing the
account are left for the 30-day sweep. Locked and hidden servers are cached like any other; the
router's lock gate is what hides them.

## Credentials stay out of URLs

Plex tokens travel as `X-Plex-Token`, Stash keys as `ApiKey`, both as
headers, including to the player (media_kit sends them with every segment
request). Jellyfin tokens travel in the `Token=` field of a `MediaBrowser`
`Authorization` header. Stash adds `apikey=` to URLs it generates; `stashRelativePath`
strips it. Artwork caches on `sourceId|path|width`, never the URL. The log
and crash redactors know both header names.

## Playback

`PlaybackSession` is the player screen's only view of a server. Mydia's is
`MydiaPlaybackSession`
(`presentation/screens/player/session/mydia_playback_session.dart`): one per
instance, over that instance's `MydiaClient`, wrapping the GraphQL calls,
`PlaybackController` and the p2p proxy. The route builds every session
(`source_player_route.dart`, and `queue_player_screen.dart` through
`legacyMydiaSourceIdProvider`), so no session is shared between instances.
Over p2p its streams go through `/t/<accountId>/` on the local proxy, and a
bare path gets a 404; the web proxy serves its one target at its root. The
player requires server 0.15.0 (`Compatibility.minServerVersion`), so
`StartStreamingSession` has one document and no downgrade. GraphQL errors
arrive as `MydiaGraphqlError`, carrying the partial `data` when the server
sent some over HTTP. `subtitleContent` has its own 45 second timeout. The
screen claims the `PlayingSource` holder
(`core/media_session/playing_source.dart`) so the OS now-playing bridge knows
which instance owns what is playing. Downloads and offline progress are
attributed by `ItemRef` and flushed through each instance's `ProgressSync`.
Plex, Stash and Jellyfin share `SourcePlaybackSession` (data from the
neutral item detail) and `SimplePlaybackTransport` (no readiness probe: all
serve a complete HLS playlist). Jellyfin asks the server first
(`PlaybackInfo`, with a device profile built from the same codec list Plex
uses, `transcode_codecs.dart`) and offers only what it allows. `PlaybackFeature` lists what a session
supports: library refresh and the connection's link path are Mydia's; cast
is Mydia's, Plex's, Jellyfin's and Stash's. Downloads are not a session
feature: they are the source's `Downloadable` capability. The screen checks
before using any of them.

Source episodes get Up Next. `SourcePlaybackSession.seasonEpisodes` walks
show, season, episodes, and plays each entry's `defaultVersionId`.

Stash scenes get previous, next and Up Next from the listing they were opened
from. The library, search and home rows put a `PlaybackSequence` on the player
URL as `seq*` parameters (built only in `detail_links.dart`), and a source
implementing `SceneSequence` resolves the neighbours by re-running that listing
around `seqPos`. The session asks only when the source has the capability, a
failure means no neighbours, and an item without `seq` plays exactly as before.
Marking a scene watched can reorder Continue Watching or a last-played sort, or
drop it from an unplayed filter, so "previous" from the next scene may land one
further back.

Plex, Stash and Jellyfin report progress through `PeriodicProgressReporter`: every
10 seconds, on every play and pause, and on a seek (a position jump of more
than 3 seconds). Watched is marked once per playback, at the same 90%
threshold `ProgressService` uses for Mydia.

## Downloads

Every source implements `Downloadable`; see `player/docs/downloads.md`.

## Screens

Every location is under `/s/:sourceId/`, Mydia's included: home, `library/:libraryId`,
the listings (`collections`, `calendar`, `favorites`, `unwatched`,
`recently-added`, `continue-watching`), `filter/:filterId`,
`collection/:collectionId`, `search`, `player/:itemId` and the detail routes
below. Only `presentation/screens/detail/detail_links.dart` builds these
strings (`sourceHomeLocation`, `sourceLibraryLocation`, `sourceItemLocation`,
`sourcePlayerLocation` and the rest), so a screen never concatenates a path
and every route names the source that owns the item. Mydia instance
settings are the exception: `/sources/manage/:sourceId`.

The pre-instance unprefixed locations (`/movie/:id`, `/show/:id`,
`/episode/:id`, `/movies`, `/shows`, the listings, `/filter/:id`,
`/collection/:id`, `/player/:type/:id`, `/settings/devices`) are redirects
only, from the table in `core/router/legacy_routes.dart` (`legacyLocation`).
The target is the migrated instance (`legacy_instance_id`) while its account
exists, else the only Mydia instance, else `/sources/manage`. `/` and
`/search` go to `/all` and `/all/search` when two or more servers are
included in All servers, else to the active source's home and search.

Sidebar and bottom bar entries come from `resolveSourceNav`
(`domain/navigation/source_nav.dart`): the viewer's layout resolved against
one source's capabilities and libraries, so an entry the source cannot serve
is absent and libraries the layout does not name follow the Shows entry.
Library, unwatched, favorites and collection lists are one paged list per
`SourcePages` value (`presentation/screens/sources/source_pages.dart`:
`LibraryPages`, `UnwatchedPages`, `FavoritePages`, `CollectionPages`), cached
by `sourcePagesProvider`.

A library screen browses with `BrowseQuery.groupCollections`, which lets the
server put `ItemKind.collection` cards in the listing; a card opens the
collection screen. Only Plex uses it, as `includeCollections=1`. Plex applies
the library's `collectionMode` and each collection's own override itself
(which cards appear, which titles they hide, and the paging), so the player
never reads the mode. Checked against Plex 1.43.6: it groups only a listing
sorted by title, and answers every other sort, and the unwatched filter, with
plain titles. Everything else that browses (All servers, the home previews)
leaves the flag off and lists every title, so a film inside a collection still
merges with its copies on other servers.

Plex, Jellyfin and Mydia movies, shows, seasons and episodes open on the same
detail screens (`/s/:sourceId/movie|show|season|episode/:id`,
`source_detail_routes.dart`), fed by `detail_providers.dart`.
`SourceItemScreen` serves Stash videos and folders; the generic item route
redirects the other kinds to their detail route. Actions only Mydia has
appear by `DetailFeature`; a source gets Watched and Favorite when it lists
`watchedState` and `favorites` (`sourceFeatures`). Cast and trailer come
with the item. Similar and next up are the `Similar` and `NextUp`
capabilities. A failed similar rail is hidden, and a failed next up leaves
the show's hero on its first episode.

Source screens show messages through the app's toast (`Toaster`), not a
`SnackBar`, and reserve dock clearance with `DockInsets` so content is not
hidden behind the bottom dock.

A source's home shows Continue Watching first when the source implements
`ContinueWatching` (Plex: `/hubs/continueWatching/items`; Stash: scenes
with a resume point, last played first; Jellyfin: `/UserItems/Resume`, then
`/Shows/NextUp` for shows with nothing under way, 20 in all). Then come
Recently Added and Favorites for a source that implements them, and one row
per library, the same for every source. A failed Continue Watching hides
its row while Recently Added still answers; when both fail the server is left
out as unavailable (named in the banner, or the error view when it is the
only server).
Removing from Continue Watching is a Plex
`PUT /actions/removeFromContinueWatching`, a Stash `sceneSaveActivity` with
a zero resume point (which works on every Stash the source supports;
`sceneResetActivity` needs 0.27), and a Jellyfin
`POST /UserItems/{id}/UserData` with a zero `PlaybackPositionTicks`.
Jellyfin cannot dismiss a Next Up episode, so
`canRemoveFromContinueWatching` is false for one and the row's menu offers
Details only.

### Shared sort and recently added

Each source tags the sort options it already offers with a `SharedSort`
(`title`, `added`, `released`), so a view over several servers can ask
each library for the same order without knowing its sort ids. Untagged
options (rating, random, last watched) have no cross-server meaning.
Summaries carry `sortTitle`, `addedAt` and `lastPlayedAt` where the server
sends them: Plex `titleSort`, `addedAt`, `lastViewedAt` (Unix seconds);
Jellyfin `SortName` and `DateCreated` (only when `Fields` asks) and
`UserData.LastPlayedDate`; Stash `created_at` and `last_played_at`, no sort
title. `RecentlyAdded` is Plex `/library/recentlyAdded`, Jellyfin
`/Items/Latest` with no `ParentId` (a bare JSON array, read with
`JellyfinClient.getList`), and Stash scenes by `created_at`. Jellyfin
groups new episodes under their show, whose `addedAt` comes from
`DateLastMediaAdded` (the show's own `DateCreated` is when it was first
added); browse keeps `DateCreated` to match the server's sort.

## All servers

The switcher's "All servers" row (shown once two or more servers are
included) opens `/all`: Continue Watching and Recently Added from every
included server, merged newest first, then merged Movies and TV Shows
grids (`/all/movies`, `/all/shows`) and search (`/all/search`).
`LiveMergedReader` (`lib/domain/merged/`) asks each server live with an 8
second timeout; a server that fails is named in a banner, and one without
the capability or the chosen sort sits out. Grids are a k-way merge of each
library's own pages in the `SharedSort` order, so an item is shown only
once every server still paging has one buffered. Search keeps each
server's ranking and interleaves servers within Movies, Shows, Episodes and
Videos. `/all*` redirects to `/` when fewer than two servers are included,
including on a cold start before the saved servers load, as `/s/<id>` does.

With two or more included servers, `/` and `/search` open `/all` and
`/all/search` instead of a single server (`legacyLocation(allServers:)`).

A title on several servers is one card. Copies match when their item kind
is equal and any of tmdb, tvdb or imdb agree, transitively
(`domain/merged/merge_key.dart`). The kept copy is the one with the most
progress, else the one on the earlier server; in the paged grids the first
in sort order wins. A merged card shows "Server +N". Ids come from Plex
`Guid` (every `container()` GET sends `includeGuids=1`), Jellyfin
`ProviderIds`, and Mydia `tmdbId`, `tvdbId` and `imdbId` on movies, shows and
the rail and search item types. Mydia episodes and Stash items never match.
A Mydia server without the rail and search fields is queried through its
`<Op>NoIds` document, the single fallback (`MydiaClient.query(fallback:)`), for
servers before 0.17.0 that lack the catalogue ids on rail and search items.

The All servers sidebar is the one shared, editable sidebar layout resolved
against `/all` routes. Rows with no merged view are hidden, and a fixed
Servers section follows them.

Each server's "Include in All servers" switch (Manage servers) is stored by
`SourceId` beside the accounts; Stash defaults to off. Every Mydia joins
through `mediaSourceProvider` like any other server, and every item opens
`/s/<sourceId>/...` for its own source, whatever the kind.

## Files libraries

`SourceKind.files` (`files/`) is media in folders on this device (account
`flocal`, server `local`, one per device), on a WebDAV share (account and
server `w<sha16 of the normalized URL>`, `connections[0]` the share's URL,
`WebDavCredentials` JSON as the account token), or on an SMB share (account
and server `s<16 hex>`, the SHA-256 of `smb://<host>[:port]/<share>`, one
share per account, `SmbCredentials` JSON as the account token), or in an
S3-compatible bucket (account and server `3<16 hex>`, see [S3](#s3)). There is no
server: every listing is read from the account's `FileLibraryIndex` (Hive box
`files_index`, opened at startup with the progress box so the source builds
synchronously; `filesIndexProvider` holds one index per account, which
scans and add flows must share).

`files_queries.dart` turns one read of the index into items: matched groups
by TMDB id, groups the relay has not answered for under a provisional id with
their parsed title and no artwork, and files with no readable name or no
winning match as `video` items in the Folders library, which exists only
while there is one. Ids are built and parsed only in `files_ids.dart`.
Watched is the index's flag or a stored position at 90%; resume needs 30
seconds. Positions are the shared `PlaybackProgressStore`'s.

The backend is only probed for the status: reachable is `local`, a refused
WebDAV login or a lost folder permission flags `needsReauth`, anything else is
`unreachable`, and browsing reads the index either way. Opening the source
scans when the last scan is over six hours old (`filesScanProvider`); each
group that lands, and each finished scan, invalidates the source's listings.
Artwork is TMDB's image CDN, which needs no key.

Accounts and roots are added and removed only through `FilesAccounts`
(`filesAccountsProvider`): Add server, Folder (`/sources/add/folder`, Linux,
Windows and macOS only) and WebDAV (`/sources/add/webdav`, everywhere but
web). A root's id is `r` + the first 12 hex characters of the SHA-256 of its
path, so adding the same folder twice keeps one root, and adding one starts a
scan. The WebDAV form probes the share before anything is written, then
writes the credentials, then the record; saving a URL already saved reuses
its account, replaces the credentials and clears `needsReauth`. Signing a
files account in again (`/sources/add/files?account=`) redirects to the
folder picker for `flocal` and to the prefilled WebDAV form otherwise.
`removeFilesAccount` removes the record and secrets, clears the index and
clears that account's media info cache.

### Media Info

`FilesMediaSource` implements `MediaInfo`: one entry per file of a movie,
episode or loose file (`files/media_info/files_media_info.dart`). The index
gives the name, folder, size, the extension as the container and the sidecar
subtitles with no I/O. Streams, resolution, codec, duration and bitrate come
from `MediaProbe` (`core/player/media_probe.dart`), a headless mpv that opens
the file through the same `PlayableFile` playback uses, one probe at a time
process wide with a 15 second timeout. Results go into the Hive box
`files_media_info` (`FilesMediaInfoCache`), keyed by account and file key and
valid while the file's size and modified time are unchanged; they never touch
the `FileLibraryIndex`. A failed read shows the index details with `streams`
null and is not cached. On desktop a background queue probes new files after
each scan; on mobile and TV, and for libraries a paired player lends, files
are probed lazily when the panel asks (`probeFileKey`, which shares one probe
between concurrent asks for a file). The queue pauses while something plays
(it checks every 5 seconds) and sweeps the index after each scan. The cache is
cleared when an account is removed or a paired library is dropped.

### Peer files sources

A paired player can lend its files libraries to the others in its sync group.
Each lent account is a files `Source` that `peerFilesSourcesProvider`
(`files/peer_files_sources.dart`) derives from `PeerFilesClient.accounts`. None
is stored: it cannot be renamed, rescanned or removed here, and it goes when
its host stops lending it (the host is revoked, this device left the group,
the host's manifest no longer lists the account, or the host answers
`Revoked` because its roster revoked this device). The label is
`<device> · <account>`, such as "Living Room TV · Movies".

A host lends its own files accounts minus any with a hidden server
(`lentFilesAccounts`), whether or not the app is unlocked: hidden means no
trace, and a paired device has no app lock of the host's to respect. Hiding
or unhiding one bumps its revision, so paired players drop or fetch it.

New files reach an open viewer two ways. Each revision bump (a scan, a pin, a
root or address change) sends a throttled sync round, and every member that
receives one notifies its sync state, which refreshes its `PeerFilesClient`.
Pull to refresh on Home and on a library also asks the lending host
(`refreshPeerFilesSources`), waiting up to `peerFilesPullWait`.

Revisions start from the clock: a bump moves the counter to one more, or to
the current time in milliseconds when that is larger
(`nextPeerFilesRevision`). The in-memory fallback starts over each launch and
the box after a reinstall, and a viewer keeps the revision it fetched at, so a
reset counter must never hand out a number already used for another index.

The account id is `p<12 hex>_<host account id>`: the first 12 hex characters
of the host's node id, then the host's own id for the account
(`peerFilesAccountId`). `isPeerFilesSource` recognises the prefix and
`peerFilesHostAccountId` strips it. Everything that edits a files source
checks the first one. The host's node id is the server's
`machineIdentifier`, which is where every read is sent.

Dedupe: when a host lends an SMB or WebDAV share this device already has,
the client skips it. Two accounts are the same share when their normalized
URLs agree (`filesDedupeKey`), whichever device stored them. Folders on a
device have no such key, so a lent `flocal` always shows, and it never
collides with this device's own because the prefix differs.

The source reads the live copy of the host's index from `PeerFilesStore`, and
is rebuilt when a new copy lands. It is read-only on purpose. The index is the
host's: the next copy fetched replaces whatever this device wrote, so a scan
or any index write here would be lost and could race the replacement. There is
no scan (the host scans and bumps its revision), matching and pinning are
unsupported, and files are not downloadable. Watch state is the exception: it
syncs on the host's account id (`syncAccountId`), so it lands on the host's
records.

Read path: `PeerFilesBackend.playable` first dials the host when it is not
connected, once, with the EndpointAddr JSON from its peer sync roster entry: a
read only waits for a connection and never makes one. Then it opens one byte
of the file as an `HlsStream` request to the host with session id
`peerfile:<host account id>` and the host's full backend path as base64url
without padding (`MediaRoutes.peerFileToken`). A 404, 403 or 502 there fails
the play before the video pipeline sees it; a 416 is an empty file and plays.
Then it starts a local proxy target for the host and returns
`/peerfile/<host account id>/<token>/stream` on it. The host's side is
described in `native/README.md`.

The host answers 404 only for a path it does not lend or a file its backend
says is gone, and 502 when the share behind a lent path fails, or its grant
times out. The host's Rust reader trusts the system store, except on Android,
where it trusts Mozilla's roots: a WebDAV share over HTTPS whose certificate
chains to a private or user-installed CA plays on an Android host but answers
502 to every peer.

Status comes from the probe: a peer backend is reachable only while its host
is connected, so an unconnected host reads `unreachable` and the library still
browses from the local copy. The source probes again when its host connects
(`peerConnectedProvider`), not on resume, since reachability is connection.

Errors are worded with the device name (`SourceFault.peerFiles*`): an
unconnected or silent host is "isn't reachable", a 502 from a host that is up
is "can't reach its share", and a 404 is "no longer on" the device and asks the
client to refresh that host's manifest. A 403 also refreshes it, and a host
that revoked this device answers that manifest `Revoked`, which tears its
sources down. The refused read itself never does: a 403 alone could be a
host whose allowlist has not caught up.

### Peer-to-peer watch-state and match-pin sync

When players pair directly over iroh (`/settings/paired-devices`), watch
state, resume positions, and manual match pins synchronize automatically
without a central Mydia server.

- Storage: Hive box `peer_sync` managed by `PeerSyncStore` (`core/p2p/peer_sync_store.dart`).
  On first run, existing local watch progress and manual pins in `files_index`
  are seeded into `peer_sync` via `seedPeerSyncStoreIfNeeded`.
- Identity & keys: A 32-byte shared `PeerGroupSecret` stored in `AuthStorage`
  generates a 16-hex group ID and HMAC-SHA256 authentication tokens for 1-RTT
  sync requests. Records use canonical sync keys:
  - `tmdb:movie:<id>`
  - `tmdb:ep:<showId>:<season>:<episode>`
  - `file:<accountId>:<fileKey>` (for unmatched files)
  - `pin:<m|s>:<groupKey>` (for manual metadata matcher overrides)
- Convergence: Updates use Last-Write-Wins (LWW) with monotonically assigned
  `landedAt` watermarks. Delta sync exchanges only records updated since the
  peer's last received landed watermark, allowing transitive gossiping across
  partially connected peer topologies (A ↔ B ↔ C). Equal timestamps are
  settled the same way on every device (watched, then position, then
  duration; pinned, then the larger TMDB id). A device accepting a change
  passes it on to the other members, and a reply to a sync request is not
  counted as delivered until the requester sends its next cursor, so a lost
  reply is sent again.
- Membership: the group secret proves a device once belonged, not that it
  still does, so only a node id the roster already holds may sync. A device
  that pairs reaches the other members through the one it paired with. A
  revocation always carries a time later than the stored record (the sender's
  own, so another device can hold an active record with the same time, and a
  revocation wins that tie), and a
  revoked member comes back only through a newer record from another member
  (a re-enrollment by pairing), never one it sends about itself. A sync reply
  that arrives after `leaveGroup` is dropped.
- Handshake & lifecycle: `PeerSyncService` (`core/p2p/peer_sync_service.dart`)
  manages pairing offers with 6-character claim codes or direct QR payloads,
  with a 5-attempt rate limit locking out brute-force attempts. Mutations
  trigger immediate notifications, failing dials enter a 60-second cooldown,
  and leaving a group revokes the local device while preserving local watch
  records.

### SMB

`SmbBackend` is a thin layer over the Rust crate `player/rust/mydia_smb`
(client on `smb2`), exposed through `mydia_player_p2p/src/smb.rs`. Playback
goes through a loopback HTTP range server: `playable()` returns
`http://127.0.0.1:<port>/smb/<token>` with no headers. Tokens are opaque,
carry no path or credential, expire after 12 hours unused (never while a
response is streaming) and go when the account is removed. A source rebuilt
by a sign-in or a new folder keeps them, because a playback in progress
streams through them. Connections idle for 60 seconds are closed. Access
denied after connect is `BackendPermissionLost`; at session setup or tree
connect it is `BackendUnauthorized`. Discovered servers are connected by
their IPv4 addresses, then global IPv6 addresses, then the hostname, since
`.local` names do not resolve on Android or Linux without nss-mdns. A new SMB
account is named `<host>/<share>`, or `<discovered name> / <share>` when the
server was found on the network, so two shares on one server are told apart;
signing in again keeps the saved name.

#### SMB addresses

An SMB record stores every way to reach the share in `connections`, one
`smb://host[:port]/share` each, plus `serviceName`, the mDNS instance name
when the server was found on the network (absent on older records, which
have one connection and work as before). Hostnames are lowercased with no
trailing dot. The list is capped at 6: past that, IP literals are dropped
from the end, then hostnames from the end if it is still too long, and the
first entry (the address that last answered) is always kept
(`capSmbAddresses` in `files/smb_addresses.dart`, which the backend's own
list uses too). A typed address takes `host:port` or `[ipv6]:port` in the
host field, whose port wins over the port field.

`LazySmbBackend` probes the share root at each address in stored order and
uses the first that answers. When that is not the first address, the backend
moves it to the front of its own list and the record is rewritten (in the
records write queue) the same way. The source is not rebuilt for that, so
the backend's own list is what makes the next connect, after a dropped
connection, start there. Every failure moves on to the next address, a refused
login included: after a move, the old IP can belong to another SMB host that
refuses these credentials, and stopping there would flag the share as needing
a sign-in instead of reconnecting it. When every address fails and
`serviceName` is set, it browses `_smb._tcp` for at most 5 seconds, takes the
service with that name and tries the addresses it reports that were not
already tried; the one that answers goes first, in the backend and the
record, with the rest appended, so a later connect neither re-probes the dead
addresses first nor browses again. The
browse is skipped when every address refused the login, since the password is
wrong everywhere. With no service name or no match, the error thrown is the
first one that was not a plain unreachable (refused login, SMB1 only), else
the last unreachable, so offline handling is unchanged.

The account id is minted once from the first address and never recomputed.
Since an account keeps that id after it moves, a new account whose
address-derived id is already stored gets the next free one
(`smbAccountId(url, attempt)`), so a different server answering at an old
address never overwrites the moved account. Adding a share looks for a stored SMB account with the same share
(case-insensitive), a connection on the same port, and the same server, and
signs that one in again, so watch state, the index, pins and downloads stay
attached after the server gets a new IP. The same server means the same
`serviceName` when both sides have one (two different names never match);
otherwise a host in common, counting only the answering address and the
hostnames on each side. An IP literal among the alternatives never matches:
two NASes can both advertise the same container bridge address. Sign in
again and Add folders do not search at all: they update the account the
screen was opened for, and only while it is still saved (a removal during
the operation stays a removal, reported as a failed save).

"Change address" on the account page (`smb_address_sheet.dart`) takes a
typed host and port or a discovered server. It lists the shares with the
saved credentials, at the typed host, or at each address a picked server
advertised and then its hostname, moving past unreachable ones the way the
add screen does (`listSharesAtFirstReachable`). This share must be among
them, and must then open at the address that answered (a probe of its
root), since listing shares does not prove the credentials can open this
one; either failure leaves the record as it was. It then replaces the connections with the address that answered
first and the rest as alternatives, sets `serviceName` (cleared for a typed
host) with `setSmbAddress`, and clears the sign-in-again flag, since the
saved credentials have just worked there. The id, roots and watch state are
untouched; open connections and playback URLs for the account are dropped
and the backend rebuilt.

The Rust tests run against a real Samba. It needs passwordless sudo and
`smbd` on PATH:

```
eval "$(player/rust/mydia_smb/tests/samba/run-samba.sh)"
cargo test --manifest-path player/rust/mydia_smb/Cargo.toml --features test-introspection
player/rust/mydia_smb/tests/samba/run-samba.sh stop
```

### S3

An S3-compatible bucket, narrowed to a key prefix, is one account. Its one
connection is `s3+<http|https>://<host>[:port]/<bucket>/<prefix>?region=<r>&style=<path|vhost>`
(`S3Location.toConnectionUri` in `files/backend/s3_backend.dart`), and the
account and server id is `3` + the first 16 hex characters of the SHA-256 of
`normalizeS3Url`: scheme and host lowercased, `:443` dropped from `s3+https`
and `:80` from `s3+http`, the prefix with no leading `/` and a trailing one
unless empty, the query sorted. Nothing else in the prefix is rewritten:
keys are case sensitive and may hold `//` or a literal `%`, so `Media/`
and `media/`, `a//b/` and `a/b/`, `a%20b/` and `a b/` are two accounts each.
The connection is built from path segments so that a `%` survives it. The access key id and secret are `S3Credentials`
JSON in the account token, never in the connection, and
`S3Credentials.toString` prints the key id only. A new account is named
`<bucket>` or `<bucket>/<prefix>`; adding the same location again reuses it,
replaces the credentials and clears `needsReauth`. Peers see the kind `s3`
and dedupe on `normalizeS3Url`.

`S3Backend` signs every request with SigV4 and follows no redirect.
`playable()` returns a presigned GET URL, valid for 12 hours
(`kS3PresignExpiry`), with no headers, so the player and a paired player's
grant read the object straight from the bucket. A cast receiver does not:
`FilesCastBridge` proxies the URL over the LAN, as it does any
`PlayableFile`. Nothing caches it: every open of a file asks the backend
again, so a URL that expired while a file sat paused is re-minted on reopen.
`LazyS3Backend` is a `LazyFilesBackend`: it builds the backend from the
stored credentials on first use and reads them again after a refusal.

A presigned URL is a bearer credential for that object. It is never logged
and never put in an error: failures name the host, port and bucket only
(`s3_errors.dart`), transport errors drop the exception text (which can quote
the URL), the cast bridge logs a failed proxy's exception type and the URL
cut at its query (`redactS3Url`), and the peer host logs only the failure's
type when it cannot mint a grant. As a backstop, `redactLogMessage` strips
`X-Amz-Signature`, `X-Amz-Credential` and `X-Amz-Security-Token` values from
any log line.

## Tests

The Stash GraphQL documents under `stash/` target Stash's schema, so the
Mydia schema guard (`test/graphql/schema_conformance_test.dart`)
skips that directory.

## Adding a source kind

1. A `MediaSource` subclass with its mapping and client, plus the shared
   contract suite in `test/core/sources/media_source_contract.dart`.
   `ContinueWatching`, `Similar`, `Favorites`, `NextUp`,
   `RecentlyAdded` and `SkipSegments` are optional; a source that implements one also lists
   the matching `SourceCapability`.
2. A `SourceKind` value and a case in `source_factories.dart`.
3. A `SourcePlaybackSession` subclass and a case in
   `playbackSessionFor`.
4. An add flow under `presentation/screens/sources/`.
5. Map `cast`, `contentRating`, `show` and `season` in the item detail, and
   `overview`, `airDate` and `defaultVersionId` in summaries, so the shared
   detail screens and Up Next have what they need. Tag existing sort
   options with `SharedSort` and fill `sortTitle`, `addedAt` and
   `lastPlayedAt` where the server has them.
